//! MySQL/MariaDB expression primaries (M5 Task 15; SQL-PARSE-03 MySQL): literals (adjacent
//! strings are one literal, `_charset'…'` introducers, `DATE|TIME|TIMESTAMP '…'`), `?`, `@v`
//! (with `@v := expr`, the server's `variable_aux`, read here so the assignment binds to the
//! variable), `@@sys`, names (a word after a `.` is always a name) and calls, MySQL's JSON
//! column paths `col->'$.p'` / `col->>'$.p'` (MySQL only), the special forms (`CAST`, `CONVERT`,
//! `EXTRACT`, `SUBSTRING`, `TRIM`, `POSITION`, `CHAR`, `GROUP_CONCAT`, `COUNT(*)`), window calls
//! (`OVER`, only after an aggregate or window function), `MATCH … AGAINST`, MariaDB's `NEXT|
//! PREVIOUS VALUE FOR` sequences, and the type names `CAST`/`CONVERT` read. The operators are the
//! Pratt parser's (`crate::expr`, the MySQL table); the hooks it calls for MySQL are here too.

use sql_dialect::kw;
use sql_dialect::prec::bp_of_level;
use sql_syntax::SyntaxKind as K;

use super::select::{bit_operand, charset_clause, window_spec};
use super::{expect_name, is_mariadb, name, name_parts, nth_reserved, nth_word, qualified_name};
use crate::ParseErrorCode as E;
use crate::grammar::core::recovery::{ALIAS_STOP, EXPR_KWS, STATEMENT_KWS};
use crate::grammar::core::{
    at_op, atom, expect_r_paren, expr_or_missing, missing_expr, name_node, nth_is_name,
};
use crate::marker::CompletedMarker;
use crate::parser::Parser;

/// One primary, or `None` when the current token cannot start one.
pub(crate) fn primary(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    match p.current() {
        K::NUMBER | K::HEX_STRING | K::BIT_STRING => {
            let m = p.start();
            p.bump();
            Some(m.complete(p, K::LITERAL))
        }
        K::STRING => Some(strings(p)),
        K::QUESTION_PARAM => {
            let m = p.start();
            p.bump();
            Some(m.complete(p, K::PARAM_EXPR))
        }
        K::USER_VAR => Some(user_var(p)),
        K::SYSTEM_VAR => {
            // `@@v`, `@@session.v` (`@@global.`, `@@persist.`, a component's `@@c.v`): the
            // lexer ends the variable token at the `.`.
            let m = p.start();
            let scoped = p.is_joint(0) && p.nth(1) == K::DOT && p.is_joint(1) && nth_is_name(p, 2);
            p.bump();
            if scoped {
                p.bump(); // .
                name_node(p, K::NAME_REF, false);
            }
            Some(m.complete(p, K::VAR_EXPR))
        }
        K::L_PAREN => Some(atom::paren(p)),
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => Some(name_or_call(p)),
        K::WORD => word(p),
        _ => None,
    }
}

/// `LITERAL { 'string' 'string'* }`: adjacent strings are one string (the manual: "quoted
/// strings placed next to each other are concatenated").
fn strings(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump();
    while p.at(K::STRING) {
        p.bump();
    }
    m.complete(p, K::LITERAL)
}

/// `VAR_EXPR { '@v' }`, or `BIN_EXPR { VAR_EXPR BIN_OP { ':=' } Expr }` for `@v := expr` (the
/// right operand a whole expression, one nesting level deeper: `1 + @a := 2 OR 0` assigns
/// `2 OR 0`).
fn user_var(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump();
    let var = m.complete(p, K::VAR_EXPR);
    if !at_op(p, ":=") {
        return var;
    }
    let b = var.precede(p);
    let op = p.start();
    p.bump(); // :=
    op.complete(p, K::BIN_OP);
    if let Some(None) = p.nest(crate::expr::expr) {
        missing_expr(p);
    }
    b.complete(p, K::BIN_EXPR)
}

/// The character sets an introducer names (`_utf8mb4'…'`; MySQL 8.4 and MariaDB 11.4's lists,
/// lower case; Inferred). Any other `_word` is a name (a column `_x` with a string alias).
const CHARSETS: &[&str] = &[
    "armscii8", "ascii", "big5", "binary", "cp1250", "cp1251", "cp1256", "cp1257", "cp850",
    "cp852", "cp866", "cp932", "dec8", "eucjpms", "euckr", "gb18030", "gb2312", "gbk", "geostd8",
    "greek", "hebrew", "hp8", "keybcs2", "koi8r", "koi8u", "latin1", "latin2", "latin5", "latin7",
    "macce", "macroman", "sjis", "swe7", "tis620", "ucs2", "ujis", "utf16", "utf16le", "utf32",
    "utf8", "utf8mb3", "utf8mb4",
];

