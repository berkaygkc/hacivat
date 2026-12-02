//! PostgreSQL type names (M5 Task 13): `TYPE_REF { (QUALIFIED_NAME | the multi-keyword names)
//! TYPE_MODIFIERS? ('WITH' | 'WITHOUT') 'TIME' 'ZONE' ARRAY_BOUNDS* }` as the server's grammar
//! reads them (`Typename`: `GenericType`, `Numeric`, `Bit`, `Character`, `ConstDatetime`,
//! `ConstInterval`, array bounds). What the tree cannot hold (`SETOF`, a bare `ARRAY` suffix,
//! `%TYPE`) is an error, so Strict rejects it.
//!
//! Modifiers follow the name's class: `int`, `bigint`, `boolean`, `real`, `double precision`
//! and `json` take none; `float`, the character types, `timestamp`, `time` and `interval` take
//! one integer; `numeric`, `decimal`, `bit` and generic names an expression list.

use sql_dialect::kw;
use sql_syntax::SyntaxKind as K;

use super::names::{Pos, qualified_name};
use crate::ParseErrorCode as E;
use crate::grammar::core::{expect_r_paren, expr_or_missing, name_token, nth_is_name};
use crate::marker::CompletedMarker;
use crate::parser::Parser;

/// What a type name's modifiers may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mods {
    None,
    OneInt,
    Exprs,
}

/// A type name's class: its modifiers and whether `WITH TIME ZONE` may follow.
#[derive(Debug, Clone, Copy)]
struct Class {
    mods: Mods,
    zone: bool,
}

const GENERIC: Class = Class {
    mods: Mods::Exprs,
    zone: false,
};

/// The SQL-standard one-word type keywords (column-name keywords the grammar names in
/// `Numeric`, `Bit`, `Character`, `ConstDatetime`, `ConstInterval` and `JsonType`) and their
/// class; any other word is a generic type name.
fn keyword_class(word: &str) -> Option<Class> {
    let is = |list: &[&str]| list.iter().any(|w| w.eq_ignore_ascii_case(word));
    if is(&[
        "INT", "INTEGER", "SMALLINT", "BIGINT", "REAL", "BOOLEAN", "JSON",
    ]) {
        Some(Class {
            mods: Mods::None,
            zone: false,
        })
    } else if is(&["FLOAT", "CHAR", "CHARACTER", "VARCHAR", "NCHAR", "INTERVAL"]) {
        Some(Class {
            mods: Mods::OneInt,
            zone: false,
        })
    } else if is(&["TIMESTAMP", "TIME"]) {
        Some(Class {
            mods: Mods::OneInt,
            zone: true,
        })
    } else if is(&["DECIMAL", "DEC", "NUMERIC", "BIT"]) {
        Some(GENERIC)
    } else {
        None
    }
}

/// The multi-keyword type name at the current token, as the number of its keyword tokens
/// before any interval field (`double precision` 2, `national character varying` 3,
/// `interval` + a field 1), or 0.
pub(crate) fn multi_word_len(p: &Parser<'_>) -> usize {
    let k0 = p.nth_kw(0);
    let k1 = p.nth_kw(1);
    let char_kw =
        |k: Option<sql_dialect::KeywordId>| k == Some(kw::CHARACTER) || k == Some(kw::CHAR);
    if k0 == Some(kw::DOUBLE) && k1 == Some(kw::PRECISION) {
        2
    } else if k0 == Some(kw::NATIONAL) && char_kw(k1) {
        if p.nth_kw(2) == Some(kw::VARYING) {
            3
        } else {
            2
        }
    } else if (char_kw(k0) || k0 == Some(kw::NCHAR) || k0 == Some(kw::BIT))
        && k1 == Some(kw::VARYING)
    {
        2
    } else if k0 == Some(kw::INTERVAL) && field_at(p, 1) {
        1
    } else {
        0
    }
}

