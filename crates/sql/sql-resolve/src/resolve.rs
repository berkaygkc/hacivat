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
use sql_syntax::{SyntaxNodePtr, TextRange, TextSize};

use crate::context::StmtContext;
use crate::lookup::{Probe, Tri, has_pg_rule, idents_match, name_matches};
use crate::scope::{
    Clause, ColTarget, Cols, CteHit, Item, Level, LevelId, LevelKind, Scope, ScopeTree, Source,
    find_cte,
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
        NameKind::Column => column_in(scopes, scope, path, at.text_range()).0,
        NameKind::Relation => relation_in(scopes, scope, path, at.text_range()),
        NameKind::Function => function_in(scopes, path),
        _ => unknown(),
    };
    match r {
        Lookup::Missing(_) if ctx.effects_unknown || scopes.misses_unknown => unknown(),
        other => other,
    }
}

// ## m5-t39 (the `## m5-t35-fr1` hover carry)
/// The DML target columns of `scopes` (an INSERT column list, the targets of `SET` lists:
/// UPDATE, MySQL `INSERT … SET` and `ON DUPLICATE KEY UPDATE`, PostgreSQL `ON CONFLICT … DO
/// UPDATE`), each resolved in the scope the builder gave it (the target's columns, never a FROM
/// table's), in the order they are written: the written name's range (statement-relative, as
/// the tree's) and its resolution. A miss is `Unknown` under [`resolve_name`]'s rule (an
/// unread earlier effect, a lookup whose misses are unknown). Diagnostics never read them.
pub fn target_columns(
    scopes: &ScopeTree,
    ctx: &StmtContext,
) -> Vec<(TextRange, Lookup<Resolution>)> {
    scopes
        .targets
        .iter()
        .map(|t| {
            let r = match &t.path {
                Some(path) if !path.is_empty() && scopes.ctx.is_some() => {
                    column_in(scopes, t.scope, path, t.range).0
                }
                _ => unknown(),
            };
            let r = match r {
                Lookup::Missing(_) if ctx.effects_unknown || scopes.misses_unknown => unknown(),
                other => other,
            };
            (t.range, r)
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Relations and functions.

fn relation_in(t: &ScopeTree, scope: u32, path: &[Ident], at: TextRange) -> Lookup<Resolution> {
    let ctx = t.ctx.as_ref().expect("a built tree");
    let sc = &t.scopes[scope as usize];
    match sc.clause {
        Clause::DeleteTargets => return delete_target(t, scope, path),
        Clause::Opaque => return unknown(),
        _ => {}
    }
    if let [name] = path {
        match find_cte(t, ctx, sc.env, name, at) {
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

/// When (and whether) a clause sees the level's output names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputPref {
    Never,
    /// Before the input columns (a bare ORDER BY name).
    First,
    /// After the level's own input columns, before outer levels.
    AfterLocal,
    /// The server's order is not pinned: a name that is both is `Unknown`.
    Either,
}

/// The select-alias visibility matrix (alg/12 SQL-RES-01) with each server's order, as the
/// review of Task 21 verified it:
/// - PostgreSQL: a bare ORDER BY name is an output name first; a bare GROUP BY name an input
///   column first; never in WHERE, HAVING or inside an expression.
/// - MySQL/MariaDB: a bare ORDER BY name output first, inside an expression input first; GROUP
///   BY input first; HAVING output first unless the name is in GROUP BY (then input first).
/// - SQLite: a bare ORDER BY name output first, inside an expression input first; WHERE, GROUP
///   BY and HAVING input first; its output names are the explicit aliases only.
fn output_pref(t: &ScopeTree, d: DialectId, sc: &Scope, c: &Probe<'_>) -> OutputPref {
    let clause = sc.clause;
    if has_pg_rule(d) {
        return match clause {
            Clause::OrderBy { bare: true } => OutputPref::First,
            Clause::GroupBy { bare: true } => OutputPref::AfterLocal,
            _ => OutputPref::Never,
        };
    }
    let mysql = matches!(d, DialectId::MySql | DialectId::MariaDb);
    let sqlite = d == DialectId::Sqlite;
    if !mysql && !sqlite {
        return OutputPref::Never;
    }
    match clause {
        Clause::OrderBy { bare: true } => OutputPref::First,
        Clause::OrderBy { bare: false } | Clause::GroupBy { .. } => OutputPref::AfterLocal,
        Clause::Having if sqlite => OutputPref::AfterLocal,
        Clause::Having => {
            let lv = &t.levels[sc.level.0 as usize];
            let mut grouped = Tri::No;
            for g in &lv.group_names {
                let m = match g {
                    Some(g) => c.test(&crate::lookup::stored(d, g)),
                    None => Tri::Maybe,
                };
                match m {
                    Tri::Yes => {
                        grouped = Tri::Yes;
                        break;
                    }
                    Tri::Maybe => grouped = Tri::Maybe,
                    Tri::No => {}
                }
            }
            match grouped {
                Tri::Yes => OutputPref::AfterLocal,
                Tri::No => OutputPref::First,
                Tri::Maybe => OutputPref::Either,
            }
        }
        Clause::Where if sqlite => OutputPref::AfterLocal,
        _ => OutputPref::Never,
    }
}

// ## m5-t28 (named exception: Task 21's file)
/// Whether a subquery's name may bind an output name of an outer level whose scope serves
/// `clause` ([`outer_pref`] is not `Never`).
pub(crate) fn outer_outputs_visible(d: DialectId, clause: Clause) -> bool {
    !matches!(outer_pref(d, clause), OutputPref::Never)
}

/// The output names a subquery sees in an outer level: the outer clause's rule for a name inside
/// an expression (never the bare-name rule). SQLite's WHERE, GROUP BY, HAVING and ORDER BY
/// read input columns first; MySQL/MariaDB's HAVING, ORDER BY and GROUP BY, and the select list
/// (earlier aliases only), are not pinned for a subquery: a name that is both is `Unknown`.
/// PostgreSQL's output names are never visible to a subquery.
fn outer_pref(d: DialectId, clause: Clause) -> OutputPref {
    if has_pg_rule(d) {
        return OutputPref::Never;
    }
    match (d, clause) {
        (
            DialectId::Sqlite,
            Clause::Where | Clause::Having | Clause::OrderBy { .. } | Clause::GroupBy { .. },
        ) => OutputPref::AfterLocal,
        (
            DialectId::MySql | DialectId::MariaDb,
            Clause::Having | Clause::OrderBy { .. } | Clause::GroupBy { .. } | Clause::Select,
        ) => OutputPref::Either,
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
        ColTarget::Merged { level, column } => Some(Resolved::MergedColumn {
            level: *level,
            column: column.clone(),
        }),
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

/// `c` among the items of `sc` for which `take` holds (name-only rows never), each match a
/// resolution.
fn in_items(
    ctx: &IdentCtx,
    lv: &Level,
    sc: &Scope,
    c: &Probe<'_>,
    take: impl Fn(u32) -> bool,
) -> Result<Vec<Resolution>, ()> {
    let mut hits = Vec::new();
    for &i in &sc.items {
        let item = &lv.items[i as usize];
        if item.name_only || !take(i) {
            continue;
        }
        match in_item(ctx, item, c) {
            Step::Found(r) => hits.push(r),
            Step::Maybe => return Err(()),
            Step::No => {}
        }
    }
    Ok(hits)
}

/// `c` among the input columns a scope sees at its own level (merged first).
fn local(t: &ScopeTree, ctx: &IdentCtx, scope: u32, c: &Probe<'_>) -> Step {
    let sc = &t.scopes[scope as usize];
    let lv = &t.levels[sc.level.0 as usize];
    let uncertain = lv.unknown_items || sc.extra_unknown;
    for &mi in sc.merged.iter().rev() {
        let m = &lv.merged[mi as usize];
        let Some(name) = &m.name else {
            return Step::Maybe;
        };
        match c.test(name) {
            Tri::Yes => {
                // Another item of the scope with the same name makes it ambiguous.
                let others = match in_items(ctx, lv, sc, c, |i| !m.has(i)) {
                    Ok(others) if !uncertain => others,
                    _ => return Step::Maybe,
                };
                return found(
                    Resolved::MergedColumn {
                        level: sc.level,
                        column: name.clone(),
                    },
                    SourceLayer::Local,
                    others.into_iter().map(|r| r.target).collect(),
                );
            }
            Tri::Maybe => return Step::Maybe,
            Tri::No => {}
        }
    }
    let hits = match in_items(ctx, lv, sc, c, |_| true) {
        Ok(hits) if !uncertain => hits,
        _ => return Step::Maybe,
    };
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

/// `c` among a level's output names (SQLite: its explicit aliases only); `before`: only the
/// aliases of select-list entries ending before it (MySQL's select-list subqueries).
fn outputs(t: &ScopeTree, level: LevelId, c: &Probe<'_>, before: Option<TextSize>) -> Step {
    let lv = &t.levels[level.0 as usize];
    let d = t.ctx.as_ref().map(|x| x.dialect);
    let names: Vec<Option<&Name>> = if d == Some(DialectId::Sqlite) || before.is_some() {
        lv.aliases
            .iter()
            .filter(|(_, r)| before.is_none_or(|b| r.end() <= b))
            .map(|(n, _)| n.as_ref())
            .collect()
    } else {
        lv.outputs.names.iter().map(Option::as_ref).collect()
    };
    let complete = d == Some(DialectId::Sqlite) || before.is_some() || lv.outputs.complete;
    let mut hits = Vec::new();
    let mut maybe = !complete;
    for n in names {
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

/// Resolves the column `path` in `scope` (RES-03 step 2), written at `at`, with where the
/// walk stopped.
pub(crate) fn column_in(
    t: &ScopeTree,
    scope: u32,
    path: &[Ident],
    at: TextRange,
) -> (Lookup<Resolution>, Stop) {
    let Some(ctx) = t.ctx.as_ref() else {
        return (unknown(), Stop::Unknown);
    };
    match path {
        [] => (unknown(), Stop::Unknown),
        [c] => unqualified(t, ctx, scope, c, at),
        [qual @ .., c] if qual.len() <= 3 => qualified(t, ctx, scope, qual, c),
        _ => (unknown(), Stop::Unknown),
    }
}

// ## m5-t37 (named exception, C-R1): `m5-t21-fr1` I2 (c) made SQLite's ORDER BY and GROUP BY
// "closed" (never reading an outer query), as SQLite 3.51 answers. The SQLite Hacivat runs (the
// bundled library, 3.54.1) reads the outer query there like the other dialects
// (`hacivat-exec/tests/docker_m5_conformance.rs` `sqlite_select_alias_visibility_matrix`, row
// fr1-9), so the rule is gone: a name an ORDER BY or GROUP BY does not hold goes on outward.

fn unqualified(
    t: &ScopeTree,
    ctx: &IdentCtx,
    scope: u32,
    c: &Ident,
    at: TextRange,
) -> (Lookup<Resolution>, Stop) {
    let d = ctx.dialect;
    let mysql = matches!(d, DialectId::MySql | DialectId::MariaDb);
    let probe = Probe::new(ctx, NameClass::Column, c);
    let mut cur = Some(scope);
    let mut first = true;
    while let Some(sid) = cur {
        let sc = &t.scopes[sid as usize];
        let level = sc.level;
        let pref = if t.levels[level.0 as usize].kind == LevelKind::Unknown {
            OutputPref::Never
        } else if first {
            output_pref(t, d, sc, &probe)
        } else {
            outer_pref(d, sc.clause)
        };
        // A MySQL select-list subquery reads only the earlier aliases of the outer list.
        let before = (!first && mysql && sc.clause == Clause::Select).then_some(at.start());
        let step = match pref {
            OutputPref::First => match outputs(t, level, &probe, None) {
                Step::No => local(t, ctx, sid, &probe),
                other => other,
            },
            OutputPref::AfterLocal => match local(t, ctx, sid, &probe) {
                Step::No => outputs(t, level, &probe, None),
                other => other,
            },
            OutputPref::Either => match (
                local(t, ctx, sid, &probe),
                outputs(t, level, &probe, before),
            ) {
                (Step::Found(r), Step::No) | (Step::No, Step::Found(r)) => Step::Found(r),
                (Step::No, Step::No) => Step::No,
                _ => Step::Maybe,
            },
            OutputPref::Never => local(t, ctx, sid, &probe),
        };
        match step {
            Step::Found(r) => return (Lookup::Found(r), Stop::At(level)),
            Step::Maybe => return (unknown(), Stop::UnknownAt(level)),
            Step::No => {}
        }
        first = false;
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

/// PostgreSQL's attribute notation: `rel.f` with no column `f` is the call `f(rel)`, so a
/// qualified miss is certain only when the function lookup is.
fn attribute_call_missing(t: &ScopeTree, ctx: &IdentCtx, c: &Ident) -> bool {
    if !has_pg_rule(ctx.dialect) {
        return true;
    }
    matches!(
        t.fns.iter().find(|(p, _)| p.len() == 1 && p[0] == *c),
        Some((_, Lookup::Missing(_)))
    )
}

fn qualified(
    t: &ScopeTree,
    ctx: &IdentCtx,
    scope: u32,
    qual: &[Ident],
    c: &Ident,
) -> (Lookup<Resolution>, Stop) {
    let probe = Probe::new(ctx, NameClass::Column, c);
    let d = ctx.dialect;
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
            // ## m5-t37-fr1 (I1): a set operation's (or VALUES') ORDER BY names its result
            // columns and never reads an outer query: SQLite refuses any other term ("1st ORDER
            // BY term does not match any column in the result set", bundled 3.54.1), PostgreSQL
            // too (0A000). A qualified name written there is a miss on SQLite, and not certain
            // elsewhere (or when the walk came from a subquery inside the clause).
            if matches!(sc.clause, Clause::OrderBy { .. }) && lv.kind != LevelKind::Core {
                return if d == DialectId::Sqlite && sid == scope {
                    (missing(), Stop::Missing)
                } else {
                    (unknown(), Stop::UnknownAt(sc.level))
                };
            }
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
            None if attribute_call_missing(t, ctx, c) => (missing(), stop),
            None => (unknown(), stop),
        };
    }
    // PostgreSQL reads `a.b` as a field of the composite column `a` when no item is `a`.
    if has_pg_rule(d)
        && let [q] = qual
        && !matches!(
            unqualified(t, ctx, scope, q, TextRange::default()).0,
            Lookup::Missing(_)
        )
    {
        return (unknown(), Stop::Unknown);
    }
    (missing(), Stop::Missing)
}
