//! The catalog side of resolution (SQL-RES-03 layers 3-6; Task 21): what the scope builder asks
//! about relations, their columns and functions, through [`RelationLookup`].
//!
//! - [`CatalogLookup`] answers through a [`CatalogView`] (in the app an [`OverlayView`]: the
//!   snapshot with the session's and the file's deltas, R-M5-33) and the search order in force:
//!   the statement context's when it is known (Task 22 folds in-file `SET search_path`/`USE`/
//!   `ATTACH`), else [`CatalogView::search_path`] (M4's PostgreSQL `pg_temp`/`pg_catalog`/`$user`
//!   placement, MySQL's current database, SQLite's `temp`, `main`, attached schemas; T49).
//!   `sql-resolve` never re-implements the search-path matrix.
//! - [`NoCatalog`] knows nothing: every answer is `Unknown(NotLoaded)` (syntax-only callers).
//!
//! **Typed names** go through the overlay's probes ([`probe_relation`]): a name whose server
//! rule is not pinned answers `Unknown(ServerDependent)`, never `Missing` (R-M4-41).
//!
//! **Fail closed.** The search order walks the path in order; the first `Found` wins only when
//! no earlier entry answered `Unknown` (that entry might hold the name and shadow the later one).
//! One exemption, so an unloaded `pg_catalog` does not hide every user table: on PostgreSQL's
//! own rule a relation name that does not start with `pg_` is never in `pg_catalog` (its tables
//! and views are all `pg_*`), so an `Unknown` there does not block it. A path that is unknown or
//! empty answers `Unknown`.

use std::sync::Arc;

use sql_catalog::lookup::{Lookup, MissingReason, UnknownReason};
use sql_catalog::overlay::{RelEntry, probe_relation};
use sql_catalog::types::{ColumnInfo, FnSig, Name, RelInfo, RelRef};
use sql_catalog::{BuiltinLayer, CatalogView, OverlayView, SearchPathEntry};
use sql_dialect::{DialectId, PgWireFlavor};
use sql_ident::Ident;
use sql_ident::key::{
    FoldRule, IdentCtx, IdentKey, NameClass, has_non_ascii_cased, match_key, pinned_column_eq,
};

use crate::context::StmtContext;
use crate::resolve::SourceLayer;

/// A relation the lookup found, and the layer it came from (hover, RES-03).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelHit {
    pub info: RelInfo,
    pub layer: SourceLayer,
}

/// The overloads of a function name the lookup found, and the layer they came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnHit {
    /// Every overload along the search order (PostgreSQL overloads compete across schemas).
    pub overloads: Arc<[FnSig]>,
    pub layer: SourceLayer,
}

/// What the scope builder asks the catalog (RES-03 layers 3-6). Names are typed (text and
/// quoting) so an implementation can answer `Unknown(ServerDependent)` where the server's rule
/// for the text is not pinned (R-M4-41).
pub trait RelationLookup {
    /// The server's identifier matching context (aliases, CTE and column names are compared
    /// with it).
    fn ident_ctx(&self) -> &IdentCtx;
    /// The relation `path` names: one part through the search order, two parts in that schema
    /// (MySQL/MariaDB: database), three parts PostgreSQL's `db.schema.name`.
    fn relation(&self, path: &[Ident]) -> Lookup<RelHit>;
    /// The columns of `rel`, in ordinal order.
    fn columns(&self, rel: &RelRef) -> Lookup<Arc<[ColumnInfo]>>;
    /// The function `path` names (built-ins by the dialect's rule for an unqualified call).
    fn functions(&self, path: &[Ident]) -> Lookup<FnHit>;
    /// An earlier statement had effects nobody could read (SEM-02): every miss is `Unknown`.
    fn misses_unknown(&self) -> bool {
        false
    }
}

/// A lookup that knows nothing: every answer is `Unknown(NotLoaded)` (syntax-only callers,
/// such as the subquery oracle of Task 28).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoCatalog {
    ctx: IdentCtx,
}

impl NoCatalog {
    /// The empty lookup of `dialect` (`lower_case_table_names = 0`, no encoding).
    pub fn new(dialect: DialectId) -> Self {
        NoCatalog {
            ctx: IdentCtx::new(dialect),
        }
    }

