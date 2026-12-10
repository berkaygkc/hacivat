//! Catalog overlays (SQL-RES-03 data; Task 5): `OverlayView` = `snapshot (M4's SnapshotView,
//! with its system layer) ⊕ session_delta ⊕ file_deltas[0..i]`, with `builtin` only as a
//! fallback layer for functions (R-M5-33: no second system layer, no second search-path model).
//!
//! **The layer.** What the deltas did is one persistent [`Layer`]: `rpds` maps keyed by
//! `IdentKey` (namespaces → [`NsLayer`] → relation and routine entries), so
//! [`OverlayView::apply`] is O(log n) per op and two views that differ by one delta share every
//! node the delta did not touch (salsa memoises per statement). A name the layer has no entry
//! for is answered by the base view. The overlay assumes every op succeeded (a statement that
//! failed on the server is the producer's to leave out); lists (`schemas`, `relations`) are
//! built on that assumption too.
//!
//! **Answers** (alg/12 RES-03 "first `Found` wins; an `Unknown` on the path turns a later miss
//! into `Unknown`"):
//! - An entry answers: a created or patched relation is `Found`; a drop is a tombstone
//!   (`Missing`, whatever the base holds); an op whose effect is not known leaves an `Unknown`
//!   entry.
//! - A schema the file created holds only the file's objects (a miss is `Missing`); a dropped
//!   schema holds nothing.
//! - An `UnknownScope` marker (SEM-02, [`CatOp::UnknownScope`]) on a schema (or on every schema)
//!   turns every later miss there into `Unknown(NotLoaded)`, and makes the earlier tombstones
//!   there `Unknown` (the unmodelled statement may have created the name again). Hits stay hits;
//!   ops after the marker are facts again.
//! - **Placement.** An op with `ObjRef::schema = None` is placed by the search path in force
//!   ([`OverlayView::search_path`]: the base's, or the one set with
//!   [`OverlayView::with_search_path`] by `sql-resolve` after an in-file `SET search_path`/`USE`):
//!   a create goes to PostgreSQL's first existing schema (temporary objects to the session's
//!   temporary schema, or to `pg_temp` when the session has none, which then leads the search
//!   path), to MySQL/MariaDB's current database, to SQLite's `main` (`temp` for temporary
//!   objects); a drop, rename or alter goes to the first schema on the path that has the name.
//!   Where that cannot be decided (no search path, a schema list or a lookup that is
//!   `Unknown`), the name becomes unknown in **every** schema, earlier entries for it included
//!   (fail closed), never `Missing`; later ops on it are facts again.
//! - **MySQL/MariaDB temporary tables** shadow a table of the same name in the same database;
//!   dropping the temporary table brings back what it shadowed.
//! - **Functions.** A file-created routine is known by name only (`ObjDef` carries no
//!   signature); it is added to the base's overloads (PostgreSQL: one per `CREATE`). Dropping
//!   one is a fact only when exactly one overload is certainly known; otherwise the name is
//!   `Unknown`. The [`BuiltinLayer`] fills the base's name-only signatures (never the file's);
//!   it never answers a schema-qualified lookup: an unqualified call reads
//!   [`OverlayView::builtin_functions`] (Task 21 orders the two per dialect).
//! - **Types.** `ObjDef` carries no type body, so a type op makes its schema's type list
//!   `Unknown`.
//! - **R-M4-41.** Where the server compares a name class with an unpinned Unicode rule
//!   (MySQL/MariaDB caseless classes), a miss in a namespace holding a file-created name with a
//!   non-ASCII cased letter is `Unknown(ServerDependent)`, as the base answers for its own.
//! - Lists (`relations`, `functions_in`, `types`, `schemas`) are the base list patched by the
//!   entries, and `Unknown` where any entry, marker or unplaced name makes them incomplete.
//! - **Hits allocate nothing**: entries hold `Arc`s (a routine's base overloads joined with the
//!   file's at apply time); `RelRef` names are folded on the stack.
//!
//! [`probe_relation`] and [`probe_column`] key a typed name for any [`CatalogView`] and answer
//! `Unknown(ServerDependent)`, never `Missing`, where the server's matching rule for the text
//! is not pinned (R-M4-41). [`MemCatalog`] (`fixture`) is the in-memory base of tests.

use std::sync::Arc;

use rpds::{RedBlackTreeMapSync, RedBlackTreeSetSync, VectorSync};
use smallvec::SmallVec;
use sql_dialect::{DialectId, PgWireFlavor};
use sql_ident::Ident;
use sql_ident::key::{
    FoldRule, IdentCtx, IdentKey, NameClass, has_non_ascii_cased, match_key, pinned_column_eq,
};

use crate::builtin::BuiltinLayer;
use crate::delta::{CatOp, DdlDelta, ObjDef, ObjKind, ObjRef};
pub use crate::fixture::MemCatalog;
use crate::lookup::{Lookup, MissingReason, UnknownReason};
use crate::types::{
    ColumnInfo, FkEdge, FnKind, FnSig, Name, RelInfo, RelKind, RelRef, SchemaInfo, SettingInfo,
    TypeInfo,
};
use crate::view::{CatalogView, SearchPathEntry};

/// The reason an `UnknownScope` marker, an unknown entry or an unplaced name gives: the file's
/// effect there was not read (there is no dedicated `UnknownReason` yet; ADR 0010 `## m5-t05`).
/// It is not a request to load anything: a consumer that starts a background load on
/// `NotLoaded` gains nothing from one the overlay answered.
const MARKER: UnknownReason = UnknownReason::NotLoaded;

/// How far a rename chain is followed when mapping a foreign key's end.
const RENAME_CHAIN: usize = 64;

/// A view of `base` with the deltas of a session and of a file prefix applied on top.
#[derive(Clone)]
pub struct OverlayView {
    base: Arc<dyn CatalogView>,
    builtins: BuiltinLayer,
    deltas: VectorSync<Arc<DdlDelta>>,
    layer: Layer,
    path: Option<Lookup<Arc<[SearchPathEntry]>>>,
    rules: Rules,
}

/// The stored-name rules of the base's server.
#[derive(Debug, Clone, Copy)]
struct Rules {
    schema: Option<FoldRule>,
    table: Option<FoldRule>,
    routine: Option<FoldRule>,
    column: Option<FoldRule>,
}

impl Rules {
    fn of(ctx: &IdentCtx) -> Rules {
        let r = |c| FoldRule::for_names(ctx.dialect, ctx, c);
        Rules {
            schema: r(NameClass::Schema),
            table: r(NameClass::Table),
            routine: r(NameClass::Routine),
            column: r(NameClass::Column),
        }
    }
}

/// What the deltas did, as persistent maps (module docs).
#[derive(Debug, Clone)]
pub struct Layer {
    namespaces: RedBlackTreeMapSync<IdentKey, Arc<NsLayer>>,
    /// `UnknownScope { schema: None }`: a namespace the layer has no node for answers a miss
    /// with `Unknown`.
    all_unknown: bool,
    /// Relation names an op could not place: `Unknown` in every schema without a later entry.
    unplaced: RedBlackTreeSetSync<IdentKey>,
    /// Routine names an op could not place.
    unplaced_fns: RedBlackTreeSetSync<IdentKey>,
    /// A type op could not be placed: every type list is `Unknown`.
    types_unknown: bool,
    /// PostgreSQL: the `pg_temp` namespace the file's temporary objects went to when the
    /// session had no temporary schema; it leads the search path.
    temp_schema: Option<IdentKey>,
    /// The file created a schema whose name holds a non-ASCII cased letter (R-M4-41).
    non_ascii_schema: bool,
}

impl Layer {
    fn new() -> Layer {
        Layer {
            namespaces: RedBlackTreeMapSync::new_sync(),
            all_unknown: false,
            unplaced: RedBlackTreeSetSync::new_sync(),
            unplaced_fns: RedBlackTreeSetSync::new_sync(),
            types_unknown: false,
            temp_schema: None,
            non_ascii_schema: false,
        }
    }

    /// The node of `schema`, if any op touched it.
    pub fn namespace(&self, schema: &IdentKey) -> Option<&Arc<NsLayer>> {
        self.namespaces.get(schema)
    }

    /// Whether the layer changes nothing.
    pub fn is_empty(&self) -> bool {
        self.namespaces.is_empty()
            && !self.all_unknown
            && self.unplaced.is_empty()
            && self.unplaced_fns.is_empty()
            && !self.types_unknown
    }
}

/// Whether a namespace exists as the base has it, was created by the file, or was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NsState {
    /// The base's namespace (or one the base does not know), patched by entries.
    Base,
    /// Created (or renamed into) by the file: only the entries exist.
    Created,
    /// Dropped (or renamed away) by the file.
    Dropped,
}

