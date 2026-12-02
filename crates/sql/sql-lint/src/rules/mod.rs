//! The v1 rules: correctness 1-10 (Task 31), the rest (Task 32). Each file is its task's.

pub mod correctness;
pub mod correctness_more;
pub mod destructive;
pub mod style;
pub mod suspicious;

// ## m5-t31-registry: the rules the engine runs, in priority order (when two fixes overlap the
// earlier rule's wins). Task 32 appends its modules' rules here.
use crate::engine::Rule;

// ## m5-t32-registry: rules 11-20 appended in SQL-LINT-02's order (rows 11-12, 13-16, 17-19,
// 20), and the names of each message's arguments.
use std::sync::OnceLock;

/// Every registered rule, in SQL-LINT-02's order (20 rules).
pub fn registry() -> &'static [&'static dyn Rule] {
    static ALL: OnceLock<Vec<&'static dyn Rule>> = OnceLock::new();
    ALL.get_or_init(|| {
        [
            correctness::RULES,
            correctness_more::RULES,
            destructive::RULES,
            suspicious::RULES,
            style::RULES,
        ]
        .concat()
    })
}

/// The Fluent variable names of a rule's (or a `meta.*` note's) message, in the order of the
/// diagnostic's arguments (`Diag::args`): the app passes argument `i` as variable `i`. `None`
/// for an id the engine does not know. The rule docs and `lint-<id>` messages use exactly these
/// (`tests/rules_rest.rs` checks the EN and TR catalogs).
pub fn message_args(id: &str) -> Option<&'static [&'static str]> {
    Some(match id {
        "correctness.unknown-relation" => &["name"],
        "correctness.unknown-column" => &["name"],
        "correctness.ambiguous-column" => &["name", "count"],
        "correctness.null-comparison" => &["operator"],
        "correctness.insert-values-count" => &["expected", "found"],
        "correctness.null-into-not-null" => &["column"],
        "correctness.insert-into-generated" => &["column"],
        "correctness.missing-group-by" => &["column"],
        "correctness.derived-table-alias" => &[],
        "correctness.set-op-column-count" => &["expected", "found"],
        "correctness.alias-in-where" => &["name"],
        "correctness.identifier-too-long" => &["name", "truncated"],
        "destructive.delete-without-where" => &["table"],
        "destructive.update-without-where" => &["table"],
        "destructive.always-true-where" => &["table"],
        "destructive.join-without-on" => &["table"],
        "suspicious.read-only-side-effect" => &["class"],
        "suspicious.unused-cte" => &["name"],
        "suspicious.implicit-cross-join" => &["item"],
        "style.identifier-needs-quoting" => &["name"],
        "meta.unused-suppression" => &["name"],
        "meta.unknown-rule" => &["name"],
        "meta.rule-budget" => &["rule"],
        _ => return None,
    })
}

/// Every fix code a rule may offer (`lint-fix-<code with . as ->` is its Fluent label).
pub const FIX_CODES: [&str; 6] = [
    crate::fix::IS_NULL,
    crate::fix::IS_NOT_NULL,
    crate::fix::QUALIFY,
    crate::fix::ADD_ALIAS,
    crate::fix::REMOVE_CTE,
    crate::fix::QUOTE,
];
