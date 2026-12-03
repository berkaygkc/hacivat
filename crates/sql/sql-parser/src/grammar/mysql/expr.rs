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
            odd_hex_string(p);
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
        K::L_BRACE => odbc_escape(p),
        _ => None,
    }
}

/// ## m5-t16d: an ODBC date or time escape, `LITERAL { '{' IDENT 'string' '}' }`: `{d '…'}`,
/// `{t '…'}`, `{ts '…'}` (both products' `'{' ident expr '}'`; every MySQL and MariaDB line of
/// Task 20's differential reads them, CI run 46968950308). The servers take any word and any
/// expression there (a word other than these three passes the expression through); only the
/// three words with one plain string are read (fail closed), so the escape holds no
/// expression to walk.
fn odbc_escape(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    let word = p.nth(1) == K::WORD
        && ["D", "T", "TS"]
            .iter()
            .any(|w| p.nth_text(1).eq_ignore_ascii_case(w));
    if !(word && plain_string(p, 2) && p.nth(3) == K::R_BRACE) {
        return None;
    }
    let m = p.start();
    p.bump(); // {
    p.bump_remap(K::IDENT);
    p.bump(); // the string
    p.bump(); // }
    Some(m.complete(p, K::LITERAL))
}

/// ## m5-t20-fr2: at a hex string token: `X'…'` with an odd number of digits is the servers'
/// lexer error (`SELECT x'4'` and `X'ABC'` answer 1064 on every MySQL and MariaDB line of Task
/// 20's differential); `0xABC` stays a number (the servers read it).
fn odd_hex_string(p: &mut Parser<'_>) {
    if p.current() != K::HEX_STRING {
        return;
    }
    let t = p.current_text();
    let quoted = t.len() >= 3 && matches!(t.as_bytes()[0], b'x' | b'X') && t.as_bytes()[1] == b'\'';
    if quoted && (t.len() - 3) % 2 == 1 {
        p.error(E::LexError);
    }
}

