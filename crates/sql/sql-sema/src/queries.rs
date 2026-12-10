//! The tracked queries (alg/11 SEM-01; crate-private).
//!
//! **Keys.** Context-free per-statement queries are keyed by the interned [`StmtText`] (dialect,
//! server version, lex modes and text), so identical statements share them across positions and
//! files: [`parse`], [`stmt_effects`] (plus the connection's `IdentCtx`), [`safety`]. **Every
//! context-dependent query is keyed by the statement's place in a file** (the tracked
//! [`StmtSlot`]: file and index, created by [`slots`] and deleted with its memos when the file
//! loses that statement) and reads its context explicitly, through [`contexts`]:
//! [`scopes`], [`resolve`], [`diagnostics`], [`lint`] (and [`ast_shape`], a projection). No
//! query that reads a catalog, a session or the file's earlier statements is keyed by statement
//! text alone, so two files (two connections, two dialects, Script and Playground) never share
//! a context.
//!
//! **Contexts** ([`contexts`], one pass per file): every distinct statement context (RES-04),
//! from `sql_resolve::ScriptFold`, with persistent overlay views; a statement's entry is
//! [`ctx_index`]. Readers that need the full context (deltas included) get
//! [`context_before`].
//!
//! **Projections that backdate** (early cutoff, alg/11 SEM-01 steps 2-4):
//! - [`split`] (ranges) → [`split_shape`] (ranges stripped): a pure move changes only `split`.
//! - [`stmt_at`]: the interned statement at an index; equal when that statement's text is.
//! - [`ast_shape`]: the statement's canonical tree; equal across comment and whitespace edits.
//! - [`script_effects`]: the effects that change anything; equal when no statement's effects
//!   changed (then [`contexts`] is not run again).
//! - [`effects_unknown_at`]: equal unless an unread effect appeared or vanished before it.
//! - [`scopes`]: equal when the lookups the statement made answer the same (a catalog refresh,
//!   or a DDL edit, that changed nothing the statement names).
//!
//! `resolve` reads only `ast_shape`, `scopes` and `effects_unknown_at`, so a comment edit, an
//! edit of another statement, or a catalog refresh that changes nothing it names does not run
//! it again; its answer has no ranges (one entry per name position, `crate::shape`).
//!
//! **Memory.** `parse`, `ast_shape`, `scopes` and `resolve` keep at most 512 values each (LRU,
//! applied at each new revision; `SqlDb::sweep`); empty effect and diagnostic lists share one
//! allocation.
//!
//! **Stacks (R-M5-25).** Every query that parses or walks a tree asserts a big stack in debug
//! builds: readers run on the parse pool, the host writes on its own big-stack thread.

use std::sync::Arc;

use smallvec::SmallVec;
use sql_catalog::lookup::{Lookup, UnknownReason};
use sql_catalog::types::{ColumnInfo, RelRef};
use sql_catalog::{CatOp, CatalogView, OverlayView, SearchPathEntry};
use sql_dialect::{ClientFlavor, DialectCtx};
use sql_ident::Ident;
use sql_ident::key::IdentCtx;
use sql_lint::{LintCtx, lint_statement};
use sql_parser::incremental::{GreenKey, viewport_only};
use sql_parser::{Limits, Parse, ParseErrorCode, ParseMode, SyntaxError, parse_statement};
use sql_resolve::{
    CatalogLookup, FnHit, NameKind, NoCatalog, PinnedSession, RelHit, RelationLookup, Resolution,
    ResolveMode, ScopeTree, ScriptFold, StmtContext, StmtEffects, build_scopes,
    client_command_effects, resolve_name, stmt_effects as read_effects, stmt_effects_in,
};
use sql_safety::{ClassifyCtx, Expect, SafetyReport, classify};
use sql_split::{ClientKind, SqlDocument};
use sql_syntax::ast::{AstNode, Stmt};
use sql_syntax::{
    Diag, DiagArg, DiagSource, NodeOrToken, Severity, SyntaxKind, SyntaxNode, SyntaxNodePtr,
};
use sql_text::TextRange;

use crate::QueryEvent;
use crate::db::{SemaDb, SourceFile, StmtSlot, StmtText};
use crate::shape::{AstShape, name_positions, path_of};

/// Debug builds check that a tree is parsed or walked on a big stack (R-M5-25).
fn assert_big_stack() {
    debug_assert!(
        sql_text::stack::on_big_stack(),
        "sql-sema parses and walks trees on a big-stack thread only (R-M5-25)"
    );
}

fn ran(db: &dyn SemaDb, query: &'static str, key: impl FnOnce() -> String) {
    let s = db.shared();
    if s.tracing.load(std::sync::atomic::Ordering::Relaxed) {
        s.record(QueryEvent::Ran { query, key: key() });
    }
}

fn at_key(db: &dyn SemaDb, file: SourceFile, idx: u32) -> String {
    format!("{}#{idx}", file.id(db).0)
}

// ------------------------------------------------------------------------------------------
// Split.

/// What a unit of the split is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum UnitKind {
    /// A statement.
    Stmt,
    /// A client command (psql `\c`, mysql `source`, sqlite3 `.open`, …): its effects come from
    /// `client_command_effects`.
    Client,
}

/// One unit of the editor-mode split: a statement (its strict range and text) or a client
/// command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnitAt {
    pub(crate) kind: UnitKind,
    pub(crate) range: TextRange,
    pub(crate) text: Arc<str>,
}

/// A file's split, with ranges.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SplitOut {
    pub(crate) units: Vec<UnitAt>,
    /// For each statement (in order), its index in `units`.
    pub(crate) stmts: Vec<u32>,
    pub(crate) bytes: usize,
    // ## m5-t33a-fr1 (named exception: Task 25's file): the pieces of the split that are not a
    // statement's strict text, for completion's statement-at-caret rule.
    pub(crate) segments: Vec<crate::Segment>,
}

