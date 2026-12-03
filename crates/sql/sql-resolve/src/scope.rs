//! The scope tree of one statement (SQL-RES-01; Task 21): one level per query block with its
//! range variables (FROM items, CTE and derived-table references, name-only pseudo rows), the
//! views of it each clause sees (scopes), the CTEs, and the text regions that map a position to
//! its scope.
//!
//! **What the builder models** (anything else has no region, so every lookup there is
//! `Unknown`): `SELECT` (WITH [RECURSIVE], set operations, `VALUES`, `TABLE`, derived tables,
//! `LATERAL` and the implicit lateral of table functions, joins with ON scopes holding only
//! their subtree (the comma binds looser than JOIN where the tree says so, MySQL), `USING`/
//! `NATURAL` merged columns, correlated subqueries, per-clause select-alias visibility per
//! dialect); `INSERT` (the source cannot see the target; `ON CONFLICT` with `excluded`, MySQL's
//! row alias and `ON DUPLICATE KEY UPDATE`), `UPDATE … FROM`, `DELETE … USING` and MySQL's
//! multi-table forms (target names resolve against the statement's references), `MERGE` (each
//! `WHEN` branch's view), `RETURNING` (PostgreSQL 18's `old`/`new`); the statements wrapped by
//! `EXPLAIN`, `CREATE VIEW`, `CREATE TABLE … AS`, `COPY (…)`, `PREPARE`, `DECLARE … CURSOR`;
//! `CREATE INDEX`, `CREATE POLICY` and `ALTER TABLE … USING` expressions (the table);
//! triggers' `NEW`/`OLD` rows (row-level, by event) in the `WHEN` condition and an inline body.
//!
//! **Fail closed.** An item whose columns are not known (a function in FROM, a relation that is
//! not loaded, a derived table over one), an unreadable name, an error node in FROM, a NATURAL
//! join over unknown columns: a lookup that might land there is `Unknown`, never `Missing`.
//!
//! **Stacks.** Expressions are walked iteratively (`preorder`); joins left-deep chains are
//! unrolled; nested query blocks recurse, guarded by the room left on the big stack (R-M5-25):
//! past the guard a block is an unknown level (`Unknown` lookups, never a wrong answer).

use std::sync::Arc;

use rowan::WalkEvent;
use sql_catalog::lookup::Lookup;
use sql_catalog::types::{Name, RelRef};
use sql_dialect::{DialectCtx, DialectId};
use sql_ident::Ident;
use sql_ident::key::{IdentCtx, NameClass};
use sql_syntax::ast::{self, AstNode, Expr, FromItem, QueryBody, Stmt};
use sql_syntax::{SyntaxKind, SyntaxNode, SyntaxToken, TextRange};

use crate::lookup::{FnHit, RelHit, RelationLookup, Tri, has_pg_rule, idents_match, stored};
use crate::resolve::{self, SourceLayer, Stop};

/// A query block's level in a [`ScopeTree`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LevelId(pub u32);

/// The scopes of one statement ([`build_scopes`]). An empty tree (`Default`) knows nothing:
/// every lookup is `Unknown`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeTree {
    pub(crate) ctx: Option<IdentCtx>,
    /// PostgreSQL's known major version (`old`/`new` in RETURNING from 18).
    pub(crate) pg_major: Option<u16>,
    pub(crate) levels: Vec<Level>,
    pub(crate) scopes: Vec<Scope>,
    pub(crate) regions: Vec<Region>,
    pub(crate) ctes: Vec<Cte>,
    pub(crate) envs: Vec<CteEnv>,
    pub(crate) rels: Vec<(Vec<Ident>, Lookup<RelHit>)>,
    pub(crate) fns: Vec<(Vec<Ident>, Lookup<FnHit>)>,
    pub(crate) refs: Vec<RefRecord>,
    /// Relation references that named a CTE (`None`: a comparison the server's rule leaves
    /// open, so self-containment is unknown).
    pub(crate) cte_uses: Vec<(TextRange, Option<u32>)>,
    /// The lookup said every miss is `Unknown` (SEM-02).
    pub(crate) misses_unknown: bool,
    /// The depth guard cut the tree: nothing is self-contained.
    pub(crate) truncated: bool,
    // ## m5-t28 (named exception: Task 21's file): the query blocks the builder modelled.
    /// The text of every `SELECT`, `VALUES` and `TABLE` node the builder built as a query block
    /// (its clauses scanned, its references recorded): a subquery candidate must be one of these
    /// (`subquery`), since references in text the builder never read are not recorded.
    pub(crate) modelled: Vec<TextRange>,
    // ## m5-t39 (named exception: Task 21's file; the `## m5-t35-fr1` hover carry)
    /// The DML target columns (an INSERT column list, the targets of every `SET` list), in the
    /// order the builder met them, each with the scope it resolves in (the target's, never a
    /// FROM table's): `resolve::target_columns` reads them for hover.
    pub(crate) targets: Vec<TargetRef>,
}

// ## m5-t39
/// A DML target column: the written name's range (a column list name, or a `SET` target's
/// first part; MySQL's whole, maybe qualified, target), the scope it resolves in, its path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TargetRef {
    pub range: TextRange,
    pub scope: u32,
    pub path: Option<Vec<Ident>>,
}

/// What kind of block a level is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LevelKind {
    /// A `SELECT` core: FROM items and clauses.
    Core,
    /// A set operation, `VALUES` or a parenthesised query: output names only.
    Outputs,
    /// A DML statement, a DDL context or a trigger's statement context.
    Dml,
    /// Past the depth guard, or a body the builder cannot read.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Level {
    pub range: TextRange,
    pub kind: LevelKind,
    pub items: Vec<Item>,
    pub merged: Vec<Merged>,
    pub outputs: Outputs,
    /// The select list's explicit aliases (stored form) with their target's text, in order;
    /// `None` for an alias that cannot be read. SQLite's output names are these only;
    /// MySQL's select-list subqueries read the earlier ones.
    pub aliases: Vec<(Option<Name>, TextRange)>,
    /// The bare column names of the level's GROUP BY (MySQL HAVING prefers them); `None` for
    /// one that cannot be read.
    pub group_names: Vec<Option<Ident>>,
    /// An item of this level could not be read (an error node in its text): unqualified and
    /// qualified misses here are `Unknown`.
    pub unknown_items: bool,
}

/// The output names of a level (stored form, `None` where the name is not known).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Outputs {
    pub names: Vec<Option<Name>>,
    /// Every output is listed (no unknown `*` expansion).
    pub complete: bool,
}

/// One range variable (or name-only pseudo row) of a level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Item {
    /// The name the item is referenced by: its alias, else the written relation, CTE or
    /// function name (last part); `None` for an unaliased derived table.
    pub refname: Option<Ident>,
    pub aliased: bool,
    /// The relation path as written (tables only).
    pub written: Vec<Ident>,
    pub source: Source,
    pub cols: Cols,
    /// `excluded`, `old`/`new`, `NEW`/`OLD`, a row alias: only qualified references see it.
    pub name_only: bool,
    /// The pseudo name may not exist (PostgreSQL `old`/`new` on an unknown version, a trigger
    /// row not every event has): a qualifier that matches it is `Unknown`.
    pub uncertain: bool,
    /// A keyword pseudo row (`excluded`, `old`, `NEW`): an unquoted qualifier matches it
    /// ASCII-caselessly, a quoted one is uncertain.
    pub keyword: bool,
    pub layer: SourceLayer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Source {
    Relation(RelRef),
    /// The relation lookup was `Missing` (certain).
    MissingRelation,
    Cte(u32),
    Derived(LevelId),
    Function,
    Pseudo,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Cols {
    Known(Vec<Col>),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Col {
    /// The visible (stored) name; `None` when not known.
    pub name: Option<Name>,
    pub target: ColTarget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ColTarget {
    Catalog {
        rel: RelRef,
        column: Name,
    },
    Local {
        level: LevelId,
        column: Option<Name>,
    },
    /// A merged column, through PostgreSQL's `JOIN … USING (…) AS j`.
    Merged {
        level: LevelId,
        column: Name,
    },
}

/// A `USING`/`NATURAL` merged column of the join over items `lo..hi`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Merged {
    /// `None`: a NATURAL join over unknown columns (any name may be merged).
    pub name: Option<Name>,
    pub lo: u32,
    pub hi: u32,
}

impl Merged {
    /// Whether every item of the join is in `items` (sorted).
    pub(crate) fn within(&self, items: &[u32]) -> bool {
        let a = items.partition_point(|&i| i < self.lo);
        let b = items.partition_point(|&i| i < self.hi);
        (b - a) as u32 == self.hi - self.lo
    }

    /// Whether item `i` takes part in the join.
    pub(crate) fn has(&self, i: u32) -> bool {
        (self.lo..self.hi).contains(&i)
    }
}

/// The clause a scope serves (select-alias visibility differs per clause and dialect).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clause {
    Select,
    From,
    On,
    Where,
    GroupBy {
        bare: bool,
    },
    Having,
    OrderBy {
        bare: bool,
    },
    /// DML values, conditions, RETURNING, DDL expressions.
    Dml,
    /// MySQL multi-table DELETE targets: relation names resolve against the items.
    DeleteTargets,
    /// A name the builder cannot place (MySQL's DELETE target named like a visible CTE):
    /// relation lookups are `Unknown`.
    Opaque,
    /// A trigger's `NEW`/`OLD` rows: visible from every name context of its body (SQLite's
    /// ORDER BY/GROUP BY included; ## m5-t37: they are no longer closed to outer scopes).
    TriggerRows,
    Other,
}

/// One view of a level: the items it sees, the next outer view, its clause and CTEs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Scope {
    pub level: LevelId,
    /// The items it sees, sorted.
    pub items: Vec<u32>,
    /// The level's merged columns it sees (indices into `Level::merged`), computed once.
    pub merged: Vec<u32>,
    pub parent: Option<u32>,
    pub clause: Clause,
    pub env: Option<u32>,
    /// Misses here are `Unknown` (MySQL `ON DUPLICATE KEY UPDATE` over an `INSERT … SELECT`
    /// may read the query's columns).
    pub extra_unknown: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Region {
    pub range: TextRange,
    pub scope: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cte {
    pub name: Ident,
    pub range: TextRange,
    pub body: Option<LevelId>,
    pub cols: Cols,
}

/// CTEs visible at a point: the innermost node first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CteEnv {
    pub ctes: Vec<u32>,
    pub parent: Option<u32>,
    /// A whole WITH list visible in every body: PostgreSQL/MySQL `RECURSIVE` (a reference to a
    /// later sibling is `Unknown`) or SQLite (every sibling is visible, `forward`).
    pub list: bool,
    pub forward: bool,
}

/// A column reference of the statement and where its resolution stopped (self-containment).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RefRecord {
    pub range: TextRange,
    pub stop: Stop,
    // ## m5-t28: where its resolution started (the escape walk of `contained_in`).
    pub scope: u32,
}

impl ScopeTree {
    /// The number of levels (query blocks).
    pub fn level_count(&self) -> usize {
        self.levels.len()
    }

