//! ## m5-t14c: PostgreSQL's SQL/JSON and XML forms, and the other function-like forms with a
//! syntax of their own (M5 Task 14c; SQL-PARSE-03 PG, R-M5-71), as the server's grammar reads
//! them (libpg_query, PG 18: `func_expr_common_subexpr`, `json_aggregate_func`, the `IS JSON`,
//! `IS DOCUMENT` and `IS NORMALIZED` predicates, `xmltable`, `json_table`):
//!
//! - `PG_FUNC_CALL` (`pg_expr.ungram`): `JSON(…)`, `JSON_SCALAR`, `JSON_SERIALIZE`,
//!   `JSON_OBJECT`, `JSON_ARRAY` (with a query), `JSON_OBJECTAGG`, `JSON_ARRAYAGG` (with `FILTER`
//!   and `OVER`), `JSON_QUERY`, `JSON_VALUE`, `JSON_EXISTS`, `XMLCONCAT`, `XMLELEMENT`,
//!   `XMLEXISTS`, `XMLFOREST`, `XMLPARSE`, `XMLPI`, `XMLROOT`, `XMLSERIALIZE`, `NORMALIZE(x, NFC)`,
//!   `TREAT(x AS t)`, `COLLATION FOR (x)`;
//! - `JSON_TABLE` and `XMLTABLE` in `FROM` (`[LATERAL] … [alias]`);
//! - the `IS [NOT] JSON …`, `IS [NOT] DOCUMENT`, `IS [NOT] [form] NORMALIZED` tails of `IS_EXPR`.
//!
//! Every value is an expression node, a `JSON_ARRAY (query)` a `SELECT_STMT` one query level deep
//! (R-M5-65), every type a `TYPE_REF`: nothing these forms evaluate is hidden in tokens. Where
//! the server's grammar takes a `c_expr` (`XMLEXISTS`, `XMLTABLE`, a `key VALUE value` member)
//! or a `b_expr` (`XMLTABLE`'s options and namespaces), an operand outside it is an error. The
//! checks the server's grammar actions make are errors too (an unknown `ENCODING`, a
//! non-constant `JSON_TABLE` path, a second `PATH`/`DEFAULT` or conflicting `NULL`/`NOT NULL`
//! on an `XMLTABLE` column, an option name other than `PATH`). Version gates (a known older
//! PostgreSQL server: `UnsupportedFeature`): the constructors, aggregates and `IS JSON` are PG
//! 16, `JSON(…)`, `JSON_SCALAR`, `JSON_SERIALIZE`, the query functions and `JSON_TABLE` PG 17.
//!
//! Every entry point is `#[inline(never)]` and reached only at its keywords, so the shared
//! expression recursion's frames do not grow (R-M5-64/65's measurement).

use sql_dialect::{ServerVersion, kw};
use sql_syntax::SyntaxKind as K;

use super::dml::since;
use super::names::{self, Pos};
use super::types;
use crate::ParseErrorCode as E;
use crate::grammar::core::{
    at_op, expect_r_paren, expr_or_missing, missing_expr, nth_is_name, nth_starts_query,
};
use crate::marker::CompletedMarker;
use crate::parser::Parser;

const PG16: ServerVersion = ServerVersion::new(16, 0, 0);
const PG17: ServerVersion = ServerVersion::new(17, 0, 0);

/// The forms read by [`pg_func_call`] when `(` follows (`NORMALIZE` and `COLLATION FOR` are
/// decided by [`at_pg_func`]).
const FUNC_WORDS: &[&str] = &[
    "JSON",
    "JSON_ARRAY",
    "JSON_ARRAYAGG",
    "JSON_EXISTS",
    "JSON_OBJECT",
    "JSON_OBJECTAGG",
    "JSON_QUERY",
    "JSON_SCALAR",
    "JSON_SERIALIZE",
    "JSON_VALUE",
    "XMLCONCAT",
    "XMLELEMENT",
    "XMLEXISTS",
    "XMLFOREST",
    "XMLPARSE",
    "XMLPI",
    "XMLROOT",
    "XMLSERIALIZE",
    "TREAT",
];

/// The Unicode normal forms (`unicode_normal_form`).
const NORMAL_FORMS: &[&str] = &["NFC", "NFD", "NFKC", "NFKD"];

fn word_is(p: &Parser<'_>, n: usize, w: &str) -> bool {
    p.nth(n) == K::WORD && p.nth_text(n).eq_ignore_ascii_case(w)
}

fn word_in(p: &Parser<'_>, n: usize, list: &[&str]) -> bool {
    list.iter().any(|w| word_is(p, n, w))
}

