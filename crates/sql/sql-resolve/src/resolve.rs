//! Layered tri-state name resolution (SQL-RES-01/03; Task 21).
//!
//! The layers, in order (first `Found` wins; an `Unknown` on the path makes a later miss
//! `Unknown`; only `Missing` may produce a diagnostic):
//! 1. the local query scope ([`crate::ScopeTree`]: FROM items, CTEs, outer levels, select
//!    aliases where the dialect shows them),
//! 2. the statement context (`excluded`, `old`/`new`, a trigger's `NEW`/`OLD`, a row alias),
//! 3. the session (temporary objects, the search order),
//! 4. the file's DDL before the statement (the overlay's deltas),
//! 5. the live snapshot,
//! 6. built-ins.
//!
//! Layers 3-6 are what the [`crate::RelationLookup`] the scopes were built with answered (in
//! the app an `OverlayView`); every resolution reports its [`SourceLayer`] for hover.
//!
//! **Columns** (RES-03 step 2): qualified names find the item by its alias (or, unaliased,
//! its written name) innermost first, then its column; unqualified names try the merged
//! columns, then the items with known columns (one match `Found`, several `Found` with the
//! others as `ambiguous`), with the clause's select-alias visibility (PostgreSQL ORDER BY: a
//! bare output name first; GROUP BY: input columns first; SQLite: aliases in WHERE too); an item
//! whose columns are unknown at a level stops the walk with `Unknown`. Exhausted: PostgreSQL's
//! whole-row reference, then `Missing`. Name-only rows are seen only qualified. PostgreSQL's
//! and SQLite's system columns (`ctid`, `rowid`, …) are never `Missing`.

use std::sync::Arc;

use sql_catalog::lookup::{Lookup, MissingReason, UnknownReason};
use sql_catalog::types::{FnSig, Name, RelRef};
use sql_dialect::DialectId;
use sql_ident::Ident;
use sql_ident::key::{IdentCtx, NameClass};
use sql_syntax::SyntaxNodePtr;

use crate::context::StmtContext;
use crate::lookup::{Probe, Tri, has_pg_rule, idents_match, name_matches};
use crate::scope::{
    Clause, ColTarget, Cols, CteHit, Item, LevelId, LevelKind, ScopeTree, Source, find_cte,
};

/// One part of a written name, with its quoting.
pub type NamePart = sql_ident::Ident;

/// What kind of object a name position expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NameKind {
    Relation,
    Column,
    Function,
    Schema,
    Database,
    Type,
}

/// Where a resolution came from (RES-03's layers; hover shows it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceLayer {
    /// The statement's own scope: a CTE, a derived table, an alias, a merged column.
    Local,
    /// The statement context: `excluded`, `old`/`new`, a trigger's `NEW`/`OLD`.
    Statement,
    /// The session: a temporary object.
    Session,
    /// The file's DDL before the statement.
    FileDdl,
    /// The live catalog snapshot.
    Snapshot,
    /// The built-ins layer.
    Builtin,
}

/// What a name resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Resolved {
    Relation(RelRef),
    /// A CTE or derived table of the statement, by its body's level and name.
    Local {
        level: LevelId,
        name: Name,
    },
    Column {
        rel: RelRef,
        column: Name,
    },
    /// A column of a CTE or derived table.
    LocalColumn {
        level: LevelId,
        column: Name,
    },
    /// A `USING`/`NATURAL` join column, merged from both sides (at the level of the join).
    MergedColumn {
        level: LevelId,
        column: Name,
    },
    /// A select-list output name (`SELECT x AS y … ORDER BY y`).
    OutputColumn {
        level: LevelId,
        column: Name,
    },
    /// PostgreSQL's whole-row reference (`SELECT t FROM t`): the item's row.
    Row {
        level: LevelId,
        item: u32,
    },
    /// A function, with every overload found along the search order.
    Function {
        schema: Name,
        name: Name,
        overloads: Arc<[FnSig]>,
    },
    Schema(Name),
    Database(Name),
    Type {
        schema: Name,
        name: Name,
    },
}

/// A resolution: its target, the layer it came from, and the other targets of an ambiguous
/// name (INSP-02's `AmbiguousColumn`; empty when the name is not ambiguous).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    pub target: Resolved,
    pub layer: SourceLayer,
    pub ambiguous: Vec<Resolved>,
}

