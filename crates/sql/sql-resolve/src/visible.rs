//! ## m5-t33a (named exception: a new module of Task 21's crate, SQL-COMPL-01 step 9)
//!
//! What one position of a statement sees, for completion: the range variables of every level
//! from the innermost outwards (with their columns where the tree knows them), the select-list
//! aliases the position's clause sees as bare names, and the CTEs visible there. The scope tree
//! keeps its internals crate-private; this is a read-only projection of it.
//!
//! **Fail closed.** Nothing here decides a name: an item whose columns are not known says so
//! (`columns: None`), a level with an unreadable item or an unread earlier effect is
//! `uncertain`, and a qualifier the server's rule cannot compare matches `Maybe`. Completion
//! offers what is known and reports the rest as incomplete; it never turns an `Unknown` into
//! "nothing there".

use sql_catalog::types::{Name, RelRef};
use sql_dialect::DialectId;
use sql_ident::Ident;
use sql_syntax::TextRange;

use crate::lookup::{Tri, has_pg_rule};
use crate::resolve::{SourceLayer, item_matches};
use crate::scope::{Clause, ColTarget, Cols, LevelId, ScopeTree, Source};

/// How a written qualifier compares with an item's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QualMatch {
    Yes,
    No,
    /// The server's rule for these texts is not pinned, or the item may not exist.
    Maybe,
}

/// Where a visible item's rows come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisibleSource {
    /// A catalog relation (the lookup found it).
    Relation(RelRef),
    /// The relation lookup was certain it does not exist.
    MissingRelation,
    /// A CTE reference, by the CTE's name as written.
    Cte(Ident),
    /// A derived table (a subquery in FROM).
    Derived(LevelId),
    /// A function in FROM.
    Function,
    /// A name-only pseudo row (`excluded`, `old`/`new`, a trigger's `NEW`/`OLD`, a row alias).
    Pseudo,
    /// Not known (an unreadable item, a relation that is not loaded).
    Unknown,
}

/// One column of a visible item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleColumn {
    /// The visible (stored) name.
    pub name: Name,
    /// The catalog column behind it, when the item is a catalog relation.
    pub catalog: Option<(RelRef, Name)>,
}

/// One range variable a position sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleItem {
    /// The name the item is referenced by (its alias, else the written name's last part).
    pub refname: Option<Ident>,
    pub aliased: bool,
    /// The relation path as written (tables only).
    pub written: Vec<Ident>,
    pub source: VisibleSource,
    /// The columns, in order; `None` when they are not known. A column whose name the tree
    /// does not know is left out, and the item is then `columns_partial`.
    pub columns: Option<Vec<VisibleColumn>>,
    pub columns_partial: bool,
    /// Seen only through a qualifier (`excluded`, `old`, `NEW`, a row alias).
    pub name_only: bool,
    /// How the written qualifier compares with this item (`Yes` for every item that is not
    /// name-only when no qualifier was given).
    pub qualifier: QualMatch,
    pub layer: SourceLayer,
    // ## m5-t33b-fr1
    /// A CTE reference's body level (its columns resolve to `Resolved::LocalColumn` there);
    /// `None` for other sources and a CTE whose body the tree cannot read.
    pub cte_body: Option<LevelId>,
}

/// One level (query block) of what a position sees, innermost first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleLevel {
    pub level: LevelId,
    /// 0 for the position's own level, 1 for the next outer one, and so on.
    pub depth: u32,
    pub items: Vec<VisibleItem>,
    /// The level's explicit select-list aliases (stored form) that the position's clause sees
    /// as bare names (PostgreSQL's ORDER BY and GROUP BY, MySQL/MariaDB's and SQLite's rules);
    /// own level only.
    pub aliases: Vec<Name>,
    /// An item of the level could not be read, or an earlier effect was not read: a name the
    /// lists above do not hold may still exist here.
    pub uncertain: bool,
}