/// The editor-mode split (SQL-SPLIT-02) of a file: what the M3 worker's `DocSnapshot` splits,
/// so the strict ranges (and the green-cache keys) are the worker's.
#[salsa::tracked(returns(clone))]
pub(crate) fn split(db: &dyn SemaDb, file: SourceFile) -> Arc<SplitOut> {
    ran(db, "split", || format!("{}", file.id(db).0));
    let text = file.text(db);
    let snap = document(db, file.id(db), &text, file.dialect(db), file.flavor(db));
    let split = snap.editor_split();
    let piece =
        |r: TextRange| Arc::<str>::from(&text[usize::from(r.start())..usize::from(r.end())]);
    let mut units = Vec::new();
    let mut stmts = Vec::new();
    let mut clients = split
        .client
        .iter()
        .filter(|c| c.kind == ClientKind::Command)
        .peekable();
    for st in split.statements() {
        while let Some(c) = clients.next_if(|c| c.range.start() < st.strict.start()) {
            units.push(UnitAt {
                kind: UnitKind::Client,
                range: c.range,
                text: piece(c.range),
            });
        }
        stmts.push(units.len() as u32);
        units.push(UnitAt {
            kind: UnitKind::Stmt,
            range: st.strict,
            text: piece(st.strict),
        });
    }
    for c in clients {
        units.push(UnitAt {
            kind: UnitKind::Client,
            range: c.range,
            text: piece(c.range),
        });
    }
    let mut segments = Vec::new();
    for item in &split.items {
        match item {
            sql_split::Item::Empty { range } => segments.push(crate::Segment {
                range: *range,
                kind: crate::SegmentKind::Terminator,
            }),
            sql_split::Item::Statement(st) => {
                if let Some(t) = st.terminator {
                    segments.push(crate::Segment {
                        range: t,
                        kind: crate::SegmentKind::Terminator,
                    });
                }
                if let Some(d) = st.copy_data {
                    let end = d.end.map_or(d.rows.end(), |e| e.end());
                    segments.push(crate::Segment {
                        range: TextRange::new(d.rows.start(), end.max(d.rows.start())),
                        kind: crate::SegmentKind::CopyData,
                    });
                }
            }
        }
    }
    segments.extend(split.client.iter().map(|c| crate::Segment {
        range: c.range,
        kind: crate::SegmentKind::Client,
    }));
    segments.sort_by_key(|s| (s.range.start(), s.range.end()));
    Arc::new(SplitOut {
        units,
        stmts,
        segments,
        bytes: text.len(),
    })
}

// ## m5-t43-perf
/// A file's last split document and the context it was split in.
pub(crate) struct LastDoc {
    ctx: DialectCtx,
    flavor: ClientFlavor,
    doc: SqlDocument,
}

/// The snapshot of `text` split in `ctx` and `flavor`: the file's last document with the change
/// applied when there is one in the same context (`SqlDocument::apply` relexes from the nearest
/// exact state and resplits a window around the change, answering what a document built from
/// the new text does), else a new document. The change is the text between the common prefix
/// and the common suffix of the two texts (on character boundaries). ADR 0010 `## m5-t43-perf`:
/// a keystroke in a 1 MB file no longer lexes and splits the whole file.
fn document(
    db: &dyn SemaDb,
    id: crate::FileId,
    text: &str,
    ctx: DialectCtx,
    flavor: ClientFlavor,
) -> sql_split::DocSnapshot {
    let docs = &db.shared().docs;
    let last = docs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&id);
    let doc = match last {
        Some(mut last) if last.ctx == ctx && last.flavor == flavor => {
            let edit = change(last.doc.text(), text);
            match edit {
                None => Some(last.doc),
                Some(edit) => last.doc.apply(&[edit]).ok().map(|_| last.doc),
            }
        }
        _ => None,
    };
    let doc = doc
        .filter(|d| d.text() == text)
        .unwrap_or_else(|| SqlDocument::new(String::from(text), ctx, flavor));
    let snap = doc.snapshot();
    docs.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(id, LastDoc { ctx, flavor, doc });
    snap
}

/// The single edit that turns `old` into `new`: the bytes between their common prefix and
/// their common suffix (the suffix not overlapping the prefix), both ends on character
/// boundaries of both texts; `None` when they are equal.
pub(crate) fn change(old: &str, new: &str) -> Option<sql_text::TextEdit> {
    if old == new {
        return None;
    }
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let mut p = common_prefix(a, b);
    let room = a.len().min(b.len()) - p;
    let mut s = common_prefix_rev(&a[a.len() - room..], &b[b.len() - room..]);
    while !(old.is_char_boundary(p) && new.is_char_boundary(p)) {
        p -= 1;
    }
    while !(old.is_char_boundary(a.len() - s) && new.is_char_boundary(b.len() - s)) {
        s -= 1;
    }
    let size = |n: usize| sql_text::TextSize::from(u32::try_from(n).unwrap_or(u32::MAX));
    Some(sql_text::TextEdit {
        delete: TextRange::new(size(p), size(a.len() - s)),
        insert: new[p..b.len() - s].to_owned(),
    })
}

/// How many leading bytes `a` and `b` share (blocks compared with `memcmp` first).
fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    const BLOCK: usize = 256;
    let n = a.len().min(b.len());
    let mut i = 0;
    while i + BLOCK <= n && a[i..i + BLOCK] == b[i..i + BLOCK] {
        i += BLOCK;
    }
    while i < n && a[i] == b[i] {
        i += 1;
    }
    i
}

/// How many trailing bytes `a` and `b` share.
fn common_prefix_rev(a: &[u8], b: &[u8]) -> usize {
    const BLOCK: usize = 256;
    let n = a.len().min(b.len());
    let (la, lb) = (a.len(), b.len());
    let mut i = 0;
    while i + BLOCK <= n && a[la - i - BLOCK..la - i] == b[lb - i - BLOCK..lb - i] {
        i += BLOCK;
    }
    while i < n && a[la - i - 1] == b[lb - i - 1] {
        i += 1;
    }
    i
}

/// A file's split without ranges.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ShapeOut {
    pub(crate) units: Vec<(UnitKind, Arc<str>)>,
    pub(crate) stmts: Vec<u32>,
}

/// [`split`] without ranges: equal after a pure move (alg/11 SEM-01 step 2).
#[salsa::tracked(returns(clone))]
pub(crate) fn split_shape(db: &dyn SemaDb, file: SourceFile) -> Arc<ShapeOut> {
    let s = split(db, file);
    Arc::new(ShapeOut {
        units: s.units.iter().map(|u| (u.kind, u.text.clone())).collect(),
        stmts: s.stmts.clone(),
    })
}