/// What the deltas did to one namespace.
#[derive(Debug, Clone)]
pub struct NsLayer {
    state: NsState,
    /// An `UnknownScope` marker: a miss is `Unknown`.
    unknown: bool,
    /// Dropped by a rename: its objects live on under another name.
    renamed_away: bool,
    /// The server's name of a namespace the file created.
    spelling: Option<Name>,
    relations: RedBlackTreeMapSync<IdentKey, RelEntry>,
    /// Relation renames in this namespace: old key → new key.
    renamed_to: RedBlackTreeMapSync<IdentKey, IdentKey>,
    functions: RedBlackTreeMapSync<IdentKey, FnEntry>,
    types_touched: bool,
    /// The file put a relation (routine) name with a non-ASCII cased letter here (R-M4-41).
    non_ascii_rel: bool,
    non_ascii_fn: bool,
}

impl NsLayer {
    fn with_state(state: NsState, unknown: bool) -> NsLayer {
        NsLayer {
            state,
            unknown,
            renamed_away: false,
            spelling: None,
            relations: RedBlackTreeMapSync::new_sync(),
            renamed_to: RedBlackTreeMapSync::new_sync(),
            functions: RedBlackTreeMapSync::new_sync(),
            types_touched: false,
            non_ascii_rel: false,
            non_ascii_fn: false,
        }
    }

    /// The entry of relation `name`, if an op touched it.
    pub fn relation(&self, name: &IdentKey) -> Option<&RelEntry> {
        self.relations.get(name)
    }

    /// The namespace's state.
    pub fn state(&self) -> NsState {
        self.state
    }

    /// Whether an `UnknownScope` marker is in force.
    pub fn is_unknown(&self) -> bool {
        self.unknown
    }

    /// The marker turns the namespace's tombstones into unknown entries.
    fn mark_unknown(&mut self) {
        self.unknown = true;
        let dropped: Vec<IdentKey> = self
            .relations
            .iter()
            .filter(|(_, e)| matches!(e, RelEntry::Dropped))
            .map(|(k, _)| k.clone())
            .collect();
        for k in dropped {
            self.relations.insert_mut(k, RelEntry::Unknown);
        }
        let hidden: Vec<(IdentKey, FnEntry)> = self
            .functions
            .iter()
            .filter(|(_, e)| e.base == BaseVis::Hidden)
            .map(|(k, e)| {
                (
                    k.clone(),
                    FnEntry {
                        base: BaseVis::Uncertain,
                        ..e.clone()
                    },
                )
            })
            .collect();
        for (k, e) in hidden {
            self.functions.insert_mut(k, e);
        }
    }
}

/// What the deltas did to one relation name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelEntry {
    /// Created, replaced, renamed into or patched: this definition.
    Defined(Arc<RelDef>),
    /// Dropped (or renamed away): absent whatever the base holds.
    Dropped,
    /// Changed in a way nobody could read.
    Unknown,
}

/// A relation as the overlay knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelDef {
    pub info: RelInfo,
    pub columns: Lookup<Arc<[ColumnInfo]>>,
    /// The base relation this definition patches (its foreign keys, row estimate); `None` for
    /// one the file created.
    base_ref: Option<RelRef>,
    /// MySQL/MariaDB temporary table: what it shadows, brought back when it is dropped.
    shadows: Option<Arc<Shadowed>>,
}

/// What a MySQL/MariaDB temporary table shadows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shadowed {
    /// An earlier entry of the layer.
    Entry(RelEntry),
    /// Whatever the base holds.
    Base,
}

/// How much of the base's overloads of a routine name still stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BaseVis {
    Visible,
    Hidden,
    Uncertain,
}

/// What the deltas did to one routine name.
#[derive(Debug, Clone)]
struct FnEntry {
    base: BaseVis,
    /// The file's routines, name only, one per create (PostgreSQL overloads).
    added: Arc<[FnSig]>,
    /// `added` counts the file's overloads exactly (no `CREATE OR REPLACE` over a known one).
    exact: bool,
    /// The base's overloads at apply time followed by `added`, and how many came from the base
    /// (a hit then allocates nothing).
    joined: Option<(usize, Arc<[FnSig]>)>,
}

impl FnEntry {
    fn uncertain() -> FnEntry {
        FnEntry {
            base: BaseVis::Uncertain,
            added: Arc::from([]),
            exact: false,
            joined: None,
        }
    }
}

/// Where an op lands.
enum Place {
    At(IdentKey),
    /// Cannot be decided: fail closed.
    Uncertain,
    /// Nowhere: the statement would fail, so it changes nothing.
    Nowhere,
}

/// What the layer says about one name in one namespace. `sd`: a miss is
/// `Unknown(ServerDependent)` (R-M4-41).
enum At<'a> {
    Entry(&'a RelEntry),
    /// The namespace was dropped; `unknown`: a marker since.
    NsDropped {
        unknown: bool,
    },
    /// The file created the namespace and has no such entry.
    Created {
        miss_unknown: bool,
        sd: bool,
    },
    /// The base answers; `hit_unknown`: an unplaced op may have changed the name.
    Base {
        miss_unknown: bool,
        hit_unknown: bool,
        sd: bool,
    },
}

/// What a foreign key's end becomes in the overlay.
enum End {
    Same,
    To(RelRef),
    Hidden,
    Uncertain,
}

/// Whether `d` uses PostgreSQL's catalog rules (search path, `pg_temp`, overloads).
fn pg_like(d: DialectId) -> bool {
    matches!(
        d,
        DialectId::Postgres | DialectId::PgWire(PgWireFlavor::Timescale | PgWireFlavor::Yugabyte)
    )
}

fn mysql_like(d: DialectId) -> bool {
    matches!(d, DialectId::MySql | DialectId::MariaDb)
}

/// Whether `rule` under `ctx` leaves non-ASCII cased letters unpinned (MySQL/MariaDB caseless
/// classes, R-M4-41).
fn unpinned(ctx: &IdentCtx, rule: FoldRule) -> bool {
    mysql_like(ctx.dialect) && rule == FoldRule::AsciiCaseless
}

/// Calls `f` with `name` keyed under `rule`, folding on the stack (no allocation for names up
/// to 128 bytes).
fn with_key<R>(rule: FoldRule, name: &str, f: impl FnOnce(&str) -> R) -> R {
    match rule {
        FoldRule::AsciiCaseless if name.bytes().any(|b| b.is_ascii_uppercase()) => {
            let mut buf: SmallVec<[u8; 128]> = SmallVec::from_slice(name.as_bytes());
            buf.make_ascii_lowercase();
            // ASCII lowering keeps the bytes valid UTF-8.
            match std::str::from_utf8(&buf) {
                Ok(folded) => f(folded),
                Err(_) => f(name),
            }
        }
        _ => f(name),
    }
}

fn missing<T>() -> Lookup<T> {
    Lookup::Missing(MissingReason::NotFound)
}

fn unknown<T>() -> Lookup<T> {
    Lookup::Unknown(MARKER)
}

fn server_dependent<T>() -> Lookup<T> {
    Lookup::Unknown(UnknownReason::ServerDependent)
}

/// A miss: `Unknown` under a marker, `Unknown(ServerDependent)` where R-M4-41 leaves it open,
/// else `Missing`.
fn miss<T>(miss_unknown: bool, sd: bool) -> Lookup<T> {
    if miss_unknown {
        unknown()
    } else if sd {
        server_dependent()
    } else {
        missing()
    }
}

impl OverlayView {
    /// `base` with `deltas` applied in order (the session delta first, then the file's).
    pub fn new(base: Arc<dyn CatalogView>, deltas: Vec<Arc<DdlDelta>>) -> Self {
        let ctx = base.ident_ctx();
        let mut view = OverlayView {
            builtins: BuiltinLayer::for_dialect(ctx.dialect),
            rules: Rules::of(ctx),
            base,
            deltas: VectorSync::new_sync(),
            layer: Layer::new(),
            path: None,
        };
        for d in deltas {
            view.push(d);
        }
        view
    }

    /// This view with `delta` applied on top; `self` is unchanged and shares every node the
    /// delta does not touch.
    pub fn apply(&self, delta: Arc<DdlDelta>) -> OverlayView {
        let mut next = self.clone();
        next.push(delta);
        next
    }

    /// The view with `builtins` as its built-ins layer (Task 34's curated rows).
    pub fn with_builtins(mut self, builtins: BuiltinLayer) -> Self {
        self.builtins = builtins;
        self
    }

    /// The view with `path` as the search order in force (an in-file `SET search_path`, `USE`
    /// or `ATTACH`, read by `sql-resolve`): later unqualified ops are placed by it, and
    /// [`CatalogView::search_path`] answers it.
    pub fn with_search_path(mut self, path: Lookup<Arc<[SearchPathEntry]>>) -> Self {
        self.path = Some(path);
        self
    }

    /// The deltas applied, in order (persistent: `apply` shares the earlier ones).
    pub fn deltas(&self) -> &VectorSync<Arc<DdlDelta>> {
        &self.deltas
    }

