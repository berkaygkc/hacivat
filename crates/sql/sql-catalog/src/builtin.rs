//! Built-ins M4 has no snapshot for (R-M5-33): Task 34's curated function rows (names, kinds,
//! `parens` rules and signatures for MySQL, MariaDB and SQLite, `data/functions/*.toml`) and
//! SQLite's built-ins. A fallback layer only ([`crate::OverlayView`]): it fills a
//! `FnSig { args: None }` from M4's snapshot and never overrides `Some`, and it answers a name
//! the snapshot does not know; it never re-layers `pg_catalog`.
//!
//! - **PostgreSQL** (and the forks with its catalog): no layer. PostgreSQL's built-ins are
//!   `pg_catalog`'s routines, which M4's snapshots carry with their arguments, so this layer
//!   answers `Missing` and never changes an answer. Its curated rows ([`curated`]) say only how
//!   a call is written (`parens`, the window-only flag), for completion's insertion.
//! - **MySQL, MariaDB, SQLite**: the curated rows ([`BuiltinLayer::for_dialect`], ## m5-t34).
//! - Every other dialect: `Unknown(NotLoaded)` (fail closed: a function miss is never a fact).
//!
//! Rows are keyed with the dialect's routine rule (`FoldRule::for_names(…, Routine)`); a
//! built-in is called unqualified, so its `FnSig::schema` is empty.
//!
//! ## m5-t34 — the curated rows
//!
//! `data/functions/<dialect>.toml` are Hacivat's own rows written from the vendors' manuals
//! (each row cites its page; never another client's lists, R-07), compiled into the binary and
//! parsed once per process ([`curated`]). A file that does not parse (a bug this crate's tests
//! catch) leaves the dialect's layer `Unknown(NotLoaded)`, never empty-and-certain. An alias
//! (`LCASE` for `LOWER`) is a row of the layer of its own, with the same signatures.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use serde::Deserialize;
use sql_dialect::{DialectId, PgWireFlavor, ServerVersion};
use sql_ident::key::{FoldRule, IdentCtx, IdentKey, NameClass};

use crate::lookup::{Lookup, MissingReason, UnknownReason};
use crate::types::{ArgMode, FnArg, FnKind, FnSig, Name, Volatility};

/// The curated built-in rows of one dialect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinLayer {
    pub dialect: DialectId,
    rows: Rows,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Rows {
    /// The dialect's built-ins come from M4's snapshots: no layer.
    FromSnapshot,
    /// The curated rows are not loaded.
    NotLoaded,
    /// The curated rows, by routine key, and all of them in name order.
    Loaded {
        by_name: Arc<BTreeMap<IdentKey, Arc<[FnSig]>>>,
        all: Arc<[FnSig]>,
    },
}

/// Whether `d`'s built-ins are `pg_catalog`'s, from M4's snapshots.
fn from_snapshot(d: DialectId) -> bool {
    matches!(
        d,
        DialectId::Postgres | DialectId::PgWire(PgWireFlavor::Timescale | PgWireFlavor::Yugabyte)
    )
}

impl BuiltinLayer {
    /// The layer of `dialect`: none for PostgreSQL (its built-ins are `pg_catalog`'s), the
    /// curated rows for MySQL, MariaDB and SQLite (## m5-t34; built once per process), and
    /// `Unknown(NotLoaded)` for every other dialect.
    pub fn for_dialect(dialect: DialectId) -> Self {
        if from_snapshot(dialect) {
            return BuiltinLayer {
                dialect,
                rows: Rows::FromSnapshot,
            };
        }
        static LAYERS: [OnceLock<BuiltinLayer>; 3] =
            [OnceLock::new(), OnceLock::new(), OnceLock::new()];
        let not_loaded = || BuiltinLayer {
            dialect,
            rows: Rows::NotLoaded,
        };
        let slot = match dialect {
            DialectId::MySql => 0,
            DialectId::MariaDb => 1,
            DialectId::Sqlite => 2,
            _ => return not_loaded(),
        };
        LAYERS[slot]
            .get_or_init(|| match curated_parsed(dialect) {
                Some(rows) => Self::from_rows(dialect, rows.iter().flat_map(CuratedFn::layer_rows)),
                None => not_loaded(),
            })
            .clone()
    }

