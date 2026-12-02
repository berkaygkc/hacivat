//! The salsa-free facade M8 calls (P-4): the touched objects of every statement of a text,
//! split, parsed in Strict mode and walked on a big-stack thread of the parse pool.
//!
//! **One entry per statement**, in text order; never an empty list for a statement it could not
//! read: a statement the splitter is not certain of, that Strict mode refuses (a parse error, an
//! opaque construct, a limit) or that holds a MySQL/MariaDB executable comment is
//! [`TouchedObjects::unknown_because`]. Names resolve through the **pinned** session only: once a
//! statement of the text may have changed the session or the catalog (its effects are not
//! [`StmtEffects::leaves_context_unchanged`], a client-encoding change included, or it was not
//! read), every later statement is unresolved and incomplete ([`IncompleteWhy::ContextChanged`]):
//! the text's own `SET search_path`, `USE`, `SET ROLE`, `SET NAMES` or DDL never steers
//! resolution. **R-M5-74 (amended):** the same holds once a statement is incomplete or may run
//! stored code (a write, whose triggers run; a read of a view, a foreign table or a relation of
//! unknown kind; a call; a non-exempt type used): a body may `SET search_path` or
//! `client_encoding`, so every later statement is unresolved and incomplete, qualified names
//! included.
//!
//! The text is read with `d.modes` as given (`sql_mode`, `standard_conforming_strings`): a
//! caller whose session modes are not known must not rely on the answer.

use sql_catalog::CatalogView;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_lexer::{LexState, TokenKind};
use sql_parser::pool::ParsePool;
use sql_parser::{Limits, ParseMode, StrictParseError, parse_statement, validate_strict};
use sql_split::splitter::{SplitStart, split_from};
use sql_split::{Item, SplitMode};
use sql_syntax::SyntaxNode;
use sql_syntax::ast::{AstNode, Stmt};
use sql_text::TextRange;

use crate::context::PinnedSession;
use crate::effects::{StmtEffects, mysql_like, stmt_effects_in, unpinned_ident_ctx};
use crate::touched::{
    IncompleteWhy, Pinning, TouchedAccess, TouchedKind, TouchedObjects, touched_in,
};

/// Why the facade could not answer at all.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TouchedError {
    /// The text is longer than Strict mode reads (`Limits::STRICT.max_bytes`).
    TooComplex,
    /// No big-stack thread could run the job, or the job panicked.
    PoolFailed,
}

/// One [`TouchedObjects`] per statement of `text` (ranges in `text`), resolved through `pinned`
/// and `cat`. The work runs on a big-stack thread (`ParsePool::run_blocking`: inline when the
/// caller is already on one).
pub fn touched_objects_for_text(
    text: &str,
    d: &DialectCtx,
    pinned: &PinnedSession,
    cat: Option<&dyn CatalogView>,
    pool: &ParsePool,
) -> Result<Vec<TouchedObjects>, TouchedError> {
    if text.len() > Limits::STRICT.max_bytes as usize {
        return Err(TouchedError::TooComplex);
    }
    pool.run_blocking(|| read_text(text, d, pinned, cat))
        .map_err(|_| TouchedError::PoolFailed)
}