    // ## m5-t28-fr1 (named exception: Task 21's file)
    /// The empty lookup under `ctx` (the subquery oracle's: `lower_case_table_names` unknown).
    pub fn with_ctx(ctx: IdentCtx) -> Self {
        NoCatalog { ctx }
    }
}

impl RelationLookup for NoCatalog {
    fn ident_ctx(&self) -> &IdentCtx {
        &self.ctx
    }
    fn relation(&self, _: &[Ident]) -> Lookup<RelHit> {
        Lookup::Unknown(UnknownReason::NotLoaded)
    }
    fn columns(&self, _: &RelRef) -> Lookup<Arc<[ColumnInfo]>> {
        Lookup::Unknown(UnknownReason::NotLoaded)
    }
    fn functions(&self, _: &[Ident]) -> Lookup<FnHit> {
        Lookup::Unknown(UnknownReason::NotLoaded)
    }
}

/// [`RelationLookup`] over a [`CatalogView`] and the search order in force (module docs).
pub struct CatalogLookup<'a> {
    view: &'a dyn CatalogView,
    overlay: Option<&'a OverlayView>,
    builtins: BuiltinLayer,
    path: Lookup<Arc<[SearchPathEntry]>>,
    database: Option<Name>,
    misses_unknown: bool,
}

impl<'a> CatalogLookup<'a> {
    /// The lookup of `view` in the context `ctx`: the context's search order when it is known,
    /// else the view's; `ctx.effects_unknown` turns every miss into `Unknown`. Built-ins are the
    /// dialect's default layer ([`BuiltinLayer::for_dialect`]).
    pub fn new(view: &'a dyn CatalogView, ctx: &StmtContext) -> Self {
        let path = match &ctx.session.search_path {
            Lookup::Found(p) => Lookup::Found(p.clone()),
            _ => view.search_path(),
        };
        CatalogLookup {
            builtins: BuiltinLayer::for_dialect(view.ident_ctx().dialect),
            view,
            overlay: None,
            path,
            database: ctx.session.database.clone(),
            misses_unknown: ctx.effects_unknown,
        }
    }

    /// The lookup of an overlay: as [`CatalogLookup::new`], with the overlay's built-ins layer,
    /// and file-created relations reported as [`SourceLayer::FileDdl`].
    pub fn overlay(view: &'a OverlayView, ctx: &StmtContext) -> Self {
        let mut l = CatalogLookup::new(view, ctx);
        l.overlay = Some(view);
        l.builtins = view.builtins().clone();
        l
    }

    fn dialect(&self) -> DialectId {
        self.view.ident_ctx().dialect
    }

    fn miss<T>(&self) -> Lookup<T> {
        if self.misses_unknown {
            Lookup::Unknown(UnknownReason::NotLoaded)
        } else {
            Lookup::Missing(MissingReason::NotFound)
        }
    }

    fn rel_hit(&self, info: RelInfo) -> RelHit {
        let ctx = self.view.ident_ctx();
        let from_file = self.overlay.is_some_and(|o| {
            let rule = |c| FoldRule::for_names(ctx.dialect, ctx, c);
            match (rule(NameClass::Schema), rule(NameClass::Table)) {
                (Some(s), Some(t)) => o
                    .layer()
                    .namespace(&s.key(&info.name.schema))
                    .and_then(|ns| ns.relation(&t.key(&info.name.name)).cloned())
                    .is_some_and(|e| matches!(e, RelEntry::Defined(_))),
                _ => false,
            }
        });
        let layer = if from_file {
            SourceLayer::FileDdl
        } else if info.temp {
            SourceLayer::Session
        } else {
            SourceLayer::Snapshot
        };
        RelHit { info, layer }
    }