/// Where a column lookup stopped (self-containment reads it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Resolved (or certainly missing) at an item of this level.
    At(LevelId),
    /// Uncertain at this level (an item there might hold the name).
    UnknownAt(LevelId),
    /// Missing everywhere.
    Missing,
    /// Uncertain before any level was reached.
    Unknown,
}

fn unknown<T>() -> Lookup<T> {
    Lookup::Unknown(UnknownReason::NotLoaded)
}

fn missing<T>() -> Lookup<T> {
    Lookup::Missing(MissingReason::NotFound)
}

/// Resolves `path` of `kind` at `at` (a node of the tree `scopes` was built from) against
/// `scopes` and `ctx`. A position outside every modelled scope, a kind the scopes do not hold
/// (schemas, databases, types), or a name the builder did not look up is `Unknown`.
pub fn resolve_name(
    path: &[NamePart],
    kind: NameKind,
    at: SyntaxNodePtr,
    scopes: &ScopeTree,
    ctx: &StmtContext,
) -> Lookup<Resolution> {
    if path.is_empty() || scopes.ctx.is_none() {
        return unknown();
    }
    let Some(scope) = scopes.scope_at(at.text_range()) else {
        return unknown();
    };
    let r = match kind {
        NameKind::Column => column_in(scopes, scope, path).0,
        NameKind::Relation => relation_in(scopes, scope, path),
        NameKind::Function => function_in(scopes, path),
        _ => unknown(),
    };
    match r {
        Lookup::Missing(_) if ctx.effects_unknown || scopes.misses_unknown => unknown(),
        other => other,
    }
}

// ---------------------------------------------------------------------------------------------
// Relations and functions.

fn relation_in(t: &ScopeTree, scope: u32, path: &[Ident]) -> Lookup<Resolution> {
    let ctx = t.ctx.as_ref().expect("a built tree");
    let sc = &t.scopes[scope as usize];
    if sc.clause == Clause::DeleteTargets {
        return delete_target(t, scope, path);
    }
    if let [name] = path {
        match find_cte(t, ctx, sc.env, name) {
            CteHit::Found(id) => {
                let cte = &t.ctes[id as usize];
                return match cte.body {
                    Some(level) => Lookup::Found(Resolution {
                        target: Resolved::Local {
                            level,
                            name: crate::lookup::stored(ctx.dialect, &cte.name),
                        },
                        layer: SourceLayer::Local,
                        ambiguous: Vec::new(),
                    }),
                    None => unknown(),
                };
            }
            CteHit::Uncertain(_) => return unknown(),
            CteHit::None => {}
        }
    }
    match t.rels.iter().find(|(p, _)| p.as_slice() == path) {
        Some((_, Lookup::Found(hit))) => Lookup::Found(Resolution {
            target: Resolved::Relation(hit.info.name.clone()),
            layer: hit.layer,
            ambiguous: Vec::new(),
        }),
        Some((_, Lookup::Missing(r))) => Lookup::Missing(*r),
        Some((_, Lookup::Unknown(r))) => Lookup::Unknown(*r),
        None => unknown(),
    }
}

/// A MySQL multi-table DELETE target: an alias (or unaliased name) of the statement's
/// references, never compared with a table name directly (ADR 0010 `m5-t15-fr1`).
fn delete_target(t: &ScopeTree, scope: u32, path: &[Ident]) -> Lookup<Resolution> {
    let ctx = t.ctx.as_ref().expect("a built tree");
    let sc = &t.scopes[scope as usize];
    let lv = &t.levels[sc.level.0 as usize];
    let mut hits = Vec::new();
    let mut maybe = lv.unknown_items;
    for &i in &sc.items {
        match item_matches(ctx, &lv.items[i as usize], path) {
            Tri::Yes => hits.push(i),
            Tri::Maybe => maybe = true,
            Tri::No => {}
        }
    }
    if maybe || hits.len() > 1 {
        return unknown();
    }
    let Some(&i) = hits.first() else {
        return missing();
    };
    let item = &lv.items[i as usize];
    let target = match &item.source {
        Source::Relation(rel) => Resolved::Relation(rel.clone()),
        Source::Cte(id) => match t.ctes[*id as usize].body {
            Some(level) => Resolved::Local {
                level,
                name: crate::lookup::stored(ctx.dialect, &t.ctes[*id as usize].name),
            },
            None => return unknown(),
        },
        Source::Derived(level) => Resolved::Local {
            level: *level,
            name: item
                .refname
                .as_ref()
                .map_or_else(|| Name::from(""), |r| crate::lookup::stored(ctx.dialect, r)),
        },
        _ => return unknown(),
    };
    Lookup::Found(Resolution {
        target,
        layer: item.layer,
        ambiguous: Vec::new(),
    })
}

