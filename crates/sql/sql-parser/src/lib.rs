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
//! - [`incremental`]: per-statement reparse and the shared green cache (Task 18).
//! - [`split_check`]: the own Strict parser as the editor's boundary-refinement oracle
//!   (Task 46).
//!
//! **Fail closed until Tasks 4b and 13-17 land (F31):** `parse_statement` runs the engine (Task
//! 4a), but every row of the statement dispatch is still `grammar::unknown_stmt`, so each
//! statement is an `UNKNOWN_STMT` (lossless) with `ParseErrorCode::NotImplemented` on its head,
//! and `validate_strict` answers `Err(StrictParseError::NotImplemented)` for it;
//! `parse_fragment` is one `ERROR` node with `NotImplemented`; `statement_head` is `None`.
//!
//! Salsa-free, tokio-free, l10n-free (§5.1 rule 3). Every call that parses runs on a thread with
//! [`pool::PARSER_STACK_BYTES`] (GC "Threading and stacks").

use smallvec::SmallVec;
use sql_dialect::{DialectCtx, KeywordId, lex_profile};
use sql_lexer::{LexState, lex};
use sql_syntax::{DiagArg, GreenNode, SqlLanguage, StmtKind, SyntaxKind};
use sql_text::{TextRange, TextSize};

// The engine (Task 4a) and the expression parser (Task 4b; empty until then).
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
// The dispatch tables are read by Task 4a's `statement()`; until then only their tests do.
#[allow(dead_code)]
mod grammar;
pub mod head;
pub mod incremental;
pub mod pool;
pub mod split_check;

pub use fragment::{Fragment, parse_fragment};
pub use head::{HeadArg, ParamMode, StmtHead, statement_head};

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
    /// The editor's bounds. `max_depth` stays 1000 only if `max_depth_fits_half_the_parser_stack`
    /// holds (R-M5-25, Tasks 4a/4b); otherwise ADR 0010 lowers it.
    pub const EDITOR: Limits = Limits {
        max_depth: 1000,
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
    /// A lexer error token (its own code is the lexer's).
    LexError,
    /// A construct the dialect or server version does not have.
    UnsupportedFeature,
    ParserStuck,
    TooDeep,
    TooManyTokens,
    TooLarge,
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

/// A lossless tree of one `root` node over every lexer token of `text`, with one
/// `NotImplemented` error over the whole text (the stubs' answer).
pub(crate) fn unparsed(text: &str, ctx: &DialectCtx, root: SyntaxKind) -> Parse {
    use rowan::Language;
    let raw = SqlLanguage::kind_to_raw;
    let mut b = rowan::GreenNodeBuilder::new();
    b.start_node(raw(root));
    match lex_profile(ctx) {
        Ok(profile) => {
            let l = lex(text, profile, ctx.modes, &LexState::Initial);
            for i in 0..l.len() {
                let r = l.range(i);
                let kind = SyntaxKind::from_token(l.kind(i)).unwrap_or(SyntaxKind::UNKNOWN);
                b.token(raw(kind), &text[r]);
            }
        }
        // No lexer for the dialect: the whole text is one unknown token (still lossless).
        Err(_) if !text.is_empty() => b.token(raw(SyntaxKind::UNKNOWN), text),
        Err(_) => {}
    }
    b.finish_node();
    let len = TextSize::try_from(text.len()).unwrap_or(TextSize::from(u32::MAX));
    Parse {
        green: b.finish(),
        errors: vec![SyntaxError {
            range: TextRange::up_to(len),
            code: ParseErrorCode::NotImplemented,
            args: SmallVec::new(),
        }],
        limits_hit: None,
        expected_at_marker: None,
        stmt_kinds: Vec::new(),
        classifier_unsupported: Vec::new(),
    }
}