    /// What the deltas did.
    pub fn layer(&self) -> &Layer {
        &self.layer
    }

    /// The base view.
    pub fn base(&self) -> &Arc<dyn CatalogView> {
        &self.base
    }

    /// The built-ins layer.
    pub fn builtins(&self) -> &BuiltinLayer {
        &self.builtins
    }

    /// The built-in overloads of `name` for an **unqualified** call (a schema-qualified call
    /// never reaches a built-in; [`CatalogView::functions`] does not consult this layer).
    /// Which of this and the search path wins is the dialect's rule (MySQL/MariaDB: the
    /// built-in; Task 21).
    pub fn builtin_functions(&self, name: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        self.builtins.functions(name)
    }

    fn push(&mut self, delta: Arc<DdlDelta>) {
        for op in delta.ops() {
            self.apply_op(op);
        }
        self.deltas.push_back_mut(delta);
    }

    fn dialect(&self) -> DialectId {
        self.base.ident_ctx().dialect
    }

    // ------------------------------------------------------------------------------------
    // Reading the layer.

    /// Whether a miss of `name` (class `rule`) in `ns` is open under R-M4-41.
    fn sd_miss(&self, ns: Option<&NsLayer>, name: &str, rule: Option<FoldRule>, fns: bool) -> bool {
        let ctx = self.base.ident_ctx();
        match ns {
            None => {
                self.layer.non_ascii_schema && self.rules.schema.is_some_and(|r| unpinned(ctx, r))
            }
            Some(ns) => {
                rule.is_some_and(|r| unpinned(ctx, r))
                    && (if fns {
                        ns.non_ascii_fn
                    } else {
                        ns.non_ascii_rel
                    } || (ns.state == NsState::Created && has_non_ascii_cased(name)))
            }
        }
    }