/// A CTE visible at the position (innermost WITH first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleCte {
    pub name: Ident,
    /// Its output columns; `None` when not known.
    pub columns: Option<Vec<Name>>,
}

/// What a position sees ([`visible_at`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Visible {
    pub levels: Vec<VisibleLevel>,
    pub ctes: Vec<VisibleCte>,
}

/// What the position `at` (a range of the tree `scopes` was built from) sees, with each item
/// compared against the written `qualifier` (empty: none). `None` outside every modelled scope
/// (the caller then knows nothing about columns there).
pub fn visible_at(scopes: &ScopeTree, at: TextRange, qualifier: &[Ident]) -> Option<Visible> {
    let ctx = scopes.ctx.as_ref()?;
    let d = ctx.dialect;
    let first = scopes.scope_at(at)?;
    let mut out = Visible::default();
    let mut seen: Vec<(LevelId, u32)> = Vec::new();
    let mut cur = Some(first);
    while let Some(sid) = cur {
        let sc = &scopes.scopes[sid as usize];
        let lv = &scopes.levels[sc.level.0 as usize];
        let depth_level = match out.levels.last() {
            Some(l) if l.level == sc.level => out.levels.len() - 1,
            _ => {
                let depth = out.levels.len() as u32;
                out.levels.push(VisibleLevel {
                    level: sc.level,
                    depth,
                    items: Vec::new(),
                    aliases: Vec::new(),
                    uncertain: false,
                });
                out.levels.len() - 1
            }
        };
        let vl = &mut out.levels[depth_level];
        vl.uncertain |= lv.unknown_items || sc.extra_unknown || scopes.misses_unknown;
        if sid == first && aliases_visible(d, sc.clause) {
            for (name, _) in &lv.aliases {
                match name {
                    Some(n) if !vl.aliases.contains(n) => vl.aliases.push(n.clone()),
                    Some(_) => {}
                    None => vl.uncertain = true,
                }
            }
        }
        for &i in &sc.items {
            if seen.contains(&(sc.level, i)) {
                continue;
            }
            seen.push((sc.level, i));
            let item = &lv.items[i as usize];
            let qualifier_match = if qualifier.is_empty() {
                if item.name_only {
                    QualMatch::No
                } else {
                    QualMatch::Yes
                }
            } else {
                match item_matches(ctx, item, qualifier) {
                    Tri::Yes => QualMatch::Yes,
                    Tri::No => QualMatch::No,
                    Tri::Maybe => QualMatch::Maybe,
                }
            };
            let (columns, partial) = match &item.cols {
                Cols::Known(cols) => {
                    let mut partial = false;
                    let list = cols
                        .iter()
                        .filter_map(|c| {
                            let Some(name) = c.name.clone() else {
                                partial = true;
                                return None;
                            };
                            let catalog = match &c.target {
                                ColTarget::Catalog { rel, column } => {
                                    Some((rel.clone(), column.clone()))
                                }
                                _ => None,
                            };
                            Some(VisibleColumn { name, catalog })
                        })
                        .collect();
                    (Some(list), partial)
                }
                Cols::Unknown => (None, false),
            };
            let source = match &item.source {
                Source::Relation(rel) => VisibleSource::Relation(rel.clone()),
                Source::MissingRelation => VisibleSource::MissingRelation,
                Source::Cte(id) => VisibleSource::Cte(scopes.ctes[*id as usize].name.clone()),
                Source::Derived(l) => VisibleSource::Derived(*l),
                Source::Function => VisibleSource::Function,
                Source::Pseudo => VisibleSource::Pseudo,
                Source::Unknown => VisibleSource::Unknown,
            };
            vl.items.push(VisibleItem {
                refname: item.refname.clone(),
                aliased: item.aliased,
                written: item.written.clone(),
                source,
                columns,
                columns_partial: partial,
                name_only: item.name_only,
                qualifier: qualifier_match,
                layer: item.layer,
                cte_body: match &item.source {
                    Source::Cte(id) => scopes.ctes[*id as usize].body,
                    _ => None,
                },
            });
        }
        cur = sc.parent;
    }
    // CTEs: the environment chain of the position's scope, innermost first; a later sibling of
    // a plain WITH list is not visible before its own text.
    let mut e = scopes.scopes[first as usize].env;
    while let Some(id) = e {
        let node = &scopes.envs[id as usize];
        for &c in node.ctes.iter().rev() {
            let cte = &scopes.ctes[c as usize];
            let forward = node.list && at.start() < cte.range.start();
            if forward && !node.forward {
                continue;
            }
            if cte.range.contains_range(at) && !node.list {
                continue;
            }
            if out
                .ctes
                .iter()
                .any(|v| v.name.text == cte.name.text && v.name.quoted == cte.name.quoted)
            {
                continue;
            }
            let columns = match &cte.cols {
                Cols::Known(cols) => cols.iter().map(|c| c.name.clone()).collect(),
                Cols::Unknown => None,
            };
            out.ctes.push(VisibleCte {
                name: cte.name.clone(),
                columns,
            });
        }
        e = node.parent;
    }
    Some(out)
}

