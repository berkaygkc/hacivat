//! `cargo xtask bench-ide [--check-budget]` (M5 Task 43): runs the M5 perf tests (`sql-parser`,
//! `sql-sema`, `sql-ide`, `sql-fmt`, `HACIVAT_PERF=1 … --ignored`, release) as subprocesses and
//! checks P1 (completion engine p95 < 20 ms on 1 MB) and the other engine budgets.
//!
//! ## m5-t01a-seams: a new command beside `bench-sql` (M3's SQL text benches) rather than an
//! extension of it: the M5 budgets and report rows are Task 43's own. Exit-2 stub until then.

use std::process::ExitCode;

pub fn run() -> ExitCode {
    crate::not_yet("bench-ide", "M5 Task 43")
}