/// The interned statement at `idx` (`None` past the end).
#[salsa::tracked(returns(copy))]
pub(crate) fn stmt_at<'db>(db: &'db dyn SemaDb, slot: StmtSlot<'db>) -> Option<StmtText<'db>> {
    let (file, idx) = (slot.file(db), slot.idx(db));
    let shape = split_shape(db, file);
    let u = *shape.stmts.get(idx as usize)?;
    let (_, text) = &shape.units[u as usize];
    Some(StmtText::new(db, file.dialect(db), text.clone()))
}

/// Above this many statements sema works in the viewport-only tier (R-M5-82, which tightens
/// R-M5-16's 50,000 for analysis: salsa's bookkeeping is about 1.8 KB a statement, and the
/// alg/25 §2.1 budget is 64 MB).
pub(crate) const SEMA_LARGE_STATEMENTS: usize = 16_000;

/// Whether the file is large (R-M5-16, R-M5-82): the editor's reduced tier, more than 4 MiB
/// (`sql_parser::incremental::viewport_only`), or more than [`SEMA_LARGE_STATEMENTS`].
#[salsa::tracked(returns(copy))]
pub(crate) fn is_large(db: &dyn SemaDb, file: SourceFile) -> bool {
    let s = split(db, file);
    viewport_only(s.bytes, s.stmts.len(), file.settings(db).reduced_tier(db))
        || s.stmts.len() > SEMA_LARGE_STATEMENTS
}

/// How many statements the file has (a projection: an edit inside a statement keeps it).
#[salsa::tracked(returns(copy))]
pub(crate) fn stmt_count(db: &dyn SemaDb, file: SourceFile) -> u32 {
    split_shape(db, file).stmts.len() as u32
}

/// Every statement place of the file ([`StmtSlot`]), created here and only here: a place past
/// the end of the file (after an edit that removed statements, or a close) is deleted with its
/// memos when this runs again (## m5-t25-fr1, I1). Runs again only when the count changes; the
/// places that stay keep their identity (and memos).
#[salsa::tracked(returns(ref))]
pub(crate) fn slots<'db>(db: &'db dyn SemaDb, file: SourceFile) -> Vec<StmtSlot<'db>> {
    (0..stmt_count(db, file))
        .map(|idx| StmtSlot::new(db, file, idx))
        .collect()
}

/// The place of statement `idx` (`None` past the end).
pub(crate) fn slot_of<'db>(
    db: &'db dyn SemaDb,
    file: SourceFile,
    idx: u32,
) -> Option<StmtSlot<'db>> {
    slots(db, file).get(idx as usize).copied()
}

// ------------------------------------------------------------------------------------------
// Parse and shape.

/// A parse, compared by identity: a statement's parse runs again only after an LRU eviction,
/// and comparing green trees recurses (R-M5-54).
#[derive(Debug, Clone)]
pub(crate) struct ParsedStmt(pub(crate) Arc<Parse>);

impl PartialEq for ParsedStmt {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ParsedStmt {}

/// The Tolerant parse of one statement (SQL-PARSE-02) under `Limits::EDITOR`. **Reads the shared
/// green cache first** (R-M5-5) with the worker's key (`GreenKey::new(ctx, Tolerant,
/// Limits::EDITOR, strict text)`, ADR 0010 `## m5-t18` carry), so a statement the worker parsed
/// is never parsed again, and a parse here is cached for the worker. LRU 512.
///
/// One parse is not interruptible (the parser has no cancellation hook): a write waits for at
/// most one statement's parse, bounded by `Limits::EDITOR`.
#[salsa::tracked(returns(clone), lru = 512)]
pub(crate) fn parse<'db>(db: &'db dyn SemaDb, s: StmtText<'db>) -> ParsedStmt {
    assert_big_stack();
    let text = s.text(db);
    let ctx = s.ctx(db);
    ran(db, "parse", || text.to_string());
    let shared = db.shared();
    let key = GreenKey::new(&ctx, ParseMode::Tolerant, Limits::EDITOR, &text);
    if let Some(p) = shared.green.get(&key, &text) {
        shared
            .cache_hits
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return ParsedStmt(Arc::new(p));
    }
    db.unwind_if_revision_cancelled();
    let p = parse_statement(&text, &ctx, ParseMode::Tolerant, Limits::EDITOR);
    shared
        .parsed
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    shared.green.insert(key, &text, p.clone());
    ParsedStmt(Arc::new(p))
}

/// The trivia-free shape (`crate::shape`) of the statement at `idx`: equal across comment and
/// whitespace edits, and then identical to the old one (same text and ranges), so what was
/// built over it stays valid and the queries that read it backdate. Keyed by the statement's
/// place (a projection: the backdating compares this place's old and new shapes). LRU 512.
#[salsa::tracked(returns(clone), lru = 512)]
pub(crate) fn ast_shape<'db>(db: &'db dyn SemaDb, slot: StmtSlot<'db>) -> Option<AstShape> {
    let (file, idx) = (slot.file(db), slot.idx(db));
    ran(db, "ast_shape", || at_key(db, file, idx));
    at::stmt_at(db, file, idx).map(|s| AstShape::of(&parse(db, s).0.green))
}

/// The statement node of a parse root, when the root holds exactly one statement node (a root
/// the parser read as several statements is not one statement's tree: fail closed).
pub(crate) fn single_stmt(root: &SyntaxNode) -> Option<Stmt> {
    let mut nodes = root.children();
    let first = nodes.next()?;
    if nodes.next().is_some() {
        return None;
    }
    Stmt::cast(first)
}

// ------------------------------------------------------------------------------------------
// Effects and contexts.

/// One statement's effects (SQL-SEM-02) under the connection's identifier context (`None`: no
/// connection, keys that pin nothing server-dependent). A root that is not one statement's tree
/// has unknown effects.
#[salsa::tracked(returns(clone))]
pub(crate) fn stmt_effects<'db>(
    db: &'db dyn SemaDb,
    s: StmtText<'db>,
    ident: Option<IdentCtx>,
) -> Arc<StmtEffects> {
    assert_big_stack();
    ran(db, "stmt_effects", || s.text(db).to_string());
    let p = parse(db, s);
    let root = SyntaxNode::new_root(p.0.green.clone());
    let e = effects_of(&root, &s.ctx(db), ident.as_ref());
    if is_empty(&e) && e.undo.is_empty() {
        shared_empty_effects()
    } else {
        Arc::new(e)
    }
}

