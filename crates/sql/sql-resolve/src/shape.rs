//! `QueryShape` (P-1, M6 HV-RES-09 step 2; Task 21): the range variables and select items of
//! one `SELECT`, with `*` expanded through the catalog.
//!
//! Only a statement that is one plain `SELECT` core (a WITH clause allowed; no set operation,
//! no `VALUES`/`TABLE` body, no `SELECT … INTO`) has a shape; anything else is
//! [`QueryShape::Unknown`]. The shape reads the [`ScopeTree`] built for the same statement: a
//! tree of another statement (no level at the core's text) gives `Unknown`.
//!
//! - A range variable's `relation` is `Found` for a catalog relation, `Missing` when the lookup
//!   was certain it does not exist, and `Unknown` otherwise (a CTE, a derived table, a function
//!   or an unknown relation: M6 treats them as having no origin).
//! - A select item is a `ColumnRef` only when its column resolves to a column of one of the
//!   query's own range variables; `*` is expanded in ordinal order only when every column is
//!   certain (not with `USING`/`NATURAL` merged columns, unknown columns, or MySQL/MariaDB
//!   tables, whose invisible columns the catalog view does not mark); `Aggregate` is a call of a
//!   known aggregate without `OVER`; everything else is an `Expression` (the safe side for M6).

use sql_catalog::CatalogView;
use sql_catalog::lookup::{Lookup, MissingReason, UnknownReason};
use sql_catalog::types::{FnKind, Name, RelRef};
use sql_dialect::DialectId;
use sql_ident::Ident;
use sql_syntax::ast::{self, AstNode, Expr, Stmt};

use crate::context::{PinnedSession, StmtContext};
use crate::lookup::Tri;
use crate::lookup::{CatalogLookup, RelationLookup, has_pg_rule};
use crate::resolve::{Resolved, Stop, column_in, item_matches};
use crate::scope::{
    ColTarget, Cols, Item, LevelId, LevelKind, ScopeTree, Source, alias_of, output_name, path_of,
    star_item,
};

/// One FROM item of the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeVar {
    pub alias: Option<Name>,
    pub relation: Lookup<RelRef>,
}

/// A column of a range variable (an index into [`QueryShape::Select`]'s `range_vars`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnRef {
    pub range_var: usize,
    pub column: Name,
}

/// What a select item is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectItemKind {
    ColumnRef(ColumnRef),
    Expression,
    Aggregate,
    Star {
        range_var: Option<usize>,
        expanded: Lookup<Vec<ColumnRef>>,
    },
}

/// One select item and its output name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectItem {
    pub kind: SelectItemKind,
    pub output_name: Option<Name>,
}

/// The shape of a statement that is one `SELECT`, or `Unknown`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryShape {
    Select {
        range_vars: Vec<RangeVar>,
        items: Vec<SelectItem>,
    },
    Unknown,
}

