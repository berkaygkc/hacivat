//! A small test grammar for the engine (M5 Task 4a), independent of Task 4b's core grammar.
//!
//! It exercises markers, `precede` (left-associative binary chains, built iteratively), recovery
//! sets, nested parentheses through the depth guard, `nest`, keyword checks for Probe mode and
//! the joint flags, plus a few deliberately broken rules that the guards must stop:
//!
//! ```text
//! stmt   = 'SELECT' target (',' target)* ['FROM' qname] ['WHERE' expr]  -- SELECT_STMT{SELECT_CORE}
//! target = expr                     -- TARGET in TARGET_LIST; a missing one is an error
//! expr   = atom (binop atom)*        -- BIN_EXPR{lhs BIN_OP rhs} via precede, iterative
//! atom   = NUMBER                    -- LITERAL
//!        | '(' expr ')'              -- PAREN_EXPR, counted by `Parser::nest`
//!        | '[' expr ']'              -- ARRAY_EXPR, recursion NOT counted (the stack guard's case)
//!        | qname                     -- COLUMN_REF{QUALIFIED_NAME}
//! qname  = word ('.' word)*          -- nested QUALIFIED_NAME via precede, iterative
//! ```
//!
//! Words with a meaning of their own (atom position): `SPIN` loops forever without bumping and
//! without checking EOF; `SPINEOF` loops without bumping until EOF; `SINK` recurses without
//! bumping and without counting depth; `PANIC` panics; `UNSUPPORTED` is a column the classifier
//! does not support (`flag_classifier_unsupported`).
#![allow(dead_code)]

use sql_dialect::{DialectCtx, DialectId, kw};
use sql_parser::marker::CompletedMarker;
use sql_parser::parser::{Parser, parse_with};
use sql_parser::token_set::{KwSet, TokenSet};
use sql_parser::{Limits, Parse, ParseErrorCode as E, ParseMode};
use sql_syntax::{StmtKind, SyntaxKind as K};

/// Where a missing target stops looking (the list level: separator, closer, statement end).
pub const LIST_RECOVERY: TokenSet = TokenSet::new(&[K::COMMA, K::R_PAREN, K::SEMICOLON]);
/// The clause keywords that end a target list.
pub const CLAUSE_KWS: KwSet = KwSet::new(&[kw::FROM, kw::WHERE]);
/// Where a missing name stops looking.
pub const NAME_RECOVERY: TokenSet = TokenSet::new(&[K::SEMICOLON]);

/// The dialect the toy grammar runs under (its keywords come from PostgreSQL's table).
pub fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

/// Parses `text` with the toy grammar on the current thread.
pub fn parse_toy(text: &str, mode: ParseMode, limits: Limits) -> Parse {
    parse_with(text, &pg(), mode, limits, statement)
}

/// The toy statement rule.
pub fn statement(p: &mut Parser<'_>) -> StmtKind {
    if p.at_kw(kw::SELECT) {
        select(p);
        StmtKind::Select
    } else {
        p.skip_unknown_statement();
        StmtKind::Unknown
    }
}