/// One shared value for the effects of the many statements that have none (every query and DML
/// statement): a memo then holds no allocation of its own.
fn shared_empty_effects() -> Arc<StmtEffects> {
    static EMPTY: std::sync::OnceLock<Arc<StmtEffects>> = std::sync::OnceLock::new();
    EMPTY
        .get_or_init(|| {
            Arc::new(StmtEffects {
                delta: Default::default(),
                undo: Default::default(),
                session: Vec::new(),
                txn: Vec::new(),
                unknown: false,
            })
        })
        .clone()
}

/// One shared empty diagnostics list.
fn no_diags() -> Arc<[Diag]> {
    static EMPTY: std::sync::OnceLock<Arc<[Diag]>> = std::sync::OnceLock::new();
    EMPTY.get_or_init(|| Arc::from(Vec::new())).clone()
}

fn effects_of(root: &SyntaxNode, d: &DialectCtx, ident: Option<&IdentCtx>) -> StmtEffects {
    match single_stmt(root) {
        Some(stmt) => match ident {
            Some(i) => stmt_effects_in(&stmt, d, i),
            None => read_effects(&stmt, d),
        },
        None => StmtEffects::unknown(),
    }
}

/// What a `CREATE TABLE IF NOT EXISTS` does once the catalog has answered for its table
/// (`if_not_exists`).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct IfNotExists {
    /// The table as written.
    path: Vec<Ident>,
    /// The effects of the same statement without `IF NOT EXISTS` (it creates the table).
    creates: Arc<StmtEffects>,
}

/// The effects of a file's units that change anything (in unit order, with their unit
/// indices), and each statement's unit index. A unit whose effects are empty (no catalog or
/// session change, no transaction control, nothing unknown: every query and DML statement) is
/// left out: folding it changes nothing, so the contexts cost one step per statement that does.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct EffectsOut {
    pub(crate) effects: Vec<Arc<StmtEffects>>,
    /// For each of `effects`, the catalog's other reading of a `CREATE TABLE IF NOT EXISTS`.
    pub(crate) if_not_exists: Vec<Option<Arc<IfNotExists>>>,
    pub(crate) units: Vec<u32>,
    pub(crate) stmts: Vec<u32>,
}

/// Whether folding `e` changes nothing (`fold_effects` skips an empty delta, and the search
/// path it recomputes is the same).
fn is_empty(e: &StmtEffects) -> bool {
    !e.unknown && e.delta.is_empty() && e.session.is_empty() && e.txn.is_empty()
}

/// The connection's catalog view, if the file has a connection.
pub(crate) fn base_view(db: &dyn SemaDb, file: SourceFile) -> Option<Arc<dyn CatalogView>> {
    file.settings(db)
        .connection(db)
        .map(|c| c.catalog.view(db).0)
}

fn ident_of(db: &dyn SemaDb, file: SourceFile) -> Option<IdentCtx> {
    base_view(db, file).map(|v| v.ident_ctx().clone())
}

/// The effects of every unit of the file, in order (Script mode reads them). A statement is read
/// with the connection's `IdentCtx` (ADR 0010 `## m5-t22` carry: `stmt_effects_in` with the
/// snapshot's); a client command with `client_command_effects`.
#[salsa::tracked(returns(clone))]
pub(crate) fn script_effects(db: &dyn SemaDb, file: SourceFile) -> Arc<EffectsOut> {
    ran(db, "script_effects", || format!("{}", file.id(db).0));
    let shape = split_shape(db, file);
    let ident = ident_of(db, file);
    let flavor = file.flavor(db);
    let d = file.dialect(db);
    let mut out = EffectsOut {
        effects: Vec::new(),
        if_not_exists: Vec::new(),
        units: Vec::new(),
        stmts: shape.stmts.clone(),
    };
    for (i, (kind, text)) in shape.units.iter().enumerate() {
        if i % 256 == 255 {
            db.unwind_if_revision_cancelled();
        }
        let (e, alt) = match kind {
            UnitKind::Stmt => {
                let s = StmtText::new(db, d, text.clone());
                let e = stmt_effects(db, s, ident.clone());
                let alt = stmt_if_not_exists(db, s, ident.clone());
                (e, alt)
            }
            UnitKind::Client => (Arc::new(client_command_effects(text, flavor)), None),
        };
        if !is_empty(&e) {
            out.effects.push(e);
            out.if_not_exists.push(alt);
            out.units.push(i as u32);
        }
    }
    Arc::new(out)
}

// ## m5-t43-perf
/// [`if_not_exists`] of one statement, memoized like [`stmt_effects`] (same key): before, every
/// run of [`script_effects`] (every edit that changes a statement's text, in Script mode)
/// parsed each `CREATE TABLE … IF NOT EXISTS` of the file again and read its effects a second
/// time.
#[salsa::tracked(returns(clone))]
pub(crate) fn stmt_if_not_exists<'db>(
    db: &'db dyn SemaDb,
    s: StmtText<'db>,
    ident: Option<IdentCtx>,
) -> Option<Arc<IfNotExists>> {
    let e = stmt_effects(db, s, ident.clone());
    if_not_exists(db, s, &e, ident.as_ref())
}

