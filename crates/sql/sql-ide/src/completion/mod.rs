//! Completion (SQL-COMPL-01..05): context (Task 33a), keywords and providers (Task 33a),
//! aliases and verified insertion (Task 33b), JOIN/ON, ranking and the function catalog
//! (Task 34). Each submodule is its task's file.
//!
//! **Task 33a.** [`completions`] detects the context ([`context::detect`]), asks the providers
//! of every role the position has ([`providers`]), and orders the candidates with the **base
//! ranking** below: alg/12 SQL-COMPL-05 steps 2-5 for the Exact and Prefix tiers on
//! ASCII-folded labels (an empty prefix matches everything in the Prefix tier), the additive
//! scores of step 3 that the providers know (role fit, scope, schema, CTE, NOT NULL in WHERE,
//! not yet mentioned in a select list), the deterministic sort of step 4, the preselection of
//! step 5, at most `max_items` items. Task 34's `rank` replaces [`base_rank`] (WordPrefix,
//! Substring, Fuzzy and the Turkish-tolerant Folded tier, usage, JOIN tiers, prefix indices);
//! Task 33b's `render_insertion` replaces the providers' plain insertion (re-resolution on a
//! scratch copy, qualification policies, keyword case settings).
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
}

impl Default for CompletionConfig {
    fn default() -> Self {
        CompletionConfig {
            after_relation_keyword: true,
            max_items: 200,
            insertion: insert::InsertConfig::default(),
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

/// How an item matched the typed prefix (UI-EDIT-16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MatchTier {
    Exact,
    Prefix,
    CaseInsensitivePrefix,
    WordBoundary,
    Fuzzy,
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
    let out = providers::provide(a, file, &det)?;
    let (items, cut) = base_rank(&det.ctx.prefix, out.candidates, cfg.max_items, |c| {
        providers::render_deferred(&det, c)
    });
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
    })
}

/// The ASCII-folded form a label is matched and ordered by (Task 34 adds the Unicode simple
/// lowercase and the Folded tier).
pub(crate) fn fold_label(s: &str) -> Arc<str> {
    Arc::from(s.to_ascii_lowercase())
}

/// The match tier of `label` for `prefix` (Exact or Prefix on folded labels; an empty prefix
/// is Prefix), or `None` when it does not match.
fn match_tier(folded_label: &str, folded_prefix: &str) -> Option<MatchTier> {
    if folded_prefix.is_empty() {
        Some(MatchTier::Prefix)
    } else if folded_label == folded_prefix {
        Some(MatchTier::Exact)
    } else if folded_label.starts_with(folded_prefix) {
        Some(MatchTier::Prefix)
    } else {
        None
    }
}

fn tier_base(t: MatchTier) -> i32 {
    match t {
        MatchTier::Exact => 1000,
        MatchTier::Prefix | MatchTier::CaseInsensitivePrefix => 800,
        MatchTier::WordBoundary => 600,
        MatchTier::Fuzzy => 200,
    }
}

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

/// The base ranking (module docs): filter by tier, score, sort by `(score desc, label length,
/// folded label, label, kind)`, preselect the first item when its tier is Exact or Prefix and
/// it leads the second by 50 or is alone, keep `max` items. Answers whether items were cut.
/// `render` gives each kept item its insertion (a deferred one is rendered only here); `false`
/// drops the item (## m5-t33b: no text names it at the caret, SQL-COMPL-04 step 4) and the
/// next one takes its slot; an item whose detail is `-unverified` is never preselected.
pub(crate) fn base_rank(
    prefix: &str,
    cands: Vec<Candidate>,
    max: usize,
    mut render: impl FnMut(&mut Candidate) -> bool,
) -> (Vec<CompletionItem>, bool) {
    let fp = fold_label(prefix);
    let mut ranked: Vec<(i32, MatchTier, Arc<str>, Candidate)> = cands
        .into_iter()
        .filter_map(|c| {
            let key = fold_label(&c.label);
            let tier = match_tier(&key, &fp)?;
            Some((tier_base(tier) + c.bonus, tier, key, c))
        })
        .collect();
    ranked.sort_by(|(sa, _, ka, a), (sb, _, kb, b)| {
        sb.cmp(sa)
            .then(a.label.len().cmp(&b.label.len()))
            .then_with(|| ka.cmp(kb))
            .then_with(|| a.label.cmp(&b.label))
            .then(kind_order(a.kind).cmp(&kind_order(b.kind)))
    });
    let lead = match ranked.as_slice() {
        [(_, t, ..)] => Some(*t),
        [(s1, t, ..), (s2, ..), ..] if s1 - s2 >= 50 => Some(*t),
        _ => None,
    };
    let preselect = lead.is_some_and(|t| t <= MatchTier::Prefix);
    // ## m5-t33b-fr1: a dropped item's slot is refilled from the ones after it; an unverified
    // insertion (`-unverified` detail) is never preselected.
    let mut items = Vec::with_capacity(max.min(ranked.len()));
    let mut cut = false;
    for (i, (score, tier, key, mut c)) in ranked.into_iter().enumerate() {
        if items.len() == max {
            cut = true;
            break;
        }
        if !render(&mut c) {
            continue;
        }
        let unverified = c
            .detail
            .as_ref()
            .is_some_and(|m| m.code.ends_with("-unverified"));
        items.push(CompletionItem {
            insert: c.insert,
            sort_score: score,
            label: c.label,
            kind: c.kind,
            detail: c.detail,
            tier,
            preselect: i == 0 && preselect && !unverified,
            filter_key: key,
        });
    }
    (items, cut)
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
