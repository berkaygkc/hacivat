//! [`MemCatalog`], the in-memory catalog of tests and benches, and its JSON form (Task 5). The
//! seed schema of `datagrip/13` §3.1.2 (customers, orders, order_items, products, warehouses,
//! visits, audit_log, the composite and self FKs, an identity, an enum, and the Turkish/quoting
//! names `şehir`, `"MixedCase"`, `"select"`, `in_stock`, `"Order Details"`, `şube_kayıtları`)
//! is `crates/sql/sql-testkit/corpus/catalog/seed.json`, written by Hacivat from the corpus
//! text. M4's `hacivat-meta/src/fixture.rs` (`large_pg_catalog`) stays the perf catalog.
//!
//! **Answers.** A catalog read from JSON has a loaded schema list: a name it does not hold is
//! `Missing`, except in a schema marked `"loaded": false` (`Unknown(NotLoaded)`; hits from the
//! relations it lists) and where the server's rule is not pinned: on MySQL/MariaDB, a caseless
//! name class whose probe or stored names hold a non-ASCII cased letter answers
//! `Unknown(ServerDependent)` on a miss (R-M4-41, as `SnapshotView` does). [`MemCatalog::new`]
//! knows nothing: every lookup is `Unknown(NotLoaded)`. Hits allocate nothing: every answer is
//! built once at load and cloned by `Arc`.
//!
//! **The JSON** (unknown fields are refused):
//!
//! ```text
//! { "dialect": "postgres" | "mysql" | "mariadb" | "sqlite",
//!   "lower_case_table_names": 0, "encoding": "UTF8", "generation": 1,      (optional)
//!   "databases": ["…"], "settings": ["…"],          (optional; absent: Unknown(NotLoaded))
//!   "search_path": ["public", { "schema": "pg_catalog", "relations_only": false,
//!                               "must_exist": true }],     (optional; absent: Unknown)
//!   "view_filters": [ { "schema": "public", "pattern": "audit_*" } ],   (explorer only)
//!   "virtual_fks": [ { "name": "…", "from": { "schema", "table", "columns" },
//!                      "to": { "schema", "table", "columns" } } ],
//!   "schemas": [ { "name": "public", "system": false, "comment": "…", "loaded": true,
//!     "relations": [ { "name": "t", "kind": "table" | "view" | "materialized_view" |
//!                      "foreign" | "partitioned", "temp": false, "comment": "…",
//!                      "row_estimate": 10,
//!       "columns": [ { "name": "id", "type": "bigint", "nullable": true, "default": "…",
//!                      "identity": "always" | "by_default" | "auto_increment" | "rowid_alias",
//!                      "generated": "stored" | "virtual", "collation": "…", "comment": "…",
//!                      "pk": false } ],
//!       "foreign_keys": [ { "name": "…", "columns": ["a"],
//!                           "references": { "schema", "table", "columns": ["id"] } } ] } ],
//!     "functions": [ { "name": "f", "kind": "function" | "aggregate" | "window" | "procedure",
//!                      "args": [ { "name": "x", "type": "int", "mode": "in", "default": false } ],
//!                      "returns": "int", "returns_set": false,
//!                      "volatility": "immutable" | "stable" | "volatile", "language": "sql",
//!                      "builtin": false } ],   (true: a built-in listed without a schema)
//!     "types": [ { "name": "e", "kind": "enum", "labels": ["a"] },
//!                { "name": "d", "kind": "domain", "base": "text" },
//!                { "name": "r", "kind": "range", "subtype": "int4" },
//!                { "name": "c", "kind": "composite" }, { "name": "b", "kind": "base" } ] } ] }
//! ```
//!
//! A column's `"nullable"` defaults to `false` in the primary key and `true` elsewhere; a
//! nullable primary-key column, a column or type named twice, or a relation named twice is
//! refused. A function without `"args"` is known by name only (`FnSig::args = None`, X-8). Names are the
//! server's stored names; keys are built with the dialect's stored-name rule
//! (`FoldRule::for_names`). Foreign keys must name relations and columns the fixture holds;
//! `in_fk` is derived from them and `in_pk` from `"pk"`.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Deserialize;
use sql_dialect::DialectId;
use sql_ident::key::{FoldRule, IdentCtx, IdentKey, NameClass, has_non_ascii_cased};

