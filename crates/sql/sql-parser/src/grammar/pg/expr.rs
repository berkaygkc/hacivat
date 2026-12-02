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

// ## m5-t14c: the `IS [NOT] JSON | DOCUMENT | NORMALIZED` tails, for the shared `IS` form.
pub(crate) use super::special::is_tail as special_is_tail;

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

/// What a word starts (decided first, in its own frame: the recursion through the chosen form
/// never carries the decision's temporaries; R-M5-64/65's measurement).
#[derive(Debug, Clone, Copy)]
enum WordForm {
    Literal,
    PrecisionCall,
    Case,
    Cast,
    Exists,
    Row,
    Array,
    Special,
    Interval,
    /// A typed literal; `true`: `INTERVAL DAY '1'` (the fields follow the string).
    Typed(bool),
    Plain(usize, usize),
    /// ## m5-t14c: a SQL/JSON or XML form, `NORMALIZE(x, form)`, `TREAT`, `COLLATION FOR`.
    PgFunc,
    /// A column-name keyword's own form the tree has no place for (`XMLELEMENT(…)`).
    Unsupported,
    /// Not an expression (a clause, structure or operator word).
    Stop,
    /// A name, a call or a typed literal; `true`: a malformed `OPERATOR(…)`.
    Name(bool),
}

/// A primary that starts with a word.
fn word(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    Some(match word_form(p) {
        WordForm::Literal => {
            let m = p.start();
            p.bump();
            m.complete(p, K::LITERAL)
        }
        WordForm::PrecisionCall => precision_call(p),
        WordForm::Case => atom::case(p),
        WordForm::Cast => atom::cast_call(p),
        WordForm::Exists => atom::exists(p),
        WordForm::Row => row_overlaps(p),
        WordForm::Array => array(p),
        WordForm::Special => special_form(p),
        WordForm::Interval => interval_literal(p),
        WordForm::Typed(interval_fields_first) => {
            if interval_fields_first {
                p.error(E::UnexpectedToken);
            }
            typed_literal(p)
        }
        WordForm::Plain(min, max) => plain_call(p, min, max),
        WordForm::PgFunc => super::special::pg_func_call(p, true),
        WordForm::Unsupported => {
            p.error(E::UnsupportedFeature);
            name_or_call(p)
        }
        WordForm::Stop => return None,
        WordForm::Name(bad_operator) => {
            if bad_operator {
                // A malformed `OPERATOR(…)` (a well-formed one is a prefix operator).
                p.error(E::UnexpectedToken);
            }
            name_or_call(p)
        }
    })
}