fn read_text(
    text: &str,
    d: &DialectCtx,
    pinned: &PinnedSession,
    cat: Option<&dyn CatalogView>,
) -> Vec<TouchedObjects> {
    debug_assert!(sql_parser::pool::on_big_stack());
    let split = split_from(
        text,
        d,
        ClientFlavor::None,
        SplitMode::Execution,
        &SplitStart::default(),
    );
    let ident = cat.map_or_else(|| unpinned_ident_ctx(d.id), |c| c.ident_ctx().clone());
    // An executable comment the statements' own trees do not hold (between or around them)
    // is text the server runs: nothing in the text is certain then.
    let loose_exec_comment = mysql_like(d.id) && has_loose_exec_comment(text, d, &split.items);
    let mut changed = false;
    let mut out = Vec::new();
    for item in &split.items {
        let Item::Statement(s) = item else { continue };
        let r = s.strict;
        if loose_exec_comment {
            out.push(TouchedObjects::unknown_because(
                IncompleteWhy::ExecutableComment,
                Some(r),
            ));
            continue;
        }
        if !split.is_certain(s) {
            out.push(TouchedObjects::unknown_because(
                IncompleteWhy::AmbiguousBoundary,
                Some(r),
            ));
            changed = true;
            continue;
        }
        let Some(stmt_text) = text.get(usize::from(r.start())..usize::from(r.end())) else {
            out.push(TouchedObjects::unknown_because(
                IncompleteWhy::Unparsed,
                Some(r),
            ));
            changed = true;
            continue;
        };
        let p = parse_statement(stmt_text, d, ParseMode::Strict, Limits::STRICT);
        let node = match validate_strict(&p, d) {
            Ok(_) => SyntaxNode::new_root(p.green).first_child(),
            Err(e) => {
                let why = match e {
                    StrictParseError::Limit(_) => IncompleteWhy::TooComplex,
                    _ => IncompleteWhy::Unparsed,
                };
                out.push(TouchedObjects::unknown_because(why, Some(r)));
                changed = true;
                continue;
            }
        };
        let Some(stmt) = node.and_then(Stmt::cast) else {
            out.push(TouchedObjects::unknown_because(
                IncompleteWhy::Unparsed,
                Some(r),
            ));
            changed = true;
            continue;
        };
        let pinning = if changed {
            Pinning::Nothing
        } else {
            Pinning::Pinned
        };
        let touched = touched_in(stmt.syntax(), d, pinned, cat, pinning).shifted(r.start());
        let effects: StmtEffects = stmt_effects_in(&stmt, d, &ident);
        // R-M5-74 (amended, fix round 2): a statement that changes the session or the catalog,
        // that is incomplete, or that may run stored code (a trigger on a write, a view's or a
        // foreign table's read, a function, a type's I/O) may have changed `search_path` or
        // `client_encoding` from inside a body: nothing later resolves through the pinning.
        if !effects.leaves_context_unchanged() || may_run_stored_code(&touched) {
            changed = true;
        }
        out.push(touched);
    }
    out
}

/// Whether `text` holds an executable comment outside every statement's strict range.
fn has_loose_exec_comment(text: &str, d: &DialectCtx, items: &[Item]) -> bool {
    let Ok(profile) = sql_dialect::lex_profile(d) else {
        return text.contains("/*!") || text.contains("/*M!");
    };
    let lexed = sql_lexer::lex(text, profile, d.modes, &LexState::Initial);
    let strict: Vec<TextRange> = items
        .iter()
        .filter_map(Item::statement)
        .map(|s| s.strict)
        .collect();
    (0..lexed.len()).any(|i| {
        lexed.kind(i) == TokenKind::ExecutableComment && {
            let at = lexed.range(i);
            !strict.iter().any(|s| s.contains_range(at))
        }
    }) && matches!(d.id, DialectId::MySql | DialectId::MariaDb)
}

/// R-M5-74: whether a statement may run stored code that could change the session (a function
/// or trigger body may `SET search_path`): a write (triggers, rules), a read of a view, a
/// foreign table or a relation whose kind is not known, a call, a type used, or anything it
/// could not list.
fn may_run_stored_code(t: &TouchedObjects) -> bool {
    use sql_catalog::types::RelKind;
    !t.is_complete()
        || t.objects.iter().any(|o| match o.access {
            TouchedAccess::Write | TouchedAccess::Call | TouchedAccess::Use => true,
            TouchedAccess::Read => {
                o.kind != TouchedKind::Relation
                    || !matches!(
                        o.relation_kind,
                        Some(RelKind::Table | RelKind::Partitioned | RelKind::MaterializedView)
                    )
            }
            // A DDL statement's effects already end the pinning.
            TouchedAccess::Ddl => false,
        })
}