/// `CREATE TABLE [schema.]t IF NOT EXISTS (…)` (not temporary, no `ON COMMIT`), which the
/// catalog-free reading leaves unknown (`## m5-t22`: "IF NOT EXISTS over a table the fold cannot
/// see"; the `## m5-t22` carry: T25 reads it with the catalog). Here: the table as written and
/// the effects of the same tree without `IF NOT EXISTS`; [`contexts`] picks the reading.
fn if_not_exists(
    db: &dyn SemaDb,
    s: StmtText<'_>,
    read: &StmtEffects,
    ident: Option<&IdentCtx>,
) -> Option<Arc<IfNotExists>> {
    // Only the catalog-free reading's answer for it (`Drop` + `UnknownScope` of the table, nothing
    // else) is looked at: other statements never reach the tree here.
    let ops = &read.delta.0;
    let only_unknown_relation = !read.unknown
        && read.session.is_empty()
        && read.txn.is_empty()
        && ops
            .iter()
            .any(|op| matches!(op, CatOp::UnknownScope { .. }))
        && ops
            .iter()
            .all(|op| matches!(op, CatOp::UnknownScope { .. } | CatOp::Drop { .. }));
    if !only_unknown_relation {
        return None;
    }
    let ident = ident?;
    let p = parse(db, s);
    let root = SyntaxNode::new_root(p.0.green.clone());
    let stmt = single_stmt(&root)?;
    let create = stmt.syntax();
    if create.kind() != SyntaxKind::CREATE_TABLE_STMT {
        return None;
    }
    let ine = create
        .children()
        .find(|c| c.kind() == SyntaxKind::IF_NOT_EXISTS)?;
    let temporary = create
        .children_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .any(|t| {
            matches!(t.kind(), SyntaxKind::WORD | SyntaxKind::IDENT)
                && (t.text().eq_ignore_ascii_case("TEMP")
                    || t.text().eq_ignore_ascii_case("TEMPORARY"))
        });
    if temporary
        || create
            .children()
            .any(|c| c.kind() == SyntaxKind::ON_COMMIT_CLAUSE)
    {
        return None;
    }
    let d = s.ctx(db);
    let q = create
        .children()
        .find_map(sql_syntax::ast::QualifiedName::cast)?;
    let path = path_of(d.id, &q)?;
    let stripped = create.green().remove_child(ine.index());
    let new_root = SyntaxNode::new_root(create.replace_with(stripped));
    Some(Arc::new(IfNotExists {
        path,
        creates: Arc::new(effects_of(&new_root, &d, Some(ident))),
    }))
}

/// The catalog's reading of a `CREATE TABLE IF NOT EXISTS`, against the context before it:
/// - the table is certainly `Missing` → the statement creates it;
/// - a schema-qualified table is `Found` → the statement changes nothing;
/// - anything else (`Unknown`, an unqualified `Found` that may stand in a later schema of the
///   search path) → `None`: the unknown reading stands.
fn read_if_not_exists(alt: &IfNotExists, entry: &CtxEntry) -> Option<Arc<StmtEffects>> {
    let view = entry.view.as_ref()?;
    match CatalogLookup::overlay(view, &entry.light).relation(&alt.path) {
        Lookup::Missing(_) => Some(alt.creates.clone()),
        Lookup::Found(_) if alt.path.len() >= 2 => Some(Arc::new(StmtEffects {
            delta: Default::default(),
            undo: Default::default(),
            session: Vec::new(),
            txn: Vec::new(),
            unknown: false,
        })),
        _ => None,
    }
}

/// The context a file's first statement sees: its connection's pinned session (the catalog's
/// search order when the session's is unknown), or nothing known without a connection.
#[salsa::tracked(returns(clone))]
pub(crate) fn start_context(db: &dyn SemaDb, file: SourceFile) -> Arc<StmtContext> {
    let session = match file.settings(db).connection(db) {
        Some(c) => c.session.session(db),
        None => PinnedSession::unknown(),
    };
    Arc::new(StmtContext::from_session(session))
}

type Path = Lookup<Arc<[SearchPathEntry]>>;

/// One distinct context of a file: the statement context **without its deltas** (`light`:
/// session, `effects_unknown`, `path_from_file`), how many of the file's deltas it holds, and
/// the overlay view they make (`None` without a connection).
pub(crate) struct CtxEntry {
    pub(crate) light: Arc<StmtContext>,
    pub(crate) deltas: usize,
    pub(crate) view: Option<OverlayView>,
}

/// Every distinct context of a file (RES-04 under its resolve mode), built in one pass:
/// - Playground: the start context only (D-055).
/// - Script: entry `k` is the context after the first `k` units that change anything
///   (`EffectsOut`), from `sql_resolve::ScriptFold` (one fold step per such unit, the same
///   answers as `fold_effects`); the views share structure (persistent overlays). A file of `n`
///   statements, `k` of them DDL, costs `O(n + k)` (the whole-prefix fold per statement was
///   `O(n·k)` in time and memory, ADR 0010 `## m5-t25`).
/// - Large files (R-M5-16, R-M5-82): no earlier unit is read; entry 1 folds one unknown effect.
pub(crate) struct Contexts {
    pub(crate) entries: Vec<CtxEntry>,
    pub(crate) deltas: Vec<Arc<sql_catalog::DdlDelta>>,
    pub(crate) paths: Vec<Option<Path>>,
}

impl Contexts {
    /// Entry `k`'s full statement context (its deltas copied: for readers that need them).
    pub(crate) fn full(&self, k: usize) -> StmtContext {
        let e = &self.entries[k];
        let mut c = (*e.light).clone();
        c.deltas = self.deltas[..e.deltas].to_vec();
        c.delta_paths = self.paths[..e.deltas].to_vec();
        c
    }
}

/// Folds `effects` from `start` (Script), with the views; `alts` are the catalog's other
/// readings (`if_not_exists`).
fn fold_all(
    db: &dyn SemaDb,
    start: &StmtContext,
    base: Option<Arc<dyn CatalogView>>,
    effects: &[Arc<StmtEffects>],
    alts: &[Option<Arc<IfNotExists>>],
) -> Contexts {
    let base_path: Option<Path> = base.as_ref().map(|b| b.search_path());
    let mut view: Option<OverlayView> = base.map(|b| OverlayView::new(b, Vec::new()));
    let mut fold = ScriptFold::new(start);
    let mut placed = 0usize;
    let mut entries = Vec::with_capacity(effects.len() + 1);
    let snap = |fold: &ScriptFold, view: &mut Option<OverlayView>, placed: &mut usize| {
        while *placed < fold.deltas_len() {
            let d = fold.deltas()[*placed].clone();
            let p = fold.delta_paths()[*placed].clone();
            *view = view.take().map(|v| {
                let p = p.unwrap_or_else(|| v.base().search_path());
                v.with_search_path(p).apply(d)
            });
            *placed += 1;
        }
        let light = fold.context_light();
        let v = view.clone().map(|v| {
            if light.path_from_file {
                v.with_search_path(light.session.search_path.clone())
            } else {
                let p = base_path.clone().unwrap_or_else(|| v.base().search_path());
                v.with_search_path(p)
            }
        });
        CtxEntry {
            light: Arc::new(light),
            deltas: fold.deltas_len(),
            view: v,
        }
    };
    entries.push(snap(&fold, &mut view, &mut placed));
    for (i, e) in effects.iter().enumerate() {
        if i % 256 == 255 {
            db.unwind_if_revision_cancelled();
        }
        let alt = alts
            .get(i)
            .and_then(Option::as_ref)
            .and_then(|a| read_if_not_exists(a, entries.last().expect("an entry")));
        fold.apply(alt.as_deref().unwrap_or(e));
        entries.push(snap(&fold, &mut view, &mut placed));
    }
    Contexts {
        entries,
        deltas: fold.deltas().to_vec(),
        paths: fold.delta_paths().to_vec(),
    }
}

