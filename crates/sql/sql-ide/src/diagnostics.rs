//! Diagnostics aggregation (Task 35; alg/25 UI-EDIT-18 steps 1, 3 and 7, PARSE-01 step 4): per
//! statement, our syntax errors ∪ libpg_query's first error (authoritative within that
//! statement) ∪ the certain misses (`resolve.missing-*`) ∪ lint, deduplicated by (range, code),
//! in a stable order, capped per document. `(code, args)` only: the app renders them with
//! Fluent ([`fluent_id`], [`message_args`]); SQL text and server messages are verbatim
//! [`DiagArg::Sql`] arguments, never message text (spec §3.4).
//!
//! **libpg_query** ([`PgFirstError`]). `sql-ide` has no edge to `sql-oracle-pg`; the app
//! implements the trait over the oracle's own thread at `OraclePriority::Diagnostics`,
//! coalesced per statement and dropped when stale (R-M5-28; `hacivat-sql-editor`, which T1a
//! gave the `sql-oracle-pg` edge for this, Tasks 36/39), off the Run path (R-M5-4). It is asked
//! only where its grammar is the server's ([`asks_pg_oracle`]: PostgreSQL with
//! `standard_conforming_strings` on) and only for statements without client-side substitutions
//! (psql `:name`, `?`, named parameters: the client rewrites those before the server parses).
//! Its verdict decides the statement's syntax (R-M5-6):
//! - **rejects** → its error (`parse.pg-oracle`, the message as the one `detail` argument, on
//!   the token its cursor names) replaces our syntax errors there; the statement's certain
//!   misses go too (a name over a statement the server cannot parse is not a fact about a
//!   statement that will run), and so do lint findings of rules that do not run on statements
//!   with syntax errors (`RuleMeta::accepts_error_nodes`);
//! - **accepts** → our syntax errors there are our grammar's gaps and are not shown (the
//!   parser's limit notes stay);
//! - **unavailable** (its own refusals, the thread) → ours stand;
//! - **stale** → the whole read is stale: `Err(Cancelled::PendingWrite)`, never a mix.
//!
//! **What the aggregation decides.**
//! - `parse.not-implemented` is never shown: it marks a statement head whose grammar Hacivat
//!   has not written (R-M5-10's other kinds), which is our gap and not the user's error.
//! - The parser's limits (`parse.too-deep`, `-too-many-tokens`, `-too-large`, `-parser-stuck`)
//!   are `Info`: the analysis stopped there; the SQL is not known to be wrong.
//! - R-M5-85: a lint "unknown relation/column" at the range of a `resolve.missing-*` of the same
//!   name is dropped (sema already does; kept here for every caller).
//! - Same (range, code): one item, the most severe (its fixes kept).
//! - Order: start, end, severity (most severe first), source, code, arguments.
//! - At most [`MAX_PER_DOCUMENT`] items per call (the editor draws as many, UI-EDIT-18 step 7):
//!   the most severe survive, then the earliest; [`DocDiagnostics::omitted`] counts the rest
//!   (the problems panel's "N more").
//!
//! **R-M5-13 (the editor's typing hold, Tasks 8/24).** The editor holds syntax errors in the
//! caret's statement; it tells them by source. Ours keep [`DiagSource::Parse`] and the oracle's
//! [`DiagSource::PgOracle`] ([`is_syntax`] is both: the app maps both to the editor's `Parse`
//! source); nothing here delays, merges or re-sources them, and an unchanged statement gives
//! the same items (same ranges, codes and arguments), so a shown error that repeats stays
//! drawn. Results are grouped by statement ([`StmtDiagnostics`]) for the editor's
//! per-statement pushes.

use std::cmp::Reverse;
use std::sync::Arc;

use smallvec::SmallVec;
use sql_dialect::{DialectCtx, DialectId};
use sql_sema::{Analysis, Cancelled, FileId};
use sql_syntax::{Diag, DiagArg, DiagSource, Severity, SyntaxKind, SyntaxNode, SyntaxToken};
use sql_text::{TextRange, TextSize};

