//! SQLite's additions to the core expression primaries (M5 Task 17), reached through `## m5-t17`
//! hooks in `grammar::core::atom`: a call's `FILTER (WHERE …)` and `OVER (window) | OVER name`
//! (window functions), `RAISE(…)`, and type names (`CAST(x AS UNSIGNED BIG INT)`, a column's
//! declared type). The operators (`||` above `*`, `->`, `->>`, `==`, `GLOB`, `MATCH`, `REGEXP`,
//! `IS [NOT] [DISTINCT FROM]`, `ISNULL`/`NOTNULL`/`NOT NULL`, `COLLATE`) are the Pratt parser's
//! (`crate::expr`, SQLite's precedence table).

use sql_dialect::kw;
use sql_syntax::SyntaxKind as K;

use super::select::window_spec;
use super::{at_word, nm_node, nth_is_id};
use crate::ParseErrorCode as E;
use crate::grammar::core::{at_op, expect_r_paren, expr_or_missing};
use crate::marker::CompletedMarker;
use crate::parser::Parser;

/// After a call's `ARG_LIST`: `FILTER_CLAUSE { 'FILTER' '(' WHERE_CLAUSE ')' }` and
/// `OVER_CLAUSE { 'OVER' (WINDOW_SPEC | NAME_REF) }`, each when one is here. ## m5-t16d: after an
/// aggregate `ORDER BY` (`ordered`) an `OVER` is `UnsupportedFeature` (the server refuses a
/// window call with one after its parse: fail closed).
pub(crate) fn call_suffix(p: &mut Parser<'_>, ordered: bool) {
    if p.at_kw(kw::FILTER) && p.nth(1) == K::L_PAREN && p.nth_at_kw(2, kw::WHERE) {
        let m = p.start();
        let _ = p.nest(|p| {
            p.bump(); // FILTER
            p.bump(); // (
            let w = p.start();
            p.bump(); // WHERE
            expr_or_missing(p);
            w.complete(p, K::WHERE_CLAUSE);
            expect_r_paren(p);
        });
        m.complete(p, K::FILTER_CLAUSE);
    }
    if p.at_kw(kw::OVER) && (p.nth(1) == K::L_PAREN || super::nth_is_window_name(p, 1)) {
        if ordered {
            p.error(E::UnsupportedFeature);
        }
        let m = p.start();
        p.bump(); // OVER
        if p.at(K::L_PAREN) {
            window_spec(p);
        } else {
            nm_node(p, K::NAME_REF);
        }
        m.complete(p, K::OVER_CLAUSE);
    }
}

/// `RAISE_EXPR { 'RAISE' '(' ('IGNORE' | ('ROLLBACK' | 'ABORT' | 'FAIL') ',' Expr) ')' }`, at
/// `RAISE` before `(`, one nesting level.
pub(crate) fn raise(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // RAISE
        p.bump(); // (
        if p.at_kw(kw::IGNORE) {
            p.bump();
        } else if p.at_kw(kw::ROLLBACK) || p.at_kw(kw::ABORT) || p.at_kw(kw::FAIL) {
            p.bump();
            if p.expect(K::COMMA, E::MissingComma) {
                expr_or_missing(p);
            }
        } else {
            p.error(E::UnexpectedToken);
        }
        expect_r_paren(p);
    });
    m.complete(p, K::RAISE_EXPR)
}

/// Whether a type name word starts here: an `id` that does not start a column constraint
/// (`GENERATED` falls back to a name only where a constraint cannot start).
pub(crate) fn at_type_word(p: &Parser<'_>) -> bool {
    nth_is_id(p, 0) && !at_word(p, "GENERATED")
}

/// `TYPE_REF { QUALIFIED_NAME 'ident'* TYPE_MODIFIERS? }`: a SQLite type name (`typetoken`): a
/// run of names, then `(n)` or `(n, m)` with signed numbers. The first name is the qualified
/// name; the others are `IDENT` tokens of the `TYPE_REF`.
pub(crate) fn type_ref(p: &mut Parser<'_>) {
    let m = p.start();
    if at_type_word(p) {
        let q = p.start();
        nm_node(p, K::NAME_REF);
        q.complete(p, K::QUALIFIED_NAME);
        while at_type_word(p) {
            if p.current() == K::WORD {
                p.bump_remap(K::IDENT);
            } else {
                p.bump();
            }
        }
    } else {
        p.error(E::ExpectedIdentifier);
    }
    if p.at(K::L_PAREN) {
        let t = p.start();
        let _ = p.nest(|p| {
            p.bump(); // (
            signed_number(p);
            if p.eat(K::COMMA) {
                signed_number(p);
            }
            expect_r_paren(p);
        });
        t.complete(p, K::TYPE_MODIFIERS);
    }
    m.complete(p, K::TYPE_REF);
}

/// `LITERAL { 'number' }` or `PREFIX_EXPR { ('+' | '-') LITERAL }` (`signed`), else
/// `ExpectedExpression` with an empty slot.
pub(crate) fn signed_number(p: &mut Parser<'_>) {
    let signed = (at_op(p, "+") || at_op(p, "-")) && p.nth(1) == K::NUMBER;
    if !signed && !p.at(K::NUMBER) {
        crate::grammar::core::missing_expr(p);
        return;
    }
    let m = p.start();
    if signed {
        p.bump();
        let l = p.start();
        p.bump();
        l.complete(p, K::LITERAL);
        m.complete(p, K::PREFIX_EXPR);
    } else {
        p.bump();
        m.complete(p, K::LITERAL);
    }
}