/// Every distinct context of the file (see [`Contexts`]). `no_eq`: a re-run is a change; the
/// scopes built under it compare their own answers (and backdate).
#[salsa::tracked(returns(clone), no_eq)]
pub(crate) fn contexts(db: &dyn SemaDb, file: SourceFile) -> Arc<Contexts> {
    ran(db, "contexts", || format!("{}", file.id(db).0));
    let start = start_context(db, file);
    let base = base_view(db, file);
    let out = match file.settings(db).mode(db) {
        ResolveMode::Playground => fold_all(db, &start, base, &[], &[]),
        ResolveMode::Script if is_large(db, file) => {
            fold_all(db, &start, base, &[Arc::new(StmtEffects::unknown())], &[])
        }
        ResolveMode::Script => {
            let eff = script_effects(db, file);
            fold_all(db, &start, base, &eff.effects, &eff.if_not_exists)
        }
    };
    Arc::new(out)
}

/// Which of [`contexts`]' entries statement `idx` sees. Not a query of its own: its readers
/// read `contexts` too, which changes whenever this answer can.
pub(crate) fn ctx_index(db: &dyn SemaDb, file: SourceFile, idx: u32) -> u32 {
    match file.settings(db).mode(db) {
        ResolveMode::Playground => 0,
        // Any unit before the statement (an earlier statement, or a client command such as
        // psql `\c`, mysql `source`, sqlite3 `.open`) is not read: entry 1 (## m5-t25-fr1, I2).
        ResolveMode::Script if is_large(db, file) => {
            let shape = split_shape(db, file);
            u32::from(shape.stmts.get(idx as usize).is_none_or(|&u| u > 0))
        }
        ResolveMode::Script => {
            let eff = script_effects(db, file);
            let unit = eff.stmts.get(idx as usize).copied().unwrap_or(u32::MAX);
            eff.units.partition_point(|&u| u < unit) as u32
        }
    }
}

/// The full context before statement `idx` (RES-04 under the file's resolve mode).
pub(crate) fn context_before(db: &dyn SemaDb, file: SourceFile, idx: u32) -> StmtContext {
    contexts(db, file).full(ctx_index(db, file, idx) as usize)
}

/// Whether an earlier statement's effects were not read (`StmtContext::effects_unknown`): the one
/// part of the context `resolve_name` reads (the lookups are in the scopes).
#[salsa::tracked(returns(copy))]
pub(crate) fn effects_unknown_at<'db>(db: &'db dyn SemaDb, slot: StmtSlot<'db>) -> bool {
    let (file, idx) = (slot.file(db), slot.idx(db));
    let k = ctx_index(db, file, idx) as usize;
    contexts(db, file).entries[k].light.effects_unknown
}

/// The overlay view statement `idx` sees, when the file has a connection.
pub(crate) fn view_before(db: &dyn SemaDb, file: SourceFile, idx: u32) -> Option<OverlayView> {
    let k = ctx_index(db, file, idx) as usize;
    contexts(db, file).entries[k].view.clone()
}

/// `NoCatalog` that answers its misses `Unknown` after an unread effect (a file without a
/// connection still resolves its own CTEs and aliases).
struct NoCatalogIn {
    inner: NoCatalog,
    misses_unknown: bool,
}

impl RelationLookup for NoCatalogIn {
    fn ident_ctx(&self) -> &IdentCtx {
        self.inner.ident_ctx()
    }
    fn relation(&self, path: &[Ident]) -> Lookup<RelHit> {
        self.inner.relation(path)
    }
    fn columns(&self, rel: &RelRef) -> Lookup<Arc<[ColumnInfo]>> {
        self.inner.columns(rel)
    }
    fn functions(&self, path: &[Ident]) -> Lookup<FnHit> {
        self.inner.functions(path)
    }
    fn misses_unknown(&self) -> bool {
        self.misses_unknown
    }
}

/// The scopes of the statement under `root`, over entry `k` of the file's contexts: its overlay
/// (`CatalogLookup::overlay`, which reads the context's search path, database and
/// `effects_unknown`; the deltas are in the overlay) or, without a connection, a lookup that
/// knows no catalog.
fn build(db: &dyn SemaDb, file: SourceFile, root: &SyntaxNode, idx: u32) -> ScopeTree {
    let d = file.dialect(db);
    let Some(stmt) = root.first_child().and_then(Stmt::cast) else {
        return ScopeTree::default();
    };
    let all = contexts(db, file);
    let entry = &all.entries[ctx_index(db, file, idx) as usize];
    match &entry.view {
        Some(view) => build_scopes(&stmt, &d, &CatalogLookup::overlay(view, &entry.light)),
        None => build_scopes(
            &stmt,
            &d,
            &NoCatalogIn {
                inner: NoCatalog::new(d.id),
                misses_unknown: entry.light.effects_unknown,
            },
        ),
    }
}

/// The scopes (SQL-RES-01) of statement `idx` over its canonical tree (`crate::shape`): its
/// ranges are that tree's, which are the current tree's unless a trivia token was canonicalised
/// ([`scopes_current`] then builds the current tree's). `resolve` reads these. LRU 512.
#[salsa::tracked(returns(clone), lru = 512)]
pub(crate) fn scopes<'db>(db: &'db dyn SemaDb, slot: StmtSlot<'db>) -> Arc<ScopeTree> {
    let (file, idx) = (slot.file(db), slot.idx(db));
    assert_big_stack();
    ran(db, "scopes", || at_key(db, file, idx));
    let Some(shape) = at::ast_shape(db, file, idx) else {
        return Arc::default();
    };
    Arc::new(build(db, file, &shape.root(), idx))
}