    fn rel_at(&self, schema: &str, name: &str) -> At<'_> {
        let unplaced = self.layer.unplaced.contains(name);
        match self.layer.namespaces.get(schema) {
            Some(ns) => {
                if let Some(e) = ns.relations.get(name) {
                    return At::Entry(e);
                }
                let miss_unknown = ns.unknown || unplaced;
                let sd = self.sd_miss(Some(&**ns), name, self.rules.table, false);
                match ns.state {
                    NsState::Dropped => At::NsDropped {
                        unknown: ns.unknown,
                    },
                    NsState::Created => At::Created { miss_unknown, sd },
                    NsState::Base => At::Base {
                        miss_unknown,
                        hit_unknown: unplaced,
                        sd,
                    },
                }
            }
            None => At::Base {
                miss_unknown: self.layer.all_unknown || unplaced,
                hit_unknown: unplaced,
                sd: self.sd_miss(None, name, self.rules.table, false),
            },
        }
    }

    /// `rel_at` for an exact `RelRef` (folded on the stack). `None`: the layer cannot key it
    /// (no pinned rule) although it changed something.
    fn rel_at_ref(&self, rel: &RelRef) -> Option<At<'_>> {
        if self.layer.is_empty() {
            return Some(At::Base {
                miss_unknown: false,
                hit_unknown: false,
                sd: false,
            });
        }
        let (Some(srule), Some(trule)) = (self.rules.schema, self.rules.table) else {
            return None;
        };
        Some(with_key(srule, &rel.schema, |s| {
            with_key(trule, &rel.name, |n| self.rel_at(s, n))
        }))
    }

    /// What the base relation `r` (a foreign key's end) is in the overlay: the same object
    /// under its name, renamed, gone (dropped, or another object now holds the name), or not
    /// known.
    fn map_end(&self, r: &RelRef) -> End {
        if self.layer.is_empty() {
            return End::Same;
        }
        let (Some(srule), Some(trule)) = (self.rules.schema, self.rules.table) else {
            return End::Uncertain;
        };
        with_key(srule, &r.schema, |s| {
            with_key(trule, &r.name, |n| {
                let unplaced = self.layer.unplaced.contains(n);
                let Some(ns) = self.layer.namespaces.get(s) else {
                    return if unplaced { End::Uncertain } else { End::Same };
                };
                let same = |d: &RelDef| d.base_ref.as_ref() == Some(r);
                match ns.relations.get(n) {
                    Some(RelEntry::Defined(d)) if same(d) => {
                        if d.info.name == *r {
                            End::Same
                        } else {
                            End::To(d.info.name.clone())
                        }
                    }
                    Some(RelEntry::Defined(_)) => End::Hidden,
                    Some(RelEntry::Unknown) => End::Uncertain,
                    Some(RelEntry::Dropped) => {
                        // Follow the renames of this name.
                        let mut key = ns.renamed_to.get(n);
                        for _ in 0..RENAME_CHAIN {
                            let Some(k) = key else { break };
                            match ns.relations.get(k) {
                                Some(RelEntry::Defined(d)) if same(d) => {
                                    return End::To(d.info.name.clone());
                                }
                                Some(RelEntry::Unknown) => return End::Uncertain,
                                Some(RelEntry::Dropped) => key = ns.renamed_to.get(k),
                                _ => return End::Hidden,
                            }
                        }
                        End::Hidden
                    }
                    None => match ns.state {
                        NsState::Dropped if ns.renamed_away || ns.unknown => End::Uncertain,
                        NsState::Dropped | NsState::Created => End::Hidden,
                        NsState::Base if unplaced => End::Uncertain,
                        NsState::Base => End::Same,
                    },
                }
            })
        })
    }

    /// `edges` with both ends mapped through the overlay: renamed ends renamed, edges to gone
    /// ends left out, `Unknown` when an end is not known (no allocation when nothing changes).
    fn map_edges(&self, edges: Arc<[FkEdge]>) -> Lookup<Arc<[FkEdge]>> {
        if self.layer.is_empty() {
            return Lookup::Found(edges);
        }
        let mut changed = false;
        for e in edges.iter() {
            for end in [&e.from, &e.to] {
                match self.map_end(end) {
                    End::Same => {}
                    End::Uncertain => return unknown(),
                    End::To(_) | End::Hidden => changed = true,
                }
            }
        }
        if !changed {
            return Lookup::Found(edges);
        }
        let mut out: Vec<FkEdge> = Vec::with_capacity(edges.len());
        for e in edges.iter() {
            let map = |r: &RelRef| match self.map_end(r) {
                End::Same => Some(r.clone()),
                End::To(n) => Some(n),
                End::Hidden | End::Uncertain => None,
            };
            if let (Some(from), Some(to)) = (map(&e.from), map(&e.to)) {
                out.push(FkEdge {
                    from,
                    to,
                    ..e.clone()
                });
            }
        }
        Lookup::Found(out.into())
    }

    /// The layered overloads of `name` in `schema`, without the built-ins, and how many of the
    /// first signatures came from the base (the only ones `fill` may complete).
    fn fn_layered(&self, schema: &IdentKey, name: &IdentKey) -> (Lookup<Arc<[FnSig]>>, usize) {
        let unplaced = self.layer.unplaced_fns.contains(name.as_str());
        let ns = self.layer.namespaces.get(schema).map(|ns| &**ns);
        let (entry, miss_unknown, state) = match ns {
            Some(ns) => (
                ns.functions.get(name),
                ns.unknown || unplaced,
                Some(ns.state),
            ),
            None => (None, self.layer.all_unknown || unplaced, None),
        };
        if state == Some(NsState::Dropped) {
            return (miss(miss_unknown, false), 0);
        }
        let created = state == Some(NsState::Created);
        if let Some(e) = entry
            && e.base == BaseVis::Visible
            && !unplaced
            && !created
            && let Some((n, joined)) = &e.joined
        {
            return (Lookup::Found(joined.clone()), *n);
        }
        let base = match entry.map(|e| e.base) {
            _ if created => missing(),
            None | Some(BaseVis::Visible) if unplaced => unknown(),
            None | Some(BaseVis::Visible) => self.base.functions(schema, name),
            Some(BaseVis::Hidden) => missing(),
            Some(BaseVis::Uncertain) => unknown(),
        };
        let added = entry.map(|e| &e.added).filter(|a| !a.is_empty());
        match (added, base) {
            (Some(added), Lookup::Found(b)) => (
                Lookup::Found(b.iter().chain(added.iter()).cloned().collect()),
                b.len(),
            ),
            (Some(added), _) => (Lookup::Found(added.clone()), 0),
            (None, Lookup::Found(b)) => {
                let n = b.len();
                (Lookup::Found(b), n)
            }
            (None, Lookup::Unknown(r)) => (Lookup::Unknown(r), 0),
            (None, Lookup::Missing(r)) => {
                let sd = self.sd_miss(ns, name.as_str(), self.rules.routine, true);
                if miss_unknown || sd {
                    (miss(miss_unknown, sd), 0)
                } else {
                    (Lookup::Missing(r), 0)
                }
            }
        }
    }

    /// `sigs` with the first `n_base` (the base's) name-only signatures filled from the
    /// built-ins; the file's own are never filled.
    fn fill_base(&self, sigs: Arc<[FnSig]>, n_base: usize) -> Arc<[FnSig]> {
        let n_base = n_base.min(sigs.len());
        match self
            .rules
            .routine
            .and_then(|r| self.builtins.fill(&sigs[..n_base], r))
        {
            Some(filled) => filled.iter().chain(&sigs[n_base..]).cloned().collect(),
            None => sigs,
        }
    }

    // ------------------------------------------------------------------------------------
    // Applying ops.

    fn ns_node(&self, schema: &IdentKey) -> NsLayer {
        match self.layer.namespaces.get(schema) {
            Some(ns) => NsLayer::clone(ns),
            None => NsLayer::with_state(NsState::Base, self.layer.all_unknown),
        }
    }

    /// `pg_temp`'s key on a PostgreSQL-like server.
    fn pg_temp_key(&self) -> Option<IdentKey> {
        if pg_like(self.dialect()) {
            self.schema_key("pg_temp")
        } else {
            None
        }
    }

    /// The session's own temporary schema (PostgreSQL: the search path's `relations_only`
    /// entry), if it has one.
    fn session_temp(&self) -> Option<IdentKey> {
        match self.search_path() {
            Lookup::Found(path) => path
                .iter()
                .find(|e| e.relations_only && Some(&e.schema) != self.layer.temp_schema.as_ref())
                .map(|e| e.schema.clone()),
            _ => None,
        }
    }

    fn put_ns(&mut self, schema: IdentKey, mut ns: NsLayer) {
        // The first op placed in `pg_temp` of a session without a temporary schema makes it:
        // the file's temporary schema, holding only the file's objects, leading the path.
        if self.layer.temp_schema.is_none()
            && self.pg_temp_key().as_ref() == Some(&schema)
            && self.session_temp().is_none()
        {
            self.layer.temp_schema = Some(schema.clone());
            if !self.layer.namespaces.contains_key(&schema) && ns.state == NsState::Base {
                ns.state = NsState::Created;
            }
        }
        if ns.spelling.as_deref().is_some_and(has_non_ascii_cased) {
            self.layer.non_ascii_schema = true;
        }
        self.layer.namespaces.insert_mut(schema, Arc::new(ns));
    }

    fn put_rel(&mut self, schema: &IdentKey, name: IdentKey, entry: RelEntry) {
        let mut ns = self.ns_node(schema);
        if let RelEntry::Defined(d) = &entry
            && has_non_ascii_cased(&d.info.name.name)
        {
            ns.non_ascii_rel = true;
        }
        ns.relations.insert_mut(name, entry);
        self.put_ns(schema.clone(), ns);
    }

    fn remove_rel(&mut self, schema: &IdentKey, name: &IdentKey) {
        let mut ns = self.ns_node(schema);
        ns.relations.remove_mut(name);
        self.put_ns(schema.clone(), ns);
    }

    /// Writes `entry`, joining the base's overloads to the file's when the base is visible (so
    /// a hit allocates nothing).
    fn put_fn(&mut self, schema: &IdentKey, name: IdentKey, mut entry: FnEntry) {
        let mut ns = self.ns_node(schema);
        entry.joined = None;
        if entry.base == BaseVis::Visible
            && ns.state != NsState::Created
            && !entry.added.is_empty()
            && let Lookup::Found(b) = self.base.functions(schema, &name)
        {
            let joined: Arc<[FnSig]> = b.iter().chain(entry.added.iter()).cloned().collect();
            entry.joined = Some((b.len(), joined));
        }
        if entry.added.iter().any(|s| has_non_ascii_cased(&s.name)) {
            ns.non_ascii_fn = true;
        }
        ns.functions.insert_mut(name, entry);
        self.put_ns(schema.clone(), ns);
    }

    /// An op on relation name `key` could not be placed: every entry for it becomes unknown,
    /// and it is unknown wherever no later op places it.
    fn unplace_rel(&mut self, key: IdentKey) {
        let hits: Vec<IdentKey> = self
            .layer
            .namespaces
            .iter()
            .filter(|(_, ns)| ns.relations.contains_key(&key))
            .map(|(s, _)| s.clone())
            .collect();
        for s in hits {
            self.put_rel(&s, key.clone(), RelEntry::Unknown);
        }
        self.layer.unplaced.insert_mut(key);
    }

    /// As [`Self::unplace_rel`], for a routine name.
    fn unplace_fn(&mut self, key: IdentKey) {
        let hits: Vec<IdentKey> = self
            .layer
            .namespaces
            .iter()
            .filter(|(_, ns)| ns.functions.contains_key(&key))
            .map(|(s, _)| s.clone())
            .collect();
        for s in hits {
            self.put_fn(&s, key.clone(), FnEntry::uncertain());
        }
        self.layer.unplaced_fns.insert_mut(key);
    }

    /// The key of a name as written (`None`: the server's rule for it is not pinned).
    fn key_of(&self, ident: &Ident, class: NameClass) -> Option<IdentKey> {
        let ctx = self.base.ident_ctx();
        match_key(ctx.dialect, ctx, &ident.text, ident.quoted, class).ok()
    }

    /// The server's stored name of an object of `class` keyed `key` and written `spelling`:
    /// the key where the server stores folded names (PostgreSQL; MySQL/MariaDB databases and
    /// tables under `lower_case_table_names = 1`), the spelling elsewhere.
    fn server_name(&self, key: &IdentKey, spelling: &str, class: NameClass) -> Name {
        let ctx = self.base.ident_ctx();
        let rule = FoldRule::for_names(ctx.dialect, ctx, class);
        let lowered = mysql_like(ctx.dialect)
            && ctx.lower_case_table_names == 1
            && matches!(
                class,
                NameClass::Database | NameClass::Schema | NameClass::Table
            );
        match rule {
            Some(FoldRule::Exact) => Name::from(key.as_str()),
            Some(FoldRule::AsciiCaseless) if lowered => Name::from(key.as_str()),
            _ => Name::from(spelling),
        }
    }

    /// The server's name of schema `key`: the file's, the base's, or the key's text.
    fn schema_name(&self, key: &IdentKey) -> Name {
        if let Some(name) = self
            .layer
            .namespaces
            .get(key)
            .and_then(|ns| ns.spelling.clone())
        {
            return name;
        }
        if let (Lookup::Found(list), Some(rule)) = (self.base.schemas(), self.rules.schema)
            && let Some(s) = list.iter().find(|s| rule.key(&s.name) == *key)
        {
            return s.name.clone();
        }
        Name::from(key.as_str())
    }

    /// Whether schema `key` exists in this view (`None`: not known).
    fn schema_exists(&self, key: &IdentKey) -> Option<bool> {
        match self.layer.namespaces.get(key).map(|ns| ns.state) {
            Some(NsState::Created) => return Some(true),
            Some(NsState::Dropped) => return Some(false),
            _ => {}
        }
        if self.layer.temp_schema.as_ref() == Some(key) {
            return Some(true);
        }
        let rule = self.rules.schema?;
        match self.base.schemas() {
            Lookup::Found(list) => Some(list.iter().any(|s| rule.key(&s.name) == *key)),
            _ => None,
        }
    }

    fn schema_key(&self, text: &str) -> Option<IdentKey> {
        let ctx = self.base.ident_ctx();
        match_key(ctx.dialect, ctx, text, false, NameClass::Schema).ok()
    }

    /// A written schema: PostgreSQL's `pg_temp` means the session's temporary schema when it
    /// has one.
    fn qualified(&self, s: &IdentKey) -> IdentKey {
        if self.pg_temp_key().as_ref() == Some(s)
            && let Some(t) = self.session_temp()
        {
            return t;
        }
        s.clone()
    }

    /// Where a create of `obj` lands (module docs).
    fn place_create(&self, obj: &ObjRef, temporary: bool) -> Place {
        if let Some(s) = &obj.schema {
            return Place::At(self.qualified(s));
        }
        let d = self.dialect();
        let path = self.search_path();
        if pg_like(d) {
            let Lookup::Found(path) = path else {
                return Place::Uncertain;
            };
            if temporary {
                if let Some(e) = path.iter().find(|e| e.relations_only) {
                    return Place::At(e.schema.clone());
                }
                return match self.pg_temp_key() {
                    Some(k) => Place::At(k),
                    None => Place::Uncertain,
                };
            }
            for e in path.iter().filter(|e| !e.relations_only && !e.must_exist) {
                match self.schema_exists(&e.schema) {
                    Some(true) => return Place::At(e.schema.clone()),
                    Some(false) => {}
                    None => return Place::Uncertain,
                }
            }
            return Place::Nowhere;
        }
        match d {
            DialectId::MySql | DialectId::MariaDb => match path {
                Lookup::Found(path) => match path.first() {
                    Some(e) => Place::At(e.schema.clone()),
                    None => Place::Nowhere,
                },
                _ => Place::Uncertain,
            },
            DialectId::Sqlite => match self.schema_key(if temporary { "temp" } else { "main" }) {
                Some(k) => Place::At(k),
                None => Place::Uncertain,
            },
            _ => Place::Uncertain,
        }
    }

    /// Where an op on the existing `obj` lands: the first schema on the path that has it.
    fn place_existing(&self, obj: &ObjRef) -> Place {
        if let Some(s) = &obj.schema {
            return Place::At(self.qualified(s));
        }
        let routine = matches!(obj.kind, ObjKind::Function | ObjKind::Procedure);
        let Lookup::Found(path) = self.search_path() else {
            return Place::Uncertain;
        };
        for e in path.iter() {
            if routine && e.relations_only {
                continue;
            }
            let found = if routine {
                self.fn_layered(&e.schema, &obj.name).0.map(|_| ())
            } else {
                self.relation(&e.schema, &obj.name).map(|_| ())
            };
            match found {
                Lookup::Found(()) => return Place::At(e.schema.clone()),
                Lookup::Missing(_) => {}
                Lookup::Unknown(_) => return Place::Uncertain,
            }
        }
        Place::Nowhere
    }

    /// The current definition of relation `name` in `schema` as an owned patchable value:
    /// `Ok(Some)` known, `Ok(None)` absent (the op fails), `Err(())` not known.
    fn materialize(&self, schema: &IdentKey, name: &IdentKey) -> Result<Option<RelDef>, ()> {
        if let Some(ns) = self.layer.namespaces.get(schema)
            && let Some(e) = ns.relations.get(name)
        {
            return match e {
                RelEntry::Defined(d) => Ok(Some(RelDef::clone(d))),
                RelEntry::Dropped => Ok(None),
                RelEntry::Unknown => Err(()),
            };
        }
        match self.relation(schema, name) {
            Lookup::Found(info) => Ok(Some(RelDef {
                columns: self.columns(&info.name),
                base_ref: Some(info.name.clone()),
                info,
                shadows: None,
            })),
            Lookup::Missing(_) => Ok(None),
            Lookup::Unknown(_) => Err(()),
        }
    }

    fn rel_kind(kind: ObjKind) -> Option<RelKind> {
        Some(match kind {
            ObjKind::Table | ObjKind::Sequence => RelKind::Table,
            ObjKind::View => RelKind::View,
            ObjKind::MaterializedView => RelKind::MaterializedView,
            _ => return None,
        })
    }

    fn unknown_everywhere(&mut self) {
        self.layer.all_unknown = true;
        let keys: Vec<IdentKey> = self.layer.namespaces.keys().cloned().collect();
        for k in keys {
            let mut ns = self.ns_node(&k);
            ns.mark_unknown();
            self.put_ns(k, ns);
        }
    }

    fn unknown_in(&mut self, schema: &IdentKey) {
        let mut ns = self.ns_node(schema);
        ns.mark_unknown();
        self.put_ns(schema.clone(), ns);
    }

    fn apply_op(&mut self, op: &CatOp) {
        match op {
            CatOp::Create(def) => self.create(def, false),
            CatOp::Replace(def) => self.create(def, true),
            CatOp::Drop { obj, .. } => self.drop_obj(obj),
            CatOp::Rename { obj, new_name } => self.rename(obj, new_name),
            CatOp::AlterAddColumn { rel, col } => self.patch_columns(rel, |cols| {
                let next = cols.iter().map(|c| c.ordinal).max().unwrap_or(0) + 1;
                cols.push(ColumnInfo {
                    ordinal: next,
                    ..col.clone()
                });
                true
            }),
            CatOp::AlterDropColumn { rel, col } => {
                let target = self.column_matcher(col);
                self.patch_columns(rel, |cols| match target(cols) {
                    ColMatch::At(i) => {
                        cols.remove(i);
                        true
                    }
                    ColMatch::Absent => true,
                    ColMatch::Unknown => false,
                });
            }
            CatOp::AlterColumnType {
                rel,
                col,
                type_text,
            } => {
                let target = self.column_matcher(col);
                self.patch_columns(rel, |cols| match target(cols) {
                    ColMatch::At(i) => {
                        cols[i].type_name = type_text.clone();
                        true
                    }
                    ColMatch::Absent => true,
                    ColMatch::Unknown => false,
                });
            }
            CatOp::Comment { obj, text } => {
                if Self::rel_kind(obj.kind).is_some()
                    && let Place::At(s) = self.place_existing(obj)
                    && let Ok(Some(mut def)) = self.materialize(&s, &obj.name)
                {
                    def.info.comment = text.clone();
                    self.put_rel(&s, obj.name.clone(), RelEntry::Defined(Arc::new(def)));
                }
            }
            CatOp::UnknownScope { schema: Some(s) } => self.unknown_in(s),
            CatOp::UnknownScope { schema: None } => self.unknown_everywhere(),
        }
    }

    fn create(&mut self, def: &ObjDef, replace: bool) {
        let obj = &def.obj;
        match obj.kind {
            ObjKind::Schema => {
                let mut ns = NsLayer::with_state(NsState::Created, false);
                ns.spelling = Some(self.server_name(&obj.name, &def.spelling, NameClass::Schema));
                self.put_ns(obj.name.clone(), ns);
            }
            ObjKind::Table | ObjKind::View | ObjKind::MaterializedView | ObjKind::Sequence => {
                let kind = Self::rel_kind(obj.kind).unwrap_or(RelKind::Table);
                match self.place_create(obj, def.temporary) {
                    Place::At(s) => {
                        let columns = match (&def.columns, obj.kind) {
                            (Some(cols), k) if k != ObjKind::Sequence => Lookup::Found(
                                cols.iter()
                                    .zip(1u32..)
                                    .map(|(c, ordinal)| ColumnInfo {
                                        ordinal,
                                        ..c.clone()
                                    })
                                    .collect(),
                            ),
                            _ => unknown(),
                        };
                        // MySQL/MariaDB: a temporary table shadows what the name held.
                        let shadows = (def.temporary && mysql_like(self.dialect())).then(|| {
                            let prior = self
                                .layer
                                .namespaces
                                .get(&s)
                                .and_then(|ns| ns.relations.get(&obj.name))
                                .cloned();
                            Arc::new(match prior {
                                Some(e) => Shadowed::Entry(e),
                                None => Shadowed::Base,
                            })
                        });
                        let info = RelInfo {
                            name: RelRef {
                                schema: self.schema_name(&s),
                                name: self.server_name(&obj.name, &def.spelling, NameClass::Table),
                            },
                            kind,
                            temp: def.temporary,
                            comment: None,
                        };
                        let entry = RelEntry::Defined(Arc::new(RelDef {
                            info,
                            columns,
                            base_ref: None,
                            shadows,
                        }));
                        self.put_rel(&s, obj.name.clone(), entry);
                    }
                    Place::Uncertain => self.unplace_rel(obj.name.clone()),
                    Place::Nowhere => {}
                }
            }
            ObjKind::Function | ObjKind::Procedure => match self.place_create(obj, false) {
                Place::At(s) => self.add_routine(&s, obj, &def.spelling, replace),
                Place::Uncertain => self.unplace_fn(obj.name.clone()),
                Place::Nowhere => {}
            },
            ObjKind::Type => self.touch_types(obj, true),
            ObjKind::Index | ObjKind::Trigger | ObjKind::Other => {}
        }
    }

    /// The number of overloads of `name` in `schema` that is certainly known (`None`: not
    /// known): the base side must be a fact (visible or hidden, no marker, not unplaced) and
    /// the file's count exact.
    fn known_overloads(&self, schema: &IdentKey, name: &IdentKey) -> Option<usize> {
        let ns = self.layer.namespaces.get(schema);
        let marker = ns.map_or(self.layer.all_unknown, |n| n.unknown);
        if marker || self.layer.unplaced_fns.contains(name.as_str()) {
            return None;
        }
        let entry = ns.and_then(|n| n.functions.get(name));
        let (vis, added, exact) = entry.map_or((BaseVis::Visible, 0, true), |e| {
            (e.base, e.added.len(), e.exact)
        });
        if !exact {
            return None;
        }
        let base = match vis {
            BaseVis::Hidden => 0,
            BaseVis::Uncertain => return None,
            BaseVis::Visible if ns.is_some_and(|n| n.state == NsState::Created) => 0,
            BaseVis::Visible => match self.base.functions(schema, name) {
                Lookup::Found(b) => b.len(),
                Lookup::Missing(_) => 0,
                Lookup::Unknown(_) => return None,
            },
        };
        Some(base + added)
    }

    /// Adds a file-created routine (name only) to `name`'s overloads. PostgreSQL overloads:
    /// one per create, never merged; `CREATE OR REPLACE` over a known overload may replace it,
    /// so the count is no longer exact. Other dialects have one routine per name.
    fn add_routine(&mut self, s: &IdentKey, obj: &ObjRef, spelling: &str, replace: bool) {
        let fn_kind = if obj.kind == ObjKind::Procedure {
            FnKind::Procedure
        } else {
            FnKind::Function
        };
        let sig = FnSig::name_only(
            self.schema_name(s),
            self.server_name(&obj.name, spelling, NameClass::Routine),
            fn_kind,
        );
        let overloads = pg_like(self.dialect());
        let replaces_known = replace && self.known_overloads(s, &obj.name) != Some(0);
        let ns = self.ns_node(s);
        let (base, mut added, mut exact) = match ns.functions.get(&obj.name) {
            Some(e) => (e.base, e.added.to_vec(), e.exact),
            None => (BaseVis::Visible, Vec::new(), true),
        };
        if overloads {
            exact &= !replaces_known;
            added.push(sig);
        } else if !added.contains(&sig) {
            added.push(sig);
        }
        let entry = FnEntry {
            base,
            added: added.into(),
            exact,
            joined: None,
        };
        self.put_fn(s, obj.name.clone(), entry);
    }

    fn touch_types(&mut self, obj: &ObjRef, creating: bool) {
        let place = if creating {
            self.place_create(obj, false)
        } else {
            // A type is not looked up by name here: an unqualified type op is unplaced.
            match &obj.schema {
                Some(s) => Place::At(self.qualified(s)),
                None => Place::Uncertain,
            }
        };
        match place {
            Place::At(s) => {
                let mut ns = self.ns_node(&s);
                ns.types_touched = true;
                self.put_ns(s, ns);
            }
            Place::Uncertain => self.layer.types_unknown = true,
            Place::Nowhere => {}
        }
    }

    fn drop_obj(&mut self, obj: &ObjRef) {
        match obj.kind {
            ObjKind::Schema => {
                self.put_ns(
                    obj.name.clone(),
                    NsLayer::with_state(NsState::Dropped, false),
                );
            }
            ObjKind::Table | ObjKind::View | ObjKind::MaterializedView | ObjKind::Sequence => {
                match self.place_existing(obj) {
                    Place::At(s) => self.drop_rel(&s, &obj.name),
                    Place::Uncertain => self.unplace_rel(obj.name.clone()),
                    Place::Nowhere => {}
                }
            }
            ObjKind::Function | ObjKind::Procedure => match self.place_existing(obj) {
                Place::At(s) => self.drop_routine(&s, &obj.name),
                Place::Uncertain => self.unplace_fn(obj.name.clone()),
                Place::Nowhere => {}
            },
            ObjKind::Type => self.touch_types(obj, false),
            ObjKind::Index | ObjKind::Trigger | ObjKind::Other => {}
        }
    }

    /// Drops relation `name` in `schema`: a tombstone, or what a MySQL/MariaDB temporary
    /// table shadowed.
    fn drop_rel(&mut self, schema: &IdentKey, name: &IdentKey) {
        let shadowed = match self
            .layer
            .namespaces
            .get(schema)
            .and_then(|ns| ns.relations.get(name))
        {
            Some(RelEntry::Defined(d)) => d.shadows.clone(),
            _ => None,
        };
        match shadowed.as_deref() {
            Some(Shadowed::Entry(e)) => self.put_rel(schema, name.clone(), e.clone()),
            Some(Shadowed::Base) => self.remove_rel(schema, name),
            None => self.put_rel(schema, name.clone(), RelEntry::Dropped),
        }
    }

    /// Drops one overload of `name`: a fact only when exactly one is certainly known.
    fn drop_routine(&mut self, schema: &IdentKey, name: &IdentKey) {
        let base = match self.known_overloads(schema, name) {
            Some(0) => return,
            Some(1) => BaseVis::Hidden,
            _ => BaseVis::Uncertain,
        };
        let entry = FnEntry {
            base,
            added: Arc::from([]),
            exact: true,
            joined: None,
        };
        self.put_fn(schema, name.clone(), entry);
    }

    fn rename(&mut self, obj: &ObjRef, new_name: &Ident) {
        match obj.kind {
            ObjKind::Schema => self.rename_schema(&obj.name, new_name),
            ObjKind::Table | ObjKind::View | ObjKind::MaterializedView | ObjKind::Sequence => {
                let s = match self.place_existing(obj) {
                    Place::At(s) => s,
                    Place::Uncertain => {
                        self.unplace_rel(obj.name.clone());
                        if let Some(k) = self.key_of(new_name, NameClass::Table) {
                            self.unplace_rel(k);
                        }
                        return;
                    }
                    Place::Nowhere => return,
                };
                let Some(new_key) = self.key_of(new_name, NameClass::Table) else {
                    // The old name is certainly gone, the new one cannot be keyed.
                    self.put_rel(&s, obj.name.clone(), RelEntry::Unknown);
                    self.unknown_in(&s);
                    return;
                };
                let moved = match self.materialize(&s, &obj.name) {
                    Ok(Some(mut def)) => {
                        def.info.name.name =
                            self.server_name(&new_key, &new_name.text, NameClass::Table);
                        // What a temporary table shadowed stays at the old name.
                        def.shadows = None;
                        RelEntry::Defined(Arc::new(def))
                    }
                    Ok(None) => return,
                    Err(()) => RelEntry::Unknown,
                };
                self.drop_rel(&s, &obj.name);
                let mut ns = self.ns_node(&s);
                ns.renamed_to.insert_mut(obj.name.clone(), new_key.clone());
                self.put_ns(s.clone(), ns);
                self.put_rel(&s, new_key, moved);
            }
            ObjKind::Function | ObjKind::Procedure => {
                let s = match self.place_existing(obj) {
                    Place::At(s) => s,
                    Place::Uncertain => {
                        self.unplace_fn(obj.name.clone());
                        if let Some(k) = self.key_of(new_name, NameClass::Routine) {
                            self.unplace_fn(k);
                        }
                        return;
                    }
                    Place::Nowhere => return,
                };
                let Some(k) = self.key_of(new_name, NameClass::Routine) else {
                    self.put_fn(&s, obj.name.clone(), FnEntry::uncertain());
                    self.unknown_in(&s);
                    return;
                };
                self.drop_routine(&s, &obj.name);
                let target = ObjRef {
                    kind: obj.kind,
                    schema: Some(s.clone()),
                    name: k,
                };
                self.add_routine(&s, &target, &new_name.text, false);
            }
            ObjKind::Type => self.touch_types(obj, false),
            ObjKind::Index | ObjKind::Trigger | ObjKind::Other => {}
        }
    }

    /// `ALTER SCHEMA old RENAME TO new`: the old namespace is gone; the new one holds the
    /// file's objects of the old one and, unknown to the layer, the base's.
    fn rename_schema(&mut self, old_key: &IdentKey, new_name: &Ident) {
        let Some(new_key) = self.key_of(new_name, NameClass::Schema) else {
            let mut gone = NsLayer::with_state(NsState::Dropped, true);
            gone.renamed_away = true;
            self.put_ns(old_key.clone(), gone);
            self.unknown_everywhere();
            return;
        };
        let new_schema = self.server_name(&new_key, &new_name.text, NameClass::Schema);
        let old = self.ns_node(old_key);
        let mut moved = NsLayer::with_state(NsState::Created, true);
        moved.spelling = Some(new_schema.clone());
        moved.non_ascii_rel = old.non_ascii_rel;
        moved.non_ascii_fn = old.non_ascii_fn;
        for (k, e) in old.relations.iter() {
            let e = match e {
                RelEntry::Defined(d) => {
                    let mut d = RelDef::clone(d);
                    d.info.name.schema = new_schema.clone();
                    d.base_ref = None;
                    d.shadows = None;
                    RelEntry::Defined(Arc::new(d))
                }
                RelEntry::Dropped | RelEntry::Unknown => continue,
            };
            moved.relations.insert_mut(k.clone(), e);
        }
        for (k, e) in old.functions.iter() {
            let added: Arc<[FnSig]> = e
                .added
                .iter()
                .map(|f| FnSig {
                    schema: new_schema.clone(),
                    ..f.clone()
                })
                .collect();
            let entry = FnEntry {
                base: BaseVis::Uncertain,
                added,
                exact: false,
                joined: None,
            };
            moved.functions.insert_mut(k.clone(), entry);
        }
        let mut gone = NsLayer::with_state(NsState::Dropped, false);
        gone.renamed_away = true;
        self.put_ns(old_key.clone(), gone);
        self.put_ns(new_key, moved);
    }

    /// A function finding column `col` in a column list by the server's column rule.
    fn column_matcher(&self, col: &Ident) -> impl Fn(&[ColumnInfo]) -> ColMatch + use<> {
        let ctx = self.base.ident_ctx().clone();
        let rule = self.rules.column;
        let key = match_key(ctx.dialect, &ctx, &col.text, col.quoted, NameClass::Column).ok();
        let text = col.text.clone();
        move |cols: &[ColumnInfo]| {
            let Some(rule) = rule else {
                return ColMatch::Unknown;
            };
            let hit = match &key {
                Some(k) => cols.iter().position(|c| rule.matches(&c.name, k.as_str())),
                None => cols.iter().position(|c| *c.name == *text),
            };
            match hit {
                Some(i) => ColMatch::At(i),
                None if key.is_none()
                    || (unpinned(&ctx, rule)
                        && cols.iter().any(|c| has_non_ascii_cased(&c.name))) =>
                {
                    ColMatch::Unknown
                }
                None => ColMatch::Absent,
            }
        }
    }

    /// Applies `f` to the known columns of relation `rel`; `f` returns `false` when the
    /// result is not known.
    fn patch_columns(&mut self, rel: &ObjRef, f: impl FnOnce(&mut Vec<ColumnInfo>) -> bool) {
        let s = match self.place_existing(rel) {
            Place::At(s) => s,
            Place::Uncertain => {
                self.unplace_rel(rel.name.clone());
                return;
            }
            Place::Nowhere => return,
        };
        let entry = match self.materialize(&s, &rel.name) {
            Ok(Some(mut def)) => {
                if let Lookup::Found(cols) = &def.columns {
                    let mut cols = cols.to_vec();
                    def.columns = if f(&mut cols) {
                        Lookup::Found(cols.into())
                    } else {
                        unknown()
                    };
                }
                RelEntry::Defined(Arc::new(def))
            }
            Ok(None) => return,
            Err(()) => RelEntry::Unknown,
        };
        self.put_rel(&s, rel.name.clone(), entry);
    }
}