fn function_in(t: &ScopeTree, path: &[Ident]) -> Lookup<Resolution> {
    match t.fns.iter().find(|(p, _)| p.as_slice() == path) {
        Some((_, Lookup::Found(hit))) => match hit.overloads.first() {
            Some(first) => Lookup::Found(Resolution {
                target: Resolved::Function {
                    schema: first.schema.clone(),
                    name: first.name.clone(),
                    overloads: hit.overloads.clone(),
                },
                layer: hit.layer,
                ambiguous: Vec::new(),
            }),
            None => unknown(),
        },
        Some((_, Lookup::Missing(r))) => Lookup::Missing(*r),
        Some((_, Lookup::Unknown(r))) => Lookup::Unknown(*r),
        None => unknown(),
    }
}

// ---------------------------------------------------------------------------------------------
// Columns.

/// Whether `item` answers to the qualifier `qual` (`q`, `s.t`, `db.s.t`).
pub(crate) fn item_matches(ctx: &IdentCtx, item: &Item, qual: &[Ident]) -> Tri {
    let Some(last) = qual.last() else {
        return Tri::No;
    };
    let named = match &item.refname {
        Some(r) if item.keyword => {
            if last.quoted {
                Tri::Maybe
            } else if r.text.eq_ignore_ascii_case(&last.text) {
                Tri::Yes
            } else {
                Tri::No
            }
        }
        Some(r) => idents_match(ctx, NameClass::Table, r, last),
        None if item.uncertain => Tri::Maybe,
        None => Tri::No,
    };
    let named = match (named, item.uncertain) {
        (Tri::Yes, true) => Tri::Maybe,
        (n, _) => n,
    };
    match qual.len() {
        1 => named,
        // `s.t`: an unaliased relation item in schema `s`.
        2 if item.aliased || named == Tri::No => Tri::No,
        2 => {
            let schema = &qual[0];
            let s = match &item.source {
                Source::Relation(rel) => name_matches(ctx, NameClass::Schema, &rel.schema, schema),
                _ if item.written.len() >= 2 => idents_match(
                    ctx,
                    NameClass::Schema,
                    &item.written[item.written.len() - 2],
                    schema,
                ),
                Source::Cte(_) | Source::Derived(_) | Source::Pseudo => Tri::No,
                _ => Tri::Maybe,
            };
            match (named, s) {
                (_, Tri::No) => Tri::No,
                (Tri::Yes, Tri::Yes) => Tri::Yes,
                _ => Tri::Maybe,
            }
        }
        _ if named == Tri::No => Tri::No,
        _ => Tri::Maybe,
    }
}

/// When a clause sees the level's output names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputPref {
    Never,
    /// Before the input columns (ORDER BY).
    First,
    /// After the level's own input columns, before outer levels (GROUP BY; SQLite WHERE).
    AfterLocal,
}

/// The select-alias visibility matrix (alg/12 SQL-RES-01) with each dialect's preference.
fn output_pref(d: DialectId, clause: Clause) -> OutputPref {
    match clause {
        _ if has_pg_rule(d) => match clause {
            // A bare name only, never inside an expression.
            Clause::OrderBy { bare: true } => OutputPref::First,
            Clause::GroupBy { bare: true } => OutputPref::AfterLocal,
            _ => OutputPref::Never,
        },
        Clause::OrderBy { .. } => match d {
            DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite => OutputPref::First,
            _ => OutputPref::Never,
        },
        Clause::GroupBy { .. } | Clause::Having => match d {
            DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite => OutputPref::AfterLocal,
            _ => OutputPref::Never,
        },
        Clause::Where if d == DialectId::Sqlite => OutputPref::AfterLocal,
        _ => OutputPref::Never,
    }
}

/// System columns the catalog view does not list but the server accepts on a table.
fn is_system_column(d: DialectId, name: &Ident) -> bool {
    if has_pg_rule(d) {
        let t = sql_ident::fold(d, &name.text, name.quoted);
        matches!(
            &*t,
            "ctid" | "xmin" | "xmax" | "cmin" | "cmax" | "tableoid" | "oid"
        )
    } else if d == DialectId::Sqlite {
        ["rowid", "oid", "_rowid_"]
            .iter()
            .any(|s| name.text.eq_ignore_ascii_case(s))
    } else {
        false
    }
}

enum Step {
    Found(Resolution),
    Maybe,
    No,
}