    /// The innermost level whose text holds `range` (a CTE body, a subquery, the statement).
    pub fn level_at(&self, range: TextRange) -> Option<LevelId> {
        let mut best: Option<(usize, TextRange)> = None;
        for (i, l) in self.levels.iter().enumerate() {
            if l.range.contains_range(range) && best.is_none_or(|(_, r)| l.range.len() <= r.len()) {
                best = Some((i, l.range));
            }
        }
        best.map(|(i, _)| LevelId(i as u32))
    }

    /// The text of `level`.
    pub fn level_range(&self, level: LevelId) -> Option<TextRange> {
        self.levels.get(level.0 as usize).map(|l| l.range)
    }

    /// The scope serving `range`: the smallest region holding it (the deepest on a tie).
    pub(crate) fn scope_at(&self, range: TextRange) -> Option<u32> {
        let mut best: Option<&Region> = None;
        for r in &self.regions {
            if r.range.contains_range(range) && best.is_none_or(|b| r.range.len() <= b.range.len())
            {
                best = Some(r);
            }
        }
        best.map(|r| r.scope)
    }
}

/// Whether a query block runs on its own (the subquery candidate, Task 28; R-M5-27).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SelfContained {
    Yes,
    /// It reads an outer range variable (correlated).
    Correlated,
    /// It reads a CTE defined outside it (a sibling CTE, or its own recursive CTE).
    NeedsCte,
    /// Not known: the caller runs the whole statement.
    Unknown,
}

/// The scopes of `stmt` (a statement node: the parse root's first child).
pub fn build_scopes(stmt: &Stmt, d: &DialectCtx, look: &dyn RelationLookup) -> ScopeTree {
    let mut b = Builder {
        d: d.id,
        ctx: look.ident_ctx().clone(),
        look,
        t: ScopeTree {
            ctx: Some(look.ident_ctx().clone()),
            pg_major: if has_pg_rule(d.id) || d.id == DialectId::Postgres {
                d.version.map(|v| v.major)
            } else {
                None
            },
            misses_unknown: look.misses_unknown(),
            ..ScopeTree::default()
        },
        pending: Vec::new(),
        depth: 0,
    };
    b.statement(stmt, None, None);
    b.finish()
}

/// Whether `level` of `scopes` is self-contained: no column reference inside it resolves to a
/// range variable outside it (`Correlated`), no relation reference names a CTE defined outside
/// it (`NeedsCte`), and none is uncertain (`Unknown`).
pub fn is_self_contained(level: LevelId, scopes: &ScopeTree) -> SelfContained {
    let Some(range) = scopes.level_range(level) else {
        return SelfContained::Unknown;
    };
    if scopes.truncated {
        return SelfContained::Unknown;
    }
    let inside = |l: LevelId| {
        scopes
            .level_range(l)
            .is_some_and(|r| range.contains_range(r))
    };
    let mut unknown = false;
    for r in scopes.refs.iter().filter(|r| range.contains_range(r.range)) {
        match r.stop {
            Stop::At(l) if !inside(l) => return SelfContained::Correlated,
            Stop::UnknownAt(l) if !inside(l) => return SelfContained::Correlated,
            Stop::UnknownAt(_) | Stop::Unknown => unknown = true,
            Stop::At(_) | Stop::Missing => {}
        }
    }
    if unknown {
        return SelfContained::Unknown;
    }
    let mut needs = false;
    for (_, cte) in scopes
        .cte_uses
        .iter()
        .filter(|(at, _)| range.contains_range(*at))
    {
        match cte {
            Some(c) if !range.contains_range(scopes.ctes[*c as usize].range) => needs = true,
            Some(_) => {}
            None => return SelfContained::Unknown,
        }
    }
    if needs {
        SelfContained::NeedsCte
    } else {
        SelfContained::Yes
    }
}

// ## m5-t28 (named exception: Task 21's file; R-M5-27)
/// Whether the text `range` (a query block the builder modelled, `ScopeTree::modelled`) runs on
/// its own, for the subquery candidate: [`is_self_contained`] over a text range rather than a
/// level (a set operation's level does not hold its query's `ORDER BY` and `LIMIT`), with one
/// refinement. A reference left uncertain at a level **inside** the range (an item there whose
/// columns are not known might hold the name) only makes the answer `Unknown` when the name
/// could also bind outside it: when some scope its resolution would walk on to, past the
/// range, could take it (it sees items or merged columns, its level is unknown or holds an
/// error, its clause shows outer output names or a trigger's rows). Where nothing outside could
/// take the name, the server binds it inside the range or nowhere, as the statement does, so
/// the range reads no outer name. Without a catalog, `SELECT id FROM orders` as a derived table
/// or a CTE body is therefore self-contained, and under `FROM t … IN (SELECT id FROM u)` it is
/// not (`id` may be `t.id`).
pub(crate) fn contained_in(scopes: &ScopeTree, range: TextRange) -> SelfContained {
    if scopes.truncated {
        return SelfContained::Unknown;
    }
    let inside = |l: LevelId| {
        scopes
            .level_range(l)
            .is_some_and(|r| range.contains_range(r))
    };
    let mut unknown = false;
    for r in scopes.refs.iter().filter(|r| range.contains_range(r.range)) {
        match r.stop {
            Stop::At(l) | Stop::UnknownAt(l) if !inside(l) => return SelfContained::Correlated,
            Stop::UnknownAt(_) => unknown |= escapes(scopes, r.scope, &inside),
            Stop::Unknown => unknown = true,
            Stop::At(_) | Stop::Missing => {}
        }
    }
    if unknown {
        return SelfContained::Unknown;
    }
    let mut needs = false;
    for (_, cte) in scopes
        .cte_uses
        .iter()
        .filter(|(at, _)| range.contains_range(*at))
    {
        match cte {
            Some(c) if !range.contains_range(scopes.ctes[*c as usize].range) => needs = true,
            Some(_) => {}
            None => return SelfContained::Unknown,
        }
    }
    if needs {
        SelfContained::NeedsCte
    } else {
        SelfContained::Yes
    }
}

// ## m5-t28
/// Whether a name resolved from `scope` could bind at a scope outside the range (`inside` holds
/// for the levels in it): the walk `resolve` makes from `scope` through its parents, every
/// scope past the range asked whether it could take any name (fail closed).
fn escapes(scopes: &ScopeTree, scope: u32, inside: &dyn Fn(LevelId) -> bool) -> bool {
    let d = scopes.ctx.as_ref().map(|c| c.dialect);
    let mut cur = Some(scope);
    while let Some(sid) = cur {
        let Some(sc) = scopes.scopes.get(sid as usize) else {
            return true;
        };
        if !inside(sc.level) {
            let Some(lv) = scopes.levels.get(sc.level.0 as usize) else {
                return true;
            };
            let outputs = d.is_none_or(|d| resolve::outer_outputs_visible(d, sc.clause))
                && (!lv.outputs.names.is_empty() || !lv.outputs.complete || !lv.aliases.is_empty());
            if !sc.items.is_empty()
                || !sc.merged.is_empty()
                || lv.unknown_items
                || lv.kind == LevelKind::Unknown
                || sc.extra_unknown
                || matches!(sc.clause, Clause::TriggerRows | Clause::Opaque)
                || outputs
            {
                return true;
            }
        }
        cur = sc.parent;
    }
    false
}

// ---------------------------------------------------------------------------------------------
// The builder.

struct Pending {
    range: TextRange,
    scope: u32,
    path: Option<Vec<Ident>>,
}

struct Builder<'a> {
    d: DialectId,
    ctx: IdentCtx,
    look: &'a dyn RelationLookup,
    t: ScopeTree,
    pending: Vec<Pending>,
    depth: u32,
}

/// The room a nested block needs: below it the block is an unknown level.
const STACK_RESERVE: usize = 1 << 20;
/// The nesting cap on a thread that is not a big-stack thread (tests, odd callers).
const SMALL_STACK_DEPTH: u32 = 48;

fn mysql_like(d: DialectId) -> bool {
    matches!(d, DialectId::MySql | DialectId::MariaDb)
}

impl<'a> Builder<'a> {
    fn finish(mut self) -> ScopeTree {
        // A recursive CTE's explicit columns were handed out before its body had a level.
        let ctes = &self.t.ctes;
        for lv in &mut self.t.levels {
            for item in &mut lv.items {
                if let (Source::Cte(id), Cols::Known(cols)) = (&item.source, &mut item.cols)
                    && let Some(body) = ctes[*id as usize].body
                {
                    for c in cols {
                        if let ColTarget::Local { level, .. } = &mut c.target
                            && level.0 == u32::MAX
                        {
                            *level = body;
                        }
                    }
                }
            }
        }
        let pending = std::mem::take(&mut self.pending);
        for p in pending {
            let stop = match p.path {
                Some(path) => resolve::column_in(&self.t, p.scope, &path, p.range).1,
                None => Stop::Unknown,
            };
            self.t.refs.push(RefRecord {
                range: p.range,
                stop,
                scope: p.scope,
            });
        }
        self.t
    }

    // --- names -------------------------------------------------------------------------------

    fn name_ref(&self, n: &ast::NameRef) -> Option<Ident> {
        first_token(n.syntax()).and_then(|t| ident_of_token(self.d, &t))
    }

    fn name(&self, n: &ast::Name) -> Option<Ident> {
        first_token(n.syntax()).and_then(|t| ident_of_token(self.d, &t))
    }

    fn path(&self, q: &ast::QualifiedName) -> Option<Vec<Ident>> {
        path_of(self.d, q)
    }

    fn alias_ident(&self, a: &ast::Alias) -> Option<Ident> {
        alias_of(self.d, a)
    }

    // --- tree parts ----------------------------------------------------------------------------

    fn new_level(&mut self, range: TextRange, kind: LevelKind) -> LevelId {
        self.t.levels.push(Level {
            range,
            kind,
            items: Vec::new(),
            merged: Vec::new(),
            outputs: Outputs::default(),
            aliases: Vec::new(),
            group_names: Vec::new(),
            unknown_items: kind == LevelKind::Unknown,
        });
        LevelId(self.t.levels.len() as u32 - 1)
    }

    fn level(&mut self, l: LevelId) -> &mut Level {
        &mut self.t.levels[l.0 as usize]
    }

    fn item_count(&self, l: LevelId) -> u32 {
        self.t.levels[l.0 as usize].items.len() as u32
    }

    fn push_item(&mut self, l: LevelId, item: Item) -> u32 {
        let lv = self.level(l);
        lv.items.push(item);
        lv.items.len() as u32 - 1
    }

    fn scope(
        &mut self,
        level: LevelId,
        items: Vec<u32>,
        parent: Option<u32>,
        clause: Clause,
        env: Option<u32>,
    ) -> u32 {
        let mut items = items;
        items.sort_unstable();
        items.dedup();
        let merged = self.t.levels[level.0 as usize]
            .merged
            .iter()
            .enumerate()
            .filter(|(_, m)| m.within(&items))
            .map(|(i, _)| i as u32)
            .collect();
        self.t.scopes.push(Scope {
            level,
            items,
            merged,
            parent,
            clause,
            env,
            extra_unknown: false,
        });
        self.t.scopes.len() as u32 - 1
    }

