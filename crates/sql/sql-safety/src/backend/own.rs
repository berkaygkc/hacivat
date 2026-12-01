//! The own strict backend for MySQL, MariaDB and SQLite (Task 23): our Strict parser plus the
//! sqlparser second opinion, combined `MostDangerousOfAll { deny_if_any_fails: true }`
//! (R-M5-7), over the own-tree `VisitExhaustive` walk (R-M5-32). Not in `plan_for` before
//! Task 26 (the switch).
//!
//! **Stub (Task 1a):** every request is `Unknown` with `NotImplemented` (fail closed).

use crate::classify::{ClassifyCtx, unknown_report};
use crate::reason::ReasonCode;
use crate::report::SafetyReport;

/// The own backend's reading of `sql`: until Task 23, a pre-decided `Unknown` report.
pub fn classify_own(sql: &str, ctx: &ClassifyCtx) -> SafetyReport {
    unknown_report(sql, ctx, ReasonCode::NotImplemented)
}