/// Where a column op's column is.
enum ColMatch {
    At(usize),
    Absent,
    Unknown,
}

impl CatalogView for OverlayView {
    fn generation(&self) -> u64 {
        self.base.generation()
    }

    fn ident_ctx(&self) -> &IdentCtx {
        self.base.ident_ctx()
    }

    fn schemas(&self) -> Lookup<Arc<[SchemaInfo]>> {
        if self.layer.all_unknown {
            return unknown();
        }
        let base = self.base.schemas();
        if self.layer.namespaces.is_empty() {
            return base;
        }
        let Lookup::Found(list) = base else {
            return base;
        };
        let Some(rule) = self.rules.schema else {
            return server_dependent();
        };
        let mut out: Vec<SchemaInfo> = list
            .iter()
            .filter(|s| {
                self.layer
                    .namespaces
                    .get(&rule.key(&s.name))
                    .is_none_or(|ns| ns.state != NsState::Dropped)
            })
            .cloned()
            .collect();
        for (k, ns) in self.layer.namespaces.iter() {
            if ns.state == NsState::Created
                && self.layer.temp_schema.as_ref() != Some(k)
                && !list.iter().any(|s| rule.key(&s.name) == *k)
            {
                out.push(SchemaInfo {
                    name: ns
                        .spelling
                        .clone()
                        .unwrap_or_else(|| Name::from(k.as_str())),
                    is_system: false,
                    comment: None,
                });
            }
        }
        Lookup::Found(out.into())
    }

