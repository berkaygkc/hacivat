//! Completion (SQL-COMPL-01..05): context (Task 33a), keywords and providers (Task 33a),
//! aliases and verified insertion (Task 33b), JOIN/ON, ranking and the function catalog
//! (Task 34). Each submodule is its task's file.
//!
//! **Task 33a.** [`completions`] detects the context ([`context::detect`]), asks the providers
//! of every role the position has ([`providers`]), and orders the candidates. Task 33b's
//! `render_insertion` replaces the providers' plain insertion (re-resolution on a scratch
//! copy, qualification policies, keyword case settings).
//!
//! **Task 34.** After `JOIN` the join clauses of [`joins::join_candidates`] and after `ON` the
//! conditions of [`joins::on_candidates`] (SQL-COMPL-02) join the providers' items; in
//! `count(`'s first argument `*` is offered ([`functions::star_candidate`]); the function
//! provider reads the curated built-ins ([`functions`]); [`rank::rank`] orders everything
//! (SQL-COMPL-05: the match tiers, the step 3 scores, usage, the deterministic sort, the
//! preselection, at most `max_items` items, the prefilter of large candidate sets).
//!
//! **Never certain without cause.** A namespace, a column list, a function catalog or a
//! setting list the catalog does not know (`Unknown`) adds no item and makes the list
//! incomplete (`is_incomplete`, so the editor asks again once it loads); it is never an empty
//! "no tables". Nothing is offered from a resolution that is not `Found`.
//!
//! **Threads (R-M5-25).** A request runs as a parse-pool job (Task 36): the marker reparse runs
//! on that big stack, and a caller off a big stack hops to a big-stack thread for it. Every
//! read goes through the request's [`Analysis`]: a newer keystroke's write cancels it, and the
//! request answers `Err(Cancelled)`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use sql_sema::{Analysis, Cancelled, FileId};
use sql_text::{TextRange, TextSize};

use crate::Msg;

pub mod alias;
pub mod context;
pub mod functions;
pub mod insert;
pub mod joins;
pub mod keywords;
pub mod providers;
pub mod rank;

pub use context::{CompletionContext, detect};

/// What opened the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trigger {
    /// The explicit invoke command.
    Invoked,
    /// Typing an identifier character.
    Typing,
    /// A trigger character (`.`, space after a relation keyword, …).
    Character(char),
}

/// The settings completion reads (D-071, Task 1c's `[completion]` keys).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CompletionConfig {
    /// Offer relations right after a relation keyword (`FROM `, `JOIN `).
    pub after_relation_keyword: bool,
    /// The most items returned (the rest makes the list incomplete).
    pub max_items: usize,
    // ## m5-t33b
    /// How an accepted item is written: qualification, aliases, keyword case, the relations'
    /// suggestion scope (`completion.qualify.*`, `completion.aliases`,
    /// `completion.keyword_case`; SQL-COMPL-03/04).
    pub insertion: insert::InsertConfig,
    // ## m5-t34
    /// JOIN and ON inference (`completion.join_operand_order`, `completion.name_heuristics`,
    /// the alias mode, the profile's `[completion]` virtual-FK rules).
    pub joins: joins::JoinSettings,
    /// Accepted items, decayed (`completion.usage_ranking`; empty when it is off, history is
    /// off or the console is private, R-M5-15).
    pub usage: rank::UsageStats,
}

impl Default for CompletionConfig {
    fn default() -> Self {
        CompletionConfig {
            after_relation_keyword: true,
            max_items: 200,
            insertion: insert::InsertConfig::default(),
            joins: joins::JoinSettings::default(),
            usage: rank::UsageStats::default(),
        }
    }
}

/// What an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ItemKind {
    Keyword,
    Schema,
    Database,
    Table,
    View,
    Column,
    Alias,
    Cte,
    Function,
    Procedure,
    Type,
    Join,
    Parameter,
    Variable,
    // ## m5-t33a
    /// A server setting, a MySQL system variable or a SQLite `PRAGMA` name.
    Setting,
    /// A value: an enum label inside a string.
    Value,
}

/// How an item matched the typed prefix (alg/12 SQL-COMPL-05 step 2, best first; ## m5-t34).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MatchTier {
    /// The folded label equals the folded prefix.
    Exact,
    /// The folded label starts with it (an empty prefix matches everything here).
    Prefix,
    /// The starts of the label's words spell it (`ui` → `user_id`).
    WordPrefix,
    Substring,
    /// A subsequence.
    Fuzzy,
    /// Only the Turkish-tolerant, accent-insensitive key matches (`mus` → `müşteri`).
    Folded,
}

/// The text an accepted item inserts, and where the caret lands (an offset into `text`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InsertText {
    pub text: Arc<str>,
    pub caret: Option<TextSize>,
}

/// Which further typing keeps a result valid without a new request (UI-EDIT-16 step 6).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ValidFor {
    /// Identifier characters extending the prefix.
    IdentifierPrefix,
    /// Nothing: any edit re-requests.
    Nothing,
}

