//! The SQL language service of the console editor (UI-EDIT-11 L1, -21 source, -06 token oracle;
//! R-M3-8, R-M3-22; Task 24): each committed snapshot is analysed off the UI thread into a
//! `DocSnapshot`; highlighting is rebased through the editor's change log; the Run preview uses
//! only a snapshot at exactly the editor's version and shows a range as runnable only when Run
//! sends exactly that range.
//!
//! - [`SqlLanguageService`]: the editor's `LanguageService` (`service`), its per-document
//!   worker (`worker`), the highlight source (`highlight`), statement spans (`statements`),
//!   the preview (`preview`, [`preview_of`]) and the token oracle (`words`).
//! - [`RopeChunks`]: a snapshot's rope as the lexer's chunked input.
//! - [`effective_flavor`]: the client flavor a console's text is split with (never
//!   `ClientFlavor::None` on PostgreSQL).

// ## m3c-t44: the worker's relex timer for the real-app B3 bench (feature `bench` only).
#[cfg(feature = "bench")]
pub mod bench;
mod chunks;
// ## m4b-demofix-6 fix round 2 (R-DF-11)
mod fast;
// ## m3c-t32-fold
mod folds;
mod highlight;
mod preview;
mod service;
mod statements;
mod words;
mod worker;

pub use chunks::RopeChunks;
// ## m4b-demofix-6 fix round 2 (R-DF-11)
pub use fast::FAST_PREVIEW_CAP;
// ## m3c-t32-fold
pub use folds::folding_ranges;
pub use preview::{SYNC_SELECTION_LIMIT, points as exec_points, preview_of};
// ## m3b-t24-exec-ui (named exception: re-exports only)
pub use preview::{InsideChoice, RunPolicy, preview_with, run_policy};
// ## m5-t00a (PF-6): the band under an unknown SQL context (re-export only).
pub use preview::preview_alike;
// ## m5-t28
pub use preview::{preview_with_oracle, subquery_oracle_on};
pub use service::{SqlLanguageService, effective_flavor};
// ## m4b-demofix-6 fix round 4 (m6): `main` installs it after every other panic hook.
/// The statement spans of an analysis (the property tests read them without the executor).
#[doc(hidden)]
pub use statements::spans as statement_spans;
pub use worker::install_quiet_panic_hook;
// ## m5-t18: what the tests read of the worker's syntax (no trees); fix round 1: feature
// `test-support` only.
#[cfg(feature = "test-support")]
pub use worker::{SyntaxEvent, SyntaxItemSummary, SyntaxSummary, TRACE_LIMIT};

// ## m5-t01b-seams: M5's modules (stubs until their tasks; the service answers M5's requests
// with the editor's fail-closed defaults meanwhile).
mod catalog_bridge;
mod completion;
mod diagnostics;
mod exec_diagnostics;
mod format;
mod host;
// ## m5-t40-lint-config (named exception: public now)
pub mod lint_config;
// ## m5-t40-format: a test hook (a busy PG oracle).
#[doc(hidden)]
pub use format::OracleLoad;
mod origin;
mod status_lang;
mod usage;

// ## m5-t41: the status bar's language segments.
pub use status_lang::{CatalogSegment, LangSegments, ModeSegment, other_mode};

pub use origin::DocOrigin;
// ## m5-t39: the hover presenter the app implements, and the execution-error mapping.
pub use diagnostics::{DiagRead, Presenter};
#[doc(hidden)]
pub use diagnostics::{PgOracleHold, hold_pg_oracle};
pub use exec_diagnostics::{ExecEngine, ExecFailure, ServerPosition, error_range};
// ## m5-t42 (named exception): the Settings › Formatting preview and the `[format]` mapping.
pub mod format_preview;
// ## m5-t01b-seams (T1a fix round N6): the usage seam `hacivat-app` implements.
pub use usage::{NoUsage, UsageEntry, UsageScore, UsageSink};
// ## m5-t36: the analysis host, the catalog bridge's source and the service's host-side API.
pub use catalog_bridge::CatalogSource;
pub use host::{AnalysisHost, pool_threads};
#[doc(hidden)]
pub use host::{CompletionReader, DiagnosticsReader, HoverReader, ReaderProbe, Readers};
pub use service::{
    CompletionAnswer, CompletionAnswerReply, ConnectionBinding, HoverAnswer, HoverAnswerReply,
};
// ## m5-t38-completion: the `[completion]` settings as completion reads them.
pub use completion::completion_config;