/// [`word`]'s decision.
fn word_form(p: &Parser<'_>) -> WordForm {
    let call_follows = p.nth(1) == K::L_PAREN;
    let w = p.current_text();
    let is = |s: &str| w.eq_ignore_ascii_case(s);
    let one_of = |list: &[&str]| list.iter().any(|s| w.eq_ignore_ascii_case(s));
    if one_of(VALUE_WORDS)
        || (is("CURRENT_SCHEMA") && !call_follows)
        || (one_of(PRECISION_WORDS) && !call_follows)
    {
        return WordForm::Literal;
    }
    if one_of(PRECISION_WORDS) {
        return WordForm::PrecisionCall;
    }
    if is("CASE") {
        return WordForm::Case;
    }
    if call_follows && is("CAST") {
        return WordForm::Cast;
    }
    if call_follows && is("EXISTS") {
        return WordForm::Exists;
    }
    if call_follows && is("ROW") {
        return WordForm::Row;
    }
    if is("ARRAY") && matches!(p.nth(1), K::L_BRACK | K::L_PAREN) {
        return WordForm::Array;
    }
    if call_follows && one_of(SPECIAL) {
        return WordForm::Special;
    }
    if is("INTERVAL") && matches!(p.nth(1), K::STRING | K::DOLLAR_STRING) {
        return WordForm::Interval;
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
    let multi_word = types::multi_word_len(p) > 0;
    if multi_word || zone || colname_call && types_keyword(w) {
        return WordForm::Typed(is("INTERVAL") && multi_word);
    }
    if super::special::at_pg_func(p) {
        return WordForm::PgFunc;
    }
    if call_follows && let Some(&(_, min, max)) = PLAIN_CALLS.iter().find(|(n, _, _)| is(n)) {
        return WordForm::Plain(min, max);
    }
    if colname_call {
        return WordForm::Unsupported;
    }
    // A clause or expression-structure keyword never starts an expression (it ends the missing
    // one); neither does a word the dialect reads as an operator, nor a join, clause or
    // statement word, even before `(`, unless PostgreSQL has a function of that name
    // (`left(s, 2)`, `right(…)`, `replace(…)`).
    // ## m5-t14c: `set(…)` is a function too (`SET` is an unreserved keyword).
    let callable = call_follows && (is("LEFT") || is("RIGHT") || is("REPLACE") || is("SET"));
    if let Some(k) = p.nth_kw(0)
        && (EXPR_KWS.contains(k)
            || (ALIAS_STOP.contains(k) && !callable)
            || (call_follows && STATEMENT_KWS.contains(k) && !callable))
    {
        return WordForm::Stop;
    }
    if !callable && crate::expr::is_operator_word(p, w) {
        return WordForm::Stop;
    }
    WordForm::Name(is("OPERATOR") && call_follows)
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

/// ## m5-t13-fr1 (review I2): a national string (`N'…'`) is not the server's `Sconst`, so it
/// never ends a typed or an interval literal (`date N'2020-01-01'`, `INTERVAL N'1 day'`): an
/// error at the string.
fn national_string_refused(p: &mut Parser<'_>) {
    if p.at(K::STRING) && p.current_text().starts_with(['N', 'n']) {
        p.error(E::UnsupportedFeature);
    }
}

/// ## m5-t14c: whether a `name.*` here is an operand (`t.*::text`, `i.* != e.*`, `t.* IS NULL`),
/// not a target's or an argument's star (a bounded look ahead of eight parts).
pub(crate) fn qualified_star_in_expr(p: &Parser<'_>) -> bool {
    let mut n = 0;
    while n < 16 && nth_is_name(p, n) && p.nth(n + 1) == K::DOT {
        if p.nth(n + 2) == K::OP && p.nth_text(n + 2) == "*" {
            return p.nth(n + 3) == K::OP || p.nth_kw(n + 3) == Some(kw::IS);
        }
        n += 2;
    }
    false
}

/// ## m5-t14c: a whole-row reference's `.*` after a column's name (`columnref: ColId
/// indirection`), when it is here (its own frame, off the expression recursion).
#[inline(never)]
fn whole_row_star(p: &mut Parser<'_>) {
    if p.at(K::DOT) && p.nth(1) == K::OP && p.nth_text(1) == "*" {
        p.bump();
        p.bump();
        star_ends_indirection(p);
    }
}

/// ## m5-t14c-fr2: after a `.*` the indirection ends (the server's `check_indirection`:
/// "improper use of *"): a following subscript or field selection is an error (`excluded.*[1]`,
/// `a[1].*[2]`).
fn star_ends_indirection(p: &mut Parser<'_>) {
    if p.at(K::L_BRACK) || p.at(K::DOT) {
        p.error(E::UnexpectedToken);
    }
}

/// ## m5-t14c-fr2: the checks of a field selection's label at the token after its `.` (its own
/// frame, off the expression recursion): a lexer look-ahead word is no `ColLabel`; a `*` ends
/// the indirection.
#[inline(never)]
pub(crate) fn field_label_checks(p: &mut Parser<'_>) {
    if names::nth_lookahead_token(p, 0) {
        p.error(E::ReservedWordAsIdentifier);
    } else if p.at(K::OP) && p.current_text() == "*" && matches!(p.nth(1), K::L_BRACK | K::DOT) {
        p.error(E::UnexpectedToken);
    }
}

/// ## m5-t14c: `ROW(…)`, then [`overlaps_after`] (its own frame, off the expression recursion).
#[inline(never)]
fn row_overlaps(p: &mut Parser<'_>) -> CompletedMarker {
    let pair = row_of_two_at(p, 1);
    let row = atom::row(p);
    overlaps_after(p, row, pair)
}

/// ## m5-t14c: whether the `(` at the token `n` ahead holds exactly two values (one `,` at its
/// level; a bounded look ahead of 4,096, past it: no).
fn row_of_two_at(p: &Parser<'_>, n: usize) -> bool {
    if p.nth(n) != K::L_PAREN {
        return false;
    }
    let (mut level, mut commas) = (0u32, 0u32);
    for i in n..n + 4096 {
        match p.nth(i) {
            K::EOF | K::SEMICOLON => return false,
            K::L_PAREN | K::L_BRACK => level += 1,
            K::R_PAREN | K::R_BRACK => {
                // ## m5-t14c-fr1: never below zero (an unmatched closer ends the look ahead).
                level = level.saturating_sub(1);
                if level == 0 {
                    return commas == 1;
                }
            }
            K::COMMA if level == 1 => commas += 1,
            _ => {}
        }
    }
    false
}

/// ## m5-t14c: `OVERLAPS_EXPR { ROW_EXPR 'OVERLAPS' ROW_EXPR }` when a row (`(a, b)`, `ROW(…)`) is
/// followed by `OVERLAPS` (the server's `row OVERLAPS row`, a primary-level form); else `row`.
/// Each row holds exactly two values (`pair`: the left one's; the server's grammar: "wrong
/// number of parameters on left|right side of OVERLAPS expression").
#[inline(never)]
pub(crate) fn overlaps_after(
    p: &mut Parser<'_>,
    row: CompletedMarker,
    pair: bool,
) -> CompletedMarker {
    if row.kind() != K::ROW_EXPR || !p.at_kw(kw::OVERLAPS) {
        return row;
    }
    if !pair {
        p.error(E::UnexpectedToken);
    }
    let m = row.precede(p);
    p.bump(); // OVERLAPS
    let rhs_pair = if p.at_kw(kw::ROW) {
        row_of_two_at(p, 1)
    } else {
        row_of_two_at(p, 0)
    };
    let rhs = if p.at_kw(kw::ROW) && p.nth(1) == K::L_PAREN {
        Some(atom::row(p))
    } else if p.at(K::L_PAREN) {
        // Not `paren`: an `OVERLAPS` after the right row is no second form.
        Some(paren_no_overlaps(p))
    } else {
        None
    };
    if !(rhs_pair && rhs.is_some_and(|r| r.kind() == K::ROW_EXPR)) {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::OVERLAPS_EXPR)
}

/// [`paren`] without its `OVERLAPS` tail (the right operand of one).
fn paren_no_overlaps(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let (kind, _) = p.nest(paren_inside).unwrap_or((K::PAREN_EXPR, false));
    m.complete(p, kind)
}

/// `TYPED_LITERAL { TYPE_REF 'string' }` at a type name.
fn typed_literal(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    // ## m5-t14c-fr1: a typed literal's type has no array bounds (`ConstTypename Sconst`,
    // `func_name Sconst`): `timestamp ARRAY[1] 'x'` is a syntax error.
    if typed_literal_has_bounds(p) {
        p.error(E::UnexpectedToken);
    }
    types::type_ref(p);
    if p.at(K::STRING) || p.at(K::DOLLAR_STRING) {
        national_string_refused(p);
        p.bump();
    } else {
        p.error(E::ExpectedExpression);
    }
    m.complete(p, K::TYPED_LITERAL)
}

/// ## m5-t14c-fr1: whether the type name ahead, up to its string (a bounded look ahead of 64
/// tokens), holds array bounds (`[` or `ARRAY` outside its modifiers).
fn typed_literal_has_bounds(p: &Parser<'_>) -> bool {
    let mut level = 0u32;
    for n in 0..64 {
        match p.nth(n) {
            K::STRING | K::DOLLAR_STRING | K::EOF | K::SEMICOLON => return false,
            K::L_PAREN => level += 1,
            K::R_PAREN => level = level.saturating_sub(1),
            K::L_BRACK if level == 0 => return true,
            K::WORD if level == 0 && p.nth_at_kw(n, kw::ARRAY) => return true,
            _ => {}
        }
    }
    false
}

/// `INTERVAL_EXPR { 'INTERVAL' LITERAL INTERVAL_UNIT? }`: `INTERVAL '1 day'`, `INTERVAL '1'
/// DAY`, `INTERVAL '1:2' HOUR TO MINUTE` (a precision after `SECOND` has no place: an error).
fn interval_literal(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(); // INTERVAL
    let l = p.start();
    national_string_refused(p);
    p.bump();
    l.complete(p, K::LITERAL);
    if matches!(
        p.nth_kw(0),
        Some(k) if k == kw::YEAR || k == kw::MONTH || k == kw::DAY || k == kw::HOUR
            || k == kw::MINUTE || k == kw::SECOND
    ) {
        let second = types::interval_fields(p);
        if p.at(K::L_PAREN) {
            if second {
                // ## m5-t14c: `SECOND(p)`, `… TO SECOND(p)`: `TYPE_MODIFIERS { '(' Iconst ')' }`.
                interval_precision(p);
            } else {
                p.error(E::UnsupportedFeature);
            }
        }
    }
    m.complete(p, K::INTERVAL_EXPR)
}

/// ## m5-t14c: `TYPE_MODIFIERS { '(' LITERAL ')' }` of one integer (`Iconst`), at `(`.
fn interval_precision(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // (
    if p.at(K::NUMBER) && super::ddl::fits_int4(p.current_text()) {
        let l = p.start();
        p.bump();
        l.complete(p, K::LITERAL);
    } else {
        p.error(E::UnexpectedToken);
    }
    if !p.eat(K::R_PAREN) {
        p.error(E::MissingRParen);
    }
    m.complete(p, K::TYPE_MODIFIERS);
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
        whole_row_star(p);
        m.complete(p, K::COLUMN_REF)
    }
}

/// What an argument list held (for the checks of `WITHIN GROUP`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ArgInfo {
    quantifier: bool,
    distinct: bool,
    order: bool,
    variadic: bool,
    star: bool,
}

