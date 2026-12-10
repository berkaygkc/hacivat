//! The own SQL parser (SQL-PARSE-02..04; M5 Task 1a seams).
//!
//! - [`parse_statement`]: one statement's text to a lossless green tree, in [`ParseMode`]
//!   `Tolerant` (the editor: always a tree, errors as data), `Strict` (the classifier: whatever
//!   Tolerant had to repair is rejected by [`validate_strict`]) or `Probe` (completion: the
//!   expected set at a marker), under [`Limits`].
//! - [`parse_fragment`] (M6's `ExprValidator`, P-2) and [`statement_head`] (M7's source edits,
//!   P-3).
//! - [`parser`], [`marker`], [`token_set`]: the event parser grammar rules are written against
//!   (Task 4a); [`limits`]: its guards; [`pool`]: the big-stack parse pool every parse runs on
//!   (R-M5-25).
//! - [`incremental`]: per-statement reparse (Task 18); [`green_cache`]: the shared green cache
//!   (R-M5-5).
//! - [`split_check`]: the own Strict parser as the editor's boundary-refinement oracle
//!   (Task 46).
//!
//! **Fail closed until Tasks 13-17 land (F31):** `parse_statement` runs the engine (Task 4a).
//! The `SELECT`, `(`, `INSERT`, `UPDATE` and `DELETE` rows of every dialect run Task 4b's ANSI
//! core grammar (`grammar::core`; whatever a dialect adds that the core does not read is an
//! error, so Strict rejects it); PostgreSQL's `SELECT`, `WITH`, `VALUES`, `TABLE` and `(` rows
//! run Task 13's query grammar (`grammar::pg`, ## m5-t13); MySQL's/MariaDB's query and DML rows
//! run Task 15's (`grammar::mysql`, ## m5-t15); every other row is still
//! `grammar::unknown_stmt`, so its
//! statement is an `UNKNOWN_STMT` (lossless) with `ParseErrorCode::NotImplemented` on its head,
//! and `validate_strict` answers `Err(StrictParseError::NotImplemented)` for it.
//! `parse_fragment` (Task 4b) reads one expression or one sort list, and [`validate_fragment`]
//! is its Strict check; `statement_head` is `None`.
//!
//! Salsa-free, tokio-free, l10n-free (§5.1 rule 3). Every call that parses runs on a thread with
//! [`pool::PARSER_STACK_BYTES`] (GC "Threading and stacks").

use smallvec::SmallVec;
use sql_dialect::{DialectCtx, KeywordId};
use sql_syntax::{DiagArg, GreenNode, StmtKind, SyntaxKind};
use sql_text::{TextRange, TextSize};

// The engine (Task 4a) and the expression parser (Task 4b).
mod build;
mod event;
mod expr;
pub mod fragment;
pub mod limits;
pub mod marker;
pub mod parser;
mod probe;
mod strict;
pub mod token_set;
// ## m5-t43-perf
mod word_filter;
// The dispatch tables (Task 4a) and the core grammar (Task 4b); some row fields and recovery
// sets are read only by the dialect grammars of Tasks 13-17 and by tests.
#[allow(dead_code)]
mod grammar;
// ## m5-t18: the green cache in its own module (re-exported by `incremental`).
pub mod green_cache;
pub mod head;
pub mod incremental;
pub mod pool;
pub mod split_check;

pub use fragment::{Fragment, parse_fragment, validate_fragment};
// ## m5-t04b: the recovery sets of the core grammar (alg/11 :128), for the dialect grammars.
pub use grammar::core::recovery;
pub use head::{HeadArg, ParamMode, StmtHead, statement_head};
// ## m5-t15: MySQL/MariaDB optimizer hints read from a tree (Task 26 reads `SET_VAR`).
pub use grammar::mysql::hints as mysql_hints;
// ## m5-t16: MySQL/MariaDB secret literal positions and SHOW kinds read from a tree.
pub use grammar::mysql::readers as mysql_readers;

// ## m5-t29 (forced edit, ADR 0010 `## m5-t29`): the parser's own reserved-word reading, for
// the keyword-case normaliser (SQL-FMT-03 step 1) and the formatter's verification.
/// Whether the dialect of `ctx` reserves `word` (ASCII case-insensitive), as the grammar reads
/// it: PostgreSQL's and MySQL's keyword tables carry the category; MariaDB reads its own
/// version-aware list and SQLite the keywords its grammar has no identifier fallback for
/// (their keyword tables mark every keyword reserved). A reserved word is never an unquoted
/// identifier, except after `.` where MySQL allows it.
pub fn is_reserved_word(ctx: &DialectCtx, word: &str) -> bool {
    grammar::core::reserved_word(ctx, word)
}

/// How a parse treats what it cannot read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParseMode {
    /// The editor: always a lossless tree; errors are data, recovery repairs.
    Tolerant,
    /// The classifier and M6/M7/M8: the tree [`validate_strict`] accepts or rejects.
    Strict,
    /// Completion: Tolerant, and the kinds tested at `marker` land in
    /// [`Parse::expected_at_marker`] (SQL-COMPL-01).
    Probe { marker: TextSize },
}

/// Hard bounds on one parse (alg/11 :109). A limit hit is never a panic: the rest of the
/// statement becomes one `ERROR` node and [`Parse::limits_hit`] says which limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Limits {
    /// Prefix recursion depth (parens, subqueries, `CASE`, function arguments).
    pub max_depth: u32,
    /// Lookaheads without progress before `ParserStuck`.
    pub max_steps: u32,
    /// Significant tokens.
    pub max_tokens: u32,
    /// Input bytes.
    pub max_bytes: u32,
}