/// Statement `idx`'s scopes over its **current** tree (statement-relative ranges), for
/// completion, hover and lint: the memoized [`scopes`] when the canonical tree is the current
/// one (no comment, no run of spaces), else built here, not memoized (one more memo per
/// statement costs more than the rebuild, `## m5-t25` memory).
pub(crate) fn scopes_current(db: &dyn SemaDb, file: SourceFile, idx: u32) -> Arc<ScopeTree> {
    let (Some(s), Some(shape)) = (at::stmt_at(db, file, idx), at::ast_shape(db, file, idx)) else {
        return Arc::default();
    };
    let p = parse(db, s);
    let current: *const _ = &*p.0.green;
    let shaped: *const _ = &*shape.green;
    if std::ptr::eq(current, shaped) {
        return at::scopes(db, file, idx);
    }
    Arc::new(build(
        db,
        file,
        &SyntaxNode::new_root(p.0.green.clone()),
        idx,
    ))
}

/// What one name position resolved to (no range: `crate::shape`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedName {
    pub(crate) kind: NameKind,
    pub(crate) result: Lookup<Resolution>,
}

/// The only part of a statement's context `resolve_name` reads (`effects_unknown`); the lookups
/// it needs are in the scopes. `resolve_reads_only_its_projection` (tests) pins that the full
/// context answers the same.
pub(crate) fn resolve_ctx(effects_unknown: bool) -> StmtContext {
    let mut c = StmtContext::from_session(PinnedSession::unknown());
    c.effects_unknown = effects_unknown;
    c
}

/// Every name position of statement `idx` resolved (SQL-RES-03), in preorder, without ranges.
/// LRU 512.
#[salsa::tracked(returns(clone), lru = 512)]
pub(crate) fn resolve<'db>(db: &'db dyn SemaDb, slot: StmtSlot<'db>) -> Arc<[ResolvedName]> {
    let (file, idx) = (slot.file(db), slot.idx(db));
    assert_big_stack();
    ran(db, "resolve", || at_key(db, file, idx));
    let Some(shape) = at::ast_shape(db, file, idx) else {
        return Arc::from(Vec::new());
    };
    let scopes = at::scopes(db, file, idx);
    let ctx = resolve_ctx(at::effects_unknown_at(db, file, idx));
    let root = shape.root();
    let names = name_positions(&root, file.dialect(db).id);
    let mut out = Vec::with_capacity(names.len());
    for (i, n) in names.iter().enumerate() {
        if i % 256 == 255 {
            db.unwind_if_revision_cancelled();
        }
        let result = match &n.path {
            Some(path) => resolve_name(path, n.kind, SyntaxNodePtr::new(&n.name), &scopes, &ctx),
            None => Lookup::Unknown(UnknownReason::NotLoaded),
        };
        out.push(ResolvedName {
            kind: n.kind,
            result,
        });
    }
    Arc::from(out)
}

/// The parser's machine id of an error code (`parse.<id>`, rendered by Fluent in the app).
pub(crate) fn parse_code(code: ParseErrorCode) -> &'static str {
    match code {
        ParseErrorCode::NotImplemented => "not-implemented",
        ParseErrorCode::ExpectedExpression => "expected-expression",
        ParseErrorCode::ExpectedIdentifier => "expected-identifier",
        ParseErrorCode::ExpectedKeyword => "expected-keyword",
        ParseErrorCode::UnexpectedToken => "unexpected-token",
        ParseErrorCode::MissingRParen => "missing-rparen",
        ParseErrorCode::MissingEnd => "missing-end",
        ParseErrorCode::MissingComma => "missing-comma",
        ParseErrorCode::TrailingComma => "trailing-comma",
        ParseErrorCode::ReservedWordAsIdentifier => "reserved-word-as-identifier",
        ParseErrorCode::StringContinuationNeedsNewline => "string-continuation-needs-newline",
        ParseErrorCode::NonAssocChain => "non-assoc-chain",
        ParseErrorCode::LexError => "lex-error",
        ParseErrorCode::UnsupportedFeature => "unsupported-feature",
        ParseErrorCode::ParserStuck => "parser-stuck",
        ParseErrorCode::TooDeep => "too-deep",
        ParseErrorCode::TooManyTokens => "too-many-tokens",
        ParseErrorCode::TooLarge => "too-large",
        // ## m5-t35-fr1 (R-M5-88, named exception: Task 25's file)
        ParseErrorCode::VersionGate => "version-gate",
        ParseErrorCode::NotModelled => "not-modelled",
        _ => "unknown",
    }
}

fn parse_diag(e: &SyntaxError) -> Diag {
    Diag {
        range: e.range,
        severity: Severity::Error,
        source: DiagSource::Parse,
        code: Arc::from(format!("parse.{}", parse_code(e.code))),
        args: e.args.clone(),
        fixes: SmallVec::new(),
    }
}

/// The resolver's machine id of a certain miss (`resolve.missing-<kind>`).
pub(crate) fn missing_code(kind: NameKind) -> &'static str {
    match kind {
        NameKind::Relation => "resolve.missing-relation",
        NameKind::Column => "resolve.missing-column",
        NameKind::Function => "resolve.missing-function",
        NameKind::Schema => "resolve.missing-schema",
        NameKind::Database => "resolve.missing-database",
        NameKind::Type => "resolve.missing-type",
        _ => "resolve.missing",
    }
}

/// A name as written, trivia left out (`s . t` → `s.t`).
fn written(n: &SyntaxNode) -> Arc<str> {
    let mut out = String::new();
    for t in n
        .descendants_with_tokens()
        .filter_map(NodeOrToken::into_token)
    {
        if !t.kind().is_trivia() {
            out.push_str(t.text());
        }
    }
    Arc::from(out)
}