    fn relation(&self, schema: &IdentKey, name: &IdentKey) -> Lookup<RelInfo> {
        match self.rel_at(schema.as_str(), name.as_str()) {
            At::Entry(RelEntry::Defined(d)) => Lookup::Found(d.info.clone()),
            At::Entry(RelEntry::Dropped) => missing(),
            At::Entry(RelEntry::Unknown) => unknown(),
            At::NsDropped { unknown } => miss(unknown, false),
            At::Created { miss_unknown, sd } => miss(miss_unknown, sd),
            At::Base {
                hit_unknown: true, ..
            } => unknown(),
            At::Base {
                miss_unknown, sd, ..
            } => match self.base.relation(schema, name) {
                Lookup::Found(info) => Lookup::Found(info),
                Lookup::Unknown(r) => Lookup::Unknown(r),
                Lookup::Missing(r) if !miss_unknown && !sd => Lookup::Missing(r),
                Lookup::Missing(_) => miss(miss_unknown, sd),
            },
        }
    }

    fn relations(&self, schema: &IdentKey) -> Lookup<Arc<[RelInfo]>> {
        let ns = self.layer.namespaces.get(schema);
        let any_unplaced = !self.layer.unplaced.is_empty();
        let Some(ns) = ns else {
            if self.layer.all_unknown || any_unplaced {
                return unknown();
            }
            return self.base.relations(schema);
        };
        let uncertain = ns.unknown
            || any_unplaced
            || ns
                .relations
                .values()
                .any(|e| matches!(e, RelEntry::Unknown));
        match ns.state {
            NsState::Dropped => miss(ns.unknown, false),
            _ if uncertain => unknown(),
            NsState::Created => Lookup::Found(
                ns.relations
                    .values()
                    .filter_map(|e| match e {
                        RelEntry::Defined(d) => Some(d.info.clone()),
                        _ => None,
                    })
                    .collect(),
            ),
            NsState::Base => {
                let list = match self.base.relations(schema) {
                    Lookup::Found(list) => list,
                    other => return other,
                };
                let Some(rule) = self.rules.table else {
                    return server_dependent();
                };
                // ## m5-t43-perf: nothing of the schema's relations changed → the base's list.
                if ns.relations.is_empty() {
                    return Lookup::Found(list);
                }
                let mut out: Vec<RelInfo> = Vec::with_capacity(list.len() + ns.relations.size());
                // The overlay's keys some base relation has (each base name folded once, where
                // the overlay's own relations were looked for in the base list once each, every
                // base name folded again for each: O(base × overlay)).
                let mut in_base: std::collections::HashSet<&IdentKey> =
                    std::collections::HashSet::new();
                for r in list.iter() {
                    match ns.relations.get_key_value(&rule.key(&r.name.name)) {
                        None => out.push(r.clone()),
                        Some((k, RelEntry::Defined(d))) => {
                            in_base.insert(k);
                            out.push(d.info.clone());
                        }
                        Some((k, _)) => {
                            in_base.insert(k);
                        }
                    }
                }
                for (k, e) in ns.relations.iter() {
                    if let RelEntry::Defined(d) = e
                        && !in_base.contains(k)
                    {
                        out.push(d.info.clone());
                    }
                }
                Lookup::Found(out.into())
            }
        }
    }