/// ## m5-t16d: whether the token `n` ahead is a plain `'…'` or `"…"` string (the servers'
/// `TEXT_STRING`: no `N'…'` prefix; with `ANSI_QUOTES` a `"…"` is an identifier, never a
/// `STRING`).
pub(crate) fn plain_string(p: &Parser<'_>, n: usize) -> bool {
    p.nth(n) == K::STRING && matches!(p.nth_text(n).as_bytes().first(), Some(b'\'' | b'"'))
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
        odd_hex_string(p);
        p.bump();
        i.complete(p, K::INTRODUCER);
        // ## m5-t16d: `text_literal TEXT_STRING_literal`: plain strings continue an introduced
        // one (`_latin1'a' 'b'` reads on every MySQL and MariaDB line of Task 20's
        // differential, CI run 46968950308), `LITERAL { INTRODUCER 'string'* }`. An `N'…'` or
        // another introduced string does not (it is left to the caller: an error).
        while plain_string(p, 0) {
            p.bump();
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
            // ## m5-t16c: the UTC niladics (`SELECT UTC_DATE` reads on every MySQL and MariaDB
            // line of Task 20's differential, CI run 46968950308).
            "UTC_DATE",
            "UTC_TIME",
            "UTC_TIMESTAMP",
        ]
        .iter()
        .any(|s| is(s))
    {
        let m = p.start();
        p.bump();
        return Some(m.complete(p, K::LITERAL));
    }
    // ## m5-t16c: MariaDB's `CURRENT_ROLE` (no brackets), the session's role as `CURRENT_USER` is
    // its account (10.6, 10.11 and 11.4 read `SELECT current_role FROM t` in Task 20's
    // differential, CI run 46968950308); `CURRENT_ROLE()` stays a call.
    if !call_follows && is_mariadb(p) && is("CURRENT_ROLE") {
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
        // ## m5-t16c: `WEIGHT_STRING(s AS CHAR(n))` (both servers read it: Task 20's
        // differential, CI run 46968950308); without `AS` it stays a plain call.
        if is("WEIGHT_STRING") && paren_holds_word(p, kw::AS) {
            return Some(special_form(p));
        }
        // ## m5-t16c: `SUBSTR(s FROM n [FOR m])` and `MID(…)` are `SUBSTRING`'s synonyms (both
        // servers read the `FROM` form: Task 20's differential, CI run 46968950308); with commas
        // they stay plain calls.
        if (is("SUBSTR") || is("MID")) && paren_holds_word(p, kw::FROM) {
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
    // ## m5-t16c: words the shared stop sets hold that the server does not reserve are column
    // names where an expression starts (`SELECT offset FROM t`, `SELECT member FROM t`; Task
    // 20's differential, CI run 46968950308).
    if !call_follows && unreserved_name_word(p, 0) {
        return Some(name_or_call(p));
    }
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

/// ## m5-t16c: whether the word `n` ahead is one of the shared stop sets' words that the
/// server does not reserve and that reads as a name (server evidence, Task 20's differential, CI
/// run 46968950308): `OFFSET` and `RETURNING` on MySQL (MariaDB reserves both), `WINDOW` on
/// MariaDB (MySQL 8 reserves it), `MEMBER` on both when no `OF` follows (`MEMBER OF` is the
/// operator).
pub(crate) fn unreserved_name_word(p: &Parser<'_>, n: usize) -> bool {
    if p.nth(n) != K::WORD || super::nth_reserved(p, n) {
        return false;
    }
    let w = p.nth_text(n);
    let is = |s: &str| w.eq_ignore_ascii_case(s);
    if is("MEMBER") {
        return !nth_word(p, n + 1, "OF");
    }
    if is_mariadb(p) {
        is("WINDOW")
    } else {
        is("OFFSET") || is("RETURNING")
    }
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

/// The window functions (`OVER` required by the server; checked since `m5-t20-fr2`).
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

/// ## m5-t20-fr2: the built-ins MySQL's lexer reads as function names only when `(` follows at
/// once (the reference manual's "Function Name Parsing and Resolution" list, the ones this
/// grammar treats specially; data); with a space they are plain names.
const SPACE_SENSITIVE: &[&str] = &[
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
        // ## m5-t20-fr2: without IGNORE_SPACE (the servers' default `sql_mode`, the only one
        // Task 20 measures) a built-in the lexer reads as a function only before an adjacent
        // `(` is a plain name when a space follows: `COUNT (*)` calls a stored function `count`
        // (no `*`, no `DISTINCT`), 1064 on every line of Task 20.
        let fname = if parts == 1 && !p.is_joint(0) && listed(SPACE_SENSITIVE, &fname) {
            String::new()
        } else {
            fname
        };
        // ## m5-t20-fr2: MariaDB reads `VALUES(col)` only inside `ON DUPLICATE KEY UPDATE`
        // (`SELECT VALUES(a) FROM t` answers 1064 on MariaDB 10.6, 10.11 and 11.4; MySQL reads
        // it anywhere).
        if is_mariadb(p) && fname.eq_ignore_ascii_case("VALUES") && !p.odku() {
            p.error(E::UnsupportedFeature);
        }
        qualified_name(p, 2, check);
        arg_list(p, &fname);
        window_modifiers(p, &fname);
        if p.at_kw(kw::OVER) {
            if !(listed(AGGREGATES, &fname) || listed(WINDOW_FUNCTIONS, &fname)) {
                p.error(E::UnexpectedToken);
            }
            over(p);
        } else if listed(WINDOW_FUNCTIONS, &fname) {
            // ## m5-t20-fr2: `ROW_NUMBER()`/`RANK()` without `OVER` answer 1064 on every
            // MySQL and MariaDB line of Task 20 (the servers' grammars require the window).
            p.error(E::UnexpectedToken);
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
                // ## m5-t20-fr2: MySQL's `JSON_ARRAYAGG` takes no `DISTINCT` (1064 on 8.0 and
                // 8.4 in Task 20's differential); MariaDB's does.
                listed(DISTINCT_AGGREGATES, fname)
                    && !(fname.eq_ignore_ascii_case("JSON_ARRAYAGG") && !is_mariadb(p))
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
        let interval_arg = listed(INTERVAL_ARG, fname);
        let mut args = 0usize;
        if !p.at(K::R_PAREN) {
            let mut first = true;
            loop {
                let a = p.start();
                // ## m5-t20-fr2: `DATE_ADD(d, INTERVAL 1 DAY)`.
                if interval_arg && !first && p.at_kw(kw::INTERVAL) {
                    p.allow_interval();
                }
                if count && first && !distinct && at_op(p, "*") && p.nth(1) == K::R_PAREN {
                    let s = p.start();
                    p.bump();
                    s.complete(p, K::STAR);
                } else {
                    expr_or_missing(p);
                }
                a.complete(p, K::ARG);
                let _ = p.take_interval_ok(); // never past its argument
                args += 1;
                first = false;
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        // ## m5-t20-fr2: MariaDB's `LAG`/`LEAD` take an offset but no default (`LAG(a, 1, 0)`
        // answers 1064 on MariaDB 10.6, 10.11 and 11.4; MySQL reads three arguments).
        if args > 2
            && is_mariadb(p)
            && (fname.eq_ignore_ascii_case("LAG") || fname.eq_ignore_ascii_case("LEAD"))
        {
            p.error(E::UnsupportedFeature);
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
            "SUBSTRING" | "SUBSTR" | "MID" => {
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
            "WEIGHT_STRING" => {
                // ## m5-t16c: `WEIGHT_STRING(s AS CHAR(n) | AS BINARY(n))`.
                {
                    let a = arg(p);
                    arg_expr(p, a);
                }
                let a = arg(p);
                p.bump(); // AS
                if !(p.at_kw(kw::CHAR) || p.at_kw(kw::BINARY)) || p.nth(1) != K::L_PAREN {
                    p.error(E::UnexpectedToken);
                }
                cast_type(p);
                a.complete(p, K::SPECIAL_FORM_ARG);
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

/// ## m5-t16c: MySQL's `NTH_VALUE(…) FROM FIRST | FROM LAST` and the null treatment `RESPECT
/// NULLS | IGNORE NULLS` of `FIRST_VALUE`, `LAST_VALUE`, `NTH_VALUE`, `LAG` and `LEAD` (MySQL 8.0
/// and 8.4 read them in Task 20's differential, CI run 46968950308, and refuse `FROM LAST` and
/// `IGNORE NULLS` after the parse); MariaDB has neither (`UnsupportedFeature`). The words are
/// `CALL_EXPR`'s tokens before its `OVER_CLAUSE`.
fn window_modifiers(p: &mut Parser<'_>, fname: &str) {
    let is = |s: &str| fname.eq_ignore_ascii_case(s);
    if is("NTH_VALUE")
        && p.at_kw(kw::FROM)
        && (p.nth_at_kw(1, kw::FIRST) || p.nth_at_kw(1, kw::LAST))
    {
        super::only_on(p, false);
        p.bump();
        p.bump();
    }
    let null_treatment = ["FIRST_VALUE", "LAST_VALUE", "NTH_VALUE", "LAG", "LEAD"]
        .iter()
        .any(|f| is(f));
    if null_treatment
        && (nth_word(p, 0, "RESPECT") || p.at_kw(kw::IGNORE))
        && nth_word(p, 1, "NULLS")
    {
        super::only_on(p, false);
        p.bump();
        p.bump();
    }
}

/// ## m5-t16c: MySQL 8.0.22+'s `AT TIME ZONE [INTERVAL] 'tz'` inside `CAST(… AS DATETIME)`
/// (MySQL 8.0 and 8.4 read it in Task 20's differential, CI run 46968950308; MariaDB has none),
/// at `AT`: `CAST_EXPR`'s tokens.
pub(crate) fn cast_at_time_zone(p: &mut Parser<'_>) {
    super::only_on(p, false);
    let gate = super::mysql_since(p, 8, 0, 22);
    if matches!(gate, super::Gate::No | super::Gate::Older(..)) {
        super::apply_gate(p, gate);
    }
    p.bump(); // AT
    p.bump(); // TIME
    p.bump(); // ZONE
    p.eat_kw(kw::INTERVAL);
    p.expect(K::STRING, E::UnexpectedToken);
}

/// ## m5-t16c: MySQL 8.0.17+'s multi-valued cast `CAST(x AS type ARRAY)` (read on 8.0 and 8.4 in
/// Task 20's differential, CI run 46968950308; refused outside an index definition after the
/// parse), at `ARRAY` before the cast's `)`: a `CAST_EXPR` token. MariaDB has none.
pub(crate) fn cast_array(p: &mut Parser<'_>) {
    if !(super::at_word(p, "ARRAY") && p.nth(1) == K::R_PAREN) {
        return;
    }
    super::only_on(p, false);
    let gate = super::mysql_since(p, 8, 0, 17);
    if matches!(gate, super::Gate::No | super::Gate::Older(..)) {
        super::apply_gate(p, gate);
    }
    p.bump();
}

/// ## m5-t16c: whether the call's brackets after the name (`WEIGHT_STRING(`, `SUBSTR(`) hold the
/// keyword `word` at their own level (a bounded look ahead to the closing bracket).
fn paren_holds_word(p: &Parser<'_>, word: sql_dialect::KeywordId) -> bool {
    let mut depth = 0u32;
    for n in 2..2 + 256 {
        match p.nth(n) {
            K::EOF | K::SEMICOLON => return false,
            K::L_PAREN => depth += 1,
            K::R_PAREN if depth == 0 => return false,
            K::R_PAREN => depth -= 1,
            K::WORD if depth == 0 && p.nth_at_kw(n, word) => return true,
            _ => {}
        }
    }
    false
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
/// ## m5-t16d: MySQL 8.0.24's spatial cast types (the manual's `CAST`; no `GEOMETRY`).
const SPATIAL_CAST_TYPES: &[&str] = &[
    "POINT",
    "LINESTRING",
    "POLYGON",
    "MULTIPOINT",
    "MULTILINESTRING",
    "MULTIPOLYGON",
    "GEOMETRYCOLLECTION",
];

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
    // ## m5-t16c: MariaDB also casts to `VARCHAR(n)` (10.6, 10.11 and 11.4 in Task 20's
    // differential, CI run 46968950308; MySQL refuses it).
    let maria_int = is_mariadb(p)
        && (w.eq_ignore_ascii_case("INT")
            || w.eq_ignore_ascii_case("INTEGER")
            || (w.eq_ignore_ascii_case("VARCHAR") && p.nth(1) == K::L_PAREN));
    // ## m5-t20-fr2: MariaDB's cast types have no `DOUBLE PRECISION`, `JSON`, `REAL`, `YEAR`
    // and no `FLOAT(n)` (each answers 1064 on MariaDB 10.6, 10.11 and 11.4 in Task 20's
    // differential; MySQL 8.0 and 8.4 read them).
    // ## m5-t16d: MySQL 8.0.24's spatial cast types (`CAST(a AS POINT)` reads on MySQL 8.0 and
    // 8.4 in Task 20's differential, CI run 46968950308; MariaDB answers 1064): no modifiers.
    if listed(SPATIAL_CAST_TYPES, &w) {
        let gate = super::mysql_since(p, 8, 0, 24);
        if matches!(gate, super::Gate::No | super::Gate::Older(..)) {
            super::apply_gate(p, gate);
        }
        let q = p.start();
        name_node(p, K::NAME_REF, false);
        q.complete(p, K::QUALIFIED_NAME);
        if p.at(K::L_PAREN) {
            p.error(E::UnexpectedToken);
        }
        m.complete(p, K::TYPE_REF);
        return;
    }
    let maria_no = is_mariadb(p)
        && ((nth_word(p, 1, "PRECISION") && w.eq_ignore_ascii_case("DOUBLE"))
            || ["JSON", "REAL", "YEAR"]
                .iter()
                .any(|t| w.eq_ignore_ascii_case(t))
            || (w.eq_ignore_ascii_case("FLOAT") && p.nth(1) == K::L_PAREN));
    if maria_no {
        p.error(E::UnsupportedFeature);
    }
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
    } else if (at_op(p, "+") || at_op(p, "-")) && p.nth_at_kw(tokens, kw::INTERVAL) {
        // ## m5-t20-fr2: `d + INTERVAL 1 DAY`, `d - INTERVAL …`.
        p.allow_interval();
    } else if super::at_word(p, "MEMBER") && nth_word(p, 1, "OF") {
        if is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        } else if p.nth(tokens) != K::L_PAREN {
            p.error(E::UnexpectedToken);
        }
    }
}

/// ## m5-t20-fr2 (server evidence, Task 20's differential: `SELECT INTERVAL 1 DAY` answers 1064
/// on MySQL 8.0/8.4 and MariaDB 10.6/10.11/11.4): after an `INTERVAL expr unit` was read, it
/// stands where the server's grammar has one: allowed by the rule that read it (`allowed`: the
/// right operand of `+`/`-`, `DATE_ADD(d, INTERVAL …)` and its kin, a window frame bound), or
/// the leading form `INTERVAL 1 DAY + d`. Anywhere else it is an error.
#[inline(never)]
pub(crate) fn check_interval_place(p: &mut Parser<'_>, allowed: bool) {
    if !crate::grammar::core::is_mysql(p) || allowed || at_op(p, "+") {
        return;
    }
    p.error(E::UnexpectedToken);
}

/// The functions whose second argument is an `INTERVAL expr unit` (MySQL's `date_add_interval`
/// and `ADDDATE|SUBDATE(d, INTERVAL …)`).
const INTERVAL_ARG: &[&str] = &["DATE_ADD", "DATE_SUB", "ADDDATE", "SUBDATE"];

/// ## m5-t15: at `IS [NOT] DISTINCT FROM`'s `DISTINCT`: neither MySQL nor MariaDB has it.
#[inline(never)]
pub(crate) fn no_is_distinct(p: &mut Parser<'_>) {
    if crate::grammar::core::is_mysql(p) {
        p.error(E::UnsupportedFeature);
    }
}

/// ## m5-t15: MySQL's collation after `COLLATE`: one name (an identifier or a non-reserved word;
/// `m5-t20-fr2`: not the bare word `binary`), never a dotted name and never a clause word (`SELECT 1 COLLATE FROM t` is an
/// error, not a collation named `FROM`). A string (`COLLATE 'utf8mb4_bin'`) is not read here
/// (fail closed; ## m5-t16d: an expression's `COLLATE` reads one before it calls this). Answers
/// whether one was read.
#[inline(never)]
pub(crate) fn collation(p: &mut Parser<'_>) -> bool {
    let ok = match p.current() {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
        // ## m5-t20-fr2: an unquoted `binary` is the reserved word there (`a COLLATE binary`
        // answers 1064 on every MySQL and MariaDB line of Task 20; a quoted name reads).
        // ## m5-t16d: `_utf8mb4` and every other `_charset` word is the servers' introducer
        // token (`UNDERSCORE_CHARSET`, whatever follows), never a collation's name.
        K::WORD => super::nth_name_ok(p, 0) && !is_introducer(p.current_text()),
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