/// The shape of `stmt`, read from `scopes` (built for `stmt`); `cat` answers function kinds
/// the scopes' lookup could not (an unqualified aggregate through the view's search order).
pub fn query_shape(stmt: &Stmt, scopes: &ScopeTree, cat: Option<&dyn CatalogView>) -> QueryShape {
    let Stmt::Select(s) = stmt else {
        return QueryShape::Unknown;
    };
    let Some(core) = s.core() else {
        return QueryShape::Unknown;
    };
    if s.into_clause().is_some() || core.into_clause().is_some() {
        return QueryShape::Unknown;
    }
    let Some(ctx) = scopes.ctx.as_ref() else {
        return QueryShape::Unknown;
    };
    let d = ctx.dialect;
    let range = s.syntax().text_range();
    let Some(li) = scopes
        .levels
        .iter()
        .position(|l| l.kind == LevelKind::Core && l.range == range)
    else {
        return QueryShape::Unknown;
    };
    let level = LevelId(li as u32);
    let lv = &scopes.levels[li];
    // Range variables: the level's items (a SELECT core has no name-only rows).
    let mut index = vec![None; lv.items.len()];
    let mut range_vars = Vec::new();
    for (i, item) in lv.items.iter().enumerate() {
        if item.name_only {
            continue;
        }
        index[i] = Some(range_vars.len());
        range_vars.push(RangeVar {
            alias: item
                .aliased
                .then(|| item.refname.as_ref().map(|r| crate::lookup::stored(d, r)))
                .flatten(),
            relation: match &item.source {
                Source::Relation(rel) => Lookup::Found(rel.clone()),
                Source::MissingRelation => Lookup::Missing(MissingReason::NotFound),
                _ => Lookup::Unknown(UnknownReason::NotLoaded),
            },
        });
    }
    // The target list's scope: the region of the core's own text.
    let Some(select_scope) = scopes
        .scopes
        .iter()
        .position(|sc| sc.level == level && sc.clause == crate::scope::Clause::Select)
    else {
        return QueryShape::Unknown;
    };
    let visible: Vec<u32> = (0..lv.items.len() as u32).collect();
    let path = |q: &ast::QualifiedName| path_of(d, q);
    let alias = |a: &ast::Alias| alias_of(d, a);
    let mut items = Vec::new();
    for t in core.target_list().iter().flat_map(|tl| tl.targets()) {
        let kind = if let Some(star) = t.star() {
            match star.qualified_name() {
                None => SelectItemKind::Star {
                    range_var: None,
                    expanded: expand(scopes, d, level, &visible, &index),
                },
                Some(q) => match path(&q) {
                    Some(p) => match star_item(scopes, ctx, level, &visible, &p) {
                        Some(i) => SelectItemKind::Star {
                            range_var: index[i as usize],
                            expanded: expand(scopes, d, level, &[i], &index),
                        },
                        None => SelectItemKind::Star {
                            range_var: None,
                            expanded: qualifier_miss(scopes, level, &visible, &p),
                        },
                    },
                    None => SelectItemKind::Star {
                        range_var: None,
                        expanded: Lookup::Unknown(UnknownReason::NotLoaded),
                    },
                },
            }
        } else {
            match t.expr() {
                Some(Expr::ColumnRef(c)) => match c.qualified_name().and_then(|q| path(&q)) {
                    Some(p) => {
                        match column_in(scopes, select_scope as u32, &p, c.syntax().text_range()) {
                            (Lookup::Found(r), Stop::At(l))
                                if l == level && r.ambiguous.is_empty() =>
                            {
                                column_of(&r.target, lv, &index)
                                    .map_or(SelectItemKind::Expression, SelectItemKind::ColumnRef)
                            }
                            _ => SelectItemKind::Expression,
                        }
                    }
                    None => SelectItemKind::Expression,
                },
                Some(Expr::Call(call)) if is_aggregate(scopes, d, &call, cat, &path) => {
                    SelectItemKind::Aggregate
                }
                _ => SelectItemKind::Expression,
            }
        };
        items.push(SelectItem {
            kind,
            output_name: if t.star().is_some() {
                None
            } else {
                output_name(d, &t, path, alias)
            },
        });
    }
    QueryShape::Select { range_vars, items }
}

/// A qualified `*` whose qualifier names no item: `Missing` when certain, else `Unknown`.
fn qualifier_miss(
    scopes: &ScopeTree,
    level: LevelId,
    visible: &[u32],
    qual: &[Ident],
) -> Lookup<Vec<ColumnRef>> {
    let lv = &scopes.levels[level.0 as usize];
    let ctx = scopes.ctx.as_ref().expect("a built tree");
    let certain = !lv.unknown_items
        && visible
            .iter()
            .all(|&i| item_matches(ctx, &lv.items[i as usize], qual) == Tri::No);
    if certain {
        Lookup::Missing(MissingReason::NotFound)
    } else {
        Lookup::Unknown(UnknownReason::NotLoaded)
    }
}

/// The range variable and column a resolved column is (a column of the level's own items).
fn column_of(
    target: &Resolved,
    lv: &crate::scope::Level,
    index: &[Option<usize>],
) -> Option<ColumnRef> {
    for (i, item) in lv.items.iter().enumerate() {
        let Cols::Known(cols) = &item.cols else {
            continue;
        };
        for c in cols {
            let hit = match (&c.target, target) {
                (
                    ColTarget::Catalog { rel, column },
                    Resolved::Column {
                        rel: r,
                        column: col,
                    },
                ) => rel == r && column == col,
                (
                    ColTarget::Local {
                        level,
                        column: Some(column),
                    },
                    Resolved::LocalColumn {
                        level: l,
                        column: col,
                    },
                ) => level == l && column == col,
                _ => false,
            };
            if hit {
                return Some(ColumnRef {
                    range_var: index[i]?,
                    column: match &c.target {
                        ColTarget::Catalog { column, .. } => column.clone(),
                        ColTarget::Local { column, .. } => column.clone()?,
                        ColTarget::Merged { .. } => return None,
                    },
                });
            }
        }
    }
    None
}

