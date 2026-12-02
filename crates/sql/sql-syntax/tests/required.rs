//! M5 Task 3 fix round 1 (I1, I2; R-M5-26): the per-reading required-child metadata Strict
//! reads. A node meets its rule when one reading (node kinds, categories and token sets,
//! keywords included) is an **ordered** subsequence of its direct children; a placeholder never
//! satisfies a requirement.

mod support;

use sql_syntax::SyntaxKind as K;
use sql_syntax::{Req, SyntaxKind, ast, meets_requirements, required_alternatives};
use support::{T, build, k, kw, n, rules, ws};

fn meets(t: &T) -> bool {
    meets_requirements(&build(t))
}

fn qualified(name: &'static str) -> T {
    n(
        K::QUALIFIED_NAME,
        vec![n(K::NAME_REF, vec![k(K::IDENT, name)])],
    )
}

fn column(name: &'static str) -> T {
    n(K::COLUMN_REF, vec![qualified(name)])
}

fn select_1() -> T {
    n(
        K::SELECT_STMT,
        vec![n(
            K::SELECT_CORE,
            vec![kw("SELECT"), ws(), n(K::LITERAL, vec![k(K::NUMBER, "1")])],
        )],
    )
}

#[test]
fn explain_analyze_without_an_inner_statement_fails() {
    let options = || {
        n(
            K::EXPLAIN_OPTIONS,
            vec![n(K::EXPLAIN_FLAG, vec![kw("ANALYZE")])],
        )
    };
    assert!(!meets(&n(
        K::EXPLAIN_STMT,
        vec![kw("EXPLAIN"), ws(), options()]
    )));
    assert!(meets(&n(
        K::EXPLAIN_STMT,
        vec![kw("EXPLAIN"), ws(), options(), ws(), select_1()]
    )));
    // MySQL `DESCRIBE t`: the other reading.
    assert!(meets(&n(
        K::EXPLAIN_STMT,
        vec![kw("describe"), ws(), qualified("t")]
    )));
    // The keyword is required too.
    assert!(!meets(&n(K::EXPLAIN_STMT, vec![select_1()])));
}

#[test]
fn for_without_a_lock_strength_fails() {
    assert!(!meets(&n(K::LOCKING_CLAUSE, vec![kw("FOR")])));
    assert!(meets(&n(
        K::LOCKING_CLAUSE,
        vec![kw("FOR"), ws(), n(K::LOCK_STRENGTH, vec![kw("UPDATE")])]
    )));
    assert!(meets(&n(
        K::LOCKING_CLAUSE,
        vec![
            kw("LOCK"),
            ws(),
            kw("IN"),
            ws(),
            kw("SHARE"),
            ws(),
            kw("MODE")
        ]
    )));
    assert!(!meets(&n(
        K::LOCKING_CLAUSE,
        vec![kw("LOCK"), ws(), kw("IN"), ws(), kw("SHARE")]
    )));
}

#[test]
fn merge_action_readings_differ() {
    assert!(meets(&n(K::MERGE_ACTION, vec![kw("DELETE")])));
    assert!(meets(&n(
        K::MERGE_ACTION,
        vec![kw("DO"), ws(), kw("NOTHING")]
    )));
    // `UPDATE SET` without an item is not `DELETE`'s reading either.
    assert!(!meets(&n(
        K::MERGE_ACTION,
        vec![kw("UPDATE"), ws(), kw("SET")]
    )));
    let item = n(
        K::SET_ITEM,
        vec![
            qualified("a"),
            k(K::OP, "="),
            n(K::LITERAL, vec![k(K::NUMBER, "1")]),
        ],
    );
    assert!(meets(&n(
        K::MERGE_ACTION,
        vec![kw("UPDATE"), ws(), kw("SET"), ws(), item]
    )));
}

#[test]
fn is_distinct_from_without_its_right_operand_fails() {
    let base = |rest: Vec<T>| {
        let mut v = vec![column("a"), ws(), kw("IS"), ws()];
        v.extend(rest);
        n(K::IS_EXPR, v)
    };
    assert!(!meets(&base(vec![kw("DISTINCT"), ws(), kw("FROM")])));
    // A placeholder in the operand's place does not satisfy it either (I2).
    assert!(!meets(&base(vec![
        kw("DISTINCT"),
        ws(),
        kw("FROM"),
        ws(),
        n(K::MISSING_EXPR, vec![])
    ])));
    assert!(meets(&base(vec![
        kw("DISTINCT"),
        ws(),
        kw("FROM"),
        ws(),
        column("b")
    ])));
    assert!(meets(&base(vec![kw("NOT"), ws(), kw("NULL")])));
    assert!(!meets(&base(vec![kw("NOT")])));
}