impl Limits {
    /// The editor's bounds. `max_depth` is 768 (R-M5-64, ADR 0010 `m5-t04b-fr1`; alg/11's 1000
    /// did not leave the inline-nesting half of the parser stack free in debug builds for the
    /// heaviest one-nest-a-level shape): `max_depth_fits_half_the_parser_stack` holds it.
    pub const EDITOR: Limits = Limits {
        max_depth: 768,
        max_steps: 15_000_000,
        max_tokens: u32::MAX,
        max_bytes: u32::MAX,
    };
    /// Karagöz, MCP and the classifier (SQL-SAFE-02 pre-checks): input ≤ 1 MiB.
    pub const STRICT: Limits = Limits {
        max_depth: 256,
        max_steps: 2_000_000,
        max_tokens: 200_000,
        max_bytes: 1 << 20,
    };
}

/// Which limit a parse hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LimitKind {
    TooDeep,
    ParserStuck,
    TooManyTokens,
    TooLarge,
}

/// Why the parser reported an error (rendered by Fluent in the app, `parse.<code>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ParseErrorCode {
    /// The grammar for this input is not written yet (Task 1a's stubs).
    NotImplemented,
    ExpectedExpression,
    ExpectedIdentifier,
    ExpectedKeyword,
    UnexpectedToken,
    MissingRParen,
    MissingEnd,
    MissingComma,
    TrailingComma,
    ReservedWordAsIdentifier,
    StringContinuationNeedsNewline,
    /// ## m5-t04b: a second operator of a non-associative level (PostgreSQL `a < b < c`).
    NonAssocChain,
    /// A lexer error token (its own code is the lexer's).
    LexError,
    /// A construct the dialect does not have (or does not allow there). ## m5-t35-fr1
    /// (R-M5-88): a construct a newer server version has is [`ParseErrorCode::VersionGate`]; one
    /// the dialect has but this grammar does not read is [`ParseErrorCode::NotModelled`].
    UnsupportedFeature,
    ParserStuck,
    TooDeep,
    TooManyTokens,
    TooLarge,
    // ## m5-t35-fr1 (R-M5-88, named exception: Task 1a's enum; both still make Strict refuse)
    /// A construct the server version in force does not have yet (a known older server); its
    /// arguments are the product and the first version that has it (`[Sql("PostgreSQL"),
    /// Sql("15")]`).
    VersionGate,
    /// A statement, clause or subcommand the dialect has that this grammar does not read (the
    /// tree has no place for it): Tolerant reads past it, Strict refuses it (fail closed).
    NotModelled,
}

/// One parse error over a range.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SyntaxError {
    pub range: TextRange,
    pub code: ParseErrorCode,
    pub args: SmallVec<[DiagArg; 2]>,
}

/// What Probe mode saw tested at its marker (SQL-COMPL-01).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct ExpectedSet {
    pub kinds: Vec<SyntaxKind>,
    pub keywords: Vec<KeywordId>,
}

/// A parse: the lossless green tree and what went wrong.
///
/// The root is `SOURCE_FILE`; each statement is one child node, its `;` included (a bare `;` is
/// an empty statement, a token of the root). `errors` are sorted by range.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Parse {
    pub green: GreenNode,
    pub errors: Vec<SyntaxError>,
    pub limits_hit: Option<LimitKind>,
    pub expected_at_marker: Option<ExpectedSet>,
    /// The kind of each statement node, in order (Task 4a): what the statement rule answered,
    /// which `validate_strict` returns (a node kind alone cannot tell `INSERT` from `REPLACE`).
    pub stmt_kinds: Vec<StmtKind>,
    /// Constructs the grammar marked as unsupported by the classifier
    /// (`Parser::flag_classifier_unsupported`): Tolerant mode accepts them, Strict does not.
    pub classifier_unsupported: Vec<TextRange>,
}

/// Why [`validate_strict`] rejected a parse.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum StrictParseError {
    /// The Strict grammar for this input is not written yet (fail closed).
    NotImplemented,
    /// The tree holds an `ERROR` or `UNKNOWN_STMT` node.
    Unparsed { range: TextRange },
    /// A required child is missing (the generated metadata, Task 3).
    MissingChild {
        parent: SyntaxKind,
        range: TextRange,
    },
    /// A lexer error token.
    LexError { range: TextRange },
    /// A limit was hit.
    Limit(LimitKind),
    /// A dialect feature the classifier does not support (`classifier_unsupported`).
    ClassifierUnsupported { range: TextRange },
    /// Not exactly one statement.
    NotOneStatement,
}

/// Parses one statement's text (a text with several statements gives several statement nodes;
/// Strict accepts exactly one) through the dialect's statement dispatch (Task 4a). Callers hop
/// to the parse pool first (R-M5-25).
pub fn parse_statement(text: &str, ctx: &DialectCtx, mode: ParseMode, limits: Limits) -> Parse {
    parser::parse_with(text, ctx, mode, limits, parser::dispatch)
}

/// Whether `p` is a tree the Strict reader accepts, and its statement kind (Task 4a: whatever
/// Tolerant mode had to repair is rejected; see `strict`). Every head whose grammar is not
/// written yet answers `Err(NotImplemented)`, so every caller that needs Strict denies (F31).
pub fn validate_strict(p: &Parse, ctx: &DialectCtx) -> Result<StmtKind, StrictParseError> {
    strict::validate(p, ctx)
}