use crate::lookup::{Lookup, MissingReason, UnknownReason};
use crate::types::{
    ArgMode, ColumnInfo, FkEdge, FnArg, FnKind, FnSig, GeneratedKind, IdentityKind, Name, RelInfo,
    RelKind, RelRef, SchemaInfo, SettingInfo, TypeInfo, TypeKind, Volatility,
};
use crate::view::{CatalogView, SearchPathEntry};

/// Why a fixture could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FixtureError {
    /// The JSON does not match the fixture schema (the parser's or the checker's message).
    Invalid(String),
}

/// An in-memory catalog (tests, benches, the seed fixture). Cheap to clone.
#[derive(Debug, Clone)]
pub struct MemCatalog {
    inner: Arc<Mem>,
}

#[derive(Debug)]
struct Mem {
    ctx: IdentCtx,
    generation: u64,
    /// The schema list is loaded (a JSON catalog); `false` for [`MemCatalog::new`].
    loaded: bool,
    schemas: Arc<[SchemaInfo]>,
    ns: BTreeMap<IdentKey, MemNs>,
    /// Exact schema name → key (`RelRef` lookups).
    ns_by_name: BTreeMap<Name, IdentKey>,
    /// A stored schema name may fold onto other probes on the server (R-M4-41).
    uncertain_schemas: bool,
    search_path: Lookup<Arc<[SearchPathEntry]>>,
    databases: Lookup<Arc<[Name]>>,
    settings: Lookup<Arc<[SettingInfo]>>,
    view_filters: Vec<(Name, String)>,
}

#[derive(Debug)]
struct MemNs {
    loaded: bool,
    uncertain_rel: bool,
    uncertain_fn: bool,
    relations: BTreeMap<IdentKey, Arc<MemRel>>,
    by_name: BTreeMap<Name, Arc<MemRel>>,
    rel_list: Arc<[RelInfo]>,
    functions: BTreeMap<IdentKey, Arc<[FnSig]>>,
    fn_list: Arc<[FnSig]>,
    types: Arc<[TypeInfo]>,
}

#[derive(Debug)]
struct MemRel {
    info: RelInfo,
    columns: Arc<[ColumnInfo]>,
    fks: Arc<[FkEdge]>,
    vfks: Arc<[FkEdge]>,
    estimate: Option<u64>,
}

impl MemCatalog {
    /// An empty catalog with `ctx` as its matching context: nothing is loaded, so every lookup
    /// is `Unknown(NotLoaded)`.
    pub fn new(ctx: IdentCtx) -> Self {
        MemCatalog {
            inner: Arc::new(Mem {
                ctx,
                generation: 0,
                loaded: false,
                schemas: Arc::from([]),
                ns: BTreeMap::new(),
                ns_by_name: BTreeMap::new(),
                uncertain_schemas: false,
                search_path: Lookup::Unknown(UnknownReason::NotLoaded),
                databases: Lookup::Unknown(UnknownReason::NotLoaded),
                settings: Lookup::Unknown(UnknownReason::NotLoaded),
                view_filters: Vec::new(),
            }),
        }
    }

    /// The catalog `json` describes (module docs).
    pub fn from_json(json: &str) -> Result<MemCatalog, FixtureError> {
        let seed: Seed =
            serde_json::from_str(json).map_err(|e| FixtureError::Invalid(e.to_string()))?;
        build(seed).map(|mem| MemCatalog {
            inner: Arc::new(mem),
        })
    }

    /// Whether the fixture's view filter hides `rel` in the explorer. Lookups never read it
    /// (alg/02 HV-MODEL-02 edge 6: filters never affect resolution).
    pub fn hidden_by_view_filter(&self, rel: &RelRef) -> bool {
        self.inner
            .view_filters
            .iter()
            .any(|(schema, pattern)| *schema == rel.schema && glob(pattern, &rel.name))
    }
}