/// The most items one call returns (UI-EDIT-18 step 7: the editor draws at most 1,000).
pub const MAX_PER_DOCUMENT: usize = 1_000;

/// libpg_query's first error in a statement (`DiagSource::PgOracle`; one argument, `detail`:
/// the server's message, verbatim).
pub const PG_ORACLE_CODE: &str = "parse.pg-oracle";

/// What libpg_query said about one statement, as the app's oracle job answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PgVerdict {
    /// The server's parser accepts the statement.
    Accepts,
    /// The server's parser rejects it: its message as libpg_query wrote it, and the byte offset
    /// into the statement's text its cursor names, when known.
    Rejects {
        message: Arc<str>,
        at: Option<TextSize>,
    },
    /// No answer that proves anything (the oracle's own refusals: a NUL, the size and nesting
    /// guards, the parser thread): our own errors stand.
    Unavailable,
    /// The job was dropped because the document moved on (`JobError::Stale` or `Superseded`):
    /// the read is stale.
    Stale,
}

/// One statement libpg_query is asked about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PgStatement<'a> {
    /// The statement's index in the file's editor-mode split (a coalescing key).
    pub index: u32,
    /// Its strict range in the document.
    pub range: TextRange,
    /// Its text, exactly as the document holds it.
    pub text: &'a str,
}

/// libpg_query's first error per statement (PARSE-01 step 4), as the app reaches it: a job at
/// `OraclePriority::Diagnostics` on the oracle's thread, coalesced per statement and dropped
/// when stale (R-M5-28). Called on the reader's thread (a parse-pool job); it may block there,
/// never on the UI thread.
pub trait PgFirstError {
    /// The verdict for `stmt`.
    fn first_error(&self, stmt: &PgStatement<'_>) -> PgVerdict;
}

/// Whether libpg_query's grammar is the server's for `d`: PostgreSQL with
/// `standard_conforming_strings` on (libpg_query reads strings so; the forks and a session with
/// it off keep our own errors, ADR 0010 `## m5-t46-fr1`).
pub fn asks_pg_oracle(d: &DialectCtx) -> bool {
    d.id == DialectId::Postgres && d.modes.standard_conforming_strings
}

/// Whether `d` is a syntax error (ours or libpg_query's): the editor's typing hold applies to
/// these (R-M5-13).
pub fn is_syntax(d: &Diag) -> bool {
    matches!(d.source, DiagSource::Parse | DiagSource::PgOracle)
}

/// The Fluent message id of a diagnostic or hover code: lint codes `lint.<rule id>` are
/// `lint-<rule id with . as ->` (Task 32); every other code `sql-<code with . as ->`
/// (`parse.expected-expression` → `sql-parse-expected-expression`, alg/25 UI-EDIT-18's i18n
/// note).
pub fn fluent_id(code: &str) -> String {
    let dashed = code.replace('.', "-");
    if code.starts_with("lint.") {
        dashed
    } else {
        format!("sql-{dashed}")
    }
}

/// Every code this module emits besides lint's (`sql_lint::rules::message_args` names those).
pub const CODES: [&str; 32] = [
    "parse.expected-expression",
    "parse.expected-identifier",
    "parse.expected-keyword",
    "parse.unexpected-token",
    "parse.missing-rparen",
    "parse.missing-end",
    "parse.missing-comma",
    "parse.trailing-comma",
    "parse.reserved-word-as-identifier",
    "parse.string-continuation-needs-newline",
    "parse.non-assoc-chain",
    "parse.lex-error",
    "parse.unsupported-feature",
    "parse.parser-stuck",
    "parse.too-deep",
    "parse.too-many-tokens",
    "parse.too-large",
    "parse.unknown",
    PG_ORACLE_CODE,
    "resolve.missing-relation",
    "resolve.missing-column",
    "resolve.missing-function",
    "resolve.missing-schema",
    "resolve.missing-database",
    "resolve.missing-type",
    "resolve.missing",
    // Never shown (module docs), listed so a caller that meets it can still render it.
    "parse.not-implemented",
    // ## m5-t35-r87 (R-M5-87).
    UNKNOWN_STATEMENT_CODE,
    NOT_CHECKED_CODE,
    // ## m5-t35-fr1 (R-M5-88); ## m5-t35-fr2 (I5): `parse.not-modelled` is shown as
    // `parse.not-checked` on a statement's first word, as itself elsewhere.
    VERSION_GATE_CODE,
    NOT_FULLY_CHECKED_CODE,
    NOT_MODELLED_CODE,
];

// ## m5-t35-fr1 ----------------------------------------------------------------------------------

/// `parse.version-gate` (R-M5-88): the construct needs a newer server than the one in force
/// (`Error`; arguments `product`, `version`).
pub const VERSION_GATE_CODE: &str = "parse.version-gate";
/// `parse.not-fully-checked` (fr1 I3): libpg_query accepts the statement but Hacivat's own
/// reading of it stopped somewhere, so its own checks (the lint's destructive rules among them)
/// did not all run (`Info`, at the first place ours stopped).
pub const NOT_FULLY_CHECKED_CODE: &str = "parse.not-fully-checked";
/// `parse.not-modelled` (R-M5-88; ## m5-t35-fr2 I5): a part of a statement this grammar does not
/// read, not its first word (`Info`, no arguments).
pub const NOT_MODELLED_CODE: &str = "parse.not-modelled";

/// The Fluent variable names of a code's message, in the order of the diagnostic's arguments
/// (the app passes argument `i` as variable `i`); `None` for a code this module does not emit
/// (lint codes: `sql_lint::rules::message_args`).
pub fn message_args(code: &str) -> Option<&'static [&'static str]> {
    Some(match code {
        "parse.expected-keyword" => &["keyword"],
        "parse.reserved-word-as-identifier" => &["name"],
        "parse.lex-error" => &["problem"],
        UNKNOWN_STATEMENT_CODE | NOT_CHECKED_CODE => &["word"],
        VERSION_GATE_CODE => &["product", "version"],
        PG_ORACLE_CODE => &["detail"],
        c if c.starts_with("resolve.missing") && CODES.contains(&c) => &["name"],
        c if c.starts_with("parse.") && CODES.contains(&c) => &[],
        _ => return None,
    })
}