/// Whether the token `n` ahead is an interval field keyword.
fn field_at(p: &Parser<'_>, n: usize) -> bool {
    matches!(
        p.nth_kw(n),
        Some(k) if k == kw::YEAR || k == kw::MONTH || k == kw::DAY || k == kw::HOUR
            || k == kw::MINUTE || k == kw::SECOND
    )
}

/// `INTERVAL_UNIT { field ('TO' field)? }` at an interval field (the server's `opt_interval`:
/// `YEAR`, …, `SECOND`, `YEAR TO MONTH`, `DAY TO HOUR|MINUTE|SECOND`, `HOUR TO MINUTE|SECOND`,
/// `MINUTE TO SECOND`); answers whether the last field is `SECOND` (the only one that takes a
/// precision). An invalid pair is an error.
pub(crate) fn interval_fields(p: &mut Parser<'_>) -> bool {
    let rank = |k: Option<sql_dialect::KeywordId>| match k {
        Some(k) if k == kw::YEAR => 0,
        Some(k) if k == kw::MONTH => 1,
        Some(k) if k == kw::DAY => 2,
        Some(k) if k == kw::HOUR => 3,
        Some(k) if k == kw::MINUTE => 4,
        _ => 5,
    };
    let m = p.start();
    let from = rank(p.nth_kw(0));
    let mut last = from;
    name_token(p, false);
    if p.at_kw(kw::TO) && field_at(p, 1) {
        p.bump(); // TO
        let to = rank(p.nth_kw(0));
        // YEAR TO MONTH; DAY|HOUR|MINUTE TO a later field (DAY TO SECOND, …).
        let ok = (from == 0 && to == 1) || ((2..=4).contains(&from) && to > from);
        if !ok {
            p.error(E::UnexpectedToken);
        }
        last = to;
        name_token(p, false);
    }
    m.complete(p, K::INTERVAL_UNIT);
    last == 5
}

/// `TYPE_REF` at a type name (PostgreSQL). A missing name is `ExpectedIdentifier`.
pub(crate) fn type_ref(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let class = type_name(p);
    if p.at(K::L_PAREN) {
        modifiers(p, class.mods);
    }
    if class.zone
        && (p.at_kw(kw::WITH) || p.at_kw(kw::WITHOUT))
        && p.nth_at_kw(1, kw::TIME)
        && p.nth_at_kw(2, kw::ZONE)
    {
        p.bump();
        p.bump();
        p.bump();
    }
    array_bounds(p);
    if p.at_kw(kw::ARRAY) {
        // `int ARRAY` without bounds has no place in the tree. ## m5-t35-fr1 (R-M5-88): not
        // read (the keyword and any bounds after it are taken, so no second error follows).
        p.err_and_bump(E::NotModelled);
        array_bounds(p);
    }
    m.complete(p, K::TYPE_REF)
}

/// The type's name: the keyword tokens of a multi-keyword name (`double precision`, `interval`
/// and its `INTERVAL_UNIT`), else a `QUALIFIED_NAME`; answers its class.
fn type_name(p: &mut Parser<'_>) -> Class {
    let len = multi_word_len(p);
    if len > 0 {
        let interval = p.at_kw(kw::INTERVAL);
        let first = p.nth_kw(0);
        for _ in 0..len {
            p.bump();
        }
        let mut class = Class {
            mods: Mods::OneInt,
            zone: false,
        };
        if interval {
            // Only a trailing SECOND takes a precision.
            let second = interval_fields(p);
            class.mods = if second { Mods::OneInt } else { Mods::None };
        } else if first == Some(kw::DOUBLE) {
            class.mods = Mods::None;
        } else if first == Some(kw::BIT) {
            class.mods = Mods::Exprs;
        }
        return class;
    }
    if !nth_is_name(p, 0) {
        p.error(E::ExpectedIdentifier);
        return GENERIC;
    }
    let single = p.nth(1) != K::DOT;
    let keyword = (p.current() == K::WORD && single)
        .then(|| keyword_class(p.current_text()))
        .flatten();
    match keyword {
        Some(class) => {
            // A column-name keyword the grammar lists as a type: no category check.
            qualified_name(p, Pos::ColLabel);
            if p.at_kw(kw::NATIONAL) {
                p.error(E::UnexpectedToken);
            }
            class
        }
        None => {
            // `GenericType`: a `type_function_name`, then attributes (## m5-t14c-fr1: the first
            // part is a `type_function_name` too: `int.b` is no type name).
            qualified_name(p, Pos::TypeFunc);
            GENERIC
        }
    }
}