    /// The layer holding `rows` (Task 34's curated rows; tests). Rows are keyed by their name
    /// under `dialect`'s routine rule; a dialect without a pinned rule, or PostgreSQL, gets no
    /// rows (the same layer as [`Self::for_dialect`]).
    pub fn from_rows(dialect: DialectId, rows: impl IntoIterator<Item = FnSig>) -> Self {
        let ctx = IdentCtx::new(dialect);
        let rule = match FoldRule::for_names(dialect, &ctx, NameClass::Routine) {
            Some(rule) if !from_snapshot(dialect) => rule,
            _ => return Self::for_dialect(dialect),
        };
        let mut by_name: BTreeMap<IdentKey, Vec<FnSig>> = BTreeMap::new();
        for row in rows {
            by_name.entry(rule.key(&row.name)).or_default().push(row);
        }
        let all: Vec<FnSig> = by_name.values().flatten().cloned().collect();
        BuiltinLayer {
            dialect,
            rows: Rows::Loaded {
                by_name: Arc::new(by_name.into_iter().map(|(k, v)| (k, v.into())).collect()),
                all: all.into(),
            },
        }
    }

    /// The built-in overloads of `name` (keyed with the dialect's routine rule).
    pub fn functions(&self, name: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        match &self.rows {
            Rows::FromSnapshot => Lookup::Missing(MissingReason::NotFound),
            Rows::NotLoaded => Lookup::Unknown(UnknownReason::NotLoaded),
            Rows::Loaded { by_name, .. } => match by_name.get(name) {
                Some(sigs) => Lookup::Found(sigs.clone()),
                None => Lookup::Missing(MissingReason::NotFound),
            },
        }
    }

    /// Every built-in routine.
    pub fn all_functions(&self) -> Lookup<Arc<[FnSig]>> {
        match &self.rows {
            Rows::FromSnapshot => Lookup::Found(Arc::from([])),
            Rows::NotLoaded => Lookup::Unknown(UnknownReason::NotLoaded),
            Rows::Loaded { all, .. } => Lookup::Found(all.clone()),
        }
    }

    /// `sigs` with every name-only signature filled from this layer's rows of the same name
    /// (all their overloads, in the snapshot's schema); a known signature is kept as it is.
    /// `None` when nothing changes (no allocation).
    pub(crate) fn fill(&self, sigs: &[FnSig], rule: FoldRule) -> Option<Arc<[FnSig]>> {
        let Rows::Loaded { by_name, .. } = &self.rows else {
            return None;
        };
        let curated = |s: &FnSig| -> Option<&Arc<[FnSig]>> {
            if s.is_name_only() {
                by_name.get(rule.key(&s.name).as_str())
            } else {
                None
            }
        };
        if !sigs.iter().any(|s| curated(s).is_some()) {
            return None;
        }
        let mut out: Vec<FnSig> = Vec::with_capacity(sigs.len());
        for s in sigs {
            match curated(s) {
                Some(rows) => out.extend(rows.iter().map(|r| FnSig {
                    schema: s.schema.clone(),
                    ..r.clone()
                })),
                None => out.push(s.clone()),
            }
        }
        Some(out.into())
    }
}

// ## m5-t34 — the curated rows -----------------------------------------------------------------

/// How a call of a curated function is written (alg/12 SQL-COMPL-06 step 1, `parens`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Parens {
    /// `f(…)`, always.
    #[default]
    Required,
    /// `f` or `f(…)` (MySQL `CURRENT_TIMESTAMP`, PostgreSQL `current_timestamp(2)`).
    Optional,
    /// `f` only (PostgreSQL `current_date`, `current_user`).
    Prohibited,
}