/// The parser's limit codes: notes that the analysis stopped, `Info`.
fn is_limit(code: &str) -> bool {
    matches!(
        code,
        "parse.too-deep" | "parse.too-many-tokens" | "parse.too-large" | "parse.parser-stuck"
    )
}

/// One statement's aggregated diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StmtDiagnostics {
    pub index: u32,
    /// The statement's strict range in the document.
    pub range: TextRange,
    /// In order (module docs), document offsets.
    pub items: Vec<Diag>,
}

/// The diagnostics of the statements a request touched, and how many the cap left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocDiagnostics {
    /// In document order.
    pub statements: Vec<StmtDiagnostics>,
    /// Items past [`MAX_PER_DOCUMENT`] (the problems panel's "N more").
    pub omitted: usize,
}

impl DocDiagnostics {
    /// Every item, statement by statement.
    pub fn items(&self) -> impl Iterator<Item = &Diag> {
        self.statements.iter().flat_map(|s| s.items.iter())
    }

    /// Every item, statement by statement.
    pub fn into_items(self) -> Vec<Diag> {
        self.statements.into_iter().flat_map(|s| s.items).collect()
    }
}

/// libpg_query's part in one statement's aggregation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Oracle {
    /// Not asked (another dialect, a client substitution, no oracle) or no proof: ours stand.
    NotAsked,
    /// It accepts the statement: our syntax errors there are not shown.
    Accepts,
    /// Its error (a `parse.pg-oracle` diagnostic, document offsets) decides the statement.
    Rejects(Diag),
}

/// One statement's findings before aggregation (document offsets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StmtFindings {
    pub index: u32,
    pub range: TextRange,
    /// Its parse errors, certain misses and lint findings, in any order.
    pub own: Vec<Diag>,
    pub oracle: Oracle,
}