    fn columns(&self, rel: &RelRef) -> Lookup<Arc<[ColumnInfo]>> {
        let Some(at) = self.rel_at_ref(rel) else {
            return server_dependent();
        };
        match at {
            At::Entry(RelEntry::Defined(d)) if d.info.name == *rel => d.columns.clone(),
            // Renamed into this name under another spelling: not this `RelRef`.
            At::Entry(RelEntry::Defined(_)) | At::Entry(RelEntry::Dropped) => missing(),
            At::Entry(RelEntry::Unknown) => unknown(),
            At::NsDropped { unknown } => miss(unknown, false),
            At::Created { miss_unknown, .. } => miss(miss_unknown, false),
            At::Base {
                hit_unknown: true, ..
            } => unknown(),
            At::Base { miss_unknown, .. } => match self.base.columns(rel) {
                Lookup::Missing(_) if miss_unknown => unknown(),
                other => other,
            },
        }
    }

    /// The schema's own overloads of `name` (a qualified lookup: the built-ins only fill the
    /// base's name-only signatures; see [`OverlayView::builtin_functions`]).
    fn functions(&self, schema: &IdentKey, name: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        match self.fn_layered(schema, name) {
            (Lookup::Found(sigs), n_base) => Lookup::Found(self.fill_base(sigs, n_base)),
            (other, _) => other,
        }
    }

    fn functions_in(&self, schema: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        let any_unplaced = !self.layer.unplaced_fns.is_empty();
        let (list, n_base) = match self.layer.namespaces.get(schema) {
            None if self.layer.all_unknown || any_unplaced => return unknown(),
            None => match self.base.functions_in(schema) {
                Lookup::Found(list) => {
                    let n = list.len();
                    (list, n)
                }
                other => return other,
            },
            Some(ns) if ns.state == NsState::Dropped => return miss(ns.unknown, false),
            Some(ns)
                if ns.unknown
                    || any_unplaced
                    || ns.functions.values().any(|e| e.base == BaseVis::Uncertain) =>
            {
                return unknown();
            }
            Some(ns) => {
                let base = if ns.state == NsState::Created {
                    Lookup::Found(Arc::from([]))
                } else {
                    self.base.functions_in(schema)
                };
                match (base, self.rules.routine) {
                    (Lookup::Found(list), _) if ns.functions.is_empty() => {
                        let n = list.len();
                        (list, n)
                    }
                    (Lookup::Found(list), Some(rule)) => {
                        let mut out: Vec<FnSig> = list
                            .iter()
                            .filter(|f| {
                                ns.functions
                                    .get(&rule.key(&f.name))
                                    .is_none_or(|e| e.base == BaseVis::Visible)
                            })
                            .cloned()
                            .collect();
                        let n = out.len();
                        for e in ns.functions.values() {
                            out.extend(e.added.iter().cloned());
                        }
                        (out.into(), n)
                    }
                    (Lookup::Found(_), None) => return server_dependent(),
                    (other, _) => return other,
                }
            }
        };
        Lookup::Found(self.fill_base(list, n_base))
    }

