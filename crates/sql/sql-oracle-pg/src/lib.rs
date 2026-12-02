//! The PostgreSQL parser oracle over libpg_query (`pg_query =18.1.0`, vendored under
//! `third_party/pg_query` without protobuf regeneration; R-M3-1, P1).
//!
//! Task 1a shipped the build proof ([`version`], [`statement_count`]); Task 9 adds
//! [`split_with_parser`], the byte error cursors of [`PgError`] and the parser thread
//! ([`on_parser_stack`]). Every libpg_query call runs on that one 16 MiB-stack thread, after a
//! check that refuses brackets nested deeper than [`MAX_ORACLE_NESTING`] (R-M3-3, R-M3-35).
//! Every function here blocks its caller until that thread has run the call: never call one on
//! the UI thread. No `pg_query` type appears in this crate's public API, except the protobuf
//! module [`tree::pb`] that `sql-safety`'s PG backend walks (M3b, Task 9). Messages are the
//! server's English text, never translated.

// ## m3a-t01b-seams: the oracle's modules (Task 9 fills them; it may move `PgError`,
// `version` and `statement_count` into `error.rs` and `split.rs`, unchanged).
pub mod error;
pub mod split;
pub mod stack;

pub use split::split_with_parser;
pub use stack::{MAX_ORACLE_NESTING, on_parser_stack, on_parser_stack_at};
// ## m5-t01a-seams: job priorities (R-M5-28; Task 29) and the editor refinement oracle
// (Task 46; fail-closed stub).
pub use stack::OraclePriority;
// ## m5-t29: the fingerprint check at a job priority, for `sql-fmt`'s verification (no crate
// but the oracle and `sql-safety` names `tree`, `BackendOutsideOwner`).
pub use tree::{fingerprint_at, is_unavailable, over_a_limit, refused_by_guard};
pub mod split_check;

// ## m3a-t09-oracle-pg: Task 1a's items, moved into their modules.
pub use error::PgError;
pub use split::{statement_count, version};

// ## m3b-t01a-seams: the parse tree, scanner tokens and fingerprint for the PG classifier
// backend (Task 9); fail-closed stubs until then.
pub mod tree;

// ## m5-t19: libpg_query's statement summaries (node names and fields, no `pg_query` type) for
// Task 19's accept/reject and kind differential in `sql-testkit`.
pub mod summary;
