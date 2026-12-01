//! The SQL lint engine and the v1 rules (SQL-LINT-01/02), salsa-free (R-M5-3): rules take a
//! [`LintCtx`] that `sql-sema` builds and wraps as its `lint(file, idx)` query.
//!
//! Owners: the engine, config, suppressions, fixes and rules 1-10 (Task 31); rules 11-20 and
//! their docs (Task 32).
//!
//! **Fail closed until then (F31):** [`lint_statement`] reports nothing; [`apply_fixes`] never
//! applies a fix (`Err(FixError::NotImplemented)`), so no unverified edit reaches the text.

mod config;
mod engine;
mod fix;
pub mod rules;
mod suppress;

pub use config::{LintConfig, RuleLevel};
pub use engine::{LintCtx, lint_statement};
pub use fix::{FixError, FixPick, apply_fixes};