/// A call's `ARG_LIST` and, when `windowed`, its `WITHIN GROUP`, `FILTER` and `OVER` (in that
/// order; a call in `FROM` takes none).
pub(crate) fn call_tail(p: &mut Parser<'_>, windowed: bool) {
    let info = arg_list(p);
    if windowed {
        window_tail(p, info);
    }
}

/// A call's `WITHIN GROUP`, `FILTER` and `OVER` (its own frame, off the argument recursion).
pub(crate) fn window_tail(p: &mut Parser<'_>, info: ArgInfo) {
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
    let _ = p.nest(|p| args_inside(p, &mut info));
    m.complete(p, K::ARG_LIST);
    info
}

/// What an argument list's `(` holds (small frames on the argument recursion: the head and the
/// tail are functions of their own; R-M5-64/65's measurement).
fn args_inside(p: &mut Parser<'_>, info: &mut ArgInfo) {
    p.bump(); // (
    if args_head(p, info) {
        return;
    }
    let mut count = 0usize;
    if !p.at(K::R_PAREN) && !p.at_kw(kw::ORDER) {
        loop {
            arg(p, info);
            count += 1;
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    args_tail(p, info, count);
}

/// `*` alone (answers `true`: the list is read), or `DISTINCT`/`ALL`.
fn args_head(p: &mut Parser<'_>, info: &mut ArgInfo) -> bool {
    if at_op(p, "*") && p.nth(1) == K::R_PAREN {
        let a = p.start();
        atom::star(p);
        a.complete(p, K::ARG);
        info.star = true;
        p.bump(); // )
        return true;
    }
    if p.at_kw(kw::DISTINCT) || p.at_kw(kw::ALL) {
        info.distinct = p.at_kw(kw::DISTINCT);
        info.quantifier = true;
        p.bump();
    }
    false
}

/// After the arguments: `ORDER BY` and `)`; `DISTINCT`/`ALL` and `ORDER BY` need an argument.
fn args_tail(p: &mut Parser<'_>, info: &mut ArgInfo, count: usize) {
    if info.quantifier && count == 0 {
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
}

/// One `ARG`; an argument after the `VARIADIC` one is an error.
fn arg(p: &mut Parser<'_>, info: &mut ArgInfo) {
    if info.variadic {
        p.error(E::UnexpectedToken);
    }
    let a = p.start();
    if arg_head(p, info) {
        expr_or_missing(p);
    }
    a.complete(p, K::ARG);
}

/// An argument's `VARIADIC`, its `*`/`t.*` (answers `false`: read) or its name and `=>`/`:=`
/// (answers `true`: the expression follows).
fn arg_head(p: &mut Parser<'_>, info: &mut ArgInfo) -> bool {
    if p.eat_kw(kw::VARIADIC) {
        info.variadic = true;
    }
    if atom::star_ahead(p) && !qualified_star_in_expr(p) {
        // `t.*` is a row value; a bare `*` only stands alone.
        if at_op(p, "*") {
            p.error(E::UnexpectedToken);
        }
        // ## m5-t14c-fr1: `t.*`'s name is a `ColId` (`count(ARRAY.*)`, `f(select.*)` are
        // syntax errors), as in a target list.
        super::select::star(p);
        return false;
    }
    let named = nth_is_name(p, 0) && p.nth(1) == K::OP && matches!(p.nth_text(1), "=>" | ":=");
    if named {
        names::name_node(p, K::NAME, Pos::TypeFunc);
        p.bump(); // => | :=
    }
    true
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
        // ## m5-t13-fr1, R-M5-65: `ARRAY(query)` is a query level.
        let _ = p.nest_query(|p| {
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
        // ## m5-t13-fr1, R-M5-65: a query level.
        p.nest_query(|p| {
            p.bump(); // (
            super::select::select_stmt_node(p);
            expect_r_paren(p);
            (K::SUBQUERY_EXPR, false)
        })
    } else if query_after_parens(p) {
        // `((SELECT 1) UNION …)`: the group may hold a query (`paren_query_operand`), so it is
        // a query level too (## m5-t13-fr1, R-M5-65; the review's `paren-query-expr` shape).
        p.nest_query(paren_inside)
    } else {
        p.nest(paren_inside)
    };
    let (kind, pair) = kind.unwrap_or((K::PAREN_EXPR, false));
    let c = m.complete(p, kind);
    // ## m5-t14c: `(a, b) OVERLAPS (c, d)`.
    overlaps_after(p, c, pair)
}

/// Whether a run of `(` after the current `(` leads to a query (a bounded look ahead of 32).
fn query_after_parens(p: &Parser<'_>) -> bool {
    let mut n = 1;
    while n < 32 && p.nth(n) == K::L_PAREN {
        n += 1;
    }
    n > 1 && nth_starts_query(p, n)
}

/// What a `(` that starts no query holds; answers the node's kind and whether it is a row of
/// exactly two values (## m5-t14c: an `OVERLAPS` operand).
fn paren_inside(p: &mut Parser<'_>) -> (K, bool) {
    p.bump(); // (
    let first = if p.at(K::L_PAREN) && nth_starts_query(p, 1) {
        match paren_query_operand(p) {
            Ok(first) => first,
            Err(kind) => return (kind, false),
        }
    } else {
        crate::expr::expr(p)
    };
    if first.is_none() {
        missing_expr(p);
    }
    if p.at(K::COMMA) {
        let mut n = 1usize;
        while p.eat(K::COMMA) {
            expr_or_missing(p);
            n += 1;
        }
        expect_r_paren(p);
        (K::ROW_EXPR, n == 2)
    } else {
        expect_r_paren(p);
        (K::PAREN_EXPR, false)
    }
}

/// `((SELECT …) …)`: a parenthesised query that a set operation or a query clause continues
/// (`((SELECT 1) UNION (SELECT 2))`: `Err(SUBQUERY_EXPR)`, the whole group read), else the first
/// operand of the parenthesised expression (`((SELECT 1) + 1)`).
fn paren_query_operand(p: &mut Parser<'_>) -> Result<Option<CompletedMarker>, K> {
    let s = p.start();
    let inner = p
        .nest_query(|p| {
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