    /// `name` in the schema keyed `schema` (a search-path entry).
    fn relation_in(&self, schema: &IdentKey, name: &Ident) -> Lookup<RelInfo> {
        let ctx = self.view.ident_ctx();
        let d = ctx.dialect;
        match match_key(d, ctx, &name.text, name.quoted, NameClass::Table) {
            Ok(k) => self.view.relation(schema, &k),
            // MySQL/MariaDB compare such a name caselessly by an unpinned rule: an exact stored
            // name still matches (R-M4-41); elsewhere nothing is certain.
            Err(_) if mysql_like(d) => match self.view.relations(schema) {
                Lookup::Found(list) => list
                    .iter()
                    .find(|r| *r.name.name == *name.text)
                    .cloned()
                    .map_or(
                        Lookup::Unknown(UnknownReason::ServerDependent),
                        Lookup::Found,
                    ),
                Lookup::Missing(r) => Lookup::Missing(r),
                Lookup::Unknown(r) => Lookup::Unknown(r),
            },
            Err(_) => Lookup::Unknown(UnknownReason::ServerDependent),
        }
    }

    fn unqualified_relation(&self, name: &Ident) -> Lookup<RelInfo> {
        let entries = match &self.path {
            Lookup::Found(p) if !p.is_empty() => p.clone(),
            Lookup::Found(_) | Lookup::Missing(_) => {
                return Lookup::Unknown(UnknownReason::NotLoaded);
            }
            Lookup::Unknown(r) => return Lookup::Unknown(*r),
        };
        let mut blocked: Option<UnknownReason> = None;
        for e in entries.iter() {
            match self.relation_in(&e.schema, name) {
                Lookup::Found(info) => {
                    return match blocked {
                        Some(r) => Lookup::Unknown(r),
                        None => Lookup::Found(info),
                    };
                }
                Lookup::Missing(_) => {}
                Lookup::Unknown(r) => {
                    if !self.pg_catalog_cannot_hold(&e.schema, name) {
                        blocked.get_or_insert(r);
                    }
                }
            }
        }
        match blocked {
            Some(r) => Lookup::Unknown(r),
            None => Lookup::Missing(MissingReason::NotFound),
        }
    }

    /// PostgreSQL's `pg_catalog` holds only `pg_*` relations: its `Unknown` cannot shadow
    /// another name (module docs).
    fn pg_catalog_cannot_hold(&self, schema: &IdentKey, name: &Ident) -> bool {
        let ctx = self.view.ident_ctx();
        if !has_pg_rule(ctx.dialect) || schema.as_str() != "pg_catalog" {
            return false;
        }
        match match_key(ctx.dialect, ctx, &name.text, name.quoted, NameClass::Table) {
            Ok(k) => !k.as_str().starts_with("pg_"),
            Err(_) => false,
        }
    }

    fn schema_key(&self, schema: &Ident) -> Option<IdentKey> {
        let ctx = self.view.ident_ctx();
        match_key(
            ctx.dialect,
            ctx,
            &schema.text,
            schema.quoted,
            NameClass::Schema,
        )
        .ok()
    }

    fn fn_layer(&self, schema: &IdentKey, name: &IdentKey) -> SourceLayer {
        match self.overlay {
            Some(o) if !matches!(o.base().functions(schema, name), Lookup::Found(_)) => {
                SourceLayer::FileDdl
            }
            _ => SourceLayer::Snapshot,
        }
    }

    fn schema_functions(&self, schema: &Ident, name: &Ident) -> Lookup<FnHit> {
        let ctx = self.view.ident_ctx();
        let (Some(s), Ok(n)) = (
            self.schema_key(schema),
            match_key(
                ctx.dialect,
                ctx,
                &name.text,
                name.quoted,
                NameClass::Routine,
            ),
        ) else {
            return Lookup::Unknown(UnknownReason::ServerDependent);
        };
        match self.view.functions(&s, &n) {
            Lookup::Found(list) if !list.is_empty() => Lookup::Found(FnHit {
                overloads: list,
                layer: self.fn_layer(&s, &n),
            }),
            Lookup::Found(_) | Lookup::Missing(_) => self.miss(),
            Lookup::Unknown(r) => Lookup::Unknown(r),
        }
    }