/// The diagnostics of `file` inside `range` without libpg_query (every dialect's own parse
/// errors stand), flattened.
pub fn diagnostics(a: &Analysis, file: FileId, range: TextRange) -> Result<Vec<Diag>, Cancelled> {
    Ok(diagnostics_with(a, file, range, None)?.into_items())
}

/// The diagnostics of the statements of `file` touching `range`, with libpg_query's first
/// error per statement when `pg` is given and the file's dialect asks it (module docs).
pub fn diagnostics_with(
    a: &Analysis,
    file: FileId,
    range: TextRange,
    pg: Option<&dyn PgFirstError>,
) -> Result<DocDiagnostics, Cancelled> {
    let ranges = a.statement_ranges(file)?;
    let picked: Vec<usize> = (0..ranges.len())
        .filter(|&i| touches(ranges[i], range))
        .collect();
    let (Some(&first), Some(&last)) = (picked.first(), picked.last()) else {
        return Ok(DocDiagnostics::default());
    };
    // One pass of each sema reader over the statements touched (each statement is one query
    // boundary there), then bucketed by statement.
    let span = TextRange::new(ranges[first].start(), ranges[last].end());
    let mut own = a.diagnostics(file, span)?;
    own.extend(a.lint(file, span)?);
    let mut buckets: Vec<Vec<Diag>> = vec![Vec::new(); picked.len()];
    let doc = a.text(file)?;
    for d in own {
        let i = picked
            .iter()
            .position(|&s| ranges[s].contains_range(d.range))
            .or_else(|| {
                picked
                    .iter()
                    .position(|&s| touches(ranges[s], TextRange::empty(d.range.start())))
            })
            .unwrap_or(0);
        buckets[i].push(d);
    }
    let dialect = a.dialect(file)?.map(|(d, _)| d);
    let ask = match (pg, &dialect) {
        (Some(pg), Some(d)) if asks_pg_oracle(d) => Some(pg),
        _ => None,
    };
    let text = match ask {
        Some(_) => doc.clone(),
        None => None,
    };
    let mut stmts = Vec::with_capacity(picked.len());
    for (k, &i) in picked.iter().enumerate() {
        let r = ranges[i];
        let oracle = match (ask, &text) {
            (Some(pg), Some(text)) => oracle_for(a, file, i as u32, r, text, pg)?,
            _ => Oracle::NotAsked,
        };
        let mut own = std::mem::take(&mut buckets[k]);
        // ## m5-t35-r87 (R-M5-87): statements whose head Hacivat does not read; ## m5-t35-fr2
        // (I5): then what the grammar does not read inside them (R-M5-88).
        let mut covered = Vec::new();
        let mut lead: Vec<(TextRange, String)> = Vec::new();
        if let Some(d) = dialect
            && let Some(p) = a.parse(file, i as u32)?
        {
            let root = p.root();
            if has_statement_table(d.id) {
                covered = unread_heads(&root, &d, p.range.start(), &mut own);
            }
            lead = significant(&root, 2)
                .into_iter()
                .map(|t| (t.text_range() + p.range.start(), t.text().to_owned()))
                .collect();
        }
        resolve_not_modelled(&mut own, &lead, &covered, dialect.as_ref());
        stmts.push(StmtFindings {
            index: i as u32,
            range: r,
            own,
            oracle,
        });
    }
    Ok(aggregate(stmts))
}

// ## m5-t35-r87 ----------------------------------------------------------------------------------

/// `parse.unknown-statement` (R-M5-87): the first word of a statement is no statement head of
/// the dialect (`Warning`: the server may still accept it).
pub const UNKNOWN_STATEMENT_CODE: &str = "parse.unknown-statement";
/// `parse.not-checked` (R-M5-87): a statement head the dialect has but Hacivat's grammar does
/// not read (`Info`).
pub const NOT_CHECKED_CODE: &str = "parse.not-checked";

/// The dialects whose parser has a statement table (its dispatch heads, Tasks 13-17) and a
/// keyword table.
fn has_statement_table(d: DialectId) -> bool {
    matches!(
        d,
        DialectId::Postgres
            | DialectId::PgWire(_)
            | DialectId::MySql
            | DialectId::MariaDb
            | DialectId::Sqlite
    )
}