/// One curated function (`data/functions/<dialect>.toml`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CuratedFn {
    /// The manual's spelling.
    pub name: Name,
    /// Other names of the same function.
    pub aliases: Vec<Name>,
    pub kind: FnKind,
    /// A set-returning function (`kind = "setof"`).
    pub returns_set: bool,
    pub parens: Parens,
    /// Valid only with `OVER` (completion inserts `name() OVER ()`, SQL-COMPL-04 step 6).
    pub window_only: bool,
    /// The first server version that has it (## m5-t34-fr1: SQLite's newer functions); `None`:
    /// every version the dialect supports.
    pub since: Option<ServerVersion>,
    /// The vendor page the row was written from.
    pub doc: Name,
    /// The documented call forms, each named `name` with an empty schema (none for
    /// PostgreSQL's rows: `pg_proc` has them).
    pub sigs: Arc<[FnSig]>,
}

impl CuratedFn {
    /// The layer's rows: the signatures under the name and under every alias.
    fn layer_rows(&self) -> impl Iterator<Item = FnSig> + '_ {
        std::iter::once(&self.name)
            .chain(self.aliases.iter())
            .flat_map(move |n| {
                self.sigs.iter().map(move |s| FnSig {
                    name: n.clone(),
                    ..s.clone()
                })
            })
    }

    /// Whether `name` is this function's name or an alias (ASCII-caseless: every dialect with
    /// curated rows compares routine names so).
    pub fn is_named(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
            || self.aliases.iter().any(|a| a.eq_ignore_ascii_case(name))
    }
}

/// The curated rows of `d` (PostgreSQL and its forks with `pg_catalog`, MySQL, MariaDB, SQLite;
/// empty for every other dialect, and for a file that does not parse).
pub fn curated(d: DialectId) -> &'static [CuratedFn] {
    curated_parsed(d).unwrap_or(&[])
}

/// The curated row of `d` named `name` (or aliased so), if any.
pub fn curated_fn(d: DialectId, name: &str) -> Option<&'static CuratedFn> {
    curated(d).iter().find(|r| r.is_named(name))
}

