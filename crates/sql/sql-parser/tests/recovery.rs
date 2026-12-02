//! M5 Task 4b: recovery in the core grammar (alg/11 PARSE-02 test cases 1, 2, 4 and the edge
//! cases): a missing element leaves an empty slot and an error at the right token, the rest of
//! the statement still parses, nothing reaches into the next statement, and every repaired
//! tree is rejected by Strict.

#[path = "support/core.rs"]
mod core;

use core::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use sql_dialect::{DialectCtx, kw};
use sql_parser::{
    Limits, ParseErrorCode as E, ParseMode, parse_statement, recovery, validate_strict,
};
use sql_syntax::{StmtKind, SyntaxKind as K};

#[test]
fn missing_expression_keeps_the_tree() {
    let text = "SELECT a, FROM t;";
    let p = tolerant(text, pg());
    assert_lossless(&p, text);
    let r = root(&p);
    let targets = find_all(&r, K::TARGET);
    assert_eq!(targets.len(), 2, "{}", dump(&r));
    assert_eq!(compact(&targets[0]), "a");
    assert_eq!(
        targets[0].first_child().map(|c| c.kind()),
        Some(K::COLUMN_REF)
    );
    assert_eq!(
        targets[1].first_child().map(|c| c.kind()),
        Some(K::MISSING_EXPR)
    );
    let from = find(&r, K::FROM_CLAUSE).expect("the FROM clause survives");
    assert_eq!(compact(&from), "FROM t");
    assert_eq!(
        error_text(&p, text, E::ExpectedExpression).as_deref(),
        Some("FROM")
    );
    assert_eq!(r.text().to_string(), text);
}

#[test]
fn where_without_expression_does_not_eat_the_next_statement() {
    let text = "SELECT a FROM t WHERE ; SELECT 1;";
    let p = tolerant(text, pg());
    assert_lossless(&p, text);
    let stmts: Vec<_> = root(&p).children().collect();
    assert_eq!(stmts.len(), 2, "{}", dump(&root(&p)));
    assert_eq!(compact(&stmts[0]), "SELECT a FROM t WHERE ;");
    assert_eq!(compact(&stmts[1]), "SELECT 1;");
    assert_eq!(p.stmt_kinds, [StmtKind::Select, StmtKind::Select]);
    let w = find(&stmts[0], K::WHERE_CLAUSE).unwrap();
    assert_eq!(
        w.children().map(|c| c.kind()).collect::<Vec<_>>(),
        [K::MISSING_EXPR]
    );
    assert_eq!(codes(&p), [E::ExpectedExpression]);
    assert_eq!(
        error_text(&p, text, E::ExpectedExpression).as_deref(),
        Some(";")
    );
    // The second statement alone is clean.
    assert!(stmts[1].descendants().all(|n| n.kind() != K::MISSING_EXPR));
}

#[test]
fn open_paren_closed_at_semicolon() {
    let text = "SELECT (1 + ; SELECT 2";
    let p = tolerant(text, pg());
    assert_lossless(&p, text);
    assert!(has_error(&p, E::ExpectedExpression), "{:?}", p.errors);
    assert!(has_error(&p, E::MissingRParen), "{:?}", p.errors);
    assert_eq!(error_text(&p, text, E::MissingRParen).as_deref(), Some(";"));
    let stmts: Vec<_> = root(&p).children().collect();
    assert_eq!(stmts.len(), 2);
    assert_eq!(compact(&stmts[0]), "SELECT (1 + ;");
    // The `;` closes the statement, not the parenthesis.
    let paren = find(&stmts[0], K::PAREN_EXPR).unwrap();
    assert_eq!(compact(&paren), "(1 +");
    assert_eq!(compact(&stmts[1]), "SELECT 2");
}

#[test]
fn reserved_keyword_as_identifier_is_error_but_remapped_in_tolerant() {
    let text = "SELECT select FROM t";
    for ctx in [pg(), mysql(), sqlite()] {
        let p = tolerant(text, ctx);
        assert_lossless(&p, text);
        assert_eq!(codes(&p), [E::ReservedWordAsIdentifier], "{:?}", ctx.id);
        assert_eq!(
            error_text(&p, text, E::ReservedWordAsIdentifier).as_deref(),
            Some("select")
        );
        let r = root(&p);
        let name = find(&r, K::NAME_REF).unwrap();
        let tok = name.first_token().unwrap();
        assert_eq!((tok.kind(), tok.text()), (K::IDENT, "select"));
        assert!(find(&r, K::FROM_CLAUSE).is_some());
        let s = strict(text, ctx);
        assert!(validate_strict(&s, &ctx).is_err());
    }
    // An unreserved keyword is a plain name (`SELECT name, type, value FROM settings`).
    let text = "SELECT name, type, value FROM settings";
    let p = strict(text, pg());
    assert_eq!(validate_strict(&p, &pg()), Ok(StmtKind::Select));
}