fn found(target: Resolved, layer: SourceLayer, ambiguous: Vec<Resolved>) -> Step {
    Step::Found(Resolution {
        target,
        layer,
        ambiguous,
    })
}

fn col_target(target: &ColTarget, name: &Name) -> Option<Resolved> {
    match target {
        ColTarget::Catalog { rel, column } => Some(Resolved::Column {
            rel: rel.clone(),
            column: column.clone(),
        }),
        ColTarget::Local { level, column } if level.0 != u32::MAX => Some(Resolved::LocalColumn {
            level: *level,
            column: column.clone().unwrap_or_else(|| name.clone()),
        }),
        ColTarget::Local { .. } => None,
    }
}

/// `c` among one item's columns.
fn in_item(ctx: &IdentCtx, item: &Item, c: &Probe<'_>) -> Step {
    let Cols::Known(cols) = &item.cols else {
        return Step::Maybe;
    };
    let mut hits = Vec::new();
    let mut maybe = false;
    for col in cols {
        match &col.name {
            None => maybe = true,
            Some(n) => match c.test(n) {
                Tri::Yes => match col_target(&col.target, n) {
                    Some(r) => hits.push(r),
                    None => maybe = true,
                },
                Tri::Maybe => maybe = true,
                Tri::No => {}
            },
        }
    }
    if hits.is_empty()
        && matches!(item.source, Source::Relation(_))
        && is_system_column(ctx.dialect, c.ident)
    {
        maybe = true;
    }
    if maybe {
        return Step::Maybe;
    }
    let mut hits = hits.into_iter();
    match hits.next() {
        Some(first) => found(first, item.layer, hits.collect()),
        None => Step::No,
    }
}

/// `c` among the input columns a scope sees at its own level (merged first).
fn local(t: &ScopeTree, ctx: &IdentCtx, scope: u32, c: &Probe<'_>) -> Step {
    let sc = &t.scopes[scope as usize];
    let lv = &t.levels[sc.level.0 as usize];
    for m in lv.merged.iter().rev() {
        if !m.items.iter().all(|i| sc.items.contains(i)) {
            continue;
        }
        let Some(name) = &m.name else {
            return Step::Maybe;
        };
        match c.test(name) {
            Tri::Yes => {
                return found(
                    Resolved::MergedColumn {
                        level: sc.level,
                        column: name.clone(),
                    },
                    SourceLayer::Local,
                    Vec::new(),
                );
            }
            Tri::Maybe => return Step::Maybe,
            Tri::No => {}
        }
    }
    let mut hits: Vec<Resolution> = Vec::new();
    let mut maybe = lv.unknown_items || sc.extra_unknown;
    for &i in &sc.items {
        let item = &lv.items[i as usize];
        if item.name_only {
            continue;
        }
        match in_item(ctx, item, c) {
            Step::Found(r) => hits.push(r),
            Step::Maybe => maybe = true,
            Step::No => {}
        }
    }
    if maybe {
        return Step::Maybe;
    }
    let mut hits = hits.into_iter();
    match hits.next() {
        Some(mut first) => {
            for r in hits {
                first.ambiguous.push(r.target);
                first.ambiguous.extend(r.ambiguous);
            }
            Step::Found(first)
        }
        None => Step::No,
    }
}

/// `c` among a level's output names.
fn outputs(t: &ScopeTree, level: LevelId, c: &Probe<'_>) -> Step {
    let out = &t.levels[level.0 as usize].outputs;
    let mut hits = Vec::new();
    let mut maybe = !out.complete;
    for n in &out.names {
        match n {
            None => maybe = true,
            Some(n) => match c.test(n) {
                Tri::Yes => hits.push(Resolved::OutputColumn {
                    level,
                    column: n.clone(),
                }),
                Tri::Maybe => maybe = true,
                Tri::No => {}
            },
        }
    }
    if maybe {
        return Step::Maybe;
    }
    let mut hits = hits.into_iter();
    match hits.next() {
        Some(first) => found(first, SourceLayer::Local, hits.collect()),
        None => Step::No,
    }
}

/// Resolves the column `path` in `scope` (RES-03 step 2), with where the walk stopped.
pub(crate) fn column_in(t: &ScopeTree, scope: u32, path: &[Ident]) -> (Lookup<Resolution>, Stop) {
    let Some(ctx) = t.ctx.as_ref() else {
        return (unknown(), Stop::Unknown);
    };
    match path {
        [] => (unknown(), Stop::Unknown),
        [c] => unqualified(t, ctx, scope, c),
        [qual @ .., c] if qual.len() <= 3 => qualified(t, ctx, scope, qual, c),
        _ => (unknown(), Stop::Unknown),
    }
}

