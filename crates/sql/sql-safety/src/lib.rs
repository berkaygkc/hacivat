//! The SQL classifier (`alg/13` SQL-SAFE-01..07; M3b Task 1a seams).
//!
//! [`classify`] reads one request's text and answers a [`SafetyReport`]: per statement, the
//! effects it may have, its risk flags, the objects it touches, the destructive patterns it
//! holds and the reasons for any doubt. It is pure, synchronous and never panics; the caller
//! runs it on `hacivat-exec::classify_pool` (16 MiB stacks, R-M3-53). [`decide`] maps a report
//! to a verdict under a [`Profile`]; [`gate_class`] is the exec gate's view of one statement.
//!
//! Fail closed: every failure of [`classify`] (Task 14) is `Unknown` with a reason, and a
//! pre-decided report denies in every profile. `decide`, `gate_class` and `opens_write` are
//! Task 4's: an empty or unnamed effect set is `Unknown`, never a read. [`classify_units`]
//! classifies a run's units one at a time, and [`changes_context`] says when a unit may have
//! changed what later ones mean (ADR 0005 `m3b-t14`).
//!
//! Backends (## m5-t26, the switch): libpg_query through `sql-oracle-pg` for PostgreSQL (Task 9),
//! authoritative, with our Strict parse as a kind cross-check (R-M5-6); for MySQL, MariaDB and
//! SQLite our Strict parser with the `sqlparser` second opinion and the lexer pre-scan (Task 23,
//! R-M5-7). No `sqlparser` or `pg_query` type appears in this crate's public API.

// Crate-private: no backend type is public (R-M3-54).
mod backend;
pub mod classify;
// ## m4-t01c-core: `StmtReport.ddl` (Task 6 fills it; fail-closed stub until then).
mod ddl_effects;
pub mod destructive;
pub mod effects;
pub mod fingerprint;
pub mod functions;
pub mod gate_class;
pub mod limits;
pub mod policy;
pub mod reason;
pub mod report;
mod visit;

pub use classify::{
    CLASSIFIER_STACK_BYTES, ClassifyCtx, Expect, MAX_CLONING_WORK, MAX_JOIN_CHAIN,
    MAX_OPERATOR_CHAIN, carried_switches, changes_context, classify, classify_units,
    spawn_classifier_thread, unknown_report,
};
// ## m5-t00b-pass-one-context (named exception: M3's crate, the T12 re-review's n2)
pub use classify::{UnitsCarry, classify_units_carried};
// ## m5-t26: the pre-switch orchestration, a reference for R-M5-26's property and the nightly
// `classify_switch_monotone` fuzz target only (out of `plan_for`; Task 45 deletes it). Hidden:
// not an API, never a classifier.
#[doc(hidden)]
pub use classify::classify_interim_reference;
pub use destructive::{DestructiveKind, DestructiveReason};
pub use effects::{CoarseClass, EffectSet, RiskFlags};
pub use fingerprint::classified_hash;
pub use functions::{FnCatalog, FnLookup, denied_function_names, set_allowed};
pub use gate_class::{GateClass, gate_class, opens_write};
pub use limits::Limits;
pub use policy::{Actor, Decision, Profile, Verdict, decide};
pub use reason::{Reason, ReasonCode};
pub use report::{
    BackendVersion, Confidence, ObjectKind, ObjectRef, SafetyReport, SetTarget, StmtKind,
    StmtReport, TouchedObjects,
};
// ## m4-t01c-core
pub use report::{DdlAction, DdlEffect, DdlKind};

// ## m3b-t01a-seams (fix round 1, I1): the SQLite read-pragma list (Task 10) that Task 18's
// cross-crate equality test compares with the guard's.
pub mod pragmas;

pub use pragmas::sqlite_read_pragmas;

// ## m5-t01a-seams: the second opinion (the only way other crates reach `sqlparser`) and the
// statement views (## m5-t23: moved out of `interim.rs`).
pub mod second_opinion;
pub mod views;

// The own strict backend's harness entry (Task 23; `classify` runs the backend since Task 26).
// Hidden: a test hook, not an API; it takes and gives this crate's types only.
#[doc(hidden)]
pub use backend::own::classify_own as own_backend_classify;
// ## m5-t23: the own backend's test hooks (the combiner's stub, the walk's record, the PG
// cross-check). Hidden: not an API; no `sqlparser` type crosses them.
#[doc(hidden)]
pub use backend::own::hooks as own_backend_hooks;

// ## m3b-t10-interim (named exception in T1a's file): the interim backend's harness entry, for
// Task 10's tests and read corpus until Task 14's `classify` runs the backend. It takes and
// gives this crate's types only (R-M3-54).
// ## m3b-t14-orchestrator: kept, hidden, as a backend-only harness (no L0 limits, no pre-pass,
// no context rule): Task 10's tests and corpus pin the backend through it, and `tests/classify`
// proves `classify` is never more permissive. Production code calls `classify` only.
#[doc(hidden)]
pub use backend::interim::classify_interim;
// Fix round 1 (I2): the SAFE-07 constant-predicate rule every backend shares.
pub use destructive::{CmpOp, Predicate, always_true};
// ## m3b-t09-pg-backend (named exception, Task 1a's file): the PG backend's test hooks for
// `tests/pg_backend.rs` and `tests/pg_coverage.rs`. Hidden: not an API, and no `pg_query`
// type crosses them.
// ## m3b-t14-orchestrator: kept, hidden: the coverage hooks (visit counts, node variants, the
// statement table) have no other way in, and `classify_pg` is the backend-only harness
// `tests/classify` compares `classify` with.
#[doc(hidden)]
pub use backend::pg::hooks as pg_backend_hooks;