#[test]
fn trailing_comma_before_from_is_trailing_comma() {
    for text in [
        "SELECT a, b, FROM t",
        "SELECT a, b,",
        "SELECT (SELECT a, FROM t)",
    ] {
        for ctx in [pg(), mysql(), sqlite()] {
            let p = tolerant(text, ctx);
            assert_lossless(&p, text);
            let e = p
                .errors
                .iter()
                .find(|e| e.code == E::TrailingComma)
                .unwrap_or_else(|| panic!("{text}: {:?}", p.errors));
            // At the last comma.
            let comma = text.rfind(',').unwrap();
            assert_eq!(usize::from(e.range.start()), comma, "{text}");
            assert_eq!(&text[comma..usize::from(e.range.end())], ",");
            assert!(validate_strict(&strict(text, ctx), &ctx).is_err());
        }
    }
}

#[test]
fn recovery_sets_hold_alg11s_members() {
    for k in [
        kw::FROM,
        kw::WHERE,
        kw::GROUP,
        kw::HAVING,
        kw::ORDER,
        kw::LIMIT,
        kw::UNION,
    ] {
        assert!(recovery::CLAUSE_KWS.contains(k));
        assert!(recovery::EXPR_KWS.contains(k));
    }
    for k in [kw::THEN, kw::ELSE, kw::END, kw::WHEN, kw::AS] {
        assert!(recovery::EXPR_KWS.contains(k));
    }
    for t in [K::COMMA, K::R_PAREN, K::R_BRACK] {
        assert!(recovery::EXPR_TOKENS.contains(t));
    }
    for k in [
        kw::CONSTRAINT,
        kw::PRIMARY,
        kw::UNIQUE,
        kw::CHECK,
        kw::FOREIGN,
        kw::REFERENCES,
    ] {
        assert!(recovery::COLUMN_DEF_KWS.contains(k));
    }
    assert!(recovery::STATEMENT_KWS.contains(kw::SELECT));
    assert!(recovery::LIST_TOKENS.contains(K::COMMA));
}

#[test]
fn a_missing_from_item_leaves_an_empty_slot_for_completion() {
    let text = "SELECT * FROM ";
    let p = tolerant(text, pg());
    assert_lossless(&p, text);
    let from = find(&root(&p), K::FROM_CLAUSE).unwrap();
    assert_eq!(compact(&from), "FROM");
    assert_eq!(codes(&p), [E::ExpectedIdentifier]);
}

#[test]
fn unclosed_case_and_stray_closer() {
    let text = "SELECT CASE WHEN a THEN 1; SELECT 2";
    let p = tolerant(text, pg());
    assert_lossless(&p, text);
    assert!(has_error(&p, E::MissingEnd), "{:?}", p.errors);
    assert_eq!(root(&p).children().count(), 2);
    let text = "SELECT 1) FROM t; SELECT 2";
    let p = tolerant(text, pg());
    assert_lossless(&p, text);
    let stmts: Vec<_> = root(&p).children().collect();
    assert_eq!(stmts.len(), 2);
    // The leftover is one ERROR node inside the first statement.
    let err = find(&stmts[0], K::ERROR).unwrap();
    assert_eq!(compact(&err), ") FROM t");
    assert!(stmts[1].descendants().all(|n| n.kind() != K::ERROR));
}

#[test]
fn junk_inside_parentheses_is_skipped_to_the_closer() {
    let text = "SELECT (1 2 3) + 4 FROM t";
    let p = tolerant(text, pg());
    assert_lossless(&p, text);
    assert_eq!(codes(&p), [E::MissingRParen]);
    assert_eq!(sexpr(&target_expr(&p)), "+((1),4)");
    assert!(find(&root(&p), K::FROM_CLAUSE).is_some());
}

/// The seed statements the property mutates (clean in every dialect unless noted).
const SEEDS: &[&str] = &[
    "SELECT a, b FROM t WHERE a = 1",
    "SELECT DISTINCT a AS x FROM s.t y JOIN u ON y.a = u.a WHERE b IN (1, 2) ORDER BY 1 DESC",
    "SELECT count(*) FROM t GROUP BY a HAVING count(*) > 1 LIMIT 5",
    "SELECT CASE WHEN a THEN 1 ELSE 2 END FROM t",
    // ## m5-t15 (named exception): `char`, not `varchar` (MySQL casts to CHAR only).
    "SELECT CAST(a AS char(10)) FROM t WHERE b BETWEEN 1 AND 2",
    "SELECT 1 UNION ALL SELECT 2",
    "SELECT * FROM (SELECT a FROM t) AS x WHERE EXISTS (SELECT 1 FROM u)",
    "SELECT a FROM t LEFT JOIN u USING (a) WHERE c LIKE 'x%' AND d IS NOT NULL",
    "INSERT INTO t (a, b) VALUES (1, 2), (3, 4)",
    "INSERT INTO t SELECT a FROM u",
    "UPDATE t SET a = 1, b = b + 1 WHERE c = 2",
    "DELETE FROM t WHERE a IN (SELECT a FROM u)",
    "SELECT -a * (b + c) / d FROM t",
    "SELECT f(a, g(b)) FROM t WHERE NOT (a OR b)",
];