/// `SELECT_STMT { SELECT_CORE { … } }`: the shapes of `core.ungram`, so Strict's requirement
/// check (Task 3's `meets_requirements`) accepts a clean toy statement.
fn select(p: &mut Parser<'_>) {
    let core = p.start();
    p.bump(); // SELECT
    let list = p.start();
    loop {
        let t = p.start();
        if expr(p).is_none() {
            p.err_recover(E::ExpectedExpression, &LIST_RECOVERY, &CLAUSE_KWS);
        }
        t.complete(p, K::TARGET);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    list.complete(p, K::TARGET_LIST);
    if p.at_kw(kw::FROM) {
        let m = p.start();
        p.bump();
        if p.at(K::WORD) || p.at(K::QUOTED_IDENT) {
            let table = p.start();
            qualified_name(p);
            table.complete(p, K::TABLE_REF);
        } else {
            p.err_recover(E::ExpectedIdentifier, &NAME_RECOVERY, &CLAUSE_KWS);
        }
        m.complete(p, K::FROM_CLAUSE);
    }
    if p.at_kw(kw::WHERE) {
        let m = p.start();
        p.bump();
        if expr(p).is_none() {
            p.error(E::ExpectedExpression);
        }
        m.complete(p, K::WHERE_CLAUSE);
    }
    core.complete(p, K::SELECT_CORE);
}

fn name_ref(p: &mut Parser<'_>) {
    let n = p.start();
    p.bump_remap(K::IDENT);
    n.complete(p, K::NAME_REF);
}

/// `QUALIFIED_NAME { (QUALIFIED_NAME '.')? NAME_REF }`: `a.b.c` is a loop-built left-recursive
/// chain (through `precede`), as deep as it is long.
fn qualified_name(p: &mut Parser<'_>) {
    let first = p.start();
    name_ref(p);
    let mut qn = first.complete(p, K::QUALIFIED_NAME);
    while p.at(K::DOT) {
        let m = qn.precede(p);
        p.bump();
        if p.at(K::WORD) || p.at(K::QUOTED_IDENT) {
            name_ref(p);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        qn = m.complete(p, K::QUALIFIED_NAME);
    }
}

fn is_binop(text: &str) -> bool {
    matches!(text, "+" | "-" | "*" | "/" | "=")
}

/// `atom (binop atom)*` as `BIN_EXPR { lhs BIN_OP { op } rhs }`, left-associative through
/// `precede`, with no recursion per operator.
pub fn expr(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    let mut lhs = atom(p)?;
    while p.at(K::OP) && is_binop(p.current_text()) {
        let m = lhs.precede(p);
        let op = p.start();
        p.bump();
        op.complete(p, K::BIN_OP);
        if atom(p).is_none() {
            p.error(E::ExpectedExpression);
        }
        lhs = m.complete(p, K::BIN_EXPR);
    }
    Some(lhs)
}

fn atom(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    if p.at(K::NUMBER) {
        let m = p.start();
        p.bump();
        return Some(m.complete(p, K::LITERAL));
    }
    if p.at(K::L_PAREN) {
        let m = p.start();
        // A nesting level the depth guard counts; past `max_depth` the engine wraps the
        // parenthesised group in an `ERROR` node and `nest` answers `None`.
        let _ = p.nest(|p| {
            p.bump(); // (
            if expr(p).is_none() {
                p.error(E::ExpectedExpression);
            }
            if !p.eat(K::R_PAREN) {
                p.error(E::MissingRParen);
            }
        });
        return Some(m.complete(p, K::PAREN_EXPR));
    }
    if p.at(K::L_BRACK) {
        // Deliberately not counted: only the stack guard stops a deep `[[[[…`.
        let m = p.start();
        p.bump();
        if expr(p).is_none() {
            p.error(E::ExpectedExpression);
        }
        if !p.eat(K::R_BRACK) {
            p.error(E::UnexpectedToken);
        }
        return Some(m.complete(p, K::ARRAY_EXPR));
    }
    if p.at(K::WORD) && !p.at_kws(&CLAUSE_KWS) {
        let word = p.current_text().to_ascii_uppercase();
        match word.as_str() {
            "SPIN" => spin(p),
            "SPINEOF" => {
                // No bump, but stops at EOF (the guard turns every lookahead into EOF).
                while !p.at_eof() {
                    let _ = p.nth(1);
                }
                return None;
            }
            "SINK" => {
                let _ = sink(p);
                return None;
            }
            "PANIC" => panic!("toy grammar panics on purpose"),
            "UNSUPPORTED" => p.flag_classifier_unsupported(),
            _ => {}
        }
        let m = p.start();
        qualified_name(p);
        return Some(m.complete(p, K::COLUMN_REF));
    }
    None
}

/// Loops forever without bumping and without looking for EOF: only the engine's hard stop ends
/// it.
fn spin(p: &mut Parser<'_>) -> ! {
    loop {
        let _ = p.current();
    }
}

/// Recurses without bumping and without counting depth: only the stack guard ends it. (The
/// `black_box` keeps release builds from turning the recursion into a loop.)
fn sink(p: &mut Parser<'_>) -> u32 {
    if p.current() == K::TOMBSTONE {
        return 0;
    }
    std::hint::black_box(sink(p)).wrapping_add(1)
}

/// A statement rule that merges `(` `)` written together into one `OP` token (the joint flags).
pub fn joint_parens(p: &mut Parser<'_>) -> StmtKind {
    while !p.at_eof() {
        if p.at(K::L_PAREN) && p.nth_at(1, K::R_PAREN) && p.is_joint(0) {
            assert!(p.bump_joint(2, K::OP));
        } else {
            p.bump();
        }
    }
    StmtKind::Unknown
}