/// `*` matches any run of characters, `?` one character; everything else itself.
fn glob(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, ti));
                pi += 1;
            }
            Some(&c) if c == '?' || c == t[ti] => {
                pi += 1;
                ti += 1;
            }
            _ => match star {
                Some((sp, st)) => {
                    pi = sp + 1;
                    ti = st + 1;
                    star = Some((sp, st + 1));
                }
                None => return false,
            },
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Whether `d` compares caseless classes with an unpinned Unicode rule (R-M4-41).
fn unpinned_caseless(d: DialectId, rule: FoldRule) -> bool {
    matches!(d, DialectId::MySql | DialectId::MariaDb) && rule == FoldRule::AsciiCaseless
}

fn not_loaded<T>() -> Lookup<T> {
    Lookup::Unknown(UnknownReason::NotLoaded)
}

fn missing<T>() -> Lookup<T> {
    Lookup::Missing(MissingReason::NotFound)
}

impl Mem {
    fn rule(&self, class: NameClass) -> Option<FoldRule> {
        FoldRule::for_names(self.ctx.dialect, &self.ctx, class)
    }

    /// Whether a miss of `probe` of `class` is uncertain on the server.
    fn uncertain(&self, class: NameClass, probe: &str, stored_uncertain: bool) -> bool {
        self.rule(class).is_some_and(|rule| {
            unpinned_caseless(self.ctx.dialect, rule)
                && (stored_uncertain || has_non_ascii_cased(probe))
        })
    }

    fn ns(&self, schema: &IdentKey) -> Result<&MemNs, UnknownOrMissing> {
        match self.ns.get(schema) {
            Some(ns) => Ok(ns),
            None if !self.loaded => Err(UnknownOrMissing::Unknown(UnknownReason::NotLoaded)),
            None if self.uncertain(NameClass::Schema, schema.as_str(), self.uncertain_schemas) => {
                Err(UnknownOrMissing::Unknown(UnknownReason::ServerDependent))
            }
            None => Err(UnknownOrMissing::Missing),
        }
    }

    fn ns_exact(&self, schema: &str) -> Result<&MemNs, UnknownOrMissing> {
        match self.ns_by_name.get(schema).and_then(|k| self.ns.get(k)) {
            Some(ns) => Ok(ns),
            None if !self.loaded => Err(UnknownOrMissing::Unknown(UnknownReason::NotLoaded)),
            None => Err(UnknownOrMissing::Missing),
        }
    }