/// Whether a [`pg_func_call`] form starts at the current word.
pub(crate) fn at_pg_func(p: &Parser<'_>) -> bool {
    if p.nth(1) == K::L_PAREN && word_in(p, 0, FUNC_WORDS) {
        return true;
    }
    if word_is(p, 0, "COLLATION") && p.nth_at_kw(1, kw::FOR) && p.nth(2) == K::L_PAREN {
        return true;
    }
    word_is(p, 0, "NORMALIZE") && p.nth(1) == K::L_PAREN && normalize_has_form(p)
}

/// Whether `NORMALIZE(…)` ends with `, NFC|NFD|NFKC|NFKD)` (a bounded look ahead of 256 tokens:
/// a longer one stays the one-argument call and its form word an error).
fn normalize_has_form(p: &Parser<'_>) -> bool {
    let mut level = 0u32;
    let mut n = 1;
    while n < 256 {
        match p.nth(n) {
            K::EOF | K::SEMICOLON => return false,
            K::L_PAREN => level += 1,
            K::R_PAREN => {
                // ## m5-t14c-fr1: never below zero (an unmatched closer ends the look ahead).
                level = level.saturating_sub(1);
                if level == 0 {
                    return n >= 4 && p.nth(n - 2) == K::COMMA && word_in(p, n - 1, NORMAL_FORMS);
                }
            }
            _ => {}
        }
        n += 1;
    }
    false
}

/// `PG_FUNC_CALL { name 'FOR'? '(' … ')' FILTER_CLAUSE? OVER_CLAUSE? }` at the form's keyword
/// ([`at_pg_func`]), its parentheses one nesting level (a query level for `JSON_ARRAY (query)`);
/// `windowed`: an aggregate's `FILTER` and `OVER` are read (`func_expr`; `func_expr_windowless`
/// takes none).
#[inline(never)]
pub(crate) fn pg_func_call(p: &mut Parser<'_>, windowed: bool) -> CompletedMarker {
    let m = p.start();
    let name = p.current_text().to_ascii_uppercase();
    p.bump(); // the name
    if name == "COLLATION" {
        p.bump(); // FOR
    }
    let inside = |p: &mut Parser<'_>| {
        p.bump(); // (
        func_args(p, &name);
        expect_r_paren(p);
    };
    if name == "JSON_ARRAY" && nth_starts_query(p, 1) {
        // R-M5-65: `JSON_ARRAY (SELECT …)` holds a query level.
        let _ = p.nest_query(inside);
    } else {
        let _ = p.nest(inside);
    }
    if windowed && (name == "JSON_OBJECTAGG" || name == "JSON_ARRAYAGG") {
        if p.at_kw(kw::WITHIN) && p.nth_at_kw(1, kw::GROUP) {
            // `json_aggregate_func filter_clause over_clause`: no WITHIN GROUP.
            p.error(E::UnexpectedToken);
        }
        super::expr::window_tail(p, super::expr::ArgInfo::default());
    }
    m.complete(p, K::PG_FUNC_CALL)
}

/// The parts of form `name` inside its parentheses.
fn func_args(p: &mut Parser<'_>, name: &str) {
    match name {
        "JSON" => {
            since(p, PG17);
            json_value_expr(p);
            unique_keys(p);
        }
        "JSON_SCALAR" => {
            since(p, PG17);
            expr_or_missing(p);
        }
        "JSON_SERIALIZE" => {
            since(p, PG17);
            json_value_expr(p);
            returning(p);
        }
        "JSON_OBJECT" => json_object_args(p),
        "JSON_ARRAY" => json_array_args(p),
        "JSON_OBJECTAGG" => {
            since(p, PG16);
            key_value(p);
            null_clause(p);
            unique_keys(p);
            returning(p);
        }
        "JSON_ARRAYAGG" => {
            since(p, PG16);
            json_value_expr(p);
            if p.at_kw(kw::ORDER) {
                super::select::order_by(p);
            }
            null_clause(p);
            returning(p);
        }
        "JSON_QUERY" | "JSON_VALUE" | "JSON_EXISTS" => json_query_args(p, name),
        "XMLCONCAT" => expr_list(p),
        "XMLELEMENT" => xmlelement_args(p),
        "XMLEXISTS" => {
            c_expr(p);
            xml_passing(p);
        }
        "XMLFOREST" => xml_attributes(p),
        "XMLPARSE" => {
            document_or_content(p);
            expr_or_missing(p);
            if (p.at_kw(kw::PRESERVE) || p.at_kw(kw::STRIP)) && p.nth_at_kw(1, kw::WHITESPACE) {
                p.bump();
                p.bump();
            }
        }
        "XMLPI" => {
            xml_name(p);
            if p.eat(K::COMMA) {
                expr_or_missing(p);
            }
        }
        "XMLROOT" => xmlroot_args(p),
        "XMLSERIALIZE" => xmlserialize_args(p),
        "NORMALIZE" => {
            expr_or_missing(p);
            if p.expect(K::COMMA, E::UnexpectedToken) {
                if word_in(p, 0, NORMAL_FORMS) {
                    p.bump();
                } else {
                    p.error(E::UnexpectedToken);
                }
            }
        }
        "TREAT" => {
            expr_or_missing(p);
            if p.expect_kw(kw::AS) {
                types::type_ref(p);
            }
        }
        // COLLATION FOR
        _ => {
            expr_or_missing(p);
        }
    }
}