/// `*` over `items`, in order: `Found` only when every column is certain (module docs).
fn expand(
    scopes: &ScopeTree,
    d: DialectId,
    level: LevelId,
    items: &[u32],
    index: &[Option<usize>],
) -> Lookup<Vec<ColumnRef>> {
    let lv = &scopes.levels[level.0 as usize];
    let unknown = Lookup::Unknown(UnknownReason::NotLoaded);
    let mut sorted = items.to_vec();
    sorted.sort_unstable();
    if lv.unknown_items || lv.merged.iter().any(|m| m.within(&sorted)) {
        return unknown;
    }
    let mut out = Vec::new();
    for &i in items {
        let item: &Item = &lv.items[i as usize];
        if item.name_only {
            continue;
        }
        if matches!(d, DialectId::MySql | DialectId::MariaDb)
            && matches!(item.source, Source::Relation(_))
        {
            return unknown;
        }
        let (Cols::Known(cols), Some(rv)) = (&item.cols, index[i as usize]) else {
            return unknown;
        };
        for c in cols {
            let column = match &c.target {
                ColTarget::Catalog { column, .. } => column.clone(),
                ColTarget::Local {
                    column: Some(column),
                    ..
                } => column.clone(),
                ColTarget::Local { column: None, .. } | ColTarget::Merged { .. } => return unknown,
            };
            out.push(ColumnRef {
                range_var: rv,
                column,
            });
        }
    }
    Lookup::Found(out)
}

/// The aggregates every supported dialect has under these names (unqualified, no `OVER`),
/// beside the catalog's own `FnKind::Aggregate` rows.
fn known_aggregate(d: DialectId, name: &str) -> bool {
    const COMMON: &[&str] = &["count", "sum", "avg", "min", "max"];
    const PG: &[&str] = &[
        "array_agg",
        "string_agg",
        "bool_and",
        "bool_or",
        "every",
        "json_agg",
        "jsonb_agg",
        "json_object_agg",
        "jsonb_object_agg",
        "stddev",
        "stddev_pop",
        "stddev_samp",
        "variance",
        "var_pop",
        "var_samp",
        "bit_and",
        "bit_or",
        "xmlagg",
    ];
    const MYSQL: &[&str] = &[
        "group_concat",
        "bit_and",
        "bit_or",
        "bit_xor",
        "std",
        "stddev",
        "stddev_pop",
        "stddev_samp",
        "variance",
        "var_pop",
        "var_samp",
        "json_arrayagg",
        "json_objectagg",
    ];
    const SQLITE: &[&str] = &["group_concat", "total"];
    let is = |list: &[&str]| list.iter().any(|a| name.eq_ignore_ascii_case(a));
    is(COMMON)
        || match d {
            _ if has_pg_rule(d) => is(PG),
            DialectId::MySql | DialectId::MariaDb => is(MYSQL),
            DialectId::Sqlite => is(SQLITE),
            _ => false,
        }
}

fn is_aggregate(
    scopes: &ScopeTree,
    d: DialectId,
    call: &ast::CallExpr,
    cat: Option<&dyn CatalogView>,
    path: &dyn Fn(&ast::QualifiedName) -> Option<Vec<Ident>>,
) -> bool {
    if call.over_clause().is_some() {
        return false;
    }
    let Some(p) = call.qualified_name().and_then(|q| path(&q)) else {
        return false;
    };
    // ## m5-t34: the overloads the call's argument count fits decide (SQLite's `max(X)` is the
    // aggregate, `max(X, Y, …)` the scalar one; the curated rows hold both under one name).
    // A signature whose arguments are not known fits any count; when none fits, all decide.
    let n = call.arg_list().map_or(0, |l| l.args().count());
    let fits = |s: &sql_catalog::types::FnSig| match &s.args {
        None => true,
        Some(args) => {
            let required = args.iter().filter(|a| !a.has_default).count();
            let variadic = args
                .iter()
                .any(|a| a.mode == sql_catalog::types::ArgMode::Variadic);
            n >= required && (variadic || n <= args.len())
        }
    };
    let all_aggregate = |sigs: &[sql_catalog::types::FnSig]| {
        let fitting: Vec<&sql_catalog::types::FnSig> = sigs.iter().filter(|s| fits(s)).collect();
        if fitting.is_empty() {
            !sigs.is_empty() && sigs.iter().all(|s| s.kind == FnKind::Aggregate)
        } else {
            fitting.iter().all(|s| s.kind == FnKind::Aggregate)
        }
    };
    match scopes.fns.iter().find(|(q, _)| *q == p).map(|(_, r)| r) {
        Some(Lookup::Found(hit)) => return all_aggregate(&hit.overloads),
        Some(Lookup::Missing(_)) => return false,
        Some(Lookup::Unknown(_)) | None => {}
    }
    if let Some(cat) = cat {
        let ctx = StmtContext::from_session(PinnedSession::unknown());
        match CatalogLookup::new(cat, &ctx).functions(&p) {
            Lookup::Found(hit) => return all_aggregate(&hit.overloads),
            Lookup::Missing(_) => return false,
            Lookup::Unknown(_) => {}
        }
    }
    matches!(p.as_slice(), [name] if known_aggregate(d, &name.text))
        || call.filter_clause().is_some()
        || call.within_group_clause().is_some()
}