/// Whether `w` is an introducer (`_` and a character set's name).
fn is_introducer(w: &str) -> bool {
    w.strip_prefix('_')
        .is_some_and(|cs| CHARSETS.iter().any(|c| c.eq_ignore_ascii_case(cs)))
}

/// A primary that starts with a word.
fn word(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    let call_follows = p.nth(1) == K::L_PAREN;
    let w = p.current_text();
    let is = |s: &str| w.eq_ignore_ascii_case(s);
    // `_utf8mb4'…'`, `_binary X'…'`: `LITERAL { INTRODUCER { ident string } }`.
    if is_introducer(w) && matches!(p.nth(1), K::STRING | K::HEX_STRING | K::BIT_STRING) {
        let m = p.start();
        let i = p.start();
        p.bump_remap(K::IDENT);
        p.bump();
        i.complete(p, K::INTRODUCER);
        if p.at(K::STRING) {
            // `_latin1'a' 'b'` continues the string on the server; the tree has no place for
            // it (it would read as an alias): not read (fail closed).
            p.error(E::UnsupportedFeature);
        }
        return Some(m.complete(p, K::LITERAL));
    }
    if !call_follows
        && [
            "NULL",
            "TRUE",
            "FALSE",
            "CURRENT_DATE",
            "CURRENT_TIME",
            "CURRENT_TIMESTAMP",
            "LOCALTIME",
            "LOCALTIMESTAMP",
            "CURRENT_USER",
        ]
        .iter()
        .any(|s| is(s))
    {
        let m = p.start();
        p.bump();
        return Some(m.complete(p, K::LITERAL));
    }
    // `DATE '…'`, `TIME '…'`, `TIMESTAMP '…'`: `TYPED_LITERAL { TYPE_REF 'string' }`.
    if (is("DATE") || is("TIME") || is("TIMESTAMP")) && p.nth(1) == K::STRING {
        let m = p.start();
        let t = p.start();
        let q = p.start();
        name_node(p, K::NAME_REF, false);
        q.complete(p, K::QUALIFIED_NAME);
        t.complete(p, K::TYPE_REF);
        p.bump(); // the string
        return Some(m.complete(p, K::TYPED_LITERAL));
    }
    if is("CASE") {
        return Some(atom::case(p));
    }
    if call_follows {
        if is("CAST") {
            return Some(atom::cast_call(p));
        }
        if is("EXISTS") {
            return Some(atom::exists(p));
        }
        if is("ROW") {
            return Some(atom::row(p));
        }
        if is("MATCH") {
            return Some(match_expr(p));
        }
        if is("CONVERT") || is("CHAR") || is("EXTRACT") || is("SUBSTRING") || is("TRIM") {
            return Some(special_form(p));
        }
        if is("POSITION") {
            return Some(special_form(p));
        }
    }
    // MariaDB `NEXT VALUE FOR s`, `PREVIOUS VALUE FOR s` (they advance or read a sequence).
    if is_mariadb(p)
        && (is("NEXT") || is("PREVIOUS"))
        && p.nth_at_kw(1, kw::VALUE)
        && p.nth_at_kw(2, kw::FOR)
    {
        let m = p.start();
        p.bump();
        p.bump();
        p.bump();
        super::expect_qualified_name(p, 2);
        return Some(m.complete(p, K::NEXT_VALUE_EXPR));
    }
    // A clause or expression-structure keyword never starts an expression; neither does a
    // join, clause or statement word before `(` or an operator word, unless MySQL has a function
    // of that name (`IF(…)`, `LEFT(…)`, `VALUES(col)`, `MOD(a, b)`).
    let callable = call_follows && callable_reserved(p, w);
    if let Some(k) = p.nth_kw(0)
        && (EXPR_KWS.contains(k)
            || (ALIAS_STOP.contains(k) && !callable)
            || (call_follows && STATEMENT_KWS.contains(k) && !callable))
    {
        return None;
    }
    if !callable && crate::expr::is_operator_word(p, p.current_text()) {
        return None;
    }
    Some(name_or_call(p))
}