/// R-M5-87: each top-level `UNKNOWN_STMT` of a statement's tree (statement offsets, shifted by
/// `base`; the parser reads every head it knows as its own statement node, so an
/// `UNKNOWN_STMT` is a head without a grammar row or one whose grammar is not written), on its
/// first word:
/// - a keyword of the dialect at its version (the dialect's keyword tables, ASCII-caseless) →
///   `parse.not-checked`, `Info`. The keyword tables carry no "starts a statement" mark and the
///   parser's dispatch rows do not list every statement the servers take (PostgreSQL `CLUSTER`
///   has no row): a keyword may head a real statement, so it is never called unknown;
/// - any other first word (`SELEC`, a name, a literal) → `parse.unknown-statement`, `Warning`.
///
/// Never for a mysql `DELIMITER` line read as SQL, a psql or sqlite3 command line (`\…`,
/// `.…`), or a statement behind a MySQL/MariaDB executable comment (`/*! … */`). PostgreSQL's
/// oracle overrides both (they are syntax items, `DiagSource::Parse`).
///
/// ## m5-t35-fr2: answers the document ranges of the `UNKNOWN_STMT`s that got an item (a
/// `parse.not-modelled` inside one is dropped: the head's item already says it). MySQL/MariaDB
/// `SHOW <word>` with a word that is no keyword is `parse.unknown-statement` on that word.
fn unread_heads(
    root: &SyntaxNode,
    d: &DialectCtx,
    base: TextSize,
    out: &mut Vec<Diag>,
) -> Vec<TextRange> {
    let mysql = matches!(d.id, DialectId::MySql | DialectId::MariaDb);
    let mut covered = Vec::new();
    for node in root
        .children()
        .filter(|n| n.kind() == SyntaxKind::UNKNOWN_STMT)
    {
        let range = node.text_range();
        let mut first = None;
        let mut executable = false;
        for t in root
            .descendants_with_tokens()
            .filter_map(|e| e.into_token())
        {
            if t.kind() == SyntaxKind::EXECUTABLE_COMMENT {
                executable = true;
            }
            if t.text_range().start() >= range.start() && !t.kind().is_trivia() {
                first = Some(t);
                break;
            }
        }
        let Some(word) = first else {
            continue;
        };
        let text = word.text();
        // fr1 minor: a MySQL/MariaDB compound statement's label (`lbl: BEGIN NOT ATOMIC …`,
        // `lbl: LOOP …`) and the `END …` tail the editor's split may leave of a labelled block
        // are no statement heads (MariaDB runs compound statements at top level).
        // ## m5-t35-fr2: only `label: BEGIN|LOOP|REPEAT|WHILE|FOR`, never `SELEC: 1`.
        let after: Vec<SyntaxToken> = std::iter::successors(word.next_token(), |t| t.next_token())
            .filter(|t| !t.kind().is_trivia())
            .take(2)
            .collect();
        let labelled = mysql
            && after.first().is_some_and(|t| t.text() == ":")
            && after.get(1).is_some_and(|t| {
                ["BEGIN", "LOOP", "REPEAT", "WHILE", "FOR"]
                    .iter()
                    .any(|w| t.text().eq_ignore_ascii_case(w))
            });
        if executable
            || labelled
            || text.starts_with('\\')
            || text.starts_with('.')
            || (mysql
                && (text.eq_ignore_ascii_case("DELIMITER") || text.eq_ignore_ascii_case("END")))
        {
            continue;
        }
        let keyword = is_keyword(d, text);
        // ## m5-t35-fr2: `SHOW <not a keyword>` names no SHOW form of the server.
        let (at, word_text, code, severity) = match after.first() {
            Some(second)
                if mysql
                    && text.eq_ignore_ascii_case("SHOW")
                    && !second.text().is_empty()
                    && !is_keyword(d, second.text()) =>
            {
                (
                    second.text_range(),
                    second.text(),
                    UNKNOWN_STATEMENT_CODE,
                    Severity::Warning,
                )
            }
            _ if keyword => (word.text_range(), text, NOT_CHECKED_CODE, Severity::Info),
            _ => (
                word.text_range(),
                text,
                UNKNOWN_STATEMENT_CODE,
                Severity::Warning,
            ),
        };
        out.push(Diag {
            range: at + base,
            severity,
            source: DiagSource::Parse,
            code: Arc::from(code),
            args: SmallVec::from_iter([DiagArg::Sql(Arc::from(word_text))]),
            fixes: SmallVec::new(),
        });
        covered.push(range + base);
    }
    covered
}