    fn unqualified_functions(&self, name: &Ident) -> Lookup<FnHit> {
        let ctx = self.view.ident_ctx();
        let d = ctx.dialect;
        let Ok(key) = match_key(d, ctx, &name.text, name.quoted, NameClass::Routine) else {
            return Lookup::Unknown(UnknownReason::ServerDependent);
        };
        let builtin = || match self.builtins.functions(&key) {
            Lookup::Found(list) if !list.is_empty() => Lookup::Found(FnHit {
                overloads: list,
                layer: SourceLayer::Builtin,
            }),
            Lookup::Found(_) | Lookup::Missing(_) => Lookup::Missing(MissingReason::NotFound),
            Lookup::Unknown(r) => Lookup::Unknown(r),
        };
        match d {
            // A built-in name wins over a stored function for an unqualified call (the MySQL
            // manual, "Function Name Parsing and Resolution"); a stored one needs its database.
            // ## m5-t34 (the `## m5-t21` carry): a name neither built in nor stored may be a
            // loadable function (`CREATE FUNCTION … SONAME`), which no catalog lists, so that
            // miss is never a fact.
            DialectId::MySql | DialectId::MariaDb => match builtin() {
                Lookup::Found(hit) => Lookup::Found(hit),
                Lookup::Unknown(r) => Lookup::Unknown(r),
                Lookup::Missing(_) => match self.path_functions(&key, false) {
                    Lookup::Missing(_) => Lookup::Unknown(UnknownReason::NotLoaded),
                    other => other,
                },
            },
            // No stored functions; an application may register its own, so a miss is never
            // certain.
            DialectId::Sqlite => match builtin() {
                Lookup::Found(hit) => Lookup::Found(hit),
                Lookup::Unknown(r) => Lookup::Unknown(r),
                Lookup::Missing(_) => Lookup::Unknown(UnknownReason::NotLoaded),
            },
            _ if has_pg_rule(d) => self.path_functions(&key, true),
            _ => Lookup::Unknown(UnknownReason::NotLoaded),
        }
    }

    /// Every overload of `key` along the search order (entries for relations only skipped on
    /// PostgreSQL: the temporary schema holds no routines). Any `Unknown` entry makes the set
    /// incomplete: `Unknown`.
    fn path_functions(&self, key: &IdentKey, skip_relations_only: bool) -> Lookup<FnHit> {
        let entries = match &self.path {
            Lookup::Found(p) if !p.is_empty() => p.clone(),
            Lookup::Found(_) | Lookup::Missing(_) => {
                return Lookup::Unknown(UnknownReason::NotLoaded);
            }
            Lookup::Unknown(r) => return Lookup::Unknown(*r),
        };
        let mut all: Vec<FnSig> = Vec::new();
        let mut layer = None;
        for e in entries.iter() {
            if skip_relations_only && e.relations_only {
                continue;
            }
            match self.view.functions(&e.schema, key) {
                Lookup::Found(list) => {
                    if !list.is_empty() {
                        layer.get_or_insert_with(|| self.fn_layer(&e.schema, key));
                    }
                    all.extend(list.iter().cloned());
                }
                Lookup::Missing(_) => {}
                Lookup::Unknown(r) => return Lookup::Unknown(r),
            }
        }
        match layer {
            Some(layer) => Lookup::Found(FnHit {
                overloads: all.into(),
                layer,
            }),
            None => self.miss(),
        }
    }
}

impl RelationLookup for CatalogLookup<'_> {
    fn ident_ctx(&self) -> &IdentCtx {
        self.view.ident_ctx()
    }

    fn relation(&self, path: &[Ident]) -> Lookup<RelHit> {
        let d = self.dialect();
        let found = match path {
            [name] => self.unqualified_relation(name),
            [schema, name] => probe_relation(self.view, schema, name),
            // PostgreSQL's `db.schema.name`: the database must be the current one.
            [db, schema, name] if has_pg_rule(d) => {
                let ctx = self.view.ident_ctx();
                let same = self.database.as_ref().is_some_and(|cur| {
                    match_key(d, ctx, &db.text, db.quoted, NameClass::Database)
                        .ok()
                        .zip(FoldRule::for_names(d, ctx, NameClass::Database))
                        .is_some_and(|(k, rule)| rule.matches(cur, k.as_str()))
                });
                if same {
                    probe_relation(self.view, schema, name)
                } else {
                    Lookup::Unknown(UnknownReason::OutOfScope)
                }
            }
            _ => Lookup::Unknown(UnknownReason::OutOfScope),
        };
        match found {
            Lookup::Found(info) => Lookup::Found(self.rel_hit(info)),
            Lookup::Missing(_) => self.miss(),
            Lookup::Unknown(r) => Lookup::Unknown(r),
        }
    }

    fn columns(&self, rel: &RelRef) -> Lookup<Arc<[ColumnInfo]>> {
        self.view.columns(rel)
    }

    fn functions(&self, path: &[Ident]) -> Lookup<FnHit> {
        match path {
            [name] => self.unqualified_functions(name),
            [schema, name] => self.schema_functions(schema, name),
            _ => Lookup::Unknown(UnknownReason::OutOfScope),
        }
    }

    fn misses_unknown(&self) -> bool {
        self.misses_unknown
    }
}