/// `TYPE_MODIFIERS { '(' (Expr (',' Expr)*)? ')' }` at `(`, one nesting level; checked
/// against the class (none, one integer, or a non-empty expression list).
fn modifiers(p: &mut Parser<'_>, mods: Mods) {
    let t = p.start();
    if mods == Mods::None {
        p.error(E::UnexpectedToken);
    }
    let _ = p.nest(|p| {
        p.bump(); // (
        if p.at(K::R_PAREN) {
            p.error(E::ExpectedExpression);
        } else if mods == Mods::OneInt {
            // ## m5-t14c-fr1: an `Iconst` (an `int4`; a larger number is a numeric constant).
            if p.at(K::NUMBER) && super::ddl::fits_int4(p.current_text()) {
                let l = p.start();
                p.bump();
                l.complete(p, K::LITERAL);
            } else {
                p.error(E::UnexpectedToken);
                expr_or_missing(p);
            }
        } else {
            loop {
                expr_or_missing(p);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        expect_r_paren(p);
    });
    t.complete(p, K::TYPE_MODIFIERS);
}

/// `ARRAY_BOUNDS { 'ARRAY'? '[' 'number'? ']' }*`: `[]`, `[3]`, `[3][4]`, `ARRAY[3]` (the
/// grammar's `opt_array_bounds` and `ARRAY '[' Iconst ']'`; a bound is an integer constant).
fn array_bounds(p: &mut Parser<'_>) {
    let mut first = true;
    loop {
        let keyword = p.at_kw(kw::ARRAY) && p.nth(1) == K::L_BRACK;
        if keyword && !first {
            // ## m5-t14c-fr2: `opt_array_bounds` or `ARRAY '[' Iconst ']'`, never both
            // (`int[] ARRAY[1]` is a syntax error).
            p.error(E::UnexpectedToken);
        }
        first = false;
        if !(p.at(K::L_BRACK) || keyword) {
            return;
        }
        let b = p.start();
        if keyword {
            p.bump(); // ARRAY
        }
        p.bump(); // [
        // ## m5-t14c-fr1: a bound is an `Iconst` (`int[2147483648]` is a syntax error).
        if p.at(K::NUMBER) && super::ddl::fits_int4(p.current_text()) {
            p.bump();
        } else if keyword || !p.at(K::R_BRACK) {
            p.error(E::UnexpectedToken);
        }
        if !p.eat(K::R_BRACK) {
            p.error(E::UnexpectedToken);
        }
        b.complete(p, K::ARRAY_BOUNDS);
        if keyword {
            return;
        }
    }
}

/// Whether a number token is an integer constant (decimal digits with `_` separators, or a
/// `0x`/`0o`/`0b` literal): the server's `Iconst`.
pub(crate) fn is_integer(text: &str) -> bool {
    let b = text.as_bytes();
    if b.len() > 2 && b[0] == b'0' && matches!(b[1], b'x' | b'X' | b'o' | b'O' | b'b' | b'B') {
        return b[2..].iter().all(|c| c.is_ascii_hexdigit() || *c == b'_');
    }
    !b.is_empty() && b.iter().all(|c| c.is_ascii_digit() || *c == b'_')
}