fn unqualified(t: &ScopeTree, ctx: &IdentCtx, scope: u32, c: &Ident) -> (Lookup<Resolution>, Stop) {
    let d = ctx.dialect;
    let probe = Probe::new(ctx, NameClass::Column, c);
    let mut cur = Some(scope);
    while let Some(sid) = cur {
        let sc = &t.scopes[sid as usize];
        let level = sc.level;
        let pref = if t.levels[level.0 as usize].kind == LevelKind::Unknown {
            OutputPref::Never
        } else {
            output_pref(d, sc.clause)
        };
        let mut steps = Vec::with_capacity(2);
        if pref == OutputPref::First {
            steps.push(true);
        }
        steps.push(false);
        if pref == OutputPref::AfterLocal {
            steps.push(true);
        }
        for is_output in steps {
            let step = if is_output {
                outputs(t, level, &probe)
            } else {
                local(t, ctx, sid, &probe)
            };
            match step {
                Step::Found(r) => return (Lookup::Found(r), Stop::At(level)),
                Step::Maybe => return (unknown(), Stop::UnknownAt(level)),
                Step::No => {}
            }
        }
        cur = sc.parent;
    }
    // PostgreSQL: a name that is no column may be a whole-row reference to an item.
    if has_pg_rule(d) {
        let mut cur = Some(scope);
        while let Some(sid) = cur {
            let sc = &t.scopes[sid as usize];
            let lv = &t.levels[sc.level.0 as usize];
            for &i in &sc.items {
                let item = &lv.items[i as usize];
                if item.name_only {
                    continue;
                }
                match item_matches(ctx, item, std::slice::from_ref(c)) {
                    Tri::Yes => {
                        return (
                            Lookup::Found(Resolution {
                                target: Resolved::Row {
                                    level: sc.level,
                                    item: i,
                                },
                                layer: item.layer,
                                ambiguous: Vec::new(),
                            }),
                            Stop::At(sc.level),
                        );
                    }
                    Tri::Maybe => return (unknown(), Stop::UnknownAt(sc.level)),
                    Tri::No => {}
                }
            }
            cur = sc.parent;
        }
    }
    (missing(), Stop::Missing)
}

fn qualified(
    t: &ScopeTree,
    ctx: &IdentCtx,
    scope: u32,
    qual: &[Ident],
    c: &Ident,
) -> (Lookup<Resolution>, Stop) {
    let probe = Probe::new(ctx, NameClass::Column, c);
    let mut cur = Some(scope);
    while let Some(sid) = cur {
        let sc = &t.scopes[sid as usize];
        let lv = &t.levels[sc.level.0 as usize];
        let mut hits = Vec::new();
        let mut maybe = lv.unknown_items;
        for &i in &sc.items {
            match item_matches(ctx, &lv.items[i as usize], qual) {
                Tri::Yes => hits.push(i),
                Tri::Maybe => maybe = true,
                Tri::No => {}
            }
        }
        if hits.is_empty() && !maybe {
            cur = sc.parent;
            continue;
        }
        let stop = Stop::At(sc.level);
        if maybe {
            return (unknown(), Stop::UnknownAt(sc.level));
        }
        let mut results = Vec::new();
        for &i in &hits {
            match in_item(ctx, &lv.items[i as usize], &probe) {
                Step::Found(r) => results.push(r),
                Step::Maybe => return (unknown(), stop),
                Step::No => {}
            }
        }
        // The qualifier names more than one item (a duplicated alias): the server refuses it.
        if hits.len() > 1 {
            let mut results = results.into_iter();
            return match results.next() {
                Some(mut first) => {
                    for r in results {
                        first.ambiguous.push(r.target);
                    }
                    (Lookup::Found(first), stop)
                }
                None => (unknown(), stop),
            };
        }
        return match results.pop() {
            Some(r) => (Lookup::Found(r), stop),
            None => (missing(), stop),
        };
    }
    // PostgreSQL reads `a.b` as a field of the composite column `a` when no item is `a`.
    if has_pg_rule(ctx.dialect)
        && let [q] = qual
        && !matches!(unqualified(t, ctx, scope, q).0, Lookup::Missing(_))
    {
        return (unknown(), Stop::Unknown);
    }
    (missing(), Stop::Missing)
}
