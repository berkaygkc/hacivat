//! The machine diagnostic of every SQL analysis (parse, resolve, lint, PG oracle, execution
//! errors): a range, a severity, a source and a `(code, args)` pair that the app renders with
//! Fluent (spec §3.4). No English text, no locale-dependent casing.

use std::sync::Arc;

use smallvec::SmallVec;
use sql_text::{TextEdit, TextRange};

/// How bad a diagnostic is (Hue Is Meaning: red errors, amber warnings, blue dotted info).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// Who produced a diagnostic; the app keeps one list per source (`DiagSource as usize`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum DiagSource {
    /// The own parser (Tolerant mode errors).
    Parse,
    /// libpg_query's first error (PARSE-01 step 4).
    PgOracle,
    /// Name resolution (`sql-resolve`).
    Resolve,
    /// A lint rule (`sql-lint`).
    Lint,
    /// A server error mapped onto the text after a run.
    Execution,
}

impl DiagSource {
    /// Every source, in `repr` order.
    pub const ALL: [DiagSource; 5] = [
        DiagSource::Parse,
        DiagSource::PgOracle,
        DiagSource::Resolve,
        DiagSource::Lint,
        DiagSource::Execution,
    ];
}

/// One argument of a diagnostic message. SQL text (identifiers, keywords, server messages)
/// travels verbatim and is never translated or re-cased.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DiagArg {
    /// SQL text: an identifier, keyword spelling or server message, verbatim.
    Sql(Arc<str>),
    /// A number.
    Int(i64),
    /// A syntax kind (rendered through its message id, e.g. for "expected …").
    Kind(crate::SyntaxKind),
}

/// A diagnostic: `code` is a stable machine id (`parse.expected-expression`,
/// `lint.correctness.missing-where`, …) the app maps to a Fluent message.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Diag {
    pub range: TextRange,
    pub severity: Severity,
    pub source: DiagSource,
    pub code: Arc<str>,
    pub args: SmallVec<[DiagArg; 2]>,
    /// The fixes offered (lint quick fixes, Task 31); a fix is applied only after verification
    /// (`sql_lint::apply_fixes`, FMT-02).
    pub fixes: SmallVec<[Fix; 1]>,
}

/// One quick fix: its label code (`lint-fix.<code>`) and the edits, over the original text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Fix {
    pub code: Arc<str>,
    pub edits: Vec<TextEdit>,
}