    /// A DML target's name: a catalog relation, never a CTE (the servers never write a CTE),
    /// so relation lookups there see no CTEs.
    fn target_region(&mut self, range: TextRange, level: LevelId, items: Vec<u32>) {
        let sc = self.scope(level, items, None, Clause::From, None);
        self.region(range, sc);
    }

    fn region(&mut self, range: TextRange, scope: u32) {
        self.t.regions.push(Region { range, scope });
    }

    fn env_of(&self, scope: Option<u32>) -> Option<u32> {
        scope.and_then(|s| self.t.scopes[s as usize].env)
    }

    fn too_deep(&self) -> bool {
        match sql_text::stack::stack_room() {
            Some(room) => room < STACK_RESERVE,
            None => self.depth > SMALL_STACK_DEPTH,
        }
    }

    fn lookup_relation(&mut self, path: &[Ident]) -> Lookup<RelHit> {
        if let Some((_, r)) = self.t.rels.iter().find(|(p, _)| p.as_slice() == path) {
            return r.clone();
        }
        let r = self.look.relation(path);
        self.t.rels.push((path.to_vec(), r.clone()));
        r
    }

    fn lookup_function(&mut self, q: &ast::QualifiedName) {
        let Some(path) = self.path(q) else { return };
        self.lookup_function_path(path);
    }

    fn lookup_function_path(&mut self, path: Vec<Ident>) {
        if self.t.fns.iter().any(|(p, _)| *p == path) {
            return;
        }
        let r = self.look.functions(&path);
        self.t.fns.push((path, r));
    }

    /// The columns of a catalog relation.
    fn relation_cols(&self, rel: &RelRef) -> Cols {
        match self.look.columns(rel) {
            Lookup::Found(cols) => Cols::Known(
                cols.iter()
                    .map(|c| Col {
                        name: Some(c.name.clone()),
                        target: ColTarget::Catalog {
                            rel: rel.clone(),
                            column: c.name.clone(),
                        },
                    })
                    .collect(),
            ),
            Lookup::Missing(_) | Lookup::Unknown(_) => Cols::Unknown,
        }
    }

    /// A relation item for `path` (catalog only: DML targets never name a CTE).
    fn relation_item(&mut self, path: Vec<Ident>, alias: Option<&ast::Alias>) -> Item {
        let (source, cols, layer) = match self.lookup_relation(&path) {
            Lookup::Found(hit) => {
                let cols = self.relation_cols(&hit.info.name);
                (Source::Relation(hit.info.name), cols, hit.layer)
            }
            Lookup::Missing(_) => (
                Source::MissingRelation,
                Cols::Unknown,
                SourceLayer::Snapshot,
            ),
            Lookup::Unknown(_) => (Source::Unknown, Cols::Unknown, SourceLayer::Snapshot),
        };
        let mut item = Item {
            refname: path.last().cloned(),
            aliased: false,
            written: path,
            source,
            cols,
            name_only: false,
            uncertain: false,
            keyword: false,
            layer,
        };
        self.apply_alias(&mut item, alias);
        item
    }

    fn apply_alias(&self, item: &mut Item, alias: Option<&ast::Alias>) {
        let Some(a) = alias else { return };
        match self.alias_ident(a) {
            Some(id) => {
                item.refname = Some(id);
                item.aliased = true;
            }
            None => {
                // An unreadable alias: the item answers to a name we cannot compare.
                item.refname = None;
                item.aliased = true;
                item.uncertain = true;
            }
        }
        if let Some(list) = a.column_alias_list() {
            let names: Option<Vec<Ident>> = list.names().map(|n| self.name(&n)).collect();
            item.cols = match (names, std::mem::replace(&mut item.cols, Cols::Unknown)) {
                (Some(names), Cols::Known(mut cols)) if names.len() <= cols.len() => {
                    for (c, n) in cols.iter_mut().zip(&names) {
                        c.name = Some(stored(self.d, n));
                    }
                    Cols::Known(cols)
                }
                _ => Cols::Unknown,
            };
        }
    }

    // --- statements ----------------------------------------------------------------------------

    /// Builds `stmt` with `outer` as the scope its blocks may read from (a trigger's rows) and
    /// `env` its visible CTEs; answers the level whose outputs the statement returns.
    fn statement(&mut self, stmt: &Stmt, outer: Option<u32>, env: Option<u32>) -> Option<LevelId> {
        match stmt {
            Stmt::Select(s) => Some(self.select(s, outer, env)),
            // ## m5-t28: a `VALUES` or `TABLE` statement is a modelled query block.
            Stmt::Values(v) => {
                self.t.modelled.push(v.syntax().text_range());
                Some(self.values(v, v.syntax().text_range(), outer, env))
            }
            Stmt::Table(t) => {
                self.t.modelled.push(t.syntax().text_range());
                Some(self.table_stmt(t, t.syntax().text_range(), outer, env))
            }
            Stmt::Insert(i) => Some(self.insert(i, outer, env)),
            Stmt::Update(u) => Some(self.update(u, outer, env)),
            Stmt::Delete(dl) => Some(self.delete(dl, outer, env)),
            Stmt::Merge(m) => Some(self.merge(m, outer, env)),
            Stmt::CreateView(v) => v.select_stmt().map(|s| self.select(&s, outer, None)),
            Stmt::CreateTable(c) => c
                .syntax()
                .children()
                .find_map(ast::CreateTableAs::cast)
                .and_then(|a| a.select_stmt())
                .map(|s| self.select(&s, outer, None)),
            Stmt::Explain(e) => e.stmt().and_then(|s| self.statement(&s, outer, None)),
            Stmt::Copy(c) => c.stmt().and_then(|s| self.statement(&s, outer, None)),
            Stmt::Prepare(p) => p.stmt().and_then(|s| self.statement(&s, outer, None)),
            Stmt::DeclareCursor(c) => c.select_stmt().map(|s| self.select(&s, outer, None)),
            Stmt::CreateIndex(c) => {
                self.create_index(c);
                None
            }
            Stmt::CreatePolicy(c) => {
                self.create_policy(c);
                None
            }
            Stmt::AlterTable(a) => {
                self.alter_table(a);
                None
            }
            Stmt::CreateTrigger(c) => {
                self.create_trigger(c);
                None
            }
            _ => None,
        }
    }