    fn types(&self, schema: &IdentKey) -> Lookup<Arc<[TypeInfo]>> {
        if self.layer.types_unknown {
            return unknown();
        }
        match self.layer.namespaces.get(schema) {
            None if self.layer.all_unknown => unknown(),
            None => self.base.types(schema),
            Some(ns) => match ns.state {
                NsState::Dropped => miss(ns.unknown, false),
                _ if ns.unknown || ns.types_touched => unknown(),
                NsState::Created => Lookup::Found(Arc::from([])),
                NsState::Base => self.base.types(schema),
            },
        }
    }

    fn foreign_keys(&self, rel: &RelRef) -> Lookup<Arc<[FkEdge]>> {
        let Some(at) = self.rel_at_ref(rel) else {
            return server_dependent();
        };
        let base_ref = match at {
            At::Entry(RelEntry::Defined(d)) if d.info.name == *rel => match &d.base_ref {
                Some(b) => b,
                // `ObjDef` carries no constraints: a created relation's keys are not known.
                None => return unknown(),
            },
            At::Entry(RelEntry::Defined(_)) | At::Entry(RelEntry::Dropped) => return missing(),
            At::Entry(RelEntry::Unknown) => return unknown(),
            At::NsDropped { unknown } => return miss(unknown, false),
            At::Created { miss_unknown, .. } => return miss(miss_unknown, false),
            At::Base {
                hit_unknown: true, ..
            } => return unknown(),
            At::Base { miss_unknown, .. } => {
                return match self.base.foreign_keys(rel) {
                    Lookup::Found(edges) => self.map_edges(edges),
                    Lookup::Missing(_) if miss_unknown => unknown(),
                    other => other,
                };
            }
        };
        match self.base.foreign_keys(base_ref) {
            Lookup::Found(edges) => self.map_edges(edges),
            other => other,
        }
    }

    fn virtual_fks(&self, rel: &RelRef) -> Arc<[FkEdge]> {
        let Some(at) = self.rel_at_ref(rel) else {
            return Arc::from([]);
        };
        let base_ref = match at {
            At::Base {
                hit_unknown: false, ..
            } => rel,
            At::Entry(RelEntry::Defined(d)) if d.info.name == *rel => match &d.base_ref {
                Some(b) => b,
                None => return Arc::from([]),
            },
            _ => return Arc::from([]),
        };
        let edges = self.base.virtual_fks(base_ref);
        if self.layer.is_empty() {
            return edges;
        }
        // An end that is not known drops its edge (this list has no `Unknown`).
        let keep = |r: &RelRef| match self.map_end(r) {
            End::Same => Some(r.clone()),
            End::To(n) => Some(n),
            End::Hidden | End::Uncertain => None,
        };
        if edges.iter().all(|e| {
            matches!(
                (self.map_end(&e.from), self.map_end(&e.to)),
                (End::Same, End::Same)
            )
        }) {
            return edges;
        }
        edges
            .iter()
            .filter_map(|e| {
                Some(FkEdge {
                    from: keep(&e.from)?,
                    to: keep(&e.to)?,
                    ..e.clone()
                })
            })
            .collect()
    }

    fn databases(&self) -> Lookup<Arc<[Name]>> {
        self.base.databases()
    }

    fn settings(&self) -> Lookup<Arc<[SettingInfo]>> {
        self.base.settings()
    }

    fn row_estimate(&self, rel: &RelRef) -> Option<u64> {
        match self.rel_at_ref(rel)? {
            At::Base {
                hit_unknown: false, ..
            } => self.base.row_estimate(rel),
            At::Entry(RelEntry::Defined(d)) => {
                d.base_ref.as_ref().and_then(|b| self.base.row_estimate(b))
            }
            _ => None,
        }
    }

    fn search_path(&self) -> Lookup<Arc<[SearchPathEntry]>> {
        let path = match &self.path {
            Some(p) => p.clone(),
            None => self.base.search_path(),
        };
        match (&self.layer.temp_schema, path) {
            (Some(temp), Lookup::Found(entries)) if !entries.iter().any(|e| e.relations_only) => {
                let lead = SearchPathEntry {
                    schema: temp.clone(),
                    relations_only: true,
                    must_exist: true,
                };
                Lookup::Found(
                    std::iter::once(lead)
                        .chain(entries.iter().cloned())
                        .collect(),
                )
            }
            (_, path) => path,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Probes: a typed name against any view.

/// Whether a stored name may be matched exactly where the server's rule for the probe is not
/// pinned: MySQL/MariaDB compare caseless classes case-insensitively, so an exact match is
/// certainly a match (R-M4-41); elsewhere an unpinned rule may fold even an exact text.
fn exact_match_holds(d: DialectId) -> bool {
    mysql_like(d)
}

/// The relation `schema.name` as typed, through `view`: `Unknown(ServerDependent)`, never
/// `Missing`, where the server's rule for the text is not pinned (R-M4-41); an exact stored
/// name is still `Found` on MySQL/MariaDB.
pub fn probe_relation(view: &dyn CatalogView, schema: &Ident, name: &Ident) -> Lookup<RelInfo> {
    let ctx = view.ident_ctx();
    let d = ctx.dialect;
    let skey = match match_key(d, ctx, &schema.text, schema.quoted, NameClass::Schema) {
        Ok(k) => k,
        Err(_) => {
            let exact = match (exact_match_holds(d), view.schemas()) {
                (true, Lookup::Found(list)) => {
                    list.iter().find(|s| *s.name == *schema.text).and_then(|s| {
                        FoldRule::for_names(d, ctx, NameClass::Schema).map(|r| r.key(&s.name))
                    })
                }
                _ => None,
            };
            match exact {
                Some(k) => k,
                None => return server_dependent(),
            }
        }
    };
    match match_key(d, ctx, &name.text, name.quoted, NameClass::Table) {
        Ok(k) => view.relation(&skey, &k),
        Err(_) if !exact_match_holds(d) => server_dependent(),
        Err(_) => match view.relations(&skey) {
            Lookup::Found(list) => list
                .iter()
                .find(|r| *r.name.name == *name.text)
                .cloned()
                .map_or_else(server_dependent, Lookup::Found),
            Lookup::Missing(r) => Lookup::Missing(r),
            Lookup::Unknown(r) => Lookup::Unknown(r),
        },
    }
}

/// The column `col` of `rel` as typed, through `view`, by the server's column rule (MySQL and
/// MariaDB: ASCII-caseless plus M4's pinned letters, `pinned_column_eq`); `Unknown
/// (ServerDependent)`, never `Missing`, where a stored or typed non-ASCII cased letter leaves
/// the comparison unpinned (R-M4-41).
pub fn probe_column(view: &dyn CatalogView, rel: &RelRef, col: &Ident) -> Lookup<ColumnInfo> {
    let ctx = view.ident_ctx();
    let d = ctx.dialect;
    let cols = match view.columns(rel) {
        Lookup::Found(cols) => cols,
        Lookup::Missing(r) => return Lookup::Missing(r),
        Lookup::Unknown(r) => return Lookup::Unknown(r),
    };
    let Some(rule) = FoldRule::for_names(d, ctx, NameClass::Column) else {
        return server_dependent();
    };
    let pinned = cols
        .iter()
        .find(|c| pinned_column_eq(d, ctx, &c.name, &col.text));
    match match_key(d, ctx, &col.text, col.quoted, NameClass::Column) {
        Ok(k) => {
            if let Some(c) = cols.iter().find(|c| rule.matches(&c.name, k.as_str())) {
                return Lookup::Found(c.clone());
            }
            if let Some(c) = pinned {
                return Lookup::Found(c.clone());
            }
            if unpinned(ctx, rule) && cols.iter().any(|c| has_non_ascii_cased(&c.name)) {
                return server_dependent();
            }
            missing()
        }
        Err(_) => {
            let exact = exact_match_holds(d)
                .then(|| cols.iter().find(|c| *c.name == *col.text))
                .flatten();
            match exact.or(pinned) {
                Some(c) => Lookup::Found(c.clone()),
                None => server_dependent(),
            }
        }
    }
}