/// The rows of `d`, parsed once; `None` when the dialect has no file or it does not parse.
fn curated_parsed(d: DialectId) -> Option<&'static [CuratedFn]> {
    static PARSED: [OnceLock<Option<Vec<CuratedFn>>>; 4] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
    ];
    let (slot, text) = match d {
        _ if from_snapshot(d) => (0, include_str!("../data/functions/pg.toml")),
        DialectId::MySql => (1, include_str!("../data/functions/mysql.toml")),
        DialectId::MariaDb => (2, include_str!("../data/functions/mariadb.toml")),
        DialectId::Sqlite => (3, include_str!("../data/functions/sqlite.toml")),
        _ => return None,
    };
    PARSED[slot]
        .get_or_init(|| parse_curated(text).ok())
        .as_deref()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CuratedFile {
    function: Vec<CuratedRow>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CuratedRow {
    name: String,
    #[serde(default)]
    aliases: Vec<String>,
    kind: RowKind,
    #[serde(default)]
    parens: Parens,
    #[serde(default)]
    window_only: bool,
    #[serde(default)]
    since: Option<String>,
    doc: String,
    #[serde(default)]
    sigs: Vec<CuratedSig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CuratedSig {
    args: String,
    #[serde(default)]
    returns: Option<String>,
    #[serde(default)]
    kind: Option<RowKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RowKind {
    Scalar,
    Aggregate,
    Window,
    Setof,
    Procedure,
}

impl RowKind {
    fn fn_kind(self) -> FnKind {
        match self {
            RowKind::Scalar | RowKind::Setof => FnKind::Function,
            RowKind::Aggregate => FnKind::Aggregate,
            RowKind::Window => FnKind::Window,
            RowKind::Procedure => FnKind::Procedure,
        }
    }
}

/// Parses one curated file.
fn parse_curated(text: &str) -> Result<Vec<CuratedFn>, String> {
    let file: CuratedFile = toml::from_str(text).map_err(|e| e.to_string())?;
    file.function
        .into_iter()
        .map(|r| {
            let name: Name = Arc::from(r.name.as_str());
            let sigs = r
                .sigs
                .iter()
                .map(|s| {
                    let kind = s.kind.unwrap_or(r.kind);
                    Ok(FnSig {
                        schema: Arc::from(""),
                        name: name.clone(),
                        args: Some(parse_args(&s.args)?),
                        returns: s.returns.as_deref().map(Arc::from),
                        returns_set: kind == RowKind::Setof,
                        kind: kind.fn_kind(),
                        volatility: Volatility::Unknown,
                        language: None,
                    })
                })
                .collect::<Result<Vec<_>, String>>()
                .map_err(|e| format!("{}: {e}", r.name))?;
            let since = match &r.since {
                Some(v) => Some(parse_version(v).ok_or_else(|| format!("{}: since", r.name))?),
                None => None,
            };
            Ok(CuratedFn {
                name,
                aliases: r.aliases.iter().map(|a| Arc::from(a.as_str())).collect(),
                kind: r.kind.fn_kind(),
                returns_set: r.kind == RowKind::Setof,
                parens: r.parens,
                window_only: r.window_only,
                since,
                doc: Arc::from(r.doc.as_str()),
                sigs: sigs.into(),
            })
        })
        .collect()
}

/// `"major.minor.patch"`.
fn parse_version(v: &str) -> Option<ServerVersion> {
    let mut it = v.split('.').map(|p| p.parse::<u16>().ok());
    let (Some(Some(a)), Some(Some(b)), Some(Some(c)), None) =
        (it.next(), it.next(), it.next(), it.next())
    else {
        return None;
    };
    Some(ServerVersion::new(a, b, c))
}

/// `"a: T, [b: U], c: V..."`: `[…]` an optional argument (one with a default), `...` a
/// variadic one; `""` takes none.
fn parse_args(text: &str) -> Result<Vec<FnArg>, String> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    text.split(',')
        .map(|a| {
            let a = a.trim();
            let (a, optional) = match a.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
                Some(inner) => (inner.trim(), true),
                None => (a, false),
            };
            let (a, variadic) = match a.strip_suffix("...") {
                Some(x) => (x.trim(), true),
                None => (a, false),
            };
            let (name, ty) = a
                .split_once(':')
                .ok_or_else(|| format!("argument `{a}` has no type"))?;
            let (name, ty) = (name.trim(), ty.trim());
            if name.is_empty() || ty.is_empty() || ty.contains(['(', ')', '[', ']']) {
                return Err(format!("argument `{a}`"));
            }
            Ok(FnArg {
                name: Some(Arc::from(name)),
                type_name: Arc::from(ty),
                mode: if variadic {
                    ArgMode::Variadic
                } else {
                    ArgMode::In
                },
                has_default: optional,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_curated_file_parses() {
        for text in [
            include_str!("../data/functions/pg.toml"),
            include_str!("../data/functions/mysql.toml"),
            include_str!("../data/functions/mariadb.toml"),
            include_str!("../data/functions/sqlite.toml"),
        ] {
            let rows = parse_curated(text).expect("parses");
            assert!(rows.len() >= 30);
        }
    }

    #[test]
    fn arguments_parse_with_their_markers() {
        let a = parse_args("str: VARCHAR, [pos: INT], rest: ANY...").unwrap();
        assert_eq!(a.len(), 3);
        assert!(!a[0].has_default && a[0].mode == ArgMode::In);
        assert!(a[1].has_default);
        assert_eq!(a[2].mode, ArgMode::Variadic);
        assert!(parse_args("").unwrap().is_empty());
        assert!(parse_args("x").is_err());
        assert!(parse_args("x: DECIMAL(12,2)").is_err());
    }

    #[test]
    fn aliases_are_rows_of_the_layer() {
        let l = BuiltinLayer::for_dialect(DialectId::MySql);
        let rule = FoldRule::for_names(
            DialectId::MySql,
            &IdentCtx::new(DialectId::MySql),
            NameClass::Routine,
        )
        .unwrap();
        let lcase = l.functions(&rule.key(&Arc::from("lcase"))).found().unwrap();
        assert_eq!(&*lcase[0].name, "LCASE");
        assert!(lcase[0].args.is_some());
        assert_eq!(
            BuiltinLayer::for_dialect(DialectId::Generic).all_functions(),
            Lookup::Unknown(UnknownReason::NotLoaded)
        );
    }
}