/// Tokens the property inserts.
const VOCAB: &[&str] = &[
    "SELECT", "FROM", "WHERE", "a", "1", ",", "(", ")", "+", "=", "AND", "OR", "NOT", "JOIN", "ON",
    "AS", "IN", "CASE", "END", "BETWEEN", "*", ";", "UNION", "'s'", "IS", "NULL", "ORDER", "BY",
    "GROUP", "LIMIT", "DROP", "VALUES", "SET", ".", "::",
];

#[derive(Debug, Clone)]
enum Edit {
    Delete(usize),
    Insert(usize, usize),
    Replace(usize, usize),
}

fn apply(seed: &str, edits: &[Edit]) -> String {
    let mut toks: Vec<String> = seed.split(' ').map(str::to_string).collect();
    for e in edits {
        if toks.is_empty() {
            break;
        }
        match *e {
            Edit::Delete(i) => {
                let i = i % toks.len();
                toks.remove(i);
            }
            Edit::Insert(i, v) => {
                let i = i % (toks.len() + 1);
                toks.insert(i, VOCAB[v % VOCAB.len()].to_string());
            }
            Edit::Replace(i, v) => {
                let i = i % toks.len();
                toks[i] = VOCAB[v % VOCAB.len()].to_string();
            }
        }
    }
    toks.join(" ")
}

fn edit() -> impl Strategy<Value = Edit> {
    prop_oneof![
        any::<usize>().prop_map(Edit::Delete),
        (any::<usize>(), any::<usize>()).prop_map(|(i, v)| Edit::Insert(i, v)),
        (any::<usize>(), any::<usize>()).prop_map(|(i, v)| Edit::Replace(i, v)),
    ]
}

/// The property behind Strict (alg/11 PARSE-02 step 4): whatever Tolerant mode had to repair,
/// Strict rejects. 10,000 generated statements (mutations of the seeds) in each of three
/// dialects: a Tolerant parse with at least one error means `validate_strict` of the Strict
/// parse is `Err`, and both trees are lossless.
#[test]
fn strict_rejects_every_repaired_tree() {
    let (repaired, accepted) = big(|| {
        let mut runner = TestRunner::new(Config {
            cases: 10_000,
            failure_persistence: None,
            ..Config::default()
        });
        let repaired = std::cell::Cell::new(0u32);
        let accepted = std::cell::Cell::new(0u32);
        let ctxs: [DialectCtx; 3] = [pg(), mysql(), sqlite()];
        runner
            .run(
                &(
                    0..SEEDS.len(),
                    prop::collection::vec(edit(), 0..4),
                    0..3usize,
                ),
                |(seed, edits, d)| {
                    let text = apply(SEEDS[seed], &edits);
                    let ctx = ctxs[d];
                    let t = parse_statement(&text, &ctx, ParseMode::Tolerant, Limits::EDITOR);
                    let s = parse_statement(&text, &ctx, ParseMode::Strict, Limits::EDITOR);
                    prop_assert!(root(&t).text() == text.as_str());
                    prop_assert!(root(&s).text() == text.as_str());
                    // Strict mode builds the same tree with the same errors.
                    prop_assert_eq!(&t.green, &s.green);
                    prop_assert_eq!(&t.errors, &s.errors);
                    let v = validate_strict(&s, &ctx);
                    if !t.errors.is_empty() {
                        repaired.set(repaired.get() + 1);
                        prop_assert!(v.is_err(), "{text}: {:?}", t.errors);
                    } else if v.is_ok() {
                        accepted.set(accepted.get() + 1);
                    }
                    Ok(())
                },
            )
            .unwrap();
        (repaired.get(), accepted.get())
    });
    // The generator reaches both sides.
    assert!(repaired > 1_000, "{repaired}");
    assert!(accepted > 1_000, "{accepted}");
}

#[test]
fn every_seed_is_clean_and_strict_accepts_it() {
    for seed in SEEDS {
        for ctx in [pg(), mysql(), sqlite()] {
            let p = strict(seed, ctx);
            assert!(p.errors.is_empty(), "{:?} {seed}: {:?}", ctx.id, p.errors);
            assert!(
                validate_strict(&p, &ctx).is_ok(),
                "{:?} {seed}: {:?}\n{}",
                ctx.id,
                validate_strict(&p, &ctx),
                dump(&root(&p))
            );
        }
    }
}
