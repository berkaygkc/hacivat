//! The SQL corpora (`corpus/`: lexing cases, split fixtures, the D-011 CARET/SEL/CHOOSE
//! goldens) and the golden loader and runner (Task 13). Clean room: fixtures are the
//! Hacivat-authored SQL of `docs/research/datagrip/13-behavioral-test-corpus.md` §3.3;
//! expectations come from Hacivat's specs, never from DataGrip (ALG-TEST-01).

pub mod golden;

// ## m3a-t04-lexer
/// The lexer corpus and the helpers lexer tests share (Task 4).
pub mod lex;

// ## m3a-t08-split
/// The splitter corpora and their checker (Task 8).
pub mod split;

// ## m3b-t01a-seams (fix round 1, M6)
/// The PostgreSQL regression differential (Task 20), behind the `differential` feature.
#[cfg(feature = "differential")]
pub mod differential;

// ## m5-t19
/// The bucket arithmetic of the PostgreSQL accept/reject and kind differential (Task 19); its
/// runner is `differential::accept` (feature `differential`).
pub mod accept_rates;

// ## m5-t43-perf
/// The M5 perf gates' shared pieces: `HACIVAT_PERF`, percentiles, the `bench-ide:` result line,
/// the seed-schema statement generator and the 160k-column catalog (Task 43).
pub mod perf;