    fn rel_exact(&self, rel: &RelRef) -> Result<&MemRel, UnknownOrMissing> {
        let ns = self.ns_exact(&rel.schema)?;
        match ns.by_name.get(&*rel.name) {
            Some(r) => Ok(r),
            None if ns.loaded => Err(UnknownOrMissing::Missing),
            None => Err(UnknownOrMissing::Unknown(UnknownReason::NotLoaded)),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum UnknownOrMissing {
    Unknown(UnknownReason),
    Missing,
}

impl UnknownOrMissing {
    fn lookup<T>(self) -> Lookup<T> {
        match self {
            UnknownOrMissing::Unknown(r) => Lookup::Unknown(r),
            UnknownOrMissing::Missing => missing(),
        }
    }
}

impl CatalogView for MemCatalog {
    fn generation(&self) -> u64 {
        self.inner.generation
    }

    fn ident_ctx(&self) -> &IdentCtx {
        &self.inner.ctx
    }

    fn schemas(&self) -> Lookup<Arc<[SchemaInfo]>> {
        if self.inner.loaded {
            Lookup::Found(self.inner.schemas.clone())
        } else {
            not_loaded()
        }
    }

    fn relation(&self, schema: &IdentKey, name: &IdentKey) -> Lookup<RelInfo> {
        let m = &self.inner;
        let ns = match m.ns(schema) {
            Ok(ns) => ns,
            Err(e) => return e.lookup(),
        };
        match ns.relations.get(name) {
            Some(r) => Lookup::Found(r.info.clone()),
            None if m.uncertain(NameClass::Table, name.as_str(), ns.uncertain_rel) => {
                Lookup::Unknown(UnknownReason::ServerDependent)
            }
            None if ns.loaded => missing(),
            None => not_loaded(),
        }
    }

    fn relations(&self, schema: &IdentKey) -> Lookup<Arc<[RelInfo]>> {
        match self.inner.ns(schema) {
            Ok(ns) if ns.loaded => Lookup::Found(ns.rel_list.clone()),
            Ok(_) => not_loaded(),
            Err(e) => e.lookup(),
        }
    }

    fn columns(&self, rel: &RelRef) -> Lookup<Arc<[ColumnInfo]>> {
        match self.inner.rel_exact(rel) {
            Ok(r) => Lookup::Found(r.columns.clone()),
            Err(e) => e.lookup(),
        }
    }

    fn functions(&self, schema: &IdentKey, name: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        let m = &self.inner;
        let ns = match m.ns(schema) {
            Ok(ns) => ns,
            Err(e) => return e.lookup(),
        };
        match ns.functions.get(name) {
            Some(sigs) => Lookup::Found(sigs.clone()),
            None if m.uncertain(NameClass::Routine, name.as_str(), ns.uncertain_fn) => {
                Lookup::Unknown(UnknownReason::ServerDependent)
            }
            None if ns.loaded => missing(),
            None => not_loaded(),
        }
    }

    fn functions_in(&self, schema: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        match self.inner.ns(schema) {
            Ok(ns) if ns.loaded => Lookup::Found(ns.fn_list.clone()),
            Ok(_) => not_loaded(),
            Err(e) => e.lookup(),
        }
    }

    fn types(&self, schema: &IdentKey) -> Lookup<Arc<[TypeInfo]>> {
        match self.inner.ns(schema) {
            Ok(ns) if ns.loaded => Lookup::Found(ns.types.clone()),
            Ok(_) => not_loaded(),
            Err(e) => e.lookup(),
        }
    }

    fn foreign_keys(&self, rel: &RelRef) -> Lookup<Arc<[FkEdge]>> {
        match self.inner.rel_exact(rel) {
            Ok(r) => Lookup::Found(r.fks.clone()),
            Err(e) => e.lookup(),
        }
    }

    fn virtual_fks(&self, rel: &RelRef) -> Arc<[FkEdge]> {
        match self.inner.rel_exact(rel) {
            Ok(r) => r.vfks.clone(),
            Err(_) => Arc::from([]),
        }
    }

    fn databases(&self) -> Lookup<Arc<[Name]>> {
        self.inner.databases.clone()
    }

    fn settings(&self) -> Lookup<Arc<[SettingInfo]>> {
        self.inner.settings.clone()
    }

    fn row_estimate(&self, rel: &RelRef) -> Option<u64> {
        self.inner.rel_exact(rel).ok().and_then(|r| r.estimate)
    }

    fn search_path(&self) -> Lookup<Arc<[SearchPathEntry]>> {
        self.inner.search_path.clone()
    }
}

// ---------------------------------------------------------------------------------------------
// The JSON form.

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Seed {
    /// A free-text note in the file.
    #[serde(default, rename = "about")]
    _about: Option<String>,
    dialect: String,
    #[serde(default)]
    lower_case_table_names: u8,
    #[serde(default)]
    encoding: Option<String>,
    #[serde(default)]
    generation: u64,
    #[serde(default)]
    databases: Option<Vec<String>>,
    #[serde(default)]
    settings: Option<Vec<String>>,
    #[serde(default)]
    search_path: Option<Vec<SeedPathEntry>>,
    #[serde(default)]
    view_filters: Vec<SeedFilter>,
    #[serde(default)]
    virtual_fks: Vec<SeedVfk>,
    schemas: Vec<SeedSchema>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SeedPathEntry {
    Name(String),
    Full(SeedPathFull),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedPathFull {
    schema: String,
    #[serde(default)]
    relations_only: bool,
    #[serde(default)]
    must_exist: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedFilter {
    schema: String,
    pattern: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedTarget {
    schema: String,
    table: String,
    columns: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedVfk {
    #[serde(default)]
    name: Option<String>,
    from: SeedTarget,
    to: SeedTarget,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedSchema {
    name: String,
    #[serde(default)]
    system: bool,
    #[serde(default)]
    comment: Option<String>,
    #[serde(default = "yes")]
    loaded: bool,
    #[serde(default)]
    relations: Vec<SeedRel>,
    #[serde(default)]
    functions: Vec<SeedFn>,
    #[serde(default)]
    types: Vec<SeedType>,
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum SeedRelKind {
    #[default]
    Table,
    View,
    MaterializedView,
    Foreign,
    Partitioned,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedRel {
    name: String,
    #[serde(default)]
    kind: SeedRelKind,
    #[serde(default)]
    temp: bool,
    #[serde(default)]
    comment: Option<String>,
    #[serde(default)]
    row_estimate: Option<u64>,
    #[serde(default)]
    columns: Vec<SeedCol>,
    #[serde(default)]
    foreign_keys: Vec<SeedFk>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum SeedIdentity {
    Always,
    ByDefault,
    AutoIncrement,
    RowidAlias,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum SeedGenerated {
    Stored,
    Virtual,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedCol {
    name: String,
    #[serde(rename = "type")]
    type_name: String,
    /// Absent: `NOT NULL` for a primary-key column, nullable otherwise.
    #[serde(default)]
    nullable: Option<bool>,
    #[serde(default)]
    default: Option<String>,
    #[serde(default)]
    identity: Option<SeedIdentity>,
    #[serde(default)]
    generated: Option<SeedGenerated>,
    #[serde(default)]
    collation: Option<String>,
    #[serde(default)]
    comment: Option<String>,
    #[serde(default)]
    pk: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedFk {
    #[serde(default)]
    name: Option<String>,
    columns: Vec<String>,
    references: SeedTarget,
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum SeedFnKind {
    #[default]
    Function,
    Aggregate,
    Window,
    Procedure,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum SeedVolatility {
    Immutable,
    Stable,
    Volatile,
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum SeedArgMode {
    #[default]
    In,
    Out,
    InOut,
    Variadic,
    Table,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedArg {
    #[serde(default)]
    name: Option<String>,
    #[serde(rename = "type")]
    type_name: String,
    #[serde(default)]
    mode: SeedArgMode,
    #[serde(default)]
    default: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedFn {
    name: String,
    #[serde(default)]
    kind: SeedFnKind,
    #[serde(default)]
    args: Option<Vec<SeedArg>>,
    #[serde(default)]
    returns: Option<String>,
    #[serde(default)]
    returns_set: bool,
    #[serde(default)]
    volatility: Option<SeedVolatility>,
    #[serde(default)]
    language: Option<String>,
    /// ## m5-t34-fr2: a MySQL/MariaDB built-in as M4's snapshot lists it, without a schema
    /// (`FnSig::schema` empty) in the schema's routine list.
    #[serde(default)]
    builtin: bool,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum SeedTypeKind {
    Enum,
    Domain,
    Range,
    Composite,
    Base,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedType {
    name: String,
    kind: SeedTypeKind,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    subtype: Option<String>,
}

fn invalid<T>(msg: impl Into<String>) -> Result<T, FixtureError> {
    Err(FixtureError::Invalid(msg.into()))
}

fn name(s: &str) -> Name {
    Name::from(s)
}

fn opt(s: &Option<String>) -> Option<Name> {
    s.as_deref().map(name)
}

fn dialect(s: &str) -> Result<DialectId, FixtureError> {
    Ok(match s {
        "postgres" => DialectId::Postgres,
        "mysql" => DialectId::MySql,
        "mariadb" => DialectId::MariaDb,
        "sqlite" => DialectId::Sqlite,
        other => return invalid(format!("unknown dialect `{other}`")),
    })
}

/// One relation while building: its parts before the FK edges are known.
struct Building {
    info: RelInfo,
    columns: Vec<ColumnInfo>,
    estimate: Option<u64>,
}

fn rel_ref(t: &SeedTarget) -> RelRef {
    RelRef {
        schema: name(&t.schema),
        name: name(&t.table),
    }
}

fn build(seed: Seed) -> Result<Mem, FixtureError> {
    let d = dialect(&seed.dialect)?;
    let ctx = IdentCtx {
        dialect: d,
        lower_case_table_names: seed.lower_case_table_names,
        encoding: seed.encoding.as_deref().map(Arc::from),
    };
    let rule = |class: NameClass| {
        FoldRule::for_names(d, &ctx, class).ok_or_else(|| {
            FixtureError::Invalid(format!("no pinned name rule for {class:?} on {d:?}"))
        })
    };
    let (schema_rule, table_rule, routine_rule, column_rule) = (
        rule(NameClass::Schema)?,
        rule(NameClass::Table)?,
        rule(NameClass::Routine)?,
        rule(NameClass::Column)?,
    );

    // Relations by exact (schema, name), with their columns, before the edges.
    let mut rels: BTreeMap<(Name, Name), Building> = BTreeMap::new();
    let mut edges: Vec<FkEdge> = Vec::new();
    for s in &seed.schemas {
        for r in &s.relations {
            let rref = RelRef {
                schema: name(&s.name),
                name: name(&r.name),
            };
            let mut seen: Vec<IdentKey> = Vec::with_capacity(r.columns.len());
            for c in &r.columns {
                let key = column_rule.key(&name(&c.name));
                if seen.contains(&key) {
                    return invalid(format!("column {}.{}.{} twice", s.name, r.name, c.name));
                }
                seen.push(key);
                if c.pk && c.nullable == Some(true) {
                    return invalid(format!(
                        "column {}.{}.{} is in the primary key and nullable",
                        s.name, r.name, c.name
                    ));
                }
            }
            let columns = r
                .columns
                .iter()
                .enumerate()
                .map(|(i, c)| ColumnInfo {
                    name: name(&c.name),
                    ordinal: u32::try_from(i + 1).unwrap_or(u32::MAX),
                    type_name: name(&c.type_name),
                    nullable: c.nullable.unwrap_or(!c.pk),
                    default_raw: opt(&c.default),
                    identity: c.identity.map(|i| match i {
                        SeedIdentity::Always => IdentityKind::Always,
                        SeedIdentity::ByDefault => IdentityKind::ByDefault,
                        SeedIdentity::AutoIncrement => IdentityKind::AutoIncrement,
                        SeedIdentity::RowidAlias => IdentityKind::RowidAlias,
                    }),
                    generated: c.generated.map(|g| match g {
                        SeedGenerated::Stored => GeneratedKind::Stored,
                        SeedGenerated::Virtual => GeneratedKind::Virtual,
                    }),
                    collation: opt(&c.collation),
                    comment: opt(&c.comment),
                    in_pk: c.pk,
                    in_fk: false,
                })
                .collect();
            let info = RelInfo {
                name: rref.clone(),
                kind: match r.kind {
                    SeedRelKind::Table => RelKind::Table,
                    SeedRelKind::View => RelKind::View,
                    SeedRelKind::MaterializedView => RelKind::MaterializedView,
                    SeedRelKind::Foreign => RelKind::Foreign,
                    SeedRelKind::Partitioned => RelKind::Partitioned,
                },
                temp: r.temp,
                comment: opt(&r.comment),
            };
            let key = (rref.schema.clone(), rref.name.clone());
            if rels
                .insert(
                    key,
                    Building {
                        info,
                        columns,
                        estimate: r.row_estimate,
                    },
                )
                .is_some()
            {
                return invalid(format!("relation {}.{} twice", s.name, r.name));
            }
            for fk in &r.foreign_keys {
                edges.push(FkEdge {
                    from: rref.clone(),
                    from_cols: fk.columns.iter().map(|c| name(c)).collect(),
                    to: rel_ref(&fk.references),
                    to_cols: fk.references.columns.iter().map(|c| name(c)).collect(),
                    name: opt(&fk.name),
                    is_virtual: false,
                });
            }
        }
    }
    let vedges: Vec<FkEdge> = seed
        .virtual_fks
        .iter()
        .map(|v| FkEdge {
            from: rel_ref(&v.from),
            from_cols: v.from.columns.iter().map(|c| name(c)).collect(),
            to: rel_ref(&v.to),
            to_cols: v.to.columns.iter().map(|c| name(c)).collect(),
            name: opt(&v.name),
            is_virtual: true,
        })
        .collect();
    // Every edge names relations and columns the fixture holds.
    for e in edges.iter().chain(&vedges) {
        for (r, cols) in [(&e.from, &e.from_cols), (&e.to, &e.to_cols)] {
            let Some(b) = rels.get(&(r.schema.clone(), r.name.clone())) else {
                return invalid(format!("a foreign key names {}.{}", r.schema, r.name));
            };
            if let Some(c) = cols
                .iter()
                .find(|c| !b.columns.iter().any(|x| x.name == **c))
            {
                return invalid(format!("a foreign key names {}.{}.{c}", r.schema, r.name));
            }
        }
        if e.from_cols.len() != e.to_cols.len() || e.from_cols.is_empty() {
            return invalid(format!(
                "a foreign key of {} has unmatched columns",
                e.from.name
            ));
        }
    }
    for e in &edges {
        if let Some(b) = rels.get_mut(&(e.from.schema.clone(), e.from.name.clone())) {
            for c in b.columns.iter_mut() {
                c.in_fk |= e.from_cols.contains(&c.name);
            }
        }
    }
    let touching = |list: &[FkEdge], r: &RelRef| -> Arc<[FkEdge]> {
        list.iter()
            .filter(|e| e.from == *r || e.to == *r)
            .cloned()
            .collect()
    };

    let mut ns: BTreeMap<IdentKey, MemNs> = BTreeMap::new();
    let mut ns_by_name: BTreeMap<Name, IdentKey> = BTreeMap::new();
    let mut schemas: Vec<SchemaInfo> = Vec::new();
    for s in &seed.schemas {
        let sname = name(&s.name);
        let skey = schema_rule.key(&sname);
        let mut relations: BTreeMap<IdentKey, Arc<MemRel>> = BTreeMap::new();
        let mut by_name: BTreeMap<Name, Arc<MemRel>> = BTreeMap::new();
        let mut rel_list: Vec<RelInfo> = Vec::new();
        for r in &s.relations {
            let rref = RelRef {
                schema: sname.clone(),
                name: name(&r.name),
            };
            let Some(b) = rels.remove(&(rref.schema.clone(), rref.name.clone())) else {
                return invalid(format!("relation {}.{} twice", s.name, r.name));
            };
            let mem = Arc::new(MemRel {
                fks: touching(&edges, &rref),
                vfks: touching(&vedges, &rref),
                info: b.info,
                columns: b.columns.into(),
                estimate: b.estimate,
            });
            if relations
                .insert(table_rule.key(&rref.name), mem.clone())
                .is_some()
            {
                return invalid(format!("relation {}.{} twice (by key)", s.name, r.name));
            }
            rel_list.push(mem.info.clone());
            by_name.insert(rref.name, mem);
        }
        let mut functions: BTreeMap<IdentKey, Vec<FnSig>> = BTreeMap::new();
        let mut fn_list: Vec<FnSig> = Vec::new();
        for f in &s.functions {
            let sig = FnSig {
                schema: if f.builtin {
                    Arc::from("")
                } else {
                    sname.clone()
                },
                name: name(&f.name),
                args: f.args.as_ref().map(|args| {
                    args.iter()
                        .map(|a| FnArg {
                            name: opt(&a.name),
                            type_name: name(&a.type_name),
                            mode: match a.mode {
                                SeedArgMode::In => ArgMode::In,
                                SeedArgMode::Out => ArgMode::Out,
                                SeedArgMode::InOut => ArgMode::InOut,
                                SeedArgMode::Variadic => ArgMode::Variadic,
                                SeedArgMode::Table => ArgMode::Table,
                            },
                            has_default: a.default,
                        })
                        .collect()
                }),
                returns: opt(&f.returns),
                returns_set: f.returns_set,
                kind: match f.kind {
                    SeedFnKind::Function => FnKind::Function,
                    SeedFnKind::Aggregate => FnKind::Aggregate,
                    SeedFnKind::Window => FnKind::Window,
                    SeedFnKind::Procedure => FnKind::Procedure,
                },
                volatility: match f.volatility {
                    None => Volatility::Unknown,
                    Some(SeedVolatility::Immutable) => Volatility::Immutable,
                    Some(SeedVolatility::Stable) => Volatility::Stable,
                    Some(SeedVolatility::Volatile) => Volatility::Volatile,
                },
                language: opt(&f.language),
            };
            functions
                .entry(routine_rule.key(&sig.name))
                .or_default()
                .push(sig.clone());
            fn_list.push(sig);
        }
        let mut types: Vec<TypeInfo> = Vec::new();
        for t in &s.types {
            if types.iter().any(|x| *x.name == *t.name) {
                return invalid(format!("type {}.{} twice", s.name, t.name));
            }
            let kind = match (t.kind, &t.base, &t.subtype) {
                (SeedTypeKind::Enum, None, None) => TypeKind::Enum {
                    labels: t.labels.iter().map(|l| name(l)).collect(),
                },
                (SeedTypeKind::Domain, Some(base), None) => TypeKind::Domain { base: name(base) },
                (SeedTypeKind::Range, None, Some(sub)) => TypeKind::Range { subtype: name(sub) },
                (SeedTypeKind::Composite, None, None) => TypeKind::Composite,
                (SeedTypeKind::Base, None, None) => TypeKind::Base,
                _ => return invalid(format!("type {}: fields do not match its kind", t.name)),
            };
            if !matches!(t.kind, SeedTypeKind::Enum) && !t.labels.is_empty() {
                return invalid(format!("type {}: labels on a non-enum", t.name));
            }
            types.push(TypeInfo {
                name: name(&t.name),
                kind,
            });
        }
        let caseless = |rule: FoldRule, mut names: std::slice::Iter<'_, Name>| {
            unpinned_caseless(d, rule) && names.any(|n| has_non_ascii_cased(n))
        };
        let rel_names: Vec<Name> = rel_list.iter().map(|r| r.name.name.clone()).collect();
        let fn_names: Vec<Name> = fn_list.iter().map(|f| f.name.clone()).collect();
        let mem_ns = MemNs {
            loaded: s.loaded,
            uncertain_rel: caseless(table_rule, rel_names.iter()),
            uncertain_fn: caseless(routine_rule, fn_names.iter()),
            relations,
            by_name,
            rel_list: rel_list.into(),
            functions: functions.into_iter().map(|(k, v)| (k, v.into())).collect(),
            fn_list: fn_list.into(),
            types: types.into(),
        };
        if ns.insert(skey.clone(), mem_ns).is_some() {
            return invalid(format!("schema {} twice", s.name));
        }
        ns_by_name.insert(sname.clone(), skey);
        schemas.push(SchemaInfo {
            name: sname,
            is_system: s.system,
            comment: opt(&s.comment),
        });
    }
    let schema_names: Vec<Name> = schemas.iter().map(|s| s.name.clone()).collect();
    let uncertain_schemas =
        unpinned_caseless(d, schema_rule) && schema_names.iter().any(|n| has_non_ascii_cased(n));
    let search_path = match &seed.search_path {
        None => not_loaded(),
        Some(entries) => Lookup::Found(
            entries
                .iter()
                .map(|e| {
                    let (schema, relations_only, must_exist) = match e {
                        SeedPathEntry::Name(s) => (s.as_str(), false, false),
                        SeedPathEntry::Full(f) => {
                            (f.schema.as_str(), f.relations_only, f.must_exist)
                        }
                    };
                    SearchPathEntry {
                        schema: schema_rule.key(&name(schema)),
                        relations_only,
                        must_exist,
                    }
                })
                .collect(),
        ),
    };
    Ok(Mem {
        generation: seed.generation,
        loaded: true,
        schemas: schemas.into(),
        ns,
        ns_by_name,
        uncertain_schemas,
        search_path,
        databases: match &seed.databases {
            Some(dbs) => Lookup::Found(dbs.iter().map(|d| name(d)).collect()),
            None => not_loaded(),
        },
        settings: match &seed.settings {
            Some(list) => Lookup::Found(
                list.iter()
                    .map(|s| SettingInfo {
                        name: name(s),
                        type_name: None,
                        context: None,
                    })
                    .collect(),
            ),
            None => not_loaded(),
        },
        view_filters: seed
            .view_filters
            .iter()
            .map(|f| (name(&f.schema), f.pattern.clone()))
            .collect(),
        ctx,
    })
}