/// MySQL/MariaDB functions whose names the server reserves (the manual's keyword list and
/// function reference; Inferred): a reserved word names a function only here.
const CALLABLE: &[&str] = &[
    "LEFT",
    "RIGHT",
    "REPLACE",
    "INSERT",
    "IF",
    "MOD",
    "REPEAT",
    "DATABASE",
    "SCHEMA",
    "DEFAULT",
    "VALUES",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "UTC_DATE",
    "UTC_TIME",
    "UTC_TIMESTAMP",
    "GROUPING",
    // MySQL 8 reserves the window functions' names.
    "CUME_DIST",
    "DENSE_RANK",
    "FIRST_VALUE",
    "LAG",
    "LAST_VALUE",
    "LEAD",
    "NTH_VALUE",
    "NTILE",
    "PERCENT_RANK",
    "RANK",
    "ROW_NUMBER",
];

fn callable_reserved(_p: &Parser<'_>, word: &str) -> bool {
    CALLABLE.iter().any(|w| w.eq_ignore_ascii_case(word))
}

/// The aggregate functions (`DISTINCT`/`ALL` inside, `OVER` after them).
const AGGREGATES: &[&str] = &[
    "AVG",
    "BIT_AND",
    "BIT_OR",
    "BIT_XOR",
    "COUNT",
    "GROUP_CONCAT",
    "JSON_ARRAYAGG",
    "JSON_OBJECTAGG",
    "MAX",
    "MIN",
    "STD",
    "STDDEV",
    "STDDEV_POP",
    "STDDEV_SAMP",
    "SUM",
    "VARIANCE",
    "VAR_POP",
    "VAR_SAMP",
];

/// Aggregates that take `DISTINCT` (MariaDB's `JSON_ARRAYAGG` too).
const DISTINCT_AGGREGATES: &[&str] = &[
    "AVG",
    "COUNT",
    "GROUP_CONCAT",
    "MAX",
    "MIN",
    "SUM",
    "JSON_ARRAYAGG",
];

/// The window functions (`OVER` required by the server; not checked here).
const WINDOW_FUNCTIONS: &[&str] = &[
    "CUME_DIST",
    "DENSE_RANK",
    "FIRST_VALUE",
    "LAG",
    "LAST_VALUE",
    "LEAD",
    "NTH_VALUE",
    "NTILE",
    "PERCENT_RANK",
    "RANK",
    "ROW_NUMBER",
];

fn listed(list: &[&str], w: &str) -> bool {
    list.iter().any(|x| x.eq_ignore_ascii_case(w))
}

/// `COLUMN_REF { QUALIFIED_NAME }` (at most `db.t.c`) or `CALL_EXPR { QUALIFIED_NAME ARG_LIST
/// OVER_CLAUSE? }` (at most `db.f`). A reserved first part is `ReservedWordAsIdentifier`, unless
/// it names a function MySQL has; later parts are any word. MySQL's JSON path operators follow
/// a column only: `BIN_EXPR { COLUMN_REF BIN_OP { '->' | '->>' } LITERAL }`.
fn name_or_call(p: &mut Parser<'_>) -> CompletedMarker {
    let parts = name_parts(p, 3);
    let is_call = p.nth(2 * parts - 1) == K::L_PAREN;
    let m = p.start();
    if is_call {
        let fname = if parts == 1 {
            p.current_text().to_string()
        } else {
            String::new()
        };
        let check = !(parts == 1 && callable_reserved(p, &fname));
        qualified_name(p, 2, check);
        arg_list(p, &fname);
        if p.at_kw(kw::OVER) {
            if !(listed(AGGREGATES, &fname) || listed(WINDOW_FUNCTIONS, &fname)) {
                p.error(E::UnexpectedToken);
            }
            over(p);
        }
        return m.complete(p, K::CALL_EXPR);
    }
    qualified_name(p, 3, true);
    let col = m.complete(p, K::COLUMN_REF);
    if p.at(K::OP) && matches!(p.current_text(), "->" | "->>") && p.nth(1) == K::STRING {
        if is_mariadb(p) {
            // MariaDB has no JSON path operators (JSON_EXTRACT only).
            p.error(E::UnsupportedFeature);
        }
        let b = col.precede(p);
        let op = p.start();
        p.bump();
        op.complete(p, K::BIN_OP);
        let l = p.start();
        p.bump();
        l.complete(p, K::LITERAL);
        return b.complete(p, K::BIN_EXPR);
    }
    col
}