fn is_keyword(d: &DialectCtx, word: &str) -> bool {
    sql_dialect::keywords::keyword_lookup_at(d.id, d.version, word).is_some()
}

/// The first `n` significant tokens of a statement's tree.
fn significant(root: &SyntaxNode, n: usize) -> Vec<SyntaxToken> {
    root.descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia())
        .take(n)
        .collect()
}

/// ## m5-t35-fr2 (I5): sema's `parse.not-modelled` items of one statement (R-M5-88), all
/// `Info`: dropped inside an `UNKNOWN_STMT` whose head already has an item (`covered`); on the
/// statement's first word, R-M5-87's `parse.not-checked` with that word; on the word after
/// MySQL/MariaDB `SHOW` when it is no keyword, `parse.unknown-statement` (`Warning`);
/// anywhere else `parse.not-modelled` without arguments ("this part of the statement"). Never
/// an empty `word` (an item at the end of the text is `parse.not-modelled`).
fn resolve_not_modelled(
    own: &mut Vec<Diag>,
    lead: &[(TextRange, String)],
    covered: &[TextRange],
    dialect: Option<&DialectCtx>,
) {
    let mysql = dialect.is_some_and(|d| matches!(d.id, DialectId::MySql | DialectId::MariaDb));
    own.retain(|d| {
        &*d.code != NOT_MODELLED_CODE || !covered.iter().any(|c| c.contains_range(d.range))
    });
    for d in own.iter_mut().filter(|d| &*d.code == NOT_MODELLED_CODE) {
        d.severity = Severity::Info;
        let at = |i: usize| lead.get(i).filter(|(r, w)| *r == d.range && !w.is_empty());
        if let Some((_, w)) = at(0) {
            d.code = Arc::from(NOT_CHECKED_CODE);
            d.args = SmallVec::from_iter([DiagArg::Sql(Arc::from(w.as_str()))]);
        } else if let (true, Some((_, w)), Some(dctx)) = (
            mysql
                && lead
                    .first()
                    .is_some_and(|(_, w)| w.eq_ignore_ascii_case("SHOW")),
            at(1),
            dialect,
        ) && !is_keyword(dctx, w)
        {
            d.code = Arc::from(UNKNOWN_STATEMENT_CODE);
            d.severity = Severity::Warning;
            d.args = SmallVec::from_iter([DiagArg::Sql(Arc::from(w.as_str()))]);
        } else {
            d.args = SmallVec::new();
        }
    }
}

/// Whether two ranges touch (ends included), as sema's range readers select statements.
fn touches(a: TextRange, b: TextRange) -> bool {
    !(a.end() < b.start() || b.end() < a.start())
}

/// Asks libpg_query about statement `idx` (module docs: not for client substitutions).
fn oracle_for(
    a: &Analysis,
    file: FileId,
    idx: u32,
    range: TextRange,
    text: &str,
    pg: &dyn PgFirstError,
) -> Result<Oracle, Cancelled> {
    let Some(stmt_text) = text.get(usize::from(range.start())..usize::from(range.end())) else {
        return Ok(Oracle::NotAsked);
    };
    let Some(parse) = a.parse(file, idx)? else {
        return Ok(Oracle::NotAsked);
    };
    let root = parse.root();
    if has_client_substitution(&root) {
        return Ok(Oracle::NotAsked);
    }
    let verdict = pg.first_error(&PgStatement {
        index: idx,
        range,
        text: stmt_text,
    });
    Ok(match verdict {
        PgVerdict::Accepts => Oracle::Accepts,
        PgVerdict::Unavailable => Oracle::NotAsked,
        PgVerdict::Stale => return Err(Cancelled::PendingWrite),
        PgVerdict::Rejects { message, at } => Oracle::Rejects(Diag {
            range: oracle_range(&root, at, TextSize::of(stmt_text)) + range.start(),
            severity: Severity::Error,
            source: DiagSource::PgOracle,
            code: Arc::from(PG_ORACLE_CODE),
            args: SmallVec::from_iter([DiagArg::Sql(message)]),
            fixes: SmallVec::new(),
        }),
    })
}