// ---------------------------------------------------------------- SQL/JSON parts

/// `value [FORMAT JSON [ENCODING e]]` (`json_value_expr`).
fn json_value_expr(p: &mut Parser<'_>) {
    expr_or_missing(p);
    json_format(p);
}

/// `JSON_FORMAT { 'FORMAT' 'JSON' ('ENCODING' NAME)? }` when it is here; the encoding is
/// `UTF8`, `UTF16` or `UTF32` (the server's grammar: "unrecognized JSON encoding").
fn json_format(p: &mut Parser<'_>) {
    if !(p.at_kw(kw::FORMAT) && p.nth_at_kw(1, kw::JSON)) {
        return;
    }
    let m = p.start();
    p.bump(); // FORMAT
    p.bump(); // JSON
    if p.eat_kw(kw::ENCODING) {
        if nth_is_name(p, 0) && names::nth_name_ok(p, 0, Pos::ColId) {
            let ok = names::folded_name(p.current_text()).is_some_and(|n| {
                ["utf8", "utf16", "utf32"].contains(&n.to_ascii_lowercase().as_str())
            });
            if !ok {
                p.error(E::UnexpectedToken);
            }
            names::name_node(p, K::NAME, Pos::ColId);
        } else {
            p.error(E::ExpectedIdentifier);
        }
    }
    m.complete(p, K::JSON_FORMAT);
}

/// `JSON_RETURNING { 'RETURNING' TYPE_REF JSON_FORMAT? }` when it is here.
fn returning(p: &mut Parser<'_>) {
    if !p.at_kw(kw::RETURNING) {
        return;
    }
    let m = p.start();
    p.bump(); // RETURNING
    types::type_ref(p);
    json_format(p);
    m.complete(p, K::JSON_RETURNING);
}

/// `WITH|WITHOUT UNIQUE [KEYS]` when it is here (tokens of the caller's node); answers whether
/// it was.
fn unique_keys(p: &mut Parser<'_>) -> bool {
    if (p.at_kw(kw::WITH) || p.at_kw(kw::WITHOUT)) && p.nth_at_kw(1, kw::UNIQUE) {
        p.bump();
        p.bump();
        p.eat_kw(kw::KEYS);
        true
    } else {
        false
    }
}

/// `NULL|ABSENT ON NULL` when it is here (tokens of the caller's node).
fn null_clause(p: &mut Parser<'_>) {
    if (p.at_kw(kw::NULL) || p.at_kw(kw::ABSENT))
        && p.nth_at_kw(1, kw::ON)
        && p.nth_at_kw(2, kw::NULL)
    {
        p.bump();
        p.bump();
        p.bump();
    }
}

/// The node kinds of the server's `c_expr` (no operator outside brackets at its top).
fn is_c_expr(kind: K) -> bool {
    matches!(
        kind,
        K::LITERAL
            | K::TYPED_LITERAL
            | K::INTERVAL_EXPR
            | K::COLUMN_REF
            | K::PARAM_EXPR
            | K::PAREN_EXPR
            | K::ROW_EXPR
            | K::CALL_EXPR
            | K::SPECIAL_FORM_CALL
            | K::PG_FUNC_CALL
            | K::CASE_EXPR
            | K::SUBQUERY_EXPR
            | K::EXISTS_EXPR
            | K::ARRAY_EXPR
            | K::INDEX_EXPR
            | K::FIELD_EXPR
    )
}

/// An expression the server's grammar reads as a `c_expr`; anything else is an error (read, so
/// the tree stays whole).
fn c_expr(p: &mut Parser<'_>) {
    match crate::expr::expr(p) {
        Some(e) if !is_c_expr(e.kind()) => p.error(E::UnexpectedToken),
        Some(_) => {}
        None => {
            missing_expr(p);
        }
    }
}

/// `JSON_KEY_VALUE { Expr (':' | 'VALUE') Expr JSON_FORMAT? }` (`json_name_and_value`: the key a
/// `c_expr` before `VALUE`).
fn key_value(p: &mut Parser<'_>) {
    let m = p.start();
    let key = crate::expr::expr(p);
    if key.is_none() {
        missing_expr(p);
    }
    key_value_rest(p, key.map(|k| k.kind()));
    m.complete(p, K::JSON_KEY_VALUE);
}