/// `ARG_LIST { '(' ('DISTINCT' | 'ALL')? (ARG (',' ARG)*)? ORDER_BY_CLAUSE? SEPARATOR_CLAUSE?
/// ')' }`, at `(`, one nesting level: `DISTINCT`/`ALL` only in an aggregate, a star only as
/// `COUNT([ALL] *)` (not `COUNT(DISTINCT *)`, not `f(*, 1)`), `ORDER BY` and `SEPARATOR` only in
/// `GROUP_CONCAT`.
fn arg_list(p: &mut Parser<'_>, fname: &str) {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        let mut distinct = false;
        if p.at_kw(kw::DISTINCT) || p.at_kw(kw::ALL) {
            distinct = p.at_kw(kw::DISTINCT);
            let ok = if distinct {
                listed(DISTINCT_AGGREGATES, fname)
            } else {
                listed(AGGREGATES, fname)
            };
            if !ok {
                p.error(E::UnexpectedToken);
            }
            p.bump();
        }
        let count = fname.eq_ignore_ascii_case("COUNT");
        let group_concat = fname.eq_ignore_ascii_case("GROUP_CONCAT");
        if !p.at(K::R_PAREN) {
            let mut first = true;
            loop {
                let a = p.start();
                if count && first && !distinct && at_op(p, "*") && p.nth(1) == K::R_PAREN {
                    let s = p.start();
                    p.bump();
                    s.complete(p, K::STAR);
                } else {
                    expr_or_missing(p);
                }
                a.complete(p, K::ARG);
                first = false;
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        if group_concat {
            if p.at_kw(kw::ORDER) {
                super::select::order_by(p);
            }
            if p.at_kw(kw::SEPARATOR) {
                let s = p.start();
                p.bump();
                p.expect(K::STRING, E::UnexpectedToken);
                s.complete(p, K::SEPARATOR_CLAUSE);
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::ARG_LIST);
}

/// `OVER_CLAUSE { 'OVER' (WINDOW_SPEC | NAME_REF) }`, at `OVER`.
fn over(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // OVER
    if p.at(K::L_PAREN) {
        window_spec(p);
    } else {
        expect_name(p, K::NAME_REF);
    }
    m.complete(p, K::OVER_CLAUSE);
}

/// One `SPECIAL_FORM_ARG`, its keyword (if any) consumed by the caller: an expression.
fn arg_expr(p: &mut Parser<'_>, m: crate::marker::Marker) {
    expr_or_missing(p);
    m.complete(p, K::SPECIAL_FORM_ARG);
}

/// `SPECIAL_FORM_CALL { name '(' SPECIAL_FORM_ARG* ')' }`, one nesting level:
/// - `CONVERT(x USING cs)` / `CONVERT(x, type)`; `CHAR(n, … [USING cs])`;
/// - `EXTRACT(unit FROM x)` (the unit a `NAME`);
/// - `SUBSTRING(s FROM n [FOR m])` / `SUBSTRING(s, n[, m])`;
/// - `TRIM([BOTH|LEADING|TRAILING] [r] FROM s)` / `TRIM([r FROM] s)`;
/// - `POSITION(a IN b)` (`a` a `bit_expr`, so its `IN` is the form's).
fn special_form(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let w = p.current_text().to_ascii_uppercase();
    let _ = p.nest(|p| {
        p.bump(); // the name
        p.bump(); // (
        let arg = |p: &mut Parser<'_>| p.start();
        match w.as_str() {
            "CONVERT" => {
                {
                    let a = arg(p);
                    arg_expr(p, a);
                }
                let a = arg(p);
                if p.at_kw(kw::USING) {
                    p.bump();
                    charset_name(p);
                } else if p.eat(K::COMMA) {
                    cast_type(p);
                } else {
                    p.error(E::UnexpectedToken);
                }
                a.complete(p, K::SPECIAL_FORM_ARG);
            }
            "CHAR" => {
                {
                    let a = arg(p);
                    arg_expr(p, a);
                }
                while p.at(K::COMMA) {
                    let a = arg(p);
                    p.bump();
                    arg_expr(p, a);
                }
                if p.at_kw(kw::USING) {
                    let a = arg(p);
                    p.bump();
                    charset_name(p);
                    a.complete(p, K::SPECIAL_FORM_ARG);
                }
            }
            "EXTRACT" => {
                let a = arg(p);
                if p.at(K::WORD) {
                    name_node(p, K::NAME, false);
                } else {
                    p.error(E::ExpectedIdentifier);
                }
                a.complete(p, K::SPECIAL_FORM_ARG);
                let a = arg(p);
                if p.expect_kw(kw::FROM) {
                    arg_expr(p, a);
                } else {
                    a.abandon(p);
                }
            }
            "SUBSTRING" => {
                {
                    let a = arg(p);
                    arg_expr(p, a);
                }
                if p.at_kw(kw::FROM) {
                    let a = arg(p);
                    p.bump();
                    arg_expr(p, a);
                    if p.at_kw(kw::FOR) {
                        let a = arg(p);
                        p.bump();
                        arg_expr(p, a);
                    }
                } else {
                    let mut n = 0;
                    while p.at(K::COMMA) && n < 2 {
                        let a = arg(p);
                        p.bump();
                        arg_expr(p, a);
                        n += 1;
                    }
                    if n == 0 {
                        p.error(E::UnexpectedToken);
                    }
                }
            }
            "TRIM" => {
                if p.at_kw(kw::BOTH) || p.at_kw(kw::LEADING) || p.at_kw(kw::TRAILING) {
                    let a = arg(p);
                    p.bump();
                    if p.at_kw(kw::FROM) {
                        a.complete(p, K::SPECIAL_FORM_ARG);
                    } else {
                        arg_expr(p, a);
                    }
                    let a = arg(p);
                    if p.expect_kw(kw::FROM) {
                        arg_expr(p, a);
                    } else {
                        a.abandon(p);
                    }
                } else {
                    {
                        let a = arg(p);
                        arg_expr(p, a);
                    }
                    if p.at_kw(kw::FROM) {
                        let a = arg(p);
                        p.bump();
                        arg_expr(p, a);
                    }
                }
            }
            _ => {
                // POSITION(a IN b)
                let a = arg(p);
                bit_operand(p);
                a.complete(p, K::SPECIAL_FORM_ARG);
                let a = arg(p);
                if p.expect_kw(kw::IN) {
                    arg_expr(p, a);
                } else {
                    a.abandon(p);
                }
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::SPECIAL_FORM_CALL)
}

/// A character set's name after `USING` (`NAME`; `binary` too).
fn charset_name(p: &mut Parser<'_>) {
    if p.at_kw(kw::BINARY) {
        name_node(p, K::NAME, false);
    } else {
        expect_name(p, K::NAME);
    }
}

/// `MATCH_EXPR { 'MATCH' '(' COLUMN_REF (',' COLUMN_REF)* ')' 'AGAINST' '(' Expr
/// SEARCH_MODIFIER? ')' }`, at `MATCH (`: full-text search (the search string a `bit_expr`).
fn match_expr(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // MATCH
        p.bump(); // (
        loop {
            if nth_is_name(p, 0) {
                let c = p.start();
                qualified_name(p, 3, true);
                c.complete(p, K::COLUMN_REF);
            } else {
                p.error(E::ExpectedIdentifier);
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
        if !p.expect_kw(kw::AGAINST) {
            return;
        }
        if !p.at(K::L_PAREN) {
            p.error(E::UnexpectedToken);
            return;
        }
        p.bump(); // (
        bit_operand(p);
        if p.at_kw(kw::IN) || p.at_kw(kw::WITH) {
            let s = p.start();
            if p.at_kw(kw::IN) {
                p.bump();
                if p.at_kw(kw::NATURAL) {
                    p.bump();
                    p.expect_kw(kw::LANGUAGE);
                } else {
                    p.expect_kw(kw::BOOLEAN);
                }
                p.expect_kw(kw::MODE);
            }
            if p.at_kw(kw::WITH) {
                p.bump();
                p.expect_kw(kw::QUERY);
                p.expect_kw(kw::EXPANSION);
            }
            s.complete(p, K::SEARCH_MODIFIER);
        }
        expect_r_paren(p);
    });
    m.complete(p, K::MATCH_EXPR)
}

/// The type names `CAST(… AS type)` and `CONVERT(…, type)` take (the manual's `cast_type`;
/// MariaDB's adds `INT`/`INTEGER`): `TYPE_REF { QUALIFIED_NAME 'ident'* TYPE_MODIFIERS?
/// CHARACTER_SET_CLAUSE? }` or the `DOUBLE PRECISION` keywords. Any other name is
/// `UnsupportedFeature` (fail closed: the server's grammar has no place for it).
pub(crate) fn cast_type(p: &mut Parser<'_>) {
    const TYPES: &[&str] = &[
        "BINARY", "CHAR", "NCHAR", "SIGNED", "UNSIGNED", "DATE", "YEAR", "TIME", "DATETIME",
        "DECIMAL", "JSON", "REAL", "DOUBLE", "FLOAT",
    ];
    let m = p.start();
    let w = if p.at(K::WORD) {
        p.current_text().to_string()
    } else {
        String::new()
    };
    let maria_int =
        is_mariadb(p) && (w.eq_ignore_ascii_case("INT") || w.eq_ignore_ascii_case("INTEGER"));
    if w.eq_ignore_ascii_case("DOUBLE") && nth_word(p, 1, "PRECISION") {
        p.bump();
        p.bump();
    } else if listed(TYPES, &w) || maria_int {
        let q = p.start();
        name_node(p, K::NAME_REF, false);
        q.complete(p, K::QUALIFIED_NAME);
        // `SIGNED INTEGER`, `UNSIGNED INT`.
        if (w.eq_ignore_ascii_case("SIGNED") || w.eq_ignore_ascii_case("UNSIGNED"))
            && (p.at_kw(kw::INT) || p.at_kw(kw::INTEGER))
        {
            p.bump_remap(K::IDENT);
        }
    } else {
        p.error(E::UnsupportedFeature);
        if nth_is_name(p, 0) && !nth_reserved(p, 0) {
            let q = p.start();
            name(p, K::NAME_REF);
            q.complete(p, K::QUALIFIED_NAME);
        }
    }
    if p.at(K::L_PAREN) {
        let t = p.start();
        let _ = p.nest(|p| {
            p.bump(); // (
            loop {
                if p.at(K::NUMBER) {
                    let l = p.start();
                    p.bump();
                    l.complete(p, K::LITERAL);
                } else {
                    missing_expr(p);
                }
                if !p.eat(K::COMMA) {
                    break;
                }
            }
            expect_r_paren(p);
        });
        t.complete(p, K::TYPE_MODIFIERS);
    }
    if (p.at_kw(kw::CHARACTER) && p.nth_at_kw(1, kw::SET)) || p.at_kw(kw::CHARSET) {
        charset_clause(p);
    }
    m.complete(p, K::TYPE_REF);
}

// ---------------------------------------------------------------- the Pratt parser's hooks

/// ## m5-t15: MySQL/MariaDB checks at a binary operator of `tokens` tokens, before it is read
/// (`crate::expr::bin_op`, off the recursive Pratt frame): `:=` assigns only to a `@variable`
/// (read by [`primary`]; anywhere else the server's grammar has no place for it); MariaDB has
/// no `MEMBER OF`, MySQL's takes a parenthesised operand.
#[inline(never)]
pub(crate) fn check_bin_op(p: &mut Parser<'_>, tokens: usize) {
    if !crate::grammar::core::is_mysql(p) {
        return;
    }
    if at_op(p, ":=") {
        p.error(E::UnexpectedToken);
    } else if super::at_word(p, "MEMBER") && nth_word(p, 1, "OF") {
        if is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        } else if p.nth(tokens) != K::L_PAREN {
            p.error(E::UnexpectedToken);
        }
    }
}

/// ## m5-t15: at `IS [NOT] DISTINCT FROM`'s `DISTINCT`: neither MySQL nor MariaDB has it.
#[inline(never)]
pub(crate) fn no_is_distinct(p: &mut Parser<'_>) {
    if crate::grammar::core::is_mysql(p) {
        p.error(E::UnsupportedFeature);
    }
}

/// ## m5-t15: MySQL's collation after `COLLATE`: one name (an identifier, a non-reserved word or
/// `binary`), never a dotted name and never a clause word (`SELECT 1 COLLATE FROM t` is an
/// error, not a collation named `FROM`). A string (`COLLATE 'utf8mb4_bin'`) is not read (fail
/// closed). Answers whether one was read.
#[inline(never)]
pub(crate) fn collation(p: &mut Parser<'_>) -> bool {
    let ok = match p.current() {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
        K::WORD => p.at_kw(kw::BINARY) || super::nth_name_ok(p, 0),
        _ => false,
    };
    if !ok {
        if p.at(K::STRING) {
            p.err_and_bump(E::UnsupportedFeature);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        return false;
    }
    let q = p.start();
    name_node(p, K::NAME_REF, false);
    q.complete(p, K::QUALIFIED_NAME);
    if p.at(K::DOT) {
        p.error(E::UnexpectedToken);
    }
    true
}

/// The binding power of the server's `bit_expr` (no predicate, comparison or logical operator).
pub(crate) fn bit_expr_bp() -> u8 {
    bp_of_level(10.0)
}