/// A token the client replaces before the server parses the text (psql variables, `?`,
/// `:name` parameters): libpg_query would refuse what the server never sees.
fn has_client_substitution(root: &SyntaxNode) -> bool {
    root.descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .any(|t| {
            matches!(
                t.kind(),
                SyntaxKind::CLIENT_VAR | SyntaxKind::QUESTION_PARAM | SyntaxKind::NAMED_PARAM
            )
        })
}

/// Where libpg_query's error goes in the statement (statement offsets): the significant token
/// starting at its cursor; an empty range at a cursor elsewhere (clamped to the statement's
/// end); the whole statement without a cursor.
fn oracle_range(root: &SyntaxNode, at: Option<TextSize>, len: TextSize) -> TextRange {
    let Some(at) = at else {
        return TextRange::up_to(len);
    };
    let at = at.min(len);
    if at == len {
        return TextRange::empty(at);
    }
    match root.token_at_offset(at).right_biased() {
        Some(t) if !t.kind().is_trivia() && t.text_range().start() == at => t.text_range(),
        _ => TextRange::empty(at),
    }
}

/// Aggregates statements' findings (module docs): the oracle's verdict, the hidden and `Info`
/// parse codes, R-M5-85, deduplication by (range, code), order, and the per-document cap.
pub fn aggregate(stmts: Vec<StmtFindings>) -> DocDiagnostics {
    let mut out: Vec<StmtDiagnostics> = stmts.into_iter().map(merge_statement).collect();
    // The cap: the most severe survive, then the earliest (statement order, then item order).
    let total: usize = out.iter().map(|s| s.items.len()).sum();
    let mut omitted = 0;
    if total > MAX_PER_DOCUMENT {
        let mut keys: Vec<(Reverse<Severity>, usize, usize)> = out
            .iter()
            .enumerate()
            .flat_map(|(s, st)| {
                st.items
                    .iter()
                    .enumerate()
                    .map(move |(i, d)| (Reverse(d.severity), s, i))
            })
            .collect();
        keys.sort_unstable();
        let mut keep: Vec<Vec<bool>> = out.iter().map(|s| vec![false; s.items.len()]).collect();
        for &(_, s, i) in keys.iter().take(MAX_PER_DOCUMENT) {
            keep[s][i] = true;
        }
        for (st, keep) in out.iter_mut().zip(keep) {
            let mut k = keep.into_iter();
            st.items.retain(|_| k.next().unwrap_or(false));
        }
        omitted = total - MAX_PER_DOCUMENT;
    }
    DocDiagnostics {
        statements: out,
        omitted,
    }
}

