//! The SQL lint engine and the v1 rules (SQL-LINT-01/02), salsa-free (R-M5-3): rules take a
//! [`LintCtx`] that `sql-sema` builds and wraps as its `lint(file, idx)` query.
//!
//! Owners: the engine, config, suppressions, fixes and rules 1-10 (Task 31); rules 11-20 and
//! their docs (Task 32).
//!
//! - [`lint_statement`]: the active rules over one statement (statement offsets; [`shifted`]
//!   moves a diagnostic to file offsets).
//! - [`apply_suppressions`]: the file's `-- hacivat-ignore…` comments over the file's
//!   diagnostics, with the `meta.*` notes.
//! - [`apply_fixes`] and [`fix_loop`]: only fixes of a rule's closed forms, verified with the
//!   formatter's checks (FMT-02; R-M5-77), are applied; anything else leaves the text unchanged.

mod config;
mod engine;
mod fix;
pub mod rules;
mod suppress;

pub use config::{LintConfig, RULE_BUDGET, RuleLevel};
pub use engine::{
    AnalysisLevel, FixSafety, LintCtx, Rule, RuleGroup, RuleMeta, Sink, lint_statement,
    lint_statement_with, rule_ids, rule_meta, shifted,
};
pub use fix::{
    FixEnv, FixError, FixLoop, FixPick, MAX_ROUNDS, apply_fixes, apply_fixes_in, fix_loop,
    fix_loop_in,
};
pub use suppress::apply_suppressions;