#[test]
fn create_trigger_without_its_name_fails_by_order() {
    let trigger = |name: bool| {
        let mut v = vec![kw("CREATE"), ws(), kw("TRIGGER"), ws()];
        if name {
            v.extend([qualified("trg"), ws()]);
        }
        v.extend([
            n(K::TRIGGER_TIMING, vec![kw("BEFORE")]),
            ws(),
            n(K::TRIGGER_EVENT, vec![kw("INSERT")]),
            ws(),
            kw("ON"),
            ws(),
            qualified("t"),
            ws(),
            kw("FROM"),
            ws(),
            qualified("u"),
            ws(),
            n(K::TRIGGER_ACTION, vec![select_1()]),
        ]);
        n(K::CREATE_TRIGGER_STMT, v)
    };
    assert!(meets(&trigger(true)));
    // Two qualified names are present, but neither is before the timing: a multiset check
    // would pass this, the ordered one does not.
    assert!(!meets(&trigger(false)));
}

#[test]
fn placeholders_never_satisfy_a_requirement() {
    for p in [K::MISSING_EXPR, K::UNKNOWN_STMT, K::UNKNOWN_ALTER_ACTION] {
        assert!(p.is_placeholder(), "{p:?}");
    }
    assert!(!K::COLUMN_REF.is_placeholder() && !K::ERROR.is_placeholder());
    let where_ = |e: T| n(K::WHERE_CLAUSE, vec![kw("WHERE"), ws(), e]);
    assert!(!meets(&where_(n(K::MISSING_EXPR, vec![]))));
    assert!(meets(&where_(column("a"))));
    // EXPLAIN over an unknown statement: `Stmt` covers `UNKNOWN_STMT`, the placeholder does
    // not count.
    assert!(!meets(&n(
        K::EXPLAIN_STMT,
        vec![
            kw("EXPLAIN"),
            ws(),
            n(K::UNKNOWN_STMT, vec![k(K::WORD, "FOO")])
        ]
    )));
    // A keyword spelled by another token kind is not the keyword.
    assert!(!meets(&n(
        K::WHERE_CLAUSE,
        vec![k(K::IDENT, "WHERE"), column("a")]
    )));
    // No rule, no reading: `ERROR` and a statement declared ahead never meet requirements.
    assert!(!meets(&n(K::ERROR, vec![])));
    // ## m5-t14b (named exception): `COPY_STMT` has its rule; `CHECKPOINT_STMT` has none.
    assert!(!meets(&n(K::CHECKPOINT_STMT, vec![kw("CHECKPOINT")])));
    // Only optional parts: an empty reading.
    assert!(meets(&n(K::LITERAL, vec![k(K::NUMBER, "1")])));
}

#[test]
fn every_rule_has_its_readings() {
    let rule_nodes: Vec<SyntaxKind> = rules()
        .iter()
        .filter(|r| !r.is_enum())
        .map(|r| support::kind_named(&r.kind_name()).unwrap())
        .collect();
    for kind in &rule_nodes {
        let alts = required_alternatives(*kind);
        assert!(!alts.is_empty(), "{kind:?} has no reading");
        assert!(alts.len() <= 64, "{kind:?}");
        for a in alts {
            for r in *a {
                if let Req::Node(k) = r {
                    assert!(k.is_node() || k.is_category(), "{kind:?} requires {k:?}");
                    assert!(!k.is_placeholder(), "{kind:?} requires a placeholder");
                }
            }
        }
    }
    // Kinds without a rule have none.
    for k in [K::WORD, K::ERROR, K::EXPR, K::CHECKPOINT_STMT] {
        assert!(required_alternatives(k).is_empty(), "{k:?}");
    }
    // Every typed node has readings unless it is a statement declared ahead without a rule.
    for node in ast::NODES {
        assert_eq!(
            required_alternatives(node.kind).is_empty(),
            !rule_nodes.contains(&node.kind),
            "{}",
            node.name
        );
    }
    // The keyword is part of the reading.
    assert!(
        required_alternatives(K::WHERE_CLAUSE)
            .iter()
            .all(|a| matches!(a.first(), Some(Req::Token(t)) if t.keywords == ["WHERE"]))
    );
}