/// One statement's aggregation (module docs).
fn merge_statement(s: StmtFindings) -> StmtDiagnostics {
    let StmtFindings {
        index,
        range,
        own,
        oracle,
    } = s;
    let mut items: Vec<Diag> = Vec::with_capacity(own.len() + 1);
    // fr1 I3: where libpg_query accepts, the first place our own reading stopped.
    let mut own_stopped: Option<TextRange> = None;
    for mut d in own {
        let accepts = matches!(oracle, Oracle::Accepts);
        if &*d.code == "parse.not-implemented" {
            if accepts {
                own_stopped.get_or_insert(d.range);
            }
            continue;
        }
        if d.source == DiagSource::Parse && is_limit(&d.code) {
            d.severity = Severity::Info;
        }
        let keep = match &oracle {
            Oracle::NotAsked => true,
            // Our syntax claims are the server grammar's to make; limit notes stay, and so do
            // version gates (fr1 I1: libpg_query reads PostgreSQL 18's grammar, so it accepts
            // what an older server in force refuses; a gate is only reported for a known older
            // server).
            Oracle::Accepts => {
                let keep = d.source != DiagSource::Parse
                    || is_limit(&d.code)
                    || &*d.code == VERSION_GATE_CODE;
                if !keep {
                    own_stopped.get_or_insert(d.range);
                }
                keep
            }
            Oracle::Rejects(_) => match d.source {
                DiagSource::Parse => is_limit(&d.code),
                DiagSource::Resolve => false,
                DiagSource::Lint => runs_on_errors(&d.code),
                _ => true,
            },
        };
        if keep {
            items.push(d);
        }
    }
    if let Oracle::Rejects(d) = oracle {
        items.push(d);
    }
    // fr1 I3: the server's grammar takes the statement, ours did not read all of it: the rules
    // that skip statements with syntax errors (the destructive lint among them) did not run.
    if let Some(at) = own_stopped {
        items.push(Diag {
            range: at,
            severity: Severity::Info,
            source: DiagSource::Parse,
            code: Arc::from(NOT_FULLY_CHECKED_CODE),
            args: SmallVec::new(),
            fixes: SmallVec::new(),
        });
    }
    // R-M5-85: one source per unknown name.
    let misses: Vec<(TextRange, Option<String>)> = items
        .iter()
        .filter(|d| d.code.starts_with("resolve.missing"))
        .map(|d| (d.range, name_key(&d.args)))
        .collect();
    if !misses.is_empty() {
        items.retain(|d| {
            !is_lint_unknown(&d.code)
                || !misses
                    .iter()
                    .any(|(r, n)| *r == d.range && *n == name_key(&d.args))
        });
    }
    // One item per (range, code): the most severe, first in order.
    items.sort_by(order);
    let mut deduped: Vec<Diag> = Vec::with_capacity(items.len());
    for d in items {
        let dup = deduped
            .iter()
            .rev()
            .take_while(|k| k.range == d.range)
            .any(|k| k.code == d.code);
        if !dup {
            deduped.push(d);
        }
    }
    StmtDiagnostics {
        index,
        range,
        items: deduped,
    }
}

/// The stable order: start, end, severity (most severe first), source, code, arguments.
fn order(a: &Diag, b: &Diag) -> std::cmp::Ordering {
    (
        a.range.start(),
        a.range.end(),
        Reverse(a.severity),
        a.source,
        &a.code,
    )
        .cmp(&(
            b.range.start(),
            b.range.end(),
            Reverse(b.severity),
            b.source,
            &b.code,
        ))
        .then_with(|| arg_key(&a.args).cmp(&arg_key(&b.args)))
}

fn arg_key(args: &[DiagArg]) -> Vec<(u8, String)> {
    args.iter()
        .map(|a| match a {
            DiagArg::Sql(s) => (0, s.to_string()),
            DiagArg::Int(i) => (1, format!("{i:020}")),
            DiagArg::Kind(k) => (2, format!("{k:?}")),
        })
        .collect()
}

/// Whether lint rule `code` (`lint.<id>`) also runs on statements with syntax errors.
fn runs_on_errors(code: &str) -> bool {
    let Some(id) = code.strip_prefix("lint.") else {
        return false;
    };
    sql_lint::rules::registry()
        .iter()
        .find(|r| r.meta().id == id)
        .is_some_and(|r| r.meta().accepts_error_nodes)
}

/// R-M5-85: lint's "unknown X" codes, which `resolve.missing-*` already reports.
fn is_lint_unknown(code: &str) -> bool {
    matches!(
        code,
        "lint.correctness.unknown-relation" | "lint.correctness.unknown-column"
    )
}

/// R-M5-85: a diagnostic's name argument without white space (`s . t` is `s.t`).
fn name_key(args: &[DiagArg]) -> Option<String> {
    match args.first()? {
        DiagArg::Sql(s) => Some(s.chars().filter(|c| !c.is_whitespace()).collect()),
        _ => None,
    }
}