/// Whether a clause sees the level's select aliases as bare names (alg/12 SQL-RES-01's matrix;
/// `resolve::output_pref` decides the order, this only whether they are visible at all).
fn aliases_visible(d: DialectId, clause: Clause) -> bool {
    if has_pg_rule(d) {
        return matches!(
            clause,
            Clause::OrderBy { bare: true } | Clause::GroupBy { bare: true }
        );
    }
    match d {
        DialectId::MySql | DialectId::MariaDb => {
            matches!(
                clause,
                Clause::OrderBy { .. } | Clause::GroupBy { .. } | Clause::Having
            )
        }
        DialectId::Sqlite => matches!(
            clause,
            Clause::OrderBy { .. } | Clause::GroupBy { .. } | Clause::Having | Clause::Where
        ),
        _ => false,
    }
}

// ## m5-t33b (named exception: Task 33a's module of Task 21's crate, SQL-COMPL-04 step 4)

/// A column path re-resolved at a position ([`resolve_column_at`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnAt {
    pub resolution: sql_catalog::Lookup<crate::Resolution>,
    /// The level (query block) whose item the name bound to, for a `Found` resolution (## m5-t33b-fr1:
    /// two items of different levels can give the same target, so completion proves the
    /// binding to its own item by the level too).
    pub level: Option<LevelId>,
}

/// The column `path` re-resolved at the position `at` (a range of the tree `scopes` was built
/// from): completion's verified insertion checks that the text it inserts names the column it
/// offered. The same answer as [`crate::resolve_name`] for [`crate::NameKind::Column`] at a node
/// covering `at` (a certain miss is `Unknown` where an earlier effect was not read), for a
/// position that is a range rather than a node (the marker's, or the caret's in the original
/// tree, as [`visible_at`] reads it), with the level it bound at. `Unknown` outside every
/// modelled scope.
pub fn resolve_column_at(
    scopes: &ScopeTree,
    at: TextRange,
    path: &[Ident],
    ctx: &crate::StmtContext,
) -> ColumnAt {
    use sql_catalog::{Lookup, UnknownReason};
    let unknown = || ColumnAt {
        resolution: Lookup::Unknown(UnknownReason::NotLoaded),
        level: None,
    };
    if path.is_empty() || scopes.ctx.is_none() {
        return unknown();
    }
    let Some(scope) = scopes.scope_at(at) else {
        return unknown();
    };
    let (resolution, stop) = crate::resolve::column_in(scopes, scope, path, at);
    match resolution {
        Lookup::Missing(_) if ctx.effects_unknown || scopes.misses_unknown => unknown(),
        resolution => ColumnAt {
            level: match (&resolution, stop) {
                (Lookup::Found(_), crate::resolve::Stop::At(l)) => Some(l),
                _ => None,
            },
            resolution,
        },
    }
}