/// A member's `: value` or `VALUE value` after its key.
fn key_value_rest(p: &mut Parser<'_>, key: Option<K>) {
    if at_op(p, ":") {
        p.bump();
    } else if p.at_kw(kw::VALUE) {
        if key.is_some_and(|k| !is_c_expr(k)) {
            p.error(E::UnexpectedToken);
        }
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
    json_value_expr(p);
}

/// `JSON_OBJECT (…)`: nothing, `RETURNING …`, members `[NULL|ABSENT ON NULL] [WITH|WITHOUT
/// UNIQUE [KEYS]] [RETURNING …]`, or plain arguments (`func_arg_list`, a call of the
/// `json_object` function: `ARG`s).
fn json_object_args(p: &mut Parser<'_>) {
    if p.at(K::R_PAREN) || p.at_kw(kw::RETURNING) {
        since(p, PG16);
        returning(p);
        return;
    }
    let named = nth_is_name(p, 0) && p.nth(1) == K::OP && matches!(p.nth_text(1), "=>" | ":=");
    if named {
        plain_args(p, None);
        return;
    }
    let first = p.start();
    let key = crate::expr::expr(p);
    if key.is_none() {
        missing_expr(p);
    }
    if !(at_op(p, ":") || p.at_kw(kw::VALUE)) {
        // `json_object(text[])`, `json_object(keys, values)`: the function.
        first.complete(p, K::ARG);
        plain_args(p, Some(()));
        return;
    }
    since(p, PG16);
    key_value_rest(p, key.map(|k| k.kind()));
    first.complete(p, K::JSON_KEY_VALUE);
    while p.eat(K::COMMA) {
        key_value(p);
    }
    null_clause(p);
    unique_keys(p);
    returning(p);
}

/// `ARG (',' ARG)*` of a plain call (`first`: the first argument was read already): an
/// expression or `name => e` / `name := e` each.
fn plain_args(p: &mut Parser<'_>, first: Option<()>) {
    if first.is_some() && !p.eat(K::COMMA) {
        return;
    }
    loop {
        let a = p.start();
        if nth_is_name(p, 0) && p.nth(1) == K::OP && matches!(p.nth_text(1), "=>" | ":=") {
            names::name_node(p, K::NAME, Pos::TypeFunc);
            p.bump(); // => | :=
        }
        expr_or_missing(p);
        a.complete(p, K::ARG);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// `JSON_ARRAY (…)`: nothing, `RETURNING …`, a query `[FORMAT JSON] [RETURNING …]`, or values
/// `[NULL|ABSENT ON NULL] [RETURNING …]`.
fn json_array_args(p: &mut Parser<'_>) {
    since(p, PG16);
    if p.at(K::R_PAREN) || p.at_kw(kw::RETURNING) {
        returning(p);
        return;
    }
    if nth_starts_query(p, 0) {
        super::select::select_stmt_node(p);
        json_format(p);
        returning(p);
        return;
    }
    loop {
        json_value_expr(p);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    null_clause(p);
    returning(p);
}

/// `JSON_QUERY`, `JSON_VALUE`, `JSON_EXISTS` (`(context [FORMAT JSON], path [PASSING …] …)`).
fn json_query_args(p: &mut Parser<'_>, name: &str) {
    since(p, PG17);
    json_value_expr(p);
    if p.expect(K::COMMA, E::UnexpectedToken) {
        expr_or_missing(p);
    }
    passing(p);
    if name != "JSON_EXISTS" {
        returning(p);
    }
    if name == "JSON_QUERY" {
        wrapper(p);
        quotes(p);
    }
    behaviors(p, name == "JSON_EXISTS");
}

/// `PASSING JSON_ARGUMENT (',' JSON_ARGUMENT)*` when it is here, each `value [FORMAT JSON] AS
/// name`.
fn passing(p: &mut Parser<'_>) {
    if !p.eat_kw(kw::PASSING) {
        return;
    }
    loop {
        let a = p.start();
        json_value_expr(p);
        if p.expect_kw(kw::AS) {
            if nth_is_name(p, 0) {
                names::name_node(p, K::NAME, Pos::ColLabel);
            } else {
                p.error(E::ExpectedIdentifier);
            }
        }
        a.complete(p, K::JSON_ARGUMENT);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// `WITHOUT [ARRAY] WRAPPER | WITH [CONDITIONAL | UNCONDITIONAL] [ARRAY] WRAPPER` when it is here.
fn wrapper(p: &mut Parser<'_>) {
    let with = p.at_kw(kw::WITH);
    if !(with || p.at_kw(kw::WITHOUT)) {
        return;
    }
    let mut n = 1;
    if with && (p.nth_at_kw(n, kw::CONDITIONAL) || p.nth_at_kw(n, kw::UNCONDITIONAL)) {
        n += 1;
    }
    if p.nth_at_kw(n, kw::ARRAY) {
        n += 1;
    }
    if !p.nth_at_kw(n, kw::WRAPPER) {
        return;
    }
    for _ in 0..=n {
        p.bump();
    }
}

/// `KEEP|OMIT QUOTES [ON SCALAR STRING]` when it is here.
fn quotes(p: &mut Parser<'_>) {
    if (p.at_kw(kw::KEEP) || p.at_kw(kw::OMIT)) && p.nth_at_kw(1, kw::QUOTES) {
        p.bump();
        p.bump();
        if p.at_kw(kw::ON) && p.nth_at_kw(1, kw::SCALAR) && p.nth_at_kw(2, kw::STRING) {
            p.bump();
            p.bump();
            p.bump();
        }
    }
}

/// Whether a `json_behavior … ON` starts here.
fn at_behavior(p: &Parser<'_>) -> bool {
    if p.at_kw(kw::DEFAULT) {
        return true;
    }
    if p.at_kw(kw::EMPTY) {
        let n = 1 + usize::from(p.nth_at_kw(1, kw::ARRAY) || p.nth_at_kw(1, kw::OBJECT));
        return p.nth_at_kw(n, kw::ON);
    }
    (p.at_kw(kw::ERROR)
        || p.at_kw(kw::NULL)
        || p.at_kw(kw::TRUE)
        || p.at_kw(kw::FALSE)
        || p.at_kw(kw::UNKNOWN))
        && p.nth_at_kw(1, kw::ON)
}

/// `JSON_BEHAVIOR { (… | 'DEFAULT' Expr) 'ON' ('EMPTY' | 'ERROR') }` (the caller checked
/// [`at_behavior`]); answers whether it is `ON ERROR`.
fn behavior(p: &mut Parser<'_>) -> bool {
    let m = p.start();
    if p.eat_kw(kw::DEFAULT) {
        expr_or_missing(p);
    } else if p.eat_kw(kw::EMPTY) {
        if p.at_kw(kw::ARRAY) || p.at_kw(kw::OBJECT) {
            p.bump();
        }
    } else {
        p.bump();
    }
    let mut on_error = false;
    if p.expect_kw(kw::ON) {
        if p.at_kw(kw::ERROR) {
            on_error = true;
            p.bump();
        } else if !p.eat_kw(kw::EMPTY) {
            p.error(E::UnexpectedToken);
        }
    }
    m.complete(p, K::JSON_BEHAVIOR);
    on_error
}

/// `[behavior ON EMPTY] [behavior ON ERROR]` in that order (`error_only`: `ON ERROR` alone,
/// `json_on_error_clause_opt`).
fn behaviors(p: &mut Parser<'_>, error_only: bool) {
    if !at_behavior(p) {
        return;
    }
    let first_error = behavior(p);
    if error_only && !first_error {
        p.error(E::UnexpectedToken);
    }
    if !first_error && !error_only && at_behavior(p) && !behavior(p) {
        // `… ON EMPTY … ON EMPTY`.
        p.error(E::UnexpectedToken);
    }
}

// ---------------------------------------------------------------- XML parts

/// `NAME ColLabel` (`XMLELEMENT`, `XMLPI`).
fn xml_name(p: &mut Parser<'_>) {
    if p.expect_kw(kw::NAME) {
        if nth_is_name(p, 0) {
            names::name_node(p, K::NAME, Pos::ColLabel);
        } else {
            p.error(E::ExpectedIdentifier);
        }
    }
}

/// `Expr (',' Expr)*`.
fn expr_list(p: &mut Parser<'_>) {
    loop {
        expr_or_missing(p);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// `XML_ATTRIBUTE { Expr ('AS' NAME)? } (',' …)*`.
fn xml_attributes(p: &mut Parser<'_>) {
    loop {
        let a = p.start();
        expr_or_missing(p);
        if p.eat_kw(kw::AS) {
            if nth_is_name(p, 0) {
                names::name_node(p, K::NAME, Pos::ColLabel);
            } else {
                p.error(E::ExpectedIdentifier);
            }
        }
        a.complete(p, K::XML_ATTRIBUTE);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// `XMLELEMENT (NAME name [, XMLATTRIBUTES (…)] [, values])`.
fn xmlelement_args(p: &mut Parser<'_>) {
    xml_name(p);
    if !p.eat(K::COMMA) {
        return;
    }
    if p.at_kw(kw::XMLATTRIBUTES) && p.nth(1) == K::L_PAREN {
        let m = p.start();
        p.bump(); // XMLATTRIBUTES
        let _ = p.nest(|p| {
            p.bump(); // (
            xml_attributes(p);
            expect_r_paren(p);
        });
        m.complete(p, K::XML_ATTRIBUTE_LIST);
        if !p.eat(K::COMMA) {
            return;
        }
    }
    expr_list(p);
}

/// `DOCUMENT` or `CONTENT`.
fn document_or_content(p: &mut Parser<'_>) {
    if p.at_kw(kw::DOCUMENT) || p.at_kw(kw::CONTENT) {
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
}

/// `XMLROOT (xml, VERSION value | VERSION NO VALUE [, STANDALONE YES | NO | NO VALUE])`.
fn xmlroot_args(p: &mut Parser<'_>) {
    expr_or_missing(p);
    if !p.expect(K::COMMA, E::UnexpectedToken) {
        return;
    }
    if p.expect_kw(kw::VERSION) {
        if p.at_kw(kw::NO) && p.nth_at_kw(1, kw::VALUE) {
            p.bump();
            p.bump();
        } else {
            expr_or_missing(p);
        }
    }
    if p.eat(K::COMMA) && p.expect_kw(kw::STANDALONE) {
        if p.eat_kw(kw::YES) {
        } else if p.eat_kw(kw::NO) {
            p.eat_kw(kw::VALUE);
        } else {
            p.error(E::UnexpectedToken);
        }
    }
}

/// `XMLSERIALIZE (DOCUMENT|CONTENT value AS type [[NO] INDENT])`: the type a `SimpleTypename`
/// (no array bounds, no `SETOF`).
fn xmlserialize_args(p: &mut Parser<'_>) {
    document_or_content(p);
    expr_or_missing(p);
    if !p.expect_kw(kw::AS) {
        return;
    }
    if p.at_kw(kw::SETOF) || simple_typename_has_bounds(p) {
        p.error(E::UnexpectedToken);
    }
    types::type_ref(p);
    if p.at_kw(kw::INDENT) {
        p.bump();
    } else if p.at_kw(kw::NO) && p.nth_at_kw(1, kw::INDENT) {
        p.bump();
        p.bump();
    }
}

/// Whether the type name ahead (up to the form's `)`, a bounded look ahead of 64) has array
/// bounds or the `ARRAY` keyword.
fn simple_typename_has_bounds(p: &Parser<'_>) -> bool {
    let mut level = 0u32;
    for n in 0..64 {
        match p.nth(n) {
            K::EOF | K::SEMICOLON => return false,
            K::L_PAREN => level += 1,
            K::R_PAREN if level == 0 => return false,
            K::R_PAREN => level -= 1,
            K::L_BRACK if level == 0 => return true,
            K::WORD if level == 0 && p.nth_at_kw(n, kw::ARRAY) => return true,
            _ => {}
        }
    }
    false
}

/// `PASSING [BY REF|VALUE] document [BY REF|VALUE]` (`xmlexists_argument`; the document a
/// `c_expr`).
fn xml_passing(p: &mut Parser<'_>) {
    if !p.expect_kw(kw::PASSING) {
        return;
    }
    passing_mech(p);
    c_expr(p);
    passing_mech(p);
}

/// `BY REF` or `BY VALUE` when it is here.
fn passing_mech(p: &mut Parser<'_>) {
    if p.at_kw(kw::BY) && (p.nth_at_kw(1, kw::REF) || p.nth_at_kw(1, kw::VALUE)) {
        p.bump();
        p.bump();
    }
}

// ---------------------------------------------------------------- IS JSON | DOCUMENT | NORMALIZED

/// After `IS [NOT]` in an `IS_EXPR`: reads `JSON [VALUE|ARRAY|OBJECT|SCALAR] [WITH|WITHOUT UNIQUE
/// [KEYS]]`, `DOCUMENT` or `[NFC|NFD|NFKC|NFKD] NORMALIZED` and answers `true`, or reads nothing
/// and answers `false`.
#[inline(never)]
pub(crate) fn is_tail(p: &mut Parser<'_>) -> bool {
    if p.at_kw(kw::JSON) {
        since(p, PG16);
        p.bump();
        if p.at_kw(kw::VALUE) || p.at_kw(kw::ARRAY) || p.at_kw(kw::OBJECT) || p.at_kw(kw::SCALAR) {
            p.bump();
        }
        // ## m5-t14c-fr1: the server's grammar shifts a `WITH`/`WITHOUT` after `IS JSON …` into
        // the uniqueness clause (`json_key_uniqueness_constraint_opt`): one not followed by
        // `UNIQUE` is a syntax error (`… IS JSON WITH NO DATA`, `… IS JSON WITH CHECK OPTION`),
        // never the enclosing statement's clause. The lexer's `WITH_LA`/`WITHOUT_LA` are other
        // tokens.
        if !unique_keys(p)
            && (p.at_kw(kw::WITH) || p.at_kw(kw::WITHOUT))
            && !super::names::nth_lookahead_token(p, 0)
        {
            p.error(E::UnexpectedToken);
        }
        return true;
    }
    if p.at_kw(kw::DOCUMENT) || p.at_kw(kw::NORMALIZED) {
        p.bump();
        return true;
    }
    if word_in(p, 0, NORMAL_FORMS) && p.nth_at_kw(1, kw::NORMALIZED) {
        p.bump();
        p.bump();
        return true;
    }
    false
}

// ---------------------------------------------------------------- JSON_TABLE, XMLTABLE

/// Whether `[LATERAL] JSON_TABLE (` or `[LATERAL] XMLTABLE (` starts at the token `n` ahead.
pub(crate) fn at_table_function(p: &Parser<'_>, n: usize) -> bool {
    (p.nth_at_kw(n, kw::JSON_TABLE) || p.nth_at_kw(n, kw::XMLTABLE)) && p.nth(n + 1) == K::L_PAREN
}

/// `JSON_TABLE { … }` or `XML_TABLE { … }` at `[LATERAL] JSON_TABLE|XMLTABLE (`, with the
/// table's `ALIAS`.
#[inline(never)]
pub(crate) fn table_function(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.eat_kw(kw::LATERAL);
    let json = p.at_kw(kw::JSON_TABLE);
    p.bump(); // JSON_TABLE | XMLTABLE
    let _ = p.nest(|p| {
        p.bump(); // (
        if json {
            json_table_args(p);
        } else {
            xml_table_args(p);
        }
        expect_r_paren(p);
    });
    super::select::table_alias(p);
    m.complete(p, if json { K::JSON_TABLE } else { K::XML_TABLE })
}

/// Whether a string constant (`Sconst`: a plain, escape or Unicode string, never a national
/// one) is here, followed by `next`.
fn at_sconst(p: &Parser<'_>) -> bool {
    (p.at(K::STRING) && !p.current_text().starts_with(['N', 'n'])) || p.at(K::DOLLAR_STRING)
}

/// `JSON_TABLE`'s `(context [FORMAT JSON], 'path' [AS name] [PASSING …] COLUMNS (…) [behavior ON
/// ERROR])`: the path a string constant (the server's grammar: "only string constants are
/// supported in JSON_TABLE path specification").
fn json_table_args(p: &mut Parser<'_>) {
    since(p, PG17);
    json_value_expr(p);
    if p.expect(K::COMMA, E::UnexpectedToken) {
        let constant = at_sconst(p)
            && (p.nth_at_kw(1, kw::AS)
                || p.nth_at_kw(1, kw::PASSING)
                || p.nth_at_kw(1, kw::COLUMNS));
        if !constant {
            p.error(E::UnsupportedFeature);
        }
        expr_or_missing(p);
    }
    if p.eat_kw(kw::AS) {
        if nth_is_name(p, 0) && names::nth_name_ok(p, 0, Pos::ColId) {
            names::name_node(p, K::NAME, Pos::ColId);
        } else {
            p.error(E::ExpectedIdentifier);
        }
    }
    passing(p);
    if p.expect_kw(kw::COLUMNS) {
        json_table_columns(p);
    }
    behaviors(p, true);
}

/// `JSON_TABLE_COLUMNS { '(' JSON_TABLE_COLUMN (',' …)* ')' }`, one nesting level.
fn json_table_columns(p: &mut Parser<'_>) {
    if !p.at(K::L_PAREN) {
        p.error(E::UnexpectedToken);
        return;
    }
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            json_table_column(p);
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::JSON_TABLE_COLUMNS);
}

/// One `JSON_TABLE_COLUMN`.
fn json_table_column(p: &mut Parser<'_>) {
    let m = p.start();
    let nested = p.at_kw(kw::NESTED) && (p.nth_at_kw(1, kw::PATH) || p.nth(1) == K::STRING);
    if nested {
        p.bump(); // NESTED
        p.eat_kw(kw::PATH);
        if at_sconst(p) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
        if p.eat_kw(kw::AS) {
            if nth_is_name(p, 0) && names::nth_name_ok(p, 0, Pos::ColId) {
                names::name_node(p, K::NAME, Pos::ColId);
            } else {
                p.error(E::ExpectedIdentifier);
            }
        }
        if p.expect_kw(kw::COLUMNS) {
            json_table_columns(p);
        }
        m.complete(p, K::JSON_TABLE_COLUMN);
        return;
    }
    if nth_is_name(p, 0) && names::nth_name_ok(p, 0, Pos::ColId) {
        names::name_node(p, K::NAME, Pos::ColId);
    } else {
        p.error(E::ExpectedIdentifier);
    }
    if p.at_kw(kw::FOR) && p.nth_at_kw(1, kw::ORDINALITY) {
        p.bump();
        p.bump();
        m.complete(p, K::JSON_TABLE_COLUMN);
        return;
    }
    types::type_ref(p);
    let exists = p.eat_kw(kw::EXISTS);
    if !exists {
        json_format(p);
    }
    if p.eat_kw(kw::PATH) {
        if at_sconst(p) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    if !exists {
        wrapper(p);
        quotes(p);
    }
    behaviors(p, exists);
    m.complete(p, K::JSON_TABLE_COLUMN);
}

/// `XMLTABLE`'s `([XMLNAMESPACES (…),] row PASSING … COLUMNS column, …)`.
fn xml_table_args(p: &mut Parser<'_>) {
    if p.at_kw(kw::XMLNAMESPACES) && p.nth(1) == K::L_PAREN {
        let m = p.start();
        p.bump(); // XMLNAMESPACES
        let _ = p.nest(|p| {
            p.bump(); // (
            loop {
                let n = p.start();
                if p.eat_kw(kw::DEFAULT) {
                    b_expr(p);
                } else {
                    b_expr(p);
                    if p.expect_kw(kw::AS) {
                        if nth_is_name(p, 0) {
                            names::name_node(p, K::NAME, Pos::ColLabel);
                        } else {
                            p.error(E::ExpectedIdentifier);
                        }
                    }
                }
                n.complete(p, K::XML_NAMESPACE);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
            expect_r_paren(p);
        });
        m.complete(p, K::XML_NAMESPACES);
        p.expect(K::COMMA, E::UnexpectedToken);
    }
    c_expr(p);
    xml_passing(p);
    if p.expect_kw(kw::COLUMNS) {
        loop {
            xml_table_column(p);
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
}

/// A `b_expr` (PostgreSQL's restricted expression), or the missing slot.
fn b_expr(p: &mut Parser<'_>) {
    if crate::expr::restricted_expr_bp(p, 0).is_none() {
        missing_expr(p);
    }
}

/// One `XML_TABLE_COLUMN`: `name FOR ORDINALITY` or `name type options`, the server's checks on
/// the options (one `PATH`, one `DEFAULT`, `NULL`/`NOT NULL` once, an identifier option named
/// `path` only).
fn xml_table_column(p: &mut Parser<'_>) {
    let m = p.start();
    if nth_is_name(p, 0) && names::nth_name_ok(p, 0, Pos::ColId) {
        names::name_node(p, K::NAME, Pos::ColId);
    } else {
        p.error(E::ExpectedIdentifier);
    }
    if p.at_kw(kw::FOR) && p.nth_at_kw(1, kw::ORDINALITY) {
        p.bump();
        p.bump();
        m.complete(p, K::XML_TABLE_COLUMN);
        return;
    }
    types::type_ref(p);
    let (mut path, mut default, mut nullability) = (false, false, false);
    loop {
        if p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::NULL) {
            if std::mem::replace(&mut nullability, true) {
                p.error(E::UnexpectedToken);
            }
            p.bump();
            p.bump();
        } else if p.at_kw(kw::NULL) {
            if std::mem::replace(&mut nullability, true) {
                p.error(E::UnexpectedToken);
            }
            p.bump();
        } else if p.at_kw(kw::DEFAULT) {
            if std::mem::replace(&mut default, true) {
                p.error(E::UnexpectedToken);
            }
            p.bump();
            b_expr(p);
        } else if p.at_kw(kw::PATH) || at_ident_option(p) {
            // `PATH e`, or the server's `IDENT b_expr` (an identifier that names `path`).
            let named_path = p.at_kw(kw::PATH)
                || names::folded_name(p.current_text()).is_some_and(|n| n == "path");
            if !named_path || std::mem::replace(&mut path, true) {
                p.error(E::UnexpectedToken);
            }
            if p.at(K::WORD) && !p.at_kw(kw::PATH) {
                p.bump_remap(K::IDENT);
            } else {
                p.bump();
            }
            b_expr(p);
        } else {
            break;
        }
    }
    m.complete(p, K::XML_TABLE_COLUMN);
}

/// Whether an `IDENT` (an identifier that is no keyword, or a quoted one) is here, with an
/// expression after it (an `XMLTABLE` column option).
fn at_ident_option(p: &Parser<'_>) -> bool {
    let ident = match p.current() {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
        K::WORD => names::nth_category(p, 0).is_none(),
        _ => false,
    };
    ident && !matches!(p.nth(1), K::COMMA | K::R_PAREN | K::EOF | K::SEMICOLON)
}