fn mysql_like(d: DialectId) -> bool {
    matches!(d, DialectId::MySql | DialectId::MariaDb)
}

/// PostgreSQL's own identifier rule (PostgreSQL, Timescale, Yugabyte YSQL), as `sql-ident`.
pub(crate) fn has_pg_rule(d: DialectId) -> bool {
    matches!(
        d,
        DialectId::Postgres | DialectId::PgWire(PgWireFlavor::Timescale | PgWireFlavor::Yugabyte)
    )
}

// ---------------------------------------------------------------------------------------------
// Name comparison (the server's rules, never a locale mapping).

/// The answer of one name comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tri {
    Yes,
    No,
    /// The server's rule for these texts is not pinned (R-M4-41), or a text is unreadable.
    Maybe,
}

/// The name a typed identifier stores as (PostgreSQL folds unquoted ASCII letters; the others
/// keep the text and compare by their rule).
pub(crate) fn stored(d: DialectId, id: &Ident) -> Name {
    sql_ident::fold(d, &id.text, id.quoted)
}

/// A typed name of one class, keyed once and compared with many stored names (columns of
/// every item of a level).
pub(crate) struct Probe<'a> {
    ctx: &'a IdentCtx,
    class: NameClass,
    pub(crate) ident: &'a Ident,
    rule: Option<FoldRule>,
    key: Option<IdentKey>,
}

impl<'a> Probe<'a> {
    pub(crate) fn new(ctx: &'a IdentCtx, class: NameClass, ident: &'a Ident) -> Self {
        let d = ctx.dialect;
        Probe {
            ctx,
            class,
            ident,
            rule: FoldRule::for_names(d, ctx, class),
            key: match_key(d, ctx, &ident.text, ident.quoted, class).ok(),
        }
    }

    /// Whether the stored name `stored` answers this probe, by the server's rule (MySQL/MariaDB
    /// columns: M4's pinned letters too). As the overlay's probes: a probe or a stored name the
    /// rule leaves open is `Maybe`, never `No`.
    pub(crate) fn test(&self, stored: &str) -> Tri {
        let d = self.ctx.dialect;
        let Some(rule) = self.rule else {
            return Tri::Maybe;
        };
        let pinned = self.class == NameClass::Column
            && pinned_column_eq(d, self.ctx, stored, &self.ident.text);
        match &self.key {
            Some(k) => {
                if rule.matches(stored, k.as_str()) || pinned {
                    Tri::Yes
                } else if mysql_like(d)
                    && rule == FoldRule::AsciiCaseless
                    && has_non_ascii_cased(stored)
                {
                    Tri::Maybe
                } else {
                    Tri::No
                }
            }
            None => {
                if (mysql_like(d) && stored == &*self.ident.text) || pinned {
                    Tri::Yes
                } else {
                    Tri::Maybe
                }
            }
        }
    }
}

/// [`Probe::test`] for one comparison.
pub(crate) fn name_matches(ctx: &IdentCtx, class: NameClass, stored: &str, probe: &Ident) -> Tri {
    Probe::new(ctx, class, probe).test(stored)
}

/// Whether two typed names of `class` name the same thing (aliases, CTE names, qualifiers).
pub(crate) fn idents_match(ctx: &IdentCtx, class: NameClass, a: &Ident, b: &Ident) -> Tri {
    if !a.quoted && has_pg_rule(ctx.dialect) && !a.text.is_ascii() {
        // The stored side would need the server's own fold of high-bit letters.
        if match_key(ctx.dialect, ctx, &a.text, a.quoted, class).is_err() {
            return Tri::Maybe;
        }
    }
    name_matches(ctx, class, &stored(ctx.dialect, a), b)
}