/// One completion item.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CompletionItem {
    pub label: Arc<str>,
    pub kind: ItemKind,
    pub detail: Option<Msg>,
    pub insert: InsertText,
    pub sort_score: i32,
    pub tier: MatchTier,
    pub preselect: bool,
    pub filter_key: Arc<str>,
}

/// A completion answer. `is_incomplete`: items are missing (the list was cut at `max_items`,
/// or a namespace, column list or catalog the position needs is not known yet), so further
/// typing asks again.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CompletionList {
    pub items: Vec<CompletionItem>,
    pub replace_range: TextRange,
    pub valid_for: ValidFor,
    pub is_incomplete: bool,
    // ## m5-t38 (named item, ADR 0010 `## m5-t33a-fr1`'s carry)
    /// The position names something no catalog list holds (a role, an index, a sequence) or a
    /// statement the grammar does not read: an empty list here is "No suggestions available
    /// here", never "Loading…".
    pub unavailable: bool,
}

/// One candidate a provider offers, before ranking.
#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    pub label: Arc<str>,
    pub kind: ItemKind,
    pub detail: Option<Msg>,
    /// The step 3 score beyond the match tier's base (role fit, scope, schema, …).
    pub bonus: i32,
    pub insert: InsertText,
    /// An insertion rendered only if the ranking keeps the item (## m5-t33b: a catalog relation
    /// or a scope column, whose re-resolution at the caret is the costly part).
    pub defer: Option<insert::Deferred>,
}

/// The completion items at `at` in `file` (module docs).
pub fn completions(
    a: &Analysis,
    file: FileId,
    at: TextSize,
    trigger: Trigger,
    cfg: &CompletionConfig,
) -> Result<CompletionList, Cancelled> {
    let none = CompletionList {
        items: Vec::new(),
        replace_range: TextRange::empty(at),
        valid_for: ValidFor::Nothing,
        is_incomplete: false,
        unavailable: false,
    };
    let Some(mut det) = context::detect_full(a, file, at, trigger)? else {
        return Ok(none);
    };
    // ## m5-t33b: how accepted items are written (`insert`, `alias`).
    det.insertion = cfg.insertion.clone();
    if trigger == Trigger::Character(' ')
        && !cfg.after_relation_keyword
        && det.ctx.role == context::Role::Relation
    {
        return Ok(none);
    }
    let mut out = providers::provide(a, file, &det)?;
    // ## m5-t34: the JOIN clauses, the ON conditions, `*` in `count(`.
    out.incomplete |= joins::join_candidates(a, file, &det, &cfg.joins, &mut out.candidates)?;
    out.incomplete |= joins::on_candidates(a, file, &det, &cfg.joins, &mut out.candidates)?;
    functions::star_candidate(&det, &mut out.candidates);
    let (items, cut) = rank::rank(
        &det.ctx.prefix,
        out.candidates,
        cfg.max_items,
        &cfg.usage,
        || a.is_large(file).map(|_| ()),
        |c| providers::render_deferred(&det, c),
    )?;
    let is_incomplete = out.incomplete || cut;
    Ok(CompletionList {
        items,
        replace_range: det.ctx.replace_range,
        valid_for: if is_incomplete {
            ValidFor::Nothing
        } else {
            ValidFor::IdentifierPrefix
        },
        is_incomplete,
        // ## m5-t38
        unavailable: out.unavailable,
    })
}

/// The kind order of the sort's last key (alg/12 SQL-COMPL-05 step 4).
fn kind_order(k: ItemKind) -> u8 {
    match k {
        ItemKind::Join => 0,
        ItemKind::Column => 1,
        ItemKind::Alias => 2,
        ItemKind::Cte => 3,
        ItemKind::Table => 4,
        ItemKind::View => 5,
        ItemKind::Function => 6,
        ItemKind::Procedure => 7,
        ItemKind::Type => 8,
        ItemKind::Schema => 9,
        ItemKind::Database => 10,
        ItemKind::Setting => 11,
        ItemKind::Value => 12,
        ItemKind::Parameter => 13,
        ItemKind::Variable => 14,
        ItemKind::Keyword => 15,
    }
}

// --- Test hook ------------------------------------------------------------------------------

static TRACE_PROBES: AtomicBool = AtomicBool::new(false);
static PROBE_THREADS: Mutex<Vec<(std::thread::ThreadId, bool)>> = Mutex::new(Vec::new());

/// Records where the marker reparse runs (`probe_reparse_runs_on_the_pool`): each probe adds
/// its thread and whether that thread has a big stack. No effect unless turned on.
#[doc(hidden)]
pub fn trace_probe_threads(on: bool) {
    TRACE_PROBES.store(on, Ordering::SeqCst);
}

/// The threads recorded since the last call.
#[doc(hidden)]
pub fn take_probe_threads() -> Vec<(std::thread::ThreadId, bool)> {
    std::mem::take(&mut *PROBE_THREADS.lock().unwrap_or_else(PoisonError::into_inner))
}

pub(crate) fn note_probe_thread() {
    if TRACE_PROBES.load(Ordering::SeqCst) {
        PROBE_THREADS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((std::thread::current().id(), sql_text::stack::on_big_stack()));
    }
}