/// Statement `idx`'s diagnostics, relative to its start: the parse errors (`parse.<id>`) and
/// every name `resolve` answered certainly `Missing` (`resolve.missing-<kind>`, the name as
/// written). `Unknown` never makes a diagnostic (HV-MODEL-02).
#[salsa::tracked(returns(clone))]
pub(crate) fn diagnostics<'db>(db: &'db dyn SemaDb, slot: StmtSlot<'db>) -> Arc<[Diag]> {
    let (file, idx) = (slot.file(db), slot.idx(db));
    assert_big_stack();
    ran(db, "diagnostics", || at_key(db, file, idx));
    let Some(s) = at::stmt_at(db, file, idx) else {
        return no_diags();
    };
    let p = parse(db, s);
    let mut out: Vec<Diag> = p.0.errors.iter().map(parse_diag).collect();
    let resolved = at::resolve(db, file, idx);
    let root = SyntaxNode::new_root(p.0.green.clone());
    let names = name_positions(&root, file.dialect(db).id);
    // The resolution was made over a tree of the same shape: the positions pair one to one.
    if names.len() == resolved.len() {
        for (n, r) in names.iter().zip(resolved.iter()) {
            if matches!(r.result, Lookup::Missing(_)) {
                out.push(Diag {
                    range: n.name.text_range(),
                    severity: Severity::Error,
                    source: DiagSource::Resolve,
                    code: Arc::from(missing_code(r.kind)),
                    args: SmallVec::from_iter([DiagArg::Sql(written(&n.name))]),
                    fixes: SmallVec::new(),
                });
            }
        }
    }
    out.sort_by_key(|d| (d.range.start(), d.range.end()));
    if out.is_empty() {
        no_diags()
    } else {
        Arc::from(out)
    }
}

/// Statement `idx`'s lint diagnostics, relative to its start (SQL-LINT-01 through
/// `sql_lint::lint_statement`, salsa-free, R-M5-3; the stub answers nothing until Task 31).
#[salsa::tracked(returns(clone))]
pub(crate) fn lint<'db>(db: &'db dyn SemaDb, slot: StmtSlot<'db>) -> Arc<[Diag]> {
    let (file, idx) = (slot.file(db), slot.idx(db));
    assert_big_stack();
    ran(db, "lint", || at_key(db, file, idx));
    let Some(s) = at::stmt_at(db, file, idx) else {
        return no_diags();
    };
    let p = parse(db, s);
    let root = SyntaxNode::new_root(p.0.green.clone());
    let Some(stmt) = single_stmt(&root) else {
        return no_diags();
    };
    let scopes = scopes_current(db, file, idx);
    let all = contexts(db, file);
    let entry = &all.entries[ctx_index(db, file, idx) as usize];
    let cfg = file.settings(db).lint(db);
    let d = file.dialect(db);
    // The context without its deltas: the file's deltas are in the overlay (`catalog`).
    let cx = LintCtx {
        dialect: &d,
        parse: &p.0,
        scopes: &scopes,
        context: &entry.light,
        catalog: entry.view.as_ref().map(|v| v as &dyn CatalogView),
    };
    let mut out = lint_statement(&stmt, &cx, &cfg);
    // ## m5-t32 (R-M5-85, named exception): one source per unknown name. A certain miss is
    // `diagnostics`' `resolve.missing-*`; lint's "unknown X" for the same name at the same range
    // is dropped here (the rule stays for direct `sql-lint` callers). Carry → T35.
    if out.iter().any(|x| is_lint_unknown(&x.code)) {
        let resolved = at::diagnostics(db, file, idx);
        out.retain(|x| {
            !is_lint_unknown(&x.code)
                || !resolved.iter().any(|r| {
                    r.code.starts_with("resolve.missing")
                        && r.range == x.range
                        && name_key(&r.args) == name_key(&x.args)
                })
        });
    }
    if out.is_empty() {
        no_diags()
    } else {
        Arc::from(out)
    }
}

/// ## m5-t32 (R-M5-85): lint's "unknown X" codes, which `resolve.missing-*` already reports.
fn is_lint_unknown(code: &str) -> bool {
    matches!(
        code,
        "lint.correctness.unknown-relation" | "lint.correctness.unknown-column"
    )
}

/// ## m5-t32 (R-M5-85): a diagnostic's name argument without white space (`s . t` is `s.t`).
fn name_key(args: &[DiagArg]) -> Option<String> {
    match args.first()? {
        DiagArg::Sql(s) => Some(s.chars().filter(|c| !c.is_whitespace()).collect()),
        _ => None,
    }
}

/// The advisory, syntax-only classification of one statement (SQL-SAFE-02 without a catalog,
/// unknown lexing modes: the classifier reads every mode the bytes can tell apart). A badge
/// only: Run classifies the text it sends itself (M3).
#[salsa::tracked(returns(clone))]
pub(crate) fn safety<'db>(db: &'db dyn SemaDb, s: StmtText<'db>) -> Arc<SafetyReport> {
    ran(db, "safety", || s.text(db).to_string());
    let ctx = ClassifyCtx::new(s.ctx(db), ClientFlavor::None, Expect::SingleStatement);
    Arc::new(classify(&s.text(db), &ctx))
}

/// The per-place queries by file and statement index: through [`slots`] (a place past the end
/// answers what an empty statement would).
pub(crate) mod at {
    use super::*;

    pub(crate) fn stmt_at<'db>(
        db: &'db dyn SemaDb,
        file: SourceFile,
        idx: u32,
    ) -> Option<StmtText<'db>> {
        slot_of(db, file, idx).and_then(|s| super::stmt_at(db, s))
    }

    pub(crate) fn ast_shape(db: &dyn SemaDb, file: SourceFile, idx: u32) -> Option<AstShape> {
        slot_of(db, file, idx).and_then(|s| super::ast_shape(db, s))
    }

    pub(crate) fn effects_unknown_at(db: &dyn SemaDb, file: SourceFile, idx: u32) -> bool {
        slot_of(db, file, idx).is_none_or(|s| super::effects_unknown_at(db, s))
    }

    pub(crate) fn scopes(db: &dyn SemaDb, file: SourceFile, idx: u32) -> Arc<ScopeTree> {
        slot_of(db, file, idx).map_or_else(Arc::default, |s| super::scopes(db, s))
    }

    pub(crate) fn resolve(db: &dyn SemaDb, file: SourceFile, idx: u32) -> Arc<[ResolvedName]> {
        slot_of(db, file, idx).map_or_else(|| Arc::from(Vec::new()), |s| super::resolve(db, s))
    }

    pub(crate) fn diagnostics(db: &dyn SemaDb, file: SourceFile, idx: u32) -> Arc<[Diag]> {
        slot_of(db, file, idx).map_or_else(no_diags, |s| super::diagnostics(db, s))
    }

    pub(crate) fn lint(db: &dyn SemaDb, file: SourceFile, idx: u32) -> Arc<[Diag]> {
        slot_of(db, file, idx).map_or_else(no_diags, |s| super::lint(db, s))
    }
}