    /// A query: its WITH, its body, and the ordering and limits of the whole.
    fn select(&mut self, s: &ast::SelectStmt, outer: Option<u32>, env: Option<u32>) -> LevelId {
        let range = s.syntax().text_range();
        if self.too_deep() {
            self.t.truncated = true;
            return self.new_level(range, LevelKind::Unknown);
        }
        // ## m5-t28
        self.t.modelled.push(range);
        self.depth += 1;
        let env = self.with_clause(s.with_clause(), outer, env);
        let level = match s.body() {
            Some(QueryBody::SelectCore(c)) => self.core(&c, range, outer, env),
            Some(body) => self.body(&body, outer, env),
            None => self.new_level(range, LevelKind::Unknown),
        };
        // An error node in the statement's own text (PostgreSQL's `(a JOIN b) AS j` leaves the
        // alias as one) may hide an item.
        if has_error(s.syntax()) {
            self.level(level).unknown_items = true;
        }
        self.order_by(s.order_by_clause(), level, outer, env);
        let rest: Vec<SyntaxNode> = [
            s.limit_clause().map(|c| c.syntax().clone()),
            s.offset_clause().map(|c| c.syntax().clone()),
            s.fetch_clause().map(|c| c.syntax().clone()),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !rest.is_empty() {
            let sc = self.scope(level, Vec::new(), outer, Clause::Other, env);
            for n in rest {
                self.region(n.text_range(), sc);
                self.scan(&n, sc);
            }
        }
        self.depth -= 1;
        level
    }

    /// A query body that is not a plain core (set operation operands, parenthesised queries).
    fn body(&mut self, body: &QueryBody, outer: Option<u32>, env: Option<u32>) -> LevelId {
        let range = body.syntax().text_range();
        match body {
            QueryBody::SelectCore(c) => self.core(c, range, outer, env),
            QueryBody::SetOperation(so) => {
                let level = self.new_level(range, LevelKind::Outputs);
                let mut first = None;
                for op in so.operands() {
                    let l = self.body(&op, outer, env);
                    first.get_or_insert(l);
                }
                let outputs = first
                    .map(|l| self.t.levels[l.0 as usize].outputs.clone())
                    .unwrap_or_default();
                self.level(level).outputs = outputs;
                level
            }
            QueryBody::ParenQuery(p) => match p.select_stmt() {
                Some(inner) => self.select(&inner, outer, env),
                None => self.new_level(range, LevelKind::Unknown),
            },
            QueryBody::ValuesStmt(v) => self.values(v, range, outer, env),
            QueryBody::TableStmt(t) => self.table_stmt(t, range, outer, env),
        }
    }

    fn with_clause(
        &mut self,
        w: Option<ast::WithClause>,
        outer: Option<u32>,
        env: Option<u32>,
    ) -> Option<u32> {
        let Some(w) = w else { return env };
        // SQLite: every CTE of the list is visible in every body (`RECURSIVE` is optional).
        let forward = self.d == DialectId::Sqlite;
        let recursive = w.recursive_kw().is_some() || forward;
        let list: Vec<ast::CommonTableExpr> = w.common_table_exprs().collect();
        let mut ids = Vec::new();
        for cte in &list {
            let name = cte.name().and_then(|n| self.name(&n));
            let cols = self.cte_alias_cols(cte);
            self.t.ctes.push(Cte {
                name: name.unwrap_or_else(|| Ident {
                    text: Arc::from(""),
                    quoted: true,
                }),
                range: cte.syntax().text_range(),
                body: None,
                cols: cols.unwrap_or(Cols::Unknown),
            });
            ids.push(self.t.ctes.len() as u32 - 1);
        }
        let mut cur = env;
        if recursive {
            self.t.envs.push(CteEnv {
                ctes: ids.clone(),
                parent: env,
                list: true,
                forward,
            });
            cur = Some(self.t.envs.len() as u32 - 1);
        }
        for (cte, &id) in list.iter().zip(&ids) {
            let body_env = cur;
            let level = cte.body().and_then(|b| self.statement(&b, outer, body_env));
            self.t.ctes[id as usize].body = level;
            let alias_cols = self.cte_alias_cols(cte);
            let cols = match (alias_cols, level) {
                (Some(cols), Some(l)) => rename_local(cols, l),
                (Some(cols), None) => cols,
                (None, Some(l)) => self.output_cols(l),
                (None, None) => Cols::Unknown,
            };
            self.t.ctes[id as usize].cols = cols;
            if !recursive {
                self.t.envs.push(CteEnv {
                    ctes: vec![id],
                    parent: cur,
                    list: false,
                    forward: false,
                });
                cur = Some(self.t.envs.len() as u32 - 1);
            }
        }
        cur
    }

    /// A CTE's explicit column list, as local columns of a body not yet known.
    fn cte_alias_cols(&self, cte: &ast::CommonTableExpr) -> Option<Cols> {
        let list = cte.column_alias_list()?;
        let names: Option<Vec<Ident>> = list.names().map(|n| self.name(&n)).collect();
        Some(match names {
            Some(names) => Cols::Known(
                names
                    .iter()
                    .map(|n| {
                        let s = stored(self.d, n);
                        Col {
                            name: Some(s.clone()),
                            target: ColTarget::Local {
                                level: LevelId(u32::MAX),
                                column: Some(s),
                            },
                        }
                    })
                    .collect(),
            ),
            None => Cols::Unknown,
        })
    }

    /// The columns a level's outputs give a CTE or derived table.
    fn output_cols(&self, l: LevelId) -> Cols {
        let out = &self.t.levels[l.0 as usize].outputs;
        if !out.complete {
            return Cols::Unknown;
        }
        Cols::Known(
            out.names
                .iter()
                .map(|n| Col {
                    name: n.clone(),
                    target: ColTarget::Local {
                        level: l,
                        column: n.clone(),
                    },
                })
                .collect(),
        )
    }

    /// A plain `SELECT` core.
    fn core(
        &mut self,
        c: &ast::SelectCore,
        range: TextRange,
        outer: Option<u32>,
        env: Option<u32>,
    ) -> LevelId {
        let l = self.new_level(range, LevelKind::Core);
        if has_error(c.syntax()) {
            self.level(l).unknown_items = true;
        }
        if let Some(from) = c.from_clause() {
            self.add_from_clause(&from, l, outer, env);
        }
        let all: Vec<u32> = (0..self.item_count(l)).collect();
        if let Some(from) = c.from_clause() {
            let sc = self.scope(l, all.clone(), outer, Clause::From, env);
            self.region(from.syntax().text_range(), sc);
        }
        let select = self.scope(l, all.clone(), outer, Clause::Select, env);
        self.region(range, select);
        if let Some(t) = c.target_list() {
            self.scan(t.syntax(), select);
        }
        if let Some(d) = c.distinct_clause()
            && let Some(on) = d.syntax().children().find_map(ast::DistinctOn::cast)
        {
            let sc = self.scope(l, all.clone(), outer, Clause::OrderBy { bare: false }, env);
            let bare = self.scope(l, all.clone(), outer, Clause::OrderBy { bare: true }, env);
            self.region(on.syntax().text_range(), sc);
            for e in on.exprs() {
                self.bare_or_expr(&e, bare, sc);
            }
        }
        if let Some(w) = c.where_clause() {
            let sc = self.scope(l, all.clone(), outer, Clause::Where, env);
            self.region(w.syntax().text_range(), sc);
            self.scan(w.syntax(), sc);
        }
        if let Some(g) = c.group_by_clause() {
            let sc = self.scope(l, all.clone(), outer, Clause::GroupBy { bare: false }, env);
            let bare = self.scope(l, all.clone(), outer, Clause::GroupBy { bare: true }, env);
            self.region(g.syntax().text_range(), sc);
            for e in g.grouping_elements() {
                // MySQL matches GROUP BY columns by field name, qualified or not; an element
                // that is no column reference is recorded as unreadable.
                let name = match &e {
                    ast::GroupingElement::Expr(Expr::ColumnRef(c)) => c
                        .qualified_name()
                        .and_then(|q| self.path(&q))
                        .and_then(|p| p.last().cloned()),
                    _ => None,
                };
                self.level(l).group_names.push(name);
                match e {
                    ast::GroupingElement::Expr(e) => self.bare_or_expr(&e, bare, sc),
                    other => self.scan(other.syntax(), sc),
                }
            }
        }
        if let Some(h) = c.having_clause() {
            let sc = self.scope(l, all.clone(), outer, Clause::Having, env);
            self.region(h.syntax().text_range(), sc);
            self.scan(h.syntax(), sc);
        }
        if let Some(w) = c.window_clause() {
            self.scan(w.syntax(), select);
        }
        let outputs = match c.target_list() {
            Some(t) => self.outputs(t.targets(), l, &all),
            None => Outputs {
                names: Vec::new(),
                complete: true,
            },
        };
        let aliases: Vec<(Option<Name>, TextRange)> = c
            .target_list()
            .iter()
            .flat_map(|t| t.targets())
            .filter_map(|t| {
                let a = t.alias()?;
                Some((
                    self.alias_ident(&a).map(|id| stored(self.d, &id)),
                    t.syntax().text_range(),
                ))
            })
            .collect();
        let lv = self.level(l);
        lv.outputs = outputs;
        lv.aliases = aliases;
        l
    }

    /// An expression whose bare column name (PostgreSQL ORDER BY / GROUP BY) may be an output
    /// name: the bare scope for a one-part column reference, the expression scope otherwise.
    fn bare_or_expr(&mut self, e: &Expr, bare: u32, expr: u32) {
        let is_bare = matches!(e, Expr::ColumnRef(c) if c.qualified_name().is_some_and(|q| q.parts().count() == 1));
        let sc = if is_bare { bare } else { expr };
        self.region(e.syntax().text_range(), sc);
        self.scan(e.syntax(), sc);
    }

    fn order_by(
        &mut self,
        o: Option<ast::OrderByClause>,
        level: LevelId,
        outer: Option<u32>,
        env: Option<u32>,
    ) {
        let Some(o) = o else { return };
        let core = self.t.levels[level.0 as usize].kind == LevelKind::Core;
        let items: Vec<u32> = if core {
            (0..self.item_count(level)).collect()
        } else {
            Vec::new()
        };
        let sc = self.scope(
            level,
            items.clone(),
            outer,
            Clause::OrderBy { bare: false },
            env,
        );
        let bare = self.scope(level, items, outer, Clause::OrderBy { bare: true }, env);
        if !core {
            // A set operation's (or VALUES') ORDER BY names its outputs; what else the server
            // accepts there is not modelled: a miss is not certain.
            self.t.scopes[sc as usize].extra_unknown = true;
            self.t.scopes[bare as usize].extra_unknown = true;
        }
        self.region(o.syntax().text_range(), sc);
        for s in o.sort_items() {
            match s.expr() {
                Some(e) => self.bare_or_expr(&e, bare, sc),
                None => self.scan(s.syntax(), sc),
            }
        }
    }

    fn values(
        &mut self,
        v: &ast::ValuesStmt,
        range: TextRange,
        outer: Option<u32>,
        env: Option<u32>,
    ) -> LevelId {
        let l = self.new_level(range, LevelKind::Outputs);
        let sc = self.scope(l, Vec::new(), outer, Clause::Other, env);
        self.region(range, sc);
        self.scan(v.syntax(), sc);
        let width = v.values_rows().next().map(|r| r.exprs().count());
        let names = width.map(|n| {
            (0..n)
                .map(|i| match self.d {
                    _ if has_pg_rule(self.d) => Some(Name::from(format!("column{}", i + 1))),
                    DialectId::Sqlite => Some(Name::from(format!("column{}", i + 1))),
                    DialectId::MySql => Some(Name::from(format!("column_{i}"))),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        self.level(l).outputs = match names {
            Some(names) => Outputs {
                complete: names.iter().all(Option::is_some),
                names,
            },
            None => Outputs::default(),
        };
        l
    }

    fn table_stmt(
        &mut self,
        t: &ast::TableStmt,
        range: TextRange,
        outer: Option<u32>,
        env: Option<u32>,
    ) -> LevelId {
        let l = self.new_level(range, LevelKind::Core);
        if let Some(path) = t.qualified_name().and_then(|q| self.path(&q)) {
            let item = self.table_ref_item(path, None, env, range);
            self.push_item(l, item);
        } else {
            self.level(l).unknown_items = true;
        }
        let items: Vec<u32> = (0..self.item_count(l)).collect();
        let sc = self.scope(l, items.clone(), outer, Clause::From, env);
        self.region(range, sc);
        let outputs = self.star_outputs(l, &items);
        self.level(l).outputs = outputs;
        l
    }

    // --- FROM ------------------------------------------------------------------------------

    fn add_from_clause(
        &mut self,
        f: &ast::FromClause,
        l: LevelId,
        outer: Option<u32>,
        env: Option<u32>,
    ) {
        if f.syntax().children().any(|n| !FromItem::can_cast(n.kind())) {
            self.level(l).unknown_items = true;
        }
        for item in f.from_items() {
            self.add_from_item(item, l, outer, env);
        }
    }

    /// Adds `item` (and, for a join, its subtree) to `l`; answers the range of item indices.
    fn add_from_item(
        &mut self,
        item: FromItem,
        l: LevelId,
        outer: Option<u32>,
        env: Option<u32>,
    ) -> (u32, u32) {
        // A left-deep join chain is unrolled: its leftmost item first, then each join's right
        // side and constraint, innermost join first.
        let mut chain: Vec<ast::JoinExpr> = Vec::new();
        let mut cur = Some(item);
        while let Some(FromItem::JoinExpr(j)) = &cur {
            let j = j.clone();
            cur = j.lhs();
            chain.push(j);
        }
        let lo = self.item_count(l);
        match cur {
            Some(first) => self.single_item(first, l, outer, env),
            None => self.level(l).unknown_items = true,
        }
        for j in chain.iter().rev() {
            let rhs_lo = self.item_count(l);
            match j.rhs() {
                Some(r) => {
                    self.add_from_item(r, l, outer, env);
                }
                None => self.level(l).unknown_items = true,
            }
            let hi = self.item_count(l);
            let natural = j.join_type().is_some_and(|t| t.natural_kw().is_some());
            match j.join_constraint() {
                Some(ast::JoinConstraint::OnConstraint(on)) => {
                    let sc = self.scope(l, (lo..hi).collect(), outer, Clause::On, env);
                    self.region(on.syntax().text_range(), sc);
                    self.scan(on.syntax(), sc);
                }
                Some(ast::JoinConstraint::UsingConstraint(u)) => {
                    let names: Option<Vec<Ident>> = u
                        .column_list()
                        .map(|c| c.name_refs().map(|n| self.name_ref(&n)).collect())
                        .unwrap_or(None);
                    let d = self.d;
                    let merged_names: Option<Vec<Name>> =
                        names.map(|ns| ns.iter().map(|n| stored(d, n)).collect());
                    match &merged_names {
                        Some(names) => {
                            for n in names {
                                self.level(l).merged.push(Merged {
                                    name: Some(n.clone()),
                                    lo,
                                    hi,
                                });
                            }
                        }
                        None => self.level(l).merged.push(Merged { name: None, lo, hi }),
                    }
                    // Hover on a USING column: both sides.
                    let sc = self.scope(l, (lo..hi).collect(), outer, Clause::On, env);
                    self.region(u.syntax().text_range(), sc);
                    // PostgreSQL 14's `USING (…) AS j`: `j` names the merged columns, and only
                    // qualified.
                    if u.as_kw().is_some() {
                        let alias = u.name().and_then(|n| self.name(&n));
                        let item = Item {
                            uncertain: alias.is_none(),
                            refname: alias,
                            aliased: true,
                            written: Vec::new(),
                            source: Source::Pseudo,
                            cols: match merged_names {
                                Some(names) => Cols::Known(
                                    names
                                        .into_iter()
                                        .map(|n| Col {
                                            name: Some(n.clone()),
                                            target: ColTarget::Merged {
                                                level: l,
                                                column: n,
                                            },
                                        })
                                        .collect(),
                                ),
                                None => Cols::Unknown,
                            },
                            name_only: true,
                            keyword: false,
                            layer: SourceLayer::Local,
                        };
                        self.push_item(l, item);
                    }
                }
                None if natural => self.natural(l, lo, rhs_lo, hi),
                None => {}
            }
        }
        (lo, self.item_count(l))
    }

    /// NATURAL: the column names both sides share, merged (unknown when a side's are).
    fn natural(&mut self, l: LevelId, lo: u32, mid: u32, hi: u32) {
        let lv = &self.t.levels[l.0 as usize];
        let side = |a: u32, b: u32| -> Option<Vec<Name>> {
            let mut out = Vec::new();
            for i in a..b {
                match &lv.items[i as usize].cols {
                    Cols::Known(cols) => {
                        for c in cols {
                            out.push(c.name.clone()?);
                        }
                    }
                    Cols::Unknown => return None,
                }
            }
            Some(out)
        };
        let merged = match (side(lo, mid), side(mid, hi)) {
            (Some(left), Some(right)) => {
                let mut out = Vec::new();
                let mut unsure = false;
                for n in &left {
                    let probe = Ident {
                        text: n.clone(),
                        quoted: true,
                    };
                    let mut hit = false;
                    for r in &right {
                        match crate::lookup::name_matches(&self.ctx, NameClass::Column, r, &probe) {
                            Tri::Yes => hit = true,
                            Tri::Maybe => unsure = true,
                            Tri::No => {}
                        }
                    }
                    if hit {
                        out.push(Merged {
                            name: Some(n.clone()),
                            lo,
                            hi,
                        });
                    }
                }
                if unsure {
                    vec![Merged { name: None, lo, hi }]
                } else {
                    out
                }
            }
            _ => vec![Merged { name: None, lo, hi }],
        };
        self.level(l).merged.extend(merged);
    }

    fn single_item(&mut self, item: FromItem, l: LevelId, outer: Option<u32>, env: Option<u32>) {
        match item {
            FromItem::TableRef(t) => {
                let range = t.syntax().text_range();
                let item = match t.qualified_name().and_then(|q| self.path(&q)) {
                    Some(path) => self.table_ref_item(path, t.alias().as_ref(), env, range),
                    None => {
                        self.level(l).unknown_items = true;
                        return;
                    }
                };
                self.push_item(l, item);
            }
            FromItem::SubqueryRef(s) => {
                let parent = if s.lateral_kw().is_some() {
                    let left: Vec<u32> = (0..self.item_count(l)).collect();
                    Some(self.scope(l, left, outer, Clause::From, env))
                } else {
                    outer
                };
                let Some(sel) = s.select_stmt() else {
                    self.level(l).unknown_items = true;
                    return;
                };
                let child = self.select(&sel, parent, env);
                let mut item = Item {
                    refname: None,
                    aliased: false,
                    written: Vec::new(),
                    source: Source::Derived(child),
                    cols: self.output_cols(child),
                    name_only: false,
                    uncertain: false,
                    keyword: false,
                    layer: SourceLayer::Local,
                };
                self.apply_alias(&mut item, s.alias().as_ref());
                self.push_item(l, item);
            }
            FromItem::FunctionRef(f) => {
                // Table functions see the items to their left (PostgreSQL's implicit LATERAL,
                // SQLite's correlated table-valued functions).
                let left: Vec<u32> = (0..self.item_count(l)).collect();
                let sc = self.scope(l, left, outer, Clause::From, env);
                self.region(f.syntax().text_range(), sc);
                self.scan(f.syntax(), sc);
                let name = f
                    .call_expr()
                    .and_then(|c| c.qualified_name())
                    .and_then(|q| self.path(&q))
                    .and_then(|p| p.last().cloned());
                let mut item = Item {
                    refname: name,
                    aliased: false,
                    written: Vec::new(),
                    source: Source::Function,
                    cols: Cols::Unknown,
                    name_only: false,
                    uncertain: false,
                    keyword: false,
                    layer: SourceLayer::Snapshot,
                };
                self.apply_alias(&mut item, f.alias().as_ref());
                // A column list names a function's columns only partly: still unknown.
                item.cols = Cols::Unknown;
                self.push_item(l, item);
            }
            FromItem::JoinExpr(j) => {
                self.add_from_item(FromItem::JoinExpr(j), l, outer, env);
            }
            FromItem::Paren(p) => match p.from_item() {
                Some(inner) => {
                    self.add_from_item(inner, l, outer, env);
                    // ## m5-t14c: a parenthesised join's alias (`(a JOIN b) AS j`, read since
                    // Task 14c) renames the join and hides its tables' names; not modelled:
                    // misses are uncertain (fail closed).
                    if p.alias().is_some() {
                        self.level(l).unknown_items = true;
                    }
                }
                None => self.level(l).unknown_items = true,
            },
            // `FROM DUAL` names no relation.
            FromItem::DualTable(_) => {}
            // ## m5-t14c (ADR 0010 `m5-t14c`): PostgreSQL's `JSON_TABLE`/`XMLTABLE` are table
            // functions: their expressions see the items to their left (implicit LATERAL), their
            // columns stay unknown (fail closed) and the item is named by its alias only.
            // ## m5-t16b: MySQL/MariaDB read the same `JSON_TABLE` node; there its columns are
            // its column list's names (`json_table_cols`; MySQL has no column alias list).
            FromItem::JsonTable(t) => {
                let cols = if mysql_like(self.d) {
                    self.json_table_cols(&t)
                } else {
                    Cols::Unknown
                };
                self.table_function_item(t.syntax(), cols, l, outer, env)
            }
            FromItem::XmlTable(t) => {
                self.table_function_item(t.syntax(), Cols::Unknown, l, outer, env)
            }
        }
    }

    /// ## m5-t14c: a `JSON_TABLE`/`XMLTABLE` item (`node`): its expressions are read in a scope
    /// over the items to its left; its row type is `cols` (## m5-t16b: MySQL's JSON_TABLE names
    /// its columns; otherwise unknown).
    fn table_function_item(
        &mut self,
        node: &SyntaxNode,
        cols: Cols,
        l: LevelId,
        outer: Option<u32>,
        env: Option<u32>,
    ) {
        let left: Vec<u32> = (0..self.item_count(l)).collect();
        let sc = self.scope(l, left, outer, Clause::From, env);
        self.region(node.text_range(), sc);
        self.scan(node, sc);
        let mut item = Item {
            refname: None,
            aliased: false,
            written: Vec::new(),
            source: Source::Function,
            cols,
            name_only: false,
            uncertain: false,
            keyword: false,
            layer: SourceLayer::Snapshot,
        };
        let alias = node.children().find_map(ast::Alias::cast);
        // A column alias list over unknown columns stays unknown (`apply_alias`).
        self.apply_alias(&mut item, alias.as_ref());
        self.push_item(l, item);
    }

    /// ## m5-t16b: a `JSON_TABLE`'s columns, nested lists included, in the servers' order
    /// (depth first); `Cols::Unknown` when a name cannot be read. A column is known by name
    /// only: its target is no catalog column and no level (`LevelId(u32::MAX)`, so
    /// `col_target` answers `None` and a reference to it resolves `Maybe`, never as a column
    /// of another relation).
    fn json_table_cols(&self, j: &ast::JsonTable) -> Cols {
        let Some(top) = j.json_table_columns() else {
            return Cols::Unknown;
        };
        let mut out = Vec::new();
        let mut stack = vec![top.json_table_columns().collect::<Vec<_>>().into_iter()];
        while let Some(list) = stack.last_mut() {
            let Some(col) = list.next() else {
                stack.pop();
                continue;
            };
            if let Some(nested) = col.json_table_columns() {
                stack.push(nested.json_table_columns().collect::<Vec<_>>().into_iter());
                continue;
            }
            let Some(name) = col.name().and_then(|n| self.name(&n)) else {
                return Cols::Unknown;
            };
            let s = stored(self.d, &name);
            out.push(Col {
                name: Some(s.clone()),
                target: ColTarget::Local {
                    level: LevelId(u32::MAX),
                    column: Some(s),
                },
            });
        }
        Cols::Known(out)
    }

    /// A table reference: a visible CTE for a one-part name, else the catalog.
    fn table_ref_item(
        &mut self,
        path: Vec<Ident>,
        alias: Option<&ast::Alias>,
        env: Option<u32>,
        range: TextRange,
    ) -> Item {
        if let [name] = path.as_slice() {
            match self.find_cte(env, name, range) {
                CteHit::Found(id) => {
                    self.t.cte_uses.push((range, Some(id)));
                    let cte = &self.t.ctes[id as usize];
                    let mut item = Item {
                        refname: Some(name.clone()),
                        aliased: false,
                        written: Vec::new(),
                        source: Source::Cte(id),
                        cols: cte_cols(cte),
                        name_only: false,
                        uncertain: false,
                        keyword: false,
                        layer: SourceLayer::Local,
                    };
                    self.apply_alias(&mut item, alias);
                    return item;
                }
                CteHit::Uncertain(id) => {
                    self.t.cte_uses.push((range, id));
                    let mut item = Item {
                        refname: Some(name.clone()),
                        aliased: false,
                        written: Vec::new(),
                        source: Source::Unknown,
                        cols: Cols::Unknown,
                        name_only: false,
                        uncertain: false,
                        keyword: false,
                        layer: SourceLayer::Local,
                    };
                    self.apply_alias(&mut item, alias);
                    return item;
                }
                CteHit::None => {}
            }
        }
        self.relation_item(path, alias)
    }

    pub(crate) fn find_cte(&self, env: Option<u32>, name: &Ident, at: TextRange) -> CteHit {
        find_cte(&self.t, &self.ctx, env, name, at)
    }

    // --- outputs -----------------------------------------------------------------------------

    fn outputs(
        &self,
        targets: ast::AstChildren<ast::Target>,
        l: LevelId,
        visible: &[u32],
    ) -> Outputs {
        let mut out = Outputs {
            names: Vec::new(),
            complete: true,
        };
        for t in targets {
            if let Some(star) = t.star() {
                let sub = match star.qualified_name() {
                    Some(q) => match self.path(&q) {
                        Some(path) => match star_item(&self.t, &self.ctx, l, visible, &path) {
                            Some(i) => self.star_outputs(l, &[i]),
                            None => Outputs::default(),
                        },
                        None => Outputs::default(),
                    },
                    None => self.star_outputs(l, visible),
                };
                out.complete &= sub.complete;
                out.names.extend(sub.names);
                continue;
            }
            out.names.push(output_name(
                self.d,
                &t,
                |q| self.path(q),
                |a| self.alias_ident(a),
            ));
        }
        out
    }

    /// The outputs of `*` over `items`: unknown with merged columns (their order is the
    /// server's), unknown columns, or MySQL/MariaDB catalog relations (invisible columns are
    /// not marked in the catalog view).
    fn star_outputs(&self, l: LevelId, items: &[u32]) -> Outputs {
        let lv = &self.t.levels[l.0 as usize];
        let mut out = Outputs {
            names: Vec::new(),
            complete: !lv.unknown_items,
        };
        let mut sorted = items.to_vec();
        sorted.sort_unstable();
        if lv.merged.iter().any(|m| m.within(&sorted)) {
            out.complete = false;
            return out;
        }
        for &i in items {
            let item = &lv.items[i as usize];
            if item.name_only {
                continue;
            }
            match &item.cols {
                Cols::Known(cols)
                    if !(mysql_like(self.d) && matches!(item.source, Source::Relation(_))) =>
                {
                    out.names.extend(cols.iter().map(|c| c.name.clone()));
                }
                _ => out.complete = false,
            }
        }
        out
    }

    // --- expressions -------------------------------------------------------------------------

    /// Walks `node` (iteratively) in `scope`: records its column references, looks up its
    /// function names, and builds its subqueries as child levels of `scope`.
    fn scan(&mut self, node: &SyntaxNode, scope: u32) {
        let mut walk = node.preorder();
        while let Some(ev) = walk.next() {
            let WalkEvent::Enter(n) = ev else { continue };
            match n.kind() {
                SyntaxKind::COLUMN_REF => {
                    let path = ast::ColumnRef::cast(n.clone())
                        .and_then(|c| c.qualified_name())
                        .and_then(|q| self.path(&q));
                    // PostgreSQL's attribute notation: `rel.f` may be the call `f(rel)`.
                    if has_pg_rule(self.d)
                        && let Some(p) = &path
                        && p.len() >= 2
                        && let Some(last) = p.last()
                    {
                        self.lookup_function_path(vec![last.clone()]);
                    }
                    self.pending.push(Pending {
                        range: n.text_range(),
                        scope,
                        path,
                    });
                    walk.skip_subtree();
                }
                // ## m5-t28-fr1 (C3): a qualified star (`t.*`) reads its qualifier's row: a
                // reference for self-containment (its column `*` is never found, but the walk
                // stops at the level that holds `t`).
                SyntaxKind::STAR => {
                    let path = ast::Star::cast(n.clone())
                        .and_then(|s| s.qualified_name())
                        .map(|q| self.path(&q));
                    if let Some(path) = path {
                        self.pending.push(Pending {
                            range: n.text_range(),
                            scope,
                            path: path.map(|mut p| {
                                p.push(Ident {
                                    text: Arc::from("*"),
                                    quoted: true,
                                });
                                p
                            }),
                        });
                    }
                    walk.skip_subtree();
                }
                SyntaxKind::SELECT_STMT if n != *node => {
                    let s = ast::SelectStmt::cast(n).expect("a SELECT_STMT node");
                    let env = self.env_of(Some(scope));
                    self.select(&s, Some(scope), env);
                    walk.skip_subtree();
                }
                SyntaxKind::CALL_EXPR => {
                    if let Some(q) = ast::CallExpr::cast(n).and_then(|c| c.qualified_name()) {
                        self.lookup_function(&q);
                    }
                }
                k if n != *node && Stmt::can_cast(k) => walk.skip_subtree(),
                _ => {}
            }
        }
    }

    /// ## m5-t14c: a subscripted or field target: its first part is the column (resolved in
    /// `target_scope`), its later parts field names; its subscripts are expressions read in
    /// `value_scope`.
    fn column_target(&mut self, t: &ast::ColumnTarget, target_scope: u32, value_scope: u32) {
        if let Some(first) = t.name_refs().next() {
            self.target_column(&first, target_scope);
        }
        for e in t.exprs() {
            self.region(e.syntax().text_range(), value_scope);
            self.scan(e.syntax(), value_scope);
        }
    }

    /// Records a column name that resolves in `scope` (an INSERT column, a SET target).
    fn target_column(&mut self, n: &ast::NameRef, scope: u32) {
        let path = self.name_ref(n).map(|i| vec![i]);
        // ## m5-t39: kept for hover too.
        self.t.targets.push(TargetRef {
            range: n.syntax().text_range(),
            scope,
            path: path.clone(),
        });
        self.pending.push(Pending {
            range: n.syntax().text_range(),
            scope,
            path,
        });
    }

    // --- DML ---------------------------------------------------------------------------------

    /// Pseudo rows over `of`'s columns (`excluded`, `old`/`new`, a row alias).
    /// `keyword`: the name is a keyword (`excluded`, `NEW`): it matches an unquoted qualifier
    /// ASCII-caselessly; otherwise `name` is a stored name (`RETURNING WITH (OLD AS o)`).
    fn pseudo(&mut self, l: LevelId, of: u32, name: &str, uncertain: bool, keyword: bool) -> u32 {
        let base = &self.t.levels[l.0 as usize].items[of as usize];
        let item = Item {
            refname: Some(Ident {
                text: Arc::from(name),
                quoted: true,
            }),
            keyword,
            aliased: true,
            written: Vec::new(),
            source: Source::Pseudo,
            cols: base.cols.clone(),
            name_only: true,
            uncertain,
            layer: SourceLayer::Statement,
        };
        self.push_item(l, item)
    }

    /// PostgreSQL's RETURNING pseudo rows over `target`: `old`/`new` on 18 and later (or the
    /// names `RETURNING WITH (…)` gives), uncertain on an unknown version.
    fn returning(
        &mut self,
        r: Option<ast::ReturningClause>,
        l: LevelId,
        target: Option<u32>,
        visible: Vec<u32>,
        outer: Option<u32>,
        env: Option<u32>,
    ) {
        let Some(r) = r else { return };
        let mut items = visible;
        if has_pg_rule(self.d)
            && let Some(t) = target
        {
            let mut names: Vec<(String, bool, bool)> = Vec::new();
            match self.t.pg_major {
                Some(m) if m >= 18 => {
                    // `RETURNING WITH (OLD AS o)` renames the row: `old` is no longer it.
                    let mut renamed = (false, false);
                    if let Some(w) = r.returning_with() {
                        let mut which: Option<bool> = None;
                        for e in w.syntax().children_with_tokens() {
                            match e {
                                rowan::NodeOrToken::Token(t) if t.kind() == SyntaxKind::WORD => {
                                    if t.text().eq_ignore_ascii_case("OLD") {
                                        which = Some(true);
                                    } else if t.text().eq_ignore_ascii_case("NEW") {
                                        which = Some(false);
                                    }
                                }
                                rowan::NodeOrToken::Node(n) => {
                                    if let Some(n) = ast::Name::cast(n) {
                                        match which {
                                            Some(true) => renamed.0 = true,
                                            Some(false) => renamed.1 = true,
                                            None => {}
                                        }
                                        match self.name(&n) {
                                            Some(id) => names.push((
                                                stored(self.d, &id).to_string(),
                                                false,
                                                false,
                                            )),
                                            None => self.level(l).unknown_items = true,
                                        }
                                    }
                                }
                                rowan::NodeOrToken::Token(_) => {}
                            }
                        }
                    }
                    if !renamed.0 {
                        names.push(("old".into(), false, true));
                    }
                    if !renamed.1 {
                        names.push(("new".into(), false, true));
                    }
                }
                Some(_) => {}
                None => {
                    names.push(("old".into(), true, true));
                    names.push(("new".into(), true, true));
                }
            }
            for (n, uncertain, keyword) in names {
                let i = self.pseudo(l, t, &n, uncertain, keyword);
                items.push(i);
            }
        }
        let sc = self.scope(l, items.clone(), outer, Clause::Dml, env);
        self.region(r.syntax().text_range(), sc);
        self.scan(r.syntax(), sc);
        let outputs = match r.target_list() {
            Some(tl) => self.outputs(tl.targets(), l, &items),
            None => Outputs::default(),
        };
        self.level(l).outputs = outputs;
    }

    fn set_items(
        &mut self,
        items: ast::AstChildren<ast::SetItem>,
        target_scope: u32,
        value_scope: u32,
    ) {
        for it in items {
            match it.target() {
                Some(ast::SetTarget::QualifiedName(q)) => {
                    self.region(q.syntax().text_range(), target_scope);
                    // PostgreSQL and SQLite: the first part is the column, later parts are
                    // field names; MySQL may qualify the column with its table.
                    let path = if mysql_like(self.d) {
                        self.path(&q)
                    } else {
                        q.parts()
                            .next()
                            .and_then(|p| self.name_ref(&p))
                            .map(|i| vec![i])
                    };
                    // ## m5-t39: kept for hover: MySQL's whole (maybe qualified) target, else
                    // the first part (the column; later parts are field names).
                    let written = if mysql_like(self.d) {
                        Some(q.syntax().text_range())
                    } else {
                        q.parts().next().map(|p| p.syntax().text_range())
                    };
                    if let Some(range) = written {
                        self.t.targets.push(TargetRef {
                            range,
                            scope: target_scope,
                            path: path.clone(),
                        });
                    }
                    self.pending.push(Pending {
                        range: q.syntax().text_range(),
                        scope: target_scope,
                        path,
                    });
                }
                Some(ast::SetTarget::ColumnList(c)) => {
                    self.region(c.syntax().text_range(), target_scope);
                    for n in c.name_refs() {
                        self.target_column(&n, target_scope);
                    }
                    for t in c.syntax().children().filter_map(ast::ColumnTarget::cast) {
                        self.column_target(&t, target_scope, value_scope);
                    }
                }
                // ## m5-t14c: a subscripted or field target (`a[1]`, `f1[5].q2`).
                Some(ast::SetTarget::ColumnTarget(t)) => {
                    self.region(t.syntax().text_range(), target_scope);
                    self.column_target(&t, target_scope, value_scope);
                }
                None => {}
            }
            if let Some(v) = it.value() {
                self.region(v.syntax().text_range(), value_scope);
                self.scan(v.syntax(), value_scope);
            }
        }
    }

    fn insert(&mut self, i: &ast::InsertStmt, outer: Option<u32>, env: Option<u32>) -> LevelId {
        let env = self.with_clause(i.with_clause(), outer, env);
        let range = i.syntax().text_range();
        let l = self.new_level(range, LevelKind::Dml);
        if has_error(i.syntax()) {
            self.level(l).unknown_items = true;
        }
        let Some(path) = i.qualified_name().and_then(|q| self.path(&q)) else {
            self.level(l).unknown_items = true;
            return l;
        };
        let item = self.relation_item(path, i.alias().as_ref());
        let t = self.push_item(l, item);
        let ts = self.scope(l, vec![t], None, Clause::Dml, env);
        self.region(range, ts);
        if let Some(q) = i.qualified_name() {
            self.target_region(q.syntax().text_range(), l, vec![t]);
        }
        if let Some(cols) = i.column_list() {
            for n in cols.name_refs() {
                self.target_column(&n, ts);
            }
            // ## m5-t14c: `INSERT INTO t (a[1], b.c)`: the column is the first part; a
            // subscript sees no other relation (the source is not visible to the target list).
            for t in cols.syntax().children().filter_map(ast::ColumnTarget::cast) {
                self.column_target(&t, ts, ts);
            }
        }
        let mut from_query = false;
        match i.insert_source() {
            // The source cannot see the target.
            Some(ast::InsertSource::SelectStmt(s)) => {
                from_query = true;
                self.select(&s, outer, env);
            }
            Some(ast::InsertSource::ValuesStmt(v)) => {
                self.values(&v, v.syntax().text_range(), outer, env);
            }
            Some(ast::InsertSource::InsertSetList(sl)) => {
                let vs = self.scope(l, vec![t], outer, Clause::Dml, env);
                self.set_items(sl.set_items(), ts, vs);
            }
            Some(ast::InsertSource::DefaultValues(_)) | None => {}
        }
        // MySQL's row alias (`AS new [(a, b)]`): a name-only row of the inserted values.
        let mut odku_items = vec![t];
        if let Some(ra) = i.row_alias() {
            match ra.name().and_then(|n| self.name(&n)) {
                Some(n) => {
                    let p = self.pseudo(l, t, &n.text, false, false);
                    if let Some(list) = ra.column_alias_list() {
                        let names: Option<Vec<Ident>> =
                            list.names().map(|n| self.name(&n)).collect();
                        let d = self.d;
                        let cols = match names {
                            Some(names) => Cols::Known(
                                names
                                    .iter()
                                    .map(|n| Col {
                                        name: Some(stored(d, n)),
                                        target: ColTarget::Local {
                                            level: l,
                                            column: Some(stored(d, n)),
                                        },
                                    })
                                    .collect(),
                            ),
                            None => Cols::Unknown,
                        };
                        self.level(l).items[p as usize].cols = cols;
                    }
                    // The pseudo row keeps the alias's own spelling.
                    self.level(l).items[p as usize].refname = Some(n);
                    odku_items.push(p);
                }
                None => self.level(l).unknown_items = true,
            }
        }
        for oc in i.on_conflict_clauses() {
            if let Some(target) = oc.conflict_target() {
                self.region(target.syntax().text_range(), ts);
                self.scan(target.syntax(), ts);
            }
            if let Some(action) = oc.conflict_action() {
                let ex = self.pseudo(l, t, "excluded", false, true);
                let cs = self.scope(l, vec![t, ex], outer, Clause::Dml, env);
                self.region(action.syntax().text_range(), cs);
                self.set_items(action.set_items(), ts, cs);
                if let Some(w) = action.where_clause() {
                    self.region(w.syntax().text_range(), cs);
                    self.scan(w.syntax(), cs);
                }
            }
        }
        if let Some(odku) = i.on_duplicate_key_clause() {
            let us = self.scope(l, odku_items, outer, Clause::Dml, env);
            // `INSERT … SELECT … ON DUPLICATE KEY UPDATE` may read the query's columns.
            self.t.scopes[us as usize].extra_unknown = from_query;
            self.region(odku.syntax().text_range(), us);
            self.set_items(odku.set_items(), ts, us);
        }
        self.returning(i.returning_clause(), l, Some(t), vec![t], outer, env);
        l
    }

    fn update(&mut self, u: &ast::UpdateStmt, outer: Option<u32>, env: Option<u32>) -> LevelId {
        let env = self.with_clause(u.with_clause(), outer, env);
        let range = u.syntax().text_range();
        let l = self.new_level(range, LevelKind::Dml);
        if has_error(u.syntax()) {
            self.level(l).unknown_items = true;
        }
        // MySQL's multi-table UPDATE may read a CTE among its tables; PostgreSQL's and
        // SQLite's one target is always a catalog table.
        let (lo, hi) = match u.targets() {
            // ## m5-t39: MySQL's comma list (`UPDATE t, u SET …`) is several `FromItem`s before
            // `SET` (`UpdateStmt::target_items`); `targets()` is only the first, so the others
            // were in no scope and `u.n` was a false certain miss. Every one is a table of the
            // statement (and may be a `SET` target).
            Some(_) if mysql_like(self.d) => {
                let lo = self.item_count(l);
                for t in u.target_items() {
                    self.add_from_item(t, l, outer, env);
                }
                (lo, self.item_count(l))
            }
            Some(t) => {
                let range = t.syntax().text_range();
                let target_env = if mysql_like(self.d) { env } else { None };
                let (lo, hi) = self.add_from_item(t, l, outer, target_env);
                if !mysql_like(self.d) {
                    self.target_region(range, l, (lo..hi).collect());
                }
                (lo, hi)
            }
            None => {
                self.level(l).unknown_items = true;
                (0, 0)
            }
        };
        if let Some(f) = u.from_clause() {
            self.add_from_clause(&f, l, outer, env);
        }
        let all: Vec<u32> = (0..self.item_count(l)).collect();
        let main = self.scope(l, all.clone(), outer, Clause::Dml, env);
        self.region(range, main);
        // SET targets: the target's columns (PostgreSQL and SQLite: the one target; MySQL: the
        // tables before SET).
        let targets: Vec<u32> = if mysql_like(self.d) {
            (lo..hi).collect()
        } else {
            (lo..hi.min(lo + 1)).collect()
        };
        let ts = self.scope(l, targets, None, Clause::Dml, env);
        self.set_items(u.set_items(), ts, main);
        for n in [
            u.where_clause().map(|w| w.syntax().clone()),
            u.where_current_of().map(|w| w.syntax().clone()),
            u.order_by_clause().map(|w| w.syntax().clone()),
            u.limit_clause().map(|w| w.syntax().clone()),
        ]
        .into_iter()
        .flatten()
        {
            self.region(n.text_range(), main);
            self.scan(&n, main);
        }
        let target = (hi > lo).then_some(lo);
        self.returning(u.returning_clause(), l, target, all, outer, env);
        l
    }

    fn delete(&mut self, dl: &ast::DeleteStmt, outer: Option<u32>, env: Option<u32>) -> LevelId {
        let env = self.with_clause(dl.with_clause(), outer, env);
        let range = dl.syntax().text_range();
        let l = self.new_level(range, LevelKind::Dml);
        if has_error(dl.syntax()) {
            self.level(l).unknown_items = true;
        }
        // MySQL's multi-table forms name their targets by the statement's references.
        let mut target_names: Vec<SyntaxNode> = Vec::new();
        let mut target = None;
        if let Some(t) = dl.delete_targets() {
            target_names.extend(t.qualified_names().map(|q| q.syntax().clone()));
            for it in dl.from_items() {
                self.add_from_item(it, l, outer, env);
            }
        } else if mysql_like(self.d) && dl.delete_using().is_some() {
            target_names.extend(dl.from_items().map(|f| f.syntax().clone()));
            if let Some(u) = dl.delete_using() {
                for it in u.from_items() {
                    self.add_from_item(it, l, outer, env);
                }
            }
        } else {
            // The target is a catalog table, never a CTE. MySQL with a visible CTE of the
            // target's name: which one the server takes is not pinned.
            let mut first = true;
            for it in dl.from_items() {
                let range = it.syntax().text_range();
                if mysql_like(self.d)
                    && let FromItem::TableRef(t) = &it
                    && let Some(path) = t.qualified_name().and_then(|q| self.path(&q))
                    && let [name] = path.as_slice()
                    && !matches!(self.find_cte(env, name, range), CteHit::None)
                {
                    let item = Item {
                        refname: Some(name.clone()),
                        aliased: false,
                        written: path.clone(),
                        source: Source::Unknown,
                        cols: Cols::Unknown,
                        name_only: false,
                        uncertain: true,
                        keyword: false,
                        layer: SourceLayer::Snapshot,
                    };
                    let i = self.push_item(l, item);
                    let sc = self.scope(l, vec![i], None, Clause::Opaque, None);
                    self.region(range, sc);
                    if first {
                        target = Some(i);
                    }
                    first = false;
                    continue;
                }
                let (lo, hi) = self.add_from_item(it, l, outer, None);
                self.target_region(range, l, (lo..hi).collect());
                if first && hi > lo {
                    target = Some(lo);
                }
                first = false;
            }
            if let Some(u) = dl.delete_using() {
                for it in u.from_items() {
                    self.add_from_item(it, l, outer, env);
                }
            }
        }
        let all: Vec<u32> = (0..self.item_count(l)).collect();
        let main = self.scope(l, all.clone(), outer, Clause::Dml, env);
        self.region(range, main);
        if !target_names.is_empty() {
            let dt = self.scope(l, all.clone(), None, Clause::DeleteTargets, env);
            for n in target_names {
                self.region(n.text_range(), dt);
            }
        }
        for n in [
            dl.where_clause().map(|w| w.syntax().clone()),
            dl.where_current_of().map(|w| w.syntax().clone()),
            dl.order_by_clause().map(|w| w.syntax().clone()),
            dl.limit_clause().map(|w| w.syntax().clone()),
        ]
        .into_iter()
        .flatten()
        {
            self.region(n.text_range(), main);
            self.scan(&n, main);
        }
        self.returning(dl.returning_clause(), l, target, all, outer, env);
        l
    }

    fn merge(&mut self, m: &ast::MergeStmt, outer: Option<u32>, env: Option<u32>) -> LevelId {
        let env = self.with_clause(m.with_clause(), outer, env);
        let range = m.syntax().text_range();
        let l = self.new_level(range, LevelKind::Dml);
        if has_error(m.syntax()) {
            self.level(l).unknown_items = true;
        }
        let Some(path) = m.qualified_name().and_then(|q| self.path(&q)) else {
            self.level(l).unknown_items = true;
            return l;
        };
        let item = self.relation_item(path, m.alias().as_ref());
        let t = self.push_item(l, item);
        if let Some(q) = m.qualified_name() {
            self.target_region(q.syntax().text_range(), l, vec![t]);
        }
        let (lo, hi) = match m.from_item() {
            Some(s) => self.add_from_item(s, l, outer, env),
            None => {
                self.level(l).unknown_items = true;
                (1, 1)
            }
        };
        let all: Vec<u32> = (0..self.item_count(l)).collect();
        let main = self.scope(l, all.clone(), outer, Clause::Dml, env);
        self.region(range, main);
        if let Some(e) = m.expr() {
            self.region(e.syntax().text_range(), main);
            self.scan(e.syntax(), main);
        }
        let ts = self.scope(l, vec![t], None, Clause::Dml, env);
        for w in m.merge_whens() {
            // MATCHED: target and source; NOT MATCHED [BY TARGET]: the source only; NOT MATCHED
            // BY SOURCE: the target only.
            let items: Vec<u32> = if w.not_kw().is_none() {
                all.clone()
            } else if w.source_kw().is_some() {
                vec![t]
            } else {
                (lo..hi).collect()
            };
            let ws = self.scope(l, items, outer, Clause::Dml, env);
            self.region(w.syntax().text_range(), ws);
            if let Some(cond) = w.expr() {
                self.scan(cond.syntax(), ws);
            }
            if let Some(a) = w.merge_action() {
                self.set_items(a.set_items(), ts, ws);
                if let Some(cols) = a.column_list() {
                    self.region(cols.syntax().text_range(), ts);
                    for n in cols.name_refs() {
                        self.target_column(&n, ts);
                    }
                }
                if let Some(row) = a.values_row() {
                    self.scan(row.syntax(), ws);
                }
            }
        }
        self.returning(m.returning_clause(), l, Some(t), all, outer, env);
        l
    }

    // --- DDL contexts ------------------------------------------------------------------------

    /// A one-table context (`CREATE INDEX`, `CREATE POLICY`, `ALTER TABLE`): its level and the
    /// scope of expressions over the table.
    fn table_context(&mut self, range: TextRange, q: Option<ast::QualifiedName>) -> Option<u32> {
        let path = q.and_then(|q| self.path(&q))?;
        let l = self.new_level(range, LevelKind::Dml);
        let item = self.relation_item(path, None);
        let t = self.push_item(l, item);
        Some(self.scope(l, vec![t], None, Clause::Dml, None))
    }

    fn create_index(&mut self, c: &ast::CreateIndexStmt) {
        let Some(sc) = self.table_context(c.syntax().text_range(), c.qualified_name()) else {
            return;
        };
        if let Some(list) = c.index_column_list() {
            self.region(list.syntax().text_range(), sc);
            for col in list.index_columns() {
                if let Some(e) = col.expr() {
                    self.scan(e.syntax(), sc);
                } else if let Some(n) = col.name_ref() {
                    self.target_column(&n, sc);
                }
            }
        }
        if let Some(w) = c.where_clause() {
            self.region(w.syntax().text_range(), sc);
            self.scan(w.syntax(), sc);
        }
    }

    fn create_policy(&mut self, c: &ast::CreatePolicyStmt) {
        let Some(sc) = self.table_context(c.syntax().text_range(), c.qualified_name()) else {
            return;
        };
        let using = c.policy_using().map(|u| u.syntax().clone());
        let check = c
            .syntax()
            .children()
            .find_map(ast::PolicyCheck::cast)
            .map(|p| p.syntax().clone());
        for n in [using, check].into_iter().flatten() {
            self.region(n.text_range(), sc);
            self.scan(&n, sc);
        }
    }

    fn alter_table(&mut self, a: &ast::AlterTableStmt) {
        let usings: Vec<Expr> = a
            .alter_actions()
            .filter_map(|act| match act {
                ast::AlterAction::AlterColumn(c) => c.alter_column_action(),
                _ => None,
            })
            .filter(|act| act.using_kw().is_some())
            .filter_map(|act| act.expr())
            .collect();
        if usings.is_empty() {
            return;
        }
        let Some(sc) = self.table_context(a.syntax().text_range(), a.qualified_name()) else {
            return;
        };
        for e in usings {
            self.region(e.syntax().text_range(), sc);
            self.scan(e.syntax(), sc);
        }
    }

    /// A row trigger's `NEW`/`OLD` (by its events) in its `WHEN` and its inline body.
    fn create_trigger(&mut self, c: &ast::CreateTriggerStmt) {
        let row_level = c.row_kw().is_some() || !has_pg_rule(self.d);
        if !row_level {
            return;
        }
        let Some(path) = c.table().and_then(|q| self.path(&q)) else {
            return;
        };
        let events: Vec<ast::TriggerEvent> = c.trigger_events().collect();
        if events.is_empty() {
            return;
        }
        let range = c.syntax().text_range();
        let l = self.new_level(range, LevelKind::Dml);
        let item = self.relation_item(path, None);
        let t = self.push_item(l, item);
        let has = |pred: &dyn Fn(&ast::TriggerEvent) -> bool| -> (bool, bool) {
            (events.iter().any(pred), events.iter().all(pred))
        };
        let (any_new, all_new) = has(&|e| e.insert_kw().is_some() || e.update_kw().is_some());
        let (any_old, all_old) = has(&|e| e.delete_kw().is_some() || e.update_kw().is_some());
        let mut rows = Vec::new();
        // The table itself is not visible in the body: only its rows are.
        self.level(l).items[t as usize].name_only = true;
        self.level(l).items[t as usize].refname = None;
        for (name, any, all) in [("new", any_new, all_new), ("old", any_old, all_old)] {
            if any {
                rows.push(self.pseudo(l, t, name, !all, true));
            }
        }
        let sc = self.scope(l, rows, None, Clause::TriggerRows, None);
        if let Some(when) = c.syntax().children().find(|n| Expr::can_cast(n.kind())) {
            self.region(when.text_range(), sc);
            self.scan(&when, sc);
        }
        let Some(action) = c.syntax().children().find_map(ast::TriggerAction::cast) else {
            return;
        };
        if action.execute_kw().is_some() {
            // `EXECUTE FUNCTION f(args)`: the arguments are words, never columns.
            return;
        }
        let stmts: Vec<Stmt> = match action.trigger_body() {
            Some(b) => b.stmts().collect(),
            None => action.stmt().into_iter().collect(),
        };
        for s in stmts {
            self.statement(&s, Some(sc), None);
        }
    }
}

/// Where a one-part relation name lands among the visible CTEs.
pub(crate) enum CteHit {
    Found(u32),
    /// A comparison the server's rule leaves open, or a later sibling of a RECURSIVE list.
    Uncertain(Option<u32>),
    None,
}

pub(crate) fn find_cte(
    t: &ScopeTree,
    ctx: &IdentCtx,
    env: Option<u32>,
    name: &Ident,
    at: TextRange,
) -> CteHit {
    let mut e = env;
    while let Some(id) = e {
        let node = &t.envs[id as usize];
        for &c in node.ctes.iter().rev() {
            let cte = &t.ctes[c as usize];
            // A reference before the CTE's own text is a forward reference.
            let forward = node.list && at.start() < cte.range.start();
            // ## m5-t28-fr1 (C2): with the server's name rule unknown (MySQL's
            // `lower_case_table_names`), two ASCII names that differ beyond ASCII case still
            // never match under any rule.
            let ascii_apart = cte.name.text.is_ascii()
                && name.text.is_ascii()
                && !cte.name.text.eq_ignore_ascii_case(&name.text);
            match idents_match(ctx, NameClass::Table, &cte.name, name) {
                Tri::Maybe if ascii_apart => {}
                Tri::Yes if !forward || node.forward => return CteHit::Found(c),
                Tri::Yes => return CteHit::Uncertain(Some(c)),
                Tri::Maybe => return CteHit::Uncertain(None),
                Tri::No => {}
            }
        }
        e = node.parent;
    }
    CteHit::None
}

fn cte_cols(cte: &Cte) -> Cols {
    match (&cte.cols, cte.body) {
        (Cols::Known(cols), Some(l)) => rename_local(Cols::Known(cols.clone()), l),
        (cols, _) => cols.clone(),
    }
}

/// Points local columns of a not-yet-known level at `l`.
fn rename_local(cols: Cols, l: LevelId) -> Cols {
    match cols {
        Cols::Known(mut cols) => {
            for c in &mut cols {
                if let ColTarget::Local { level, .. } = &mut c.target {
                    *level = l;
                }
            }
            Cols::Known(cols)
        }
        Cols::Unknown => Cols::Unknown,
    }
}

/// The item a qualified `*` names among `visible` (one certain match only).
pub(crate) fn star_item(
    t: &ScopeTree,
    ctx: &IdentCtx,
    l: LevelId,
    visible: &[u32],
    qual: &[Ident],
) -> Option<u32> {
    let lv = &t.levels[l.0 as usize];
    let mut hit = None;
    for &i in visible {
        match resolve::item_matches(ctx, &lv.items[i as usize], qual) {
            Tri::Yes if hit.is_none() => hit = Some(i),
            Tri::No => {}
            _ => return None,
        }
    }
    hit
}

/// The output name of a select-list entry (stored form), where it is certain: its alias, a
/// column reference's column, PostgreSQL's function name for a call; `None` otherwise.
pub(crate) fn output_name(
    d: DialectId,
    t: &ast::Target,
    path: impl Fn(&ast::QualifiedName) -> Option<Vec<Ident>>,
    alias: impl Fn(&ast::Alias) -> Option<Ident>,
) -> Option<Name> {
    if let Some(a) = t.alias() {
        return alias(&a).map(|id| stored(d, &id));
    }
    match t.expr()? {
        Expr::ColumnRef(c) => {
            let p = path(&c.qualified_name()?)?;
            p.last().map(|id| stored(d, id))
        }
        Expr::Call(c) if has_pg_rule(d) => {
            let p = path(&c.qualified_name()?)?;
            p.last().map(|id| stored(d, id))
        }
        _ => None,
    }
}

/// A written qualified name's parts; `None` when a part is unreadable.
pub(crate) fn path_of(d: DialectId, q: &ast::QualifiedName) -> Option<Vec<Ident>> {
    let parts: Option<Vec<Ident>> = q
        .parts()
        .map(|p| first_token(p.syntax()).and_then(|t| ident_of_token(d, &t)))
        .collect();
    parts.filter(|p| !p.is_empty())
}

/// An alias's name (MySQL: a simple string too).
pub(crate) fn alias_of(d: DialectId, a: &ast::Alias) -> Option<Ident> {
    if let Some(n) = a.name() {
        return first_token(n.syntax()).and_then(|t| ident_of_token(d, &t));
    }
    a.string_token().and_then(|t| unquote_string(t.text()))
}

/// Whether `n`'s own text (not a nested query's, which is its own level) holds an error node.
fn has_error(n: &SyntaxNode) -> bool {
    let mut walk = n.preorder();
    while let Some(ev) = walk.next() {
        let WalkEvent::Enter(c) = ev else { continue };
        if c == *n {
            continue;
        }
        match c.kind() {
            SyntaxKind::ERROR => return true,
            SyntaxKind::SELECT_STMT => walk.skip_subtree(),
            k if Stmt::can_cast(k) => walk.skip_subtree(),
            _ => {}
        }
    }
    false
}

/// The first non-trivia token of `n`.
fn first_token(n: &SyntaxNode) -> Option<SyntaxToken> {
    n.children_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| !t.kind().is_trivia())
}

/// An identifier token as written: one part, quotes undone; `None` when it is not one the
/// dialect delimits (PostgreSQL's `U&"…"`, a MySQL `"…"` string), which lookups treat as
/// unknown.
pub(crate) fn ident_of_token(d: DialectId, tok: &SyntaxToken) -> Option<Ident> {
    match tok.kind() {
        SyntaxKind::IDENT | SyntaxKind::WORD | SyntaxKind::QUOTED_IDENT => {
            let q = sql_ident::parse_qualified(d, tok.text())?;
            if q.parts.len() == 1 {
                q.parts.into_iter().next()
            } else {
                None
            }
        }
        _ => None,
    }
}

/// A MySQL alias string (`AS 'x'`) without escapes; `None` when it holds one.
fn unquote_string(text: &str) -> Option<Ident> {
    let q = text.chars().next()?;
    if !matches!(q, '\'' | '"') || text.len() < 2 || !text.ends_with(q) {
        return None;
    }
    let inner = &text[1..text.len() - 1];
    if inner.contains(q) || inner.contains('\\') || inner.is_empty() {
        return None;
    }
    Some(Ident {
        text: Arc::from(inner),
        quoted: true,
    })
}
