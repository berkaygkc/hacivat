//! Hover (Task 35; alg/25 UI-EDIT-18 step 5, R-M5-14's content): what the name under `at` is,
//! as machine messages the app renders with Fluent ([`crate::diagnostics::fluent_id`],
//! [`message_args`]).
//!
//! - **Names** (`Analysis::names`: relations, columns, functions): the resolution's target with
//!   its [`SourceLayer`] (RES-03; "from file DDL above" in Script mode). Columns: type,
//!   nullability, default, key, collation and source table; relations: kind, column count, row
//!   estimate; functions: at most [`MAX_SIGNATURES`] signatures and their count ("1 of N"), from
//!   the filled `FnSig`s, or Task 34's curated rows for name-only built-ins. A comment is shown
//!   verbatim, at most [`MAX_COMMENT_LINES`] lines.
//! - **Aliases and CTEs:** a column's qualifier, a `FROM` alias, a CTE's own name.
//! - **Never a certainty the resolution does not have.** `Missing` is the certain wording
//!   (`hover.missing.*`); `Unknown` is "could not be resolved" (`hover.unknown.*`) with the
//!   reason (`hover.reason.*`), never an object. PostgreSQL's attribute notation (T21 C1): an
//!   unresolved `rel.f` also shows the call `f(rel)` it may be. The one exception is a
//!   MySQL/MariaDB/SQLite **unqualified** call of a curated built-in (a built-in wins an
//!   unqualified call there, T21/T34): its signature is shown without a catalog.
//! - **Problems** at `at` (the aggregated diagnostics) ride along; only `Safe` fixes are
//!   offered (R-M5-12; the editor's Apply fix contract), an `Unsafe` one never in one click.
//!   With no name there, the card is the first problem itself ([`HoverKind::Problem`]).
//!
//! SQL text (names, types, defaults, signatures, comments) is verbatim
//! ([`HoverValue::Sql`], [`HoverInfo::signatures`], [`HoverInfo::comment`]); everything else is
//! a code.

use std::sync::Arc;

use smallvec::SmallVec;
use sql_catalog::builtin::{CuratedFn, curated_fn};
use sql_catalog::{
    ArgMode, CatalogView, ColumnInfo, FnKind, FnSig, Lookup, OverlayView, RelInfo, RelKind, RelRef,
};
use sql_dialect::{DialectCtx, DialectId};
use sql_ident::key::{FoldRule, NameClass};
use sql_lint::FixSafety;
use sql_resolve::{NameKind, Resolution, Resolved, SourceLayer};
use sql_sema::{Analysis, Cancelled, FileId, NameAt};
use sql_syntax::{
    Diag, DiagArg, DiagSource, Fix, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken,
};
use sql_text::{TextRange, TextSize};

use crate::Msg;
use crate::completion::context::path_of;

/// The most signatures a card lists ([`HoverInfo::signature_count`] says how many there are).
pub const MAX_SIGNATURES: usize = 5;
/// The most lines of a comment a card shows.
pub const MAX_COMMENT_LINES: usize = 3;
// ## m5-t35-fr1 (minor)
/// The most characters of one comment line a card shows (a longer one is cut, ending in `…`).
pub const MAX_COMMENT_LINE_CHARS: usize = 200;

/// What the card is about (its title's code is `hover.title.<word>`, or `hover.missing.<kind>`
/// / `hover.unknown.<kind>` for an unresolved name).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoverKind {
    Table,
    View,
    MaterializedView,
    ForeignTable,
    PartitionedTable,
    /// A relation whose kind the catalog did not give.
    Relation,
    Cte,
    DerivedTable,
    /// A range variable's alias (`c` in `customers c`, or as a column's qualifier).
    Alias,
    Column,
    /// A select-list output name (`ORDER BY total` naming `… AS total`).
    OutputColumn,
    /// PostgreSQL's whole-row reference.
    Row,
    Function,
    Aggregate,
    WindowFunction,
    Procedure,
    Schema,
    Database,
    Type,
    /// The name certainly names nothing (`Missing`).
    Missing(NameKind),
    /// The name could not be resolved (`Unknown`): never shown as an object.
    Unknown(NameKind),
    /// No name at `at`: the card is the first problem there (its code is the title's).
    Problem,
}

impl HoverKind {
    /// The title's code.
    pub fn code(self) -> &'static str {
        match self {
            HoverKind::Table => "hover.title.table",
            HoverKind::View => "hover.title.view",
            HoverKind::MaterializedView => "hover.title.materialized-view",
            HoverKind::ForeignTable => "hover.title.foreign-table",
            HoverKind::PartitionedTable => "hover.title.partitioned-table",
            HoverKind::Relation => "hover.title.relation",
            HoverKind::Cte => "hover.title.cte",
            HoverKind::DerivedTable => "hover.title.derived-table",
            HoverKind::Alias => "hover.title.alias",
            HoverKind::Column => "hover.title.column",
            HoverKind::OutputColumn => "hover.title.output-column",
            HoverKind::Row => "hover.title.row",
            HoverKind::Function => "hover.title.function",
            HoverKind::Aggregate => "hover.title.aggregate",
            HoverKind::WindowFunction => "hover.title.window-function",
            HoverKind::Procedure => "hover.title.procedure",
            HoverKind::Schema => "hover.title.schema",
            HoverKind::Database => "hover.title.database",
            HoverKind::Type => "hover.title.type",
            HoverKind::Missing(k) => match k {
                NameKind::Relation => "hover.missing.relation",
                NameKind::Column => "hover.missing.column",
                NameKind::Function => "hover.missing.function",
                NameKind::Schema => "hover.missing.schema",
                NameKind::Database => "hover.missing.database",
                NameKind::Type => "hover.missing.type",
                _ => "hover.missing.name",
            },
            HoverKind::Unknown(k) => match k {
                NameKind::Relation => "hover.unknown.relation",
                NameKind::Column => "hover.unknown.column",
                NameKind::Function => "hover.unknown.function",
                NameKind::Schema => "hover.unknown.schema",
                NameKind::Database => "hover.unknown.database",
                NameKind::Type => "hover.unknown.type",
                _ => "hover.unknown.name",
            },
            HoverKind::Problem => "hover.problem",
        }
    }
}

/// A row's value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HoverValue {
    /// SQL text, verbatim (drawn in the code face).
    Sql(Arc<str>),
    /// A number (formatted by the app's locale).
    Int(i64),
    /// A message.
    Msg(Msg),
}

/// One row of the card: a label (a code whose message takes no variables) and its value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HoverRow {
    pub label: Arc<str>,
    pub value: HoverValue,
}

/// What the hover card shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HoverInfo {
    /// The text it is about (document offsets): the hovered part of a name, or the name.
    pub range: TextRange,
    pub kind: HoverKind,
    /// `kind`'s code with the name as written (or stored, for a resolved object), one argument.
    pub title: Msg,
    pub rows: Vec<HoverRow>,
    /// Where the facts come from (RES-03); `None` for an unresolved name.
    pub source_layer: Option<SourceLayer>,
    /// At most [`MAX_SIGNATURES`] call forms, SQL text.
    pub signatures: Vec<Arc<str>>,
    /// How many known call forms there are.
    pub signature_count: usize,
    /// The object's comment, verbatim, at most [`MAX_COMMENT_LINES`] lines.
    pub comment: Option<Arc<str>>,
    /// The diagnostics at `at` (their `Unsafe` fixes removed).
    pub problems: Vec<Diag>,
    /// The `Safe` fixes of `problems`, in order (Apply fix, R-M5-12).
    pub fixes: Vec<Fix>,
}

impl HoverInfo {
    /// The source line (`hover.layer.<layer>`), if the facts have a source.
    pub fn source(&self) -> Option<Msg> {
        self.source_layer.map(|l| msg(layer_code(l), []))
    }

    /// "`shown` of `total` signatures" (`hover.signatures`), when there is more than one.
    pub fn signatures_msg(&self) -> Option<Msg> {
        (self.signature_count > 1).then(|| {
            msg(
                "hover.signatures",
                [
                    DiagArg::Int(self.signatures.len() as i64),
                    DiagArg::Int(self.signature_count as i64),
                ],
            )
        })
    }
}

/// The source line's code of `layer`.
pub fn layer_code(layer: SourceLayer) -> &'static str {
    match layer {
        SourceLayer::Local => "hover.layer.local",
        SourceLayer::Statement => "hover.layer.statement",
        SourceLayer::Session => "hover.layer.session",
        SourceLayer::FileDdl => "hover.layer.file-ddl",
        SourceLayer::Snapshot => "hover.layer.snapshot",
        SourceLayer::Builtin => "hover.layer.builtin",
    }
}

/// Every code a card may name besides the diagnostics' (titles, rows, reasons, layers).
pub const CODES: [&str; 57] = [
    "hover.title.table",
    "hover.title.view",
    "hover.title.materialized-view",
    "hover.title.foreign-table",
    "hover.title.partitioned-table",
    "hover.title.relation",
    "hover.title.cte",
    "hover.title.derived-table",
    "hover.title.alias",
    "hover.title.column",
    "hover.title.output-column",
    "hover.title.row",
    "hover.title.function",
    "hover.title.aggregate",
    "hover.title.window-function",
    "hover.title.procedure",
    "hover.title.schema",
    "hover.title.database",
    "hover.title.type",
    "hover.missing.relation",
    "hover.missing.column",
    "hover.missing.function",
    "hover.missing.schema",
    "hover.missing.database",
    "hover.missing.type",
    "hover.missing.name",
    "hover.unknown.relation",
    "hover.unknown.column",
    "hover.unknown.function",
    "hover.unknown.schema",
    "hover.unknown.database",
    "hover.unknown.type",
    "hover.unknown.name",
    "hover.row.type",
    "hover.row.null",
    "hover.row.default",
    "hover.row.key",
    "hover.row.collation",
    "hover.row.table",
    // ## m5-t35-fr1: an alias of a CTE.
    "hover.row.cte",
    "hover.row.columns",
    "hover.row.estimate",
    "hover.row.ambiguous",
    "hover.row.reason",
    "hover.row.possible-call",
    "hover.reason.not-loaded",
    "hover.reason.loading",
    "hover.reason.out-of-scope",
    "hover.reason.failed",
    "hover.reason.server-dependent",
    "hover.layer.local",
    "hover.layer.statement",
    "hover.layer.session",
    "hover.layer.file-ddl",
    "hover.layer.snapshot",
    "hover.layer.builtin",
    "hover.signatures",
];

/// The Fluent variable names of a card code's message, in argument order (titles take the
/// name; `hover.signatures` the shown and total counts; row labels, reasons and layers none).
/// A [`HoverKind::Problem`] title is a diagnostic's code: its own (`crate::diagnostics`'s or
/// `sql_lint::rules`'s).
pub fn message_args(code: &str) -> Option<&'static [&'static str]> {
    if let Some(rule) = code.strip_prefix("lint.") {
        return sql_lint::rules::message_args(rule);
    }
    if !code.starts_with("hover.") {
        return crate::diagnostics::message_args(code);
    }
    if !CODES.contains(&code) {
        return None;
    }
    Some(match code {
        "hover.signatures" => &["shown", "total"],
        c if c.starts_with("hover.title.")
            || c.starts_with("hover.missing.")
            || c.starts_with("hover.unknown.") =>
        {
            &["name"]
        }
        _ => &[],
    })
}

fn msg<const N: usize>(code: &'static str, args: [DiagArg; N]) -> Msg {
    Msg {
        code: Arc::from(code),
        args: SmallVec::from_iter(args),
    }
}

fn sql_arg(s: impl Into<Arc<str>>) -> DiagArg {
    DiagArg::Sql(s.into())
}

fn row(label: &'static str, value: HoverValue) -> HoverRow {
    HoverRow {
        label: Arc::from(label),
        value,
    }
}

fn sql_value(s: impl Into<Arc<str>>) -> HoverValue {
    HoverValue::Sql(s.into())
}

/// The hover at `at` in `file` (its problems without libpg_query; [`hover_with`]).
pub fn hover(a: &Analysis, file: FileId, at: TextSize) -> Result<Option<HoverInfo>, Cancelled> {
    hover_with(a, file, at, None)
}

// ## m5-t35-fr1 (I4)
/// The hover at `at` in `file`, its problems aggregated exactly as
/// [`crate::diagnostics::diagnostics_with`] gives them with the same `pg` (so the card never
/// disagrees with the squiggles: libpg_query's verdict decides the statement's syntax here too).
pub fn hover_with(
    a: &Analysis,
    file: FileId,
    at: TextSize,
    pg: Option<&dyn crate::diagnostics::PgFirstError>,
) -> Result<Option<HoverInfo>, Cancelled> {
    let Some(idx) = a.statement_at(file, at)? else {
        return Ok(None);
    };
    let Some(parse) = a.parse(file, idx)? else {
        return Ok(None);
    };
    let Some((d, _)) = a.dialect(file)? else {
        return Ok(None);
    };
    let base = parse.range.start();
    let root = parse.root();
    let mut names = a.names(file, idx)?;
    // ## m5-t39: and the DML target columns (INSERT column lists, `SET` targets), resolved
    // against the target table only.
    names.extend(a.target_names(file, idx)?);
    // fr1 I4: the diagnostics of the statement at `at`, aggregated as the squiggles are.
    let items =
        crate::diagnostics::diagnostics_with(a, file, TextRange::empty(at), pg)?.into_items();
    // ## m5-t35-fr2: libpg_query rejected the statement: its certain misses are dropped there,
    // so no card claims one.
    let rejected = items
        .iter()
        .any(|d| d.source == DiagSource::PgOracle && parse.range.contains_range(d.range));
    let cx = Cx {
        a,
        file,
        idx,
        d,
        base,
        root: &root,
        rejected,
    };
    let card = match names
        .iter()
        .filter(|n| n.range.contains_inclusive(at))
        .min_by_key(|n| n.range.len())
    {
        Some(name) => cx.name_card(name, at)?,
        None => cx.definition_card(&names, at)?,
    };
    let problems = problems_at(items, at);
    let fixes: Vec<Fix> = problems
        .iter()
        .flat_map(|p| p.fixes.iter().cloned())
        .collect();
    Ok(match card {
        Some(mut c) => {
            c.problems = problems;
            c.fixes = fixes;
            Some(c)
        }
        None => problems.first().cloned().map(|p| HoverInfo {
            range: p.range,
            kind: HoverKind::Problem,
            title: Msg {
                code: p.code.clone(),
                args: p.args.clone(),
            },
            rows: Vec::new(),
            source_layer: None,
            signatures: Vec::new(),
            signature_count: 0,
            comment: None,
            problems,
            fixes,
        }),
    })
}

/// The aggregated diagnostics whose range holds `at` (ends included), most severe first, with
/// only their `Safe` fixes.
fn problems_at(all: Vec<Diag>, at: TextSize) -> Vec<Diag> {
    let mut out: Vec<Diag> = all
        .into_iter()
        .filter(|d| d.range.contains_inclusive(at))
        .map(|mut d| {
            if !fix_is_safe(&d.code) {
                d.fixes.clear();
            }
            d
        })
        .collect();
    out.sort_by_key(|d| std::cmp::Reverse(d.severity));
    out
}

/// Whether lint rule `code`'s fixes are `Safe` (R-M5-12: only those are applied in one click).
fn fix_is_safe(code: &str) -> bool {
    let Some(id) = code.strip_prefix("lint.") else {
        return false;
    };
    sql_lint::rules::registry()
        .iter()
        .find(|r| r.meta().id == id)
        .is_some_and(|r| r.meta().fix == FixSafety::Safe)
}

/// One hover's inputs.
struct Cx<'a> {
    a: &'a Analysis,
    file: FileId,
    idx: u32,
    d: DialectCtx,
    /// The statement's start in the document.
    base: TextSize,
    root: &'a SyntaxNode,
    /// libpg_query rejected the statement (its `resolve.missing-*` are not shown).
    rejected: bool,
}

/// A written name's parts (document ranges and texts).
struct Written {
    /// The `QUALIFIED_NAME` node.
    node: SyntaxNode,
    /// Each part's range (document offsets).
    parts: Vec<TextRange>,
}

impl Cx<'_> {
    fn card(&self, range: TextRange, kind: HoverKind, name: impl Into<Arc<str>>) -> HoverInfo {
        HoverInfo {
            range,
            kind,
            title: Msg {
                code: Arc::from(kind.code()),
                args: SmallVec::from_iter([sql_arg(name)]),
            },
            rows: Vec::new(),
            source_layer: None,
            signatures: Vec::new(),
            signature_count: 0,
            comment: None,
            problems: Vec::new(),
            fixes: Vec::new(),
        }
    }

    // ## m5-t35-fr2 (minor)
    /// A certain miss's card; where libpg_query rejected the statement its diagnostic is
    /// dropped, so the card says only that the name could not be resolved (no reason row).
    fn missing_card(&self, range: TextRange, kind: NameKind, name: String) -> HoverInfo {
        if self.rejected {
            self.card(range, HoverKind::Unknown(kind), name)
        } else {
            self.card(range, HoverKind::Missing(kind), name)
        }
    }

    /// The `QUALIFIED_NAME` of `name` and its parts.
    fn written(&self, range: TextRange) -> Option<Written> {
        let rel = range - self.base;
        let el = self.root.covering_element(rel);
        let start = match el {
            NodeOrToken::Node(n) => Some(n),
            NodeOrToken::Token(t) => t.parent(),
        }?;
        let node = start
            .ancestors()
            .find(|n| n.kind() == SyntaxKind::QUALIFIED_NAME && n.text_range() == rel);
        // ## m5-t39: a DML target column (`Analysis::target_names`) is a bare `NAME_REF` (an
        // INSERT column list, a column-list `SET` target, a subscripted target's first part):
        // one part.
        let Some(node) = node else {
            let node = start.ancestors().find(|n| {
                matches!(n.kind(), SyntaxKind::NAME_REF | SyntaxKind::NAME) && n.text_range() == rel
            })?;
            return Some(Written {
                parts: vec![node.text_range() + self.base],
                node,
            });
        };
        let parts = node
            .children()
            .filter(|n| matches!(n.kind(), SyntaxKind::NAME_REF | SyntaxKind::NAME))
            .map(|n| n.text_range() + self.base)
            .collect();
        Some(Written { node, parts })
    }

    fn view(&self) -> Result<Option<OverlayView>, Cancelled> {
        self.a.view_before(self.file, self.idx)
    }

    /// The card of a resolved (or unresolved) name position.
    fn name_card(&self, name: &NameAt, at: TextSize) -> Result<Option<HoverInfo>, Cancelled> {
        let Some(w) = self.written(name.range) else {
            return Ok(None);
        };
        let text = written_text(&w.node);
        let part = w.parts.iter().position(|p| p.contains_inclusive(at));
        let last = w.parts.len().saturating_sub(1);
        match &name.resolution {
            Lookup::Found(res) => {
                // A column's qualifier: the range variable it names.
                if name.kind == NameKind::Column
                    && let Some(p) = part.filter(|&p| p < last)
                    && let Some(card) = self.qualifier_card(&w, p, res)?
                {
                    return Ok(Some(card));
                }
                let range = match (name.kind, part) {
                    (NameKind::Column, Some(p)) if p == last => w.parts[p],
                    _ => name.range,
                };
                self.found_card(range, &w, res)
            }
            Lookup::Missing(_) => Ok(Some(self.missing_card(name.range, name.kind, text))),
            Lookup::Unknown(reason) => {
                if name.kind == NameKind::Function
                    && w.parts.len() == 1
                    && let Some(card) = self.curated_card(name.range, &w)
                {
                    return Ok(Some(card));
                }
                let mut card = self.card(name.range, HoverKind::Unknown(name.kind), text);
                card.rows.push(row(
                    "hover.row.reason",
                    HoverValue::Msg(Msg {
                        code: Arc::from(format!("hover.reason.{}", reason.code())),
                        args: SmallVec::new(),
                    }),
                ));
                // PostgreSQL's attribute notation (T21 C1): `rel.f` may be the call `f(rel)`.
                if name.kind == NameKind::Column
                    && is_pg_family(self.d.id)
                    && w.parts.len() >= 2
                    && let Some(call) = possible_call(&w.node)
                {
                    card.rows
                        .push(row("hover.row.possible-call", sql_value(call)));
                }
                Ok(Some(card))
            }
        }
    }

    /// The card of a found name.
    fn found_card(
        &self,
        range: TextRange,
        w: &Written,
        res: &Resolution,
    ) -> Result<Option<HoverInfo>, Cancelled> {
        let mut card = match &res.target {
            Resolved::Relation(rel) => self.relation_card(range, rel)?,
            Resolved::Local { name: n, .. } => self.card(range, HoverKind::Cte, n.clone()),
            Resolved::Column { rel, column } => self.column_card(range, rel, column)?,
            Resolved::LocalColumn { column, .. } | Resolved::MergedColumn { column, .. } => {
                self.card(range, HoverKind::Column, column.clone())
            }
            Resolved::OutputColumn { column, .. } => {
                self.card(range, HoverKind::OutputColumn, column.clone())
            }
            Resolved::Row { .. } => self.card(range, HoverKind::Row, written_text(&w.node)),
            Resolved::Function {
                schema,
                name: f,
                overloads,
            } => self.function_card(range, w, schema, f, overloads, res.layer),
            Resolved::Schema(s) => self.card(range, HoverKind::Schema, s.clone()),
            Resolved::Database(s) => self.card(range, HoverKind::Database, s.clone()),
            Resolved::Type { schema, name: t } => {
                self.card(range, HoverKind::Type, dotted(schema, t))
            }
            _ => return Ok(None),
        };
        card.source_layer = Some(res.layer);
        if !res.ambiguous.is_empty() {
            card.rows.push(row(
                "hover.row.ambiguous",
                HoverValue::Int(res.ambiguous.len() as i64 + 1),
            ));
        }
        Ok(Some(card))
    }

    /// The card of a column's qualifier part `p` (its range variable), when it resolves.
    fn qualifier_card(
        &self,
        w: &Written,
        p: usize,
        res: &Resolution,
    ) -> Result<Option<HoverInfo>, Cancelled> {
        let range = w.parts[p];
        let q = part_text(&w.node, p);
        let mut card = match &res.target {
            Resolved::Column { rel, .. } => {
                if names_relation(&q, rel) {
                    self.relation_card(range, rel)?
                } else {
                    let mut c = self.card(range, HoverKind::Alias, q.clone());
                    c.rows.push(row(
                        "hover.row.table",
                        sql_value(dotted(&rel.schema, &rel.name)),
                    ));
                    c
                }
            }
            Resolved::LocalColumn { .. } => {
                let kind = if self.is_cte_name(&q, range) {
                    HoverKind::Cte
                } else {
                    HoverKind::DerivedTable
                };
                self.card(range, kind, q.clone())
            }
            _ => return Ok(None),
        };
        card.source_layer = Some(res.layer);
        Ok(Some(card))
    }

    /// Whether the range variable spelled `q` seen at `at` (document offsets) is a CTE rather
    /// than a derived table: the query blocks around `at` are read innermost first, and in each a
    /// `FROM` subquery aliased `q` (a derived table) is found before its `WITH` clause's CTE
    /// `q` (## m5-t35-fr2: a `FROM` alias shadowing a CTE in the same query wins; fr1: never a
    /// CTE of another query). ASCII-caseless, display only.
    fn is_cte_name(&self, q: &str, at: TextRange) -> bool {
        let at = at - self.base;
        let named = |n: &SyntaxNode| unquoted(&written_text(n)).eq_ignore_ascii_case(q);
        let start = match self.root.covering_element(at) {
            NodeOrToken::Node(n) => n,
            NodeOrToken::Token(t) => match t.parent() {
                Some(n) => n,
                None => return false,
            },
        };
        for n in start.ancestors() {
            for from in n.children().filter(|c| c.kind() == SyntaxKind::FROM_CLAUSE) {
                let derived = from
                    .descendants()
                    .filter(|d| d.kind() == SyntaxKind::SUBQUERY_REF)
                    // Its own FROM clause, never a nested query's.
                    .filter(|d| {
                        d.ancestors()
                            .find(|a| a.kind() == SyntaxKind::FROM_CLAUSE)
                            .is_some_and(|f| f == from)
                    })
                    .filter_map(|d| d.children().find(|c| c.kind() == SyntaxKind::ALIAS))
                    .filter_map(|a| a.children().find(|c| c.kind() == SyntaxKind::NAME))
                    .any(|name| named(&name));
                if derived {
                    return false;
                }
            }
            for with in n.children().filter(|c| c.kind() == SyntaxKind::WITH_CLAUSE) {
                let cte = with
                    .children()
                    .filter(|c| c.kind() == SyntaxKind::COMMON_TABLE_EXPR)
                    .filter_map(|c| c.children().find(|x| x.kind() == SyntaxKind::NAME))
                    .any(|name| named(&name));
                if cte {
                    return true;
                }
            }
        }
        false
    }

    /// A relation's card: its kind, columns and row estimate, comment.
    fn relation_card(&self, range: TextRange, rel: &RelRef) -> Result<HoverInfo, Cancelled> {
        let view = self.view()?;
        let info = view.as_ref().and_then(|v| rel_info(v, &self.d, rel));
        let kind = match info.as_ref().map(|i| i.kind) {
            Some(RelKind::Table) => HoverKind::Table,
            Some(RelKind::View) => HoverKind::View,
            Some(RelKind::MaterializedView) => HoverKind::MaterializedView,
            Some(RelKind::Foreign) => HoverKind::ForeignTable,
            Some(RelKind::Partitioned) => HoverKind::PartitionedTable,
            None => HoverKind::Relation,
        };
        let mut card = self.card(range, kind, dotted(&rel.schema, &rel.name));
        if let Some(v) = &view {
            if let Lookup::Found(cols) = v.columns(rel) {
                card.rows
                    .push(row("hover.row.columns", HoverValue::Int(cols.len() as i64)));
            }
            if let Some(n) = v.row_estimate(rel) {
                card.rows.push(row(
                    "hover.row.estimate",
                    HoverValue::Int(i64::try_from(n).unwrap_or(i64::MAX)),
                ));
            }
        }
        card.comment = info.and_then(|i| i.comment).map(|c| clip_comment(&c));
        Ok(card)
    }

    /// A catalog column's card: type, nullability, default, key, collation, table, comment.
    fn column_card(
        &self,
        range: TextRange,
        rel: &RelRef,
        column: &Arc<str>,
    ) -> Result<HoverInfo, Cancelled> {
        let mut card = self.card(range, HoverKind::Column, column.clone());
        let info = self.view()?.and_then(|v| match v.columns(rel) {
            Lookup::Found(cols) => cols.iter().find(|c| c.name == *column).cloned(),
            _ => None,
        });
        if let Some(c) = &info {
            column_rows(&mut card, c);
        }
        card.rows.push(row(
            "hover.row.table",
            sql_value(dotted(&rel.schema, &rel.name)),
        ));
        card.comment = info.and_then(|c| c.comment).map(|c| clip_comment(&c));
        Ok(card)
    }

    /// A function's card: its kind and call forms (the curated row's for name-only built-ins).
    fn function_card(
        &self,
        range: TextRange,
        w: &Written,
        schema: &Arc<str>,
        name: &Arc<str>,
        overloads: &[FnSig],
        layer: SourceLayer,
    ) -> HoverInfo {
        let mut sigs: Vec<FnSig> = overloads.to_vec();
        if sigs.iter().all(FnSig::is_name_only)
            && (layer == SourceLayer::Builtin || schema.is_empty())
            && w.parts.len() == 1
            && let Some(row) = curated_fn(self.d.id, name)
        {
            sigs = curated_sigs(row, name);
        }
        // fr1 minor: the forms the call's argument count fits come first (stable).
        if let Some(n) = call_arg_count(&w.node) {
            sigs.sort_by_key(|s| !fits(s, n));
        }
        let title = if schema.is_empty() {
            name.clone()
        } else {
            dotted(schema, name)
        };
        let mut card = self.card(range, fn_kind(&sigs), title);
        set_signatures(&mut card, &self.d, &sigs);
        card
    }

    /// A curated built-in's card for an unresolved unqualified call (module docs), if the
    /// dialect's built-ins win such a call and the server version has it.
    fn curated_card(&self, range: TextRange, w: &Written) -> Option<HoverInfo> {
        if !matches!(
            self.d.id,
            DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite
        ) {
            return None;
        }
        let name = unquoted(&part_text(&w.node, 0));
        if part_is_quoted(&w.node, 0) {
            return None;
        }
        let row = curated_fn(self.d.id, &name)?;
        if let (Some(since), Some(v)) = (row.since, self.d.version)
            && v < since
        {
            return None;
        }
        let sigs = curated_sigs(row, &name);
        let shown: Arc<str> = sigs
            .first()
            .map_or_else(|| Arc::from(name.as_str()), |s| s.name.clone());
        let mut card = self.card(range, fn_kind(&sigs), shown);
        card.source_layer = Some(SourceLayer::Builtin);
        set_signatures(&mut card, &self.d, &sigs);
        Some(card)
    }

    /// The card of a definition at `at` that is not a name position: a `FROM` alias (its
    /// relation) or a CTE's own name.
    fn definition_card(
        &self,
        names: &[NameAt],
        at: TextSize,
    ) -> Result<Option<HoverInfo>, Cancelled> {
        let Some(tok) = token_at(self.root, at - self.base) else {
            return Ok(None);
        };
        let Some(name_node) = tok.parent().filter(|n| n.kind() == SyntaxKind::NAME) else {
            return Ok(None);
        };
        let range = name_node.text_range() + self.base;
        let text = unquoted(&written_text(&name_node));
        let Some(owner) = name_node.parent() else {
            return Ok(None);
        };
        match owner.kind() {
            SyntaxKind::COMMON_TABLE_EXPR => {
                let mut card = self.card(range, HoverKind::Cte, text);
                card.source_layer = Some(SourceLayer::Local);
                Ok(Some(card))
            }
            SyntaxKind::ALIAS => {
                let Some(item) = owner.parent() else {
                    return Ok(None);
                };
                match item.kind() {
                    SyntaxKind::TABLE_REF => self.alias_card(range, text, &item, names),
                    SyntaxKind::SUBQUERY_REF => {
                        let mut card = self.card(range, HoverKind::DerivedTable, text);
                        card.source_layer = Some(SourceLayer::Local);
                        Ok(Some(card))
                    }
                    _ => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    /// A `FROM` alias's card: the relation its table reference resolved to.
    fn alias_card(
        &self,
        range: TextRange,
        alias: String,
        table_ref: &SyntaxNode,
        names: &[NameAt],
    ) -> Result<Option<HoverInfo>, Cancelled> {
        let Some(q) = table_ref
            .children()
            .find(|n| n.kind() == SyntaxKind::QUALIFIED_NAME)
        else {
            return Ok(None);
        };
        let qrange = q.text_range() + self.base;
        let Some(name) = names.iter().find(|n| n.range == qrange) else {
            return Ok(None);
        };
        let written = written_text(&q);
        // fr1 minor: a CTE target is named as a CTE, never as a table.
        let (label, target): (&'static str, Arc<str>) = match &name.resolution {
            Lookup::Found(Resolution {
                target: Resolved::Relation(rel),
                ..
            }) => ("hover.row.table", dotted(&rel.schema, &rel.name)),
            Lookup::Found(Resolution {
                target: Resolved::Local { name: n, .. },
                ..
            }) => ("hover.row.cte", n.clone()),
            Lookup::Found(_) => return Ok(None),
            Lookup::Missing(_) => {
                return Ok(Some(self.missing_card(range, NameKind::Relation, written)));
            }
            Lookup::Unknown(_) => {
                // The table reference's own card (never an object), over the alias.
                let card = self.name_card(name, qrange.start())?;
                return Ok(card.map(|mut c| {
                    c.range = range;
                    c
                }));
            }
        };
        let Lookup::Found(res) = &name.resolution else {
            return Ok(None);
        };
        let mut card = self.card(range, HoverKind::Alias, alias);
        card.rows.push(row(label, sql_value(target)));
        card.source_layer = Some(res.layer);
        Ok(Some(card))
    }
}

/// The relation `rel` in `view` (its stored names keyed by the dialect's rule).
fn rel_info(view: &OverlayView, d: &DialectCtx, rel: &RelRef) -> Option<RelInfo> {
    let ctx = view.ident_ctx();
    let schema = FoldRule::for_names(d.id, ctx, NameClass::Schema)?;
    let table = FoldRule::for_names(d.id, ctx, NameClass::Table)?;
    view.relation(&schema.key(&rel.schema), &table.key(&rel.name))
        .found()
}

/// A catalog column's rows.
fn column_rows(card: &mut HoverInfo, c: &ColumnInfo) {
    card.rows
        .push(row("hover.row.type", sql_value(c.type_name.clone())));
    card.rows.push(row(
        "hover.row.null",
        sql_value(if c.nullable { "NULL" } else { "NOT NULL" }),
    ));
    if let Some(def) = &c.default_raw {
        card.rows
            .push(row("hover.row.default", sql_value(def.clone())));
    }
    if c.in_pk {
        card.rows
            .push(row("hover.row.key", sql_value("PRIMARY KEY")));
    }
    if let Some(coll) = &c.collation {
        card.rows
            .push(row("hover.row.collation", sql_value(coll.clone())));
    }
}

/// The curated row's call forms, named `name` as written (an alias keeps its spelling).
fn curated_sigs(row: &CuratedFn, name: &str) -> Vec<FnSig> {
    let shown: Arc<str> = if row.name.eq_ignore_ascii_case(name) {
        row.name.clone()
    } else {
        row.aliases
            .iter()
            .find(|a| a.eq_ignore_ascii_case(name))
            .cloned()
            .unwrap_or_else(|| row.name.clone())
    };
    row.sigs
        .iter()
        .map(|s| FnSig {
            name: shown.clone(),
            ..s.clone()
        })
        .collect()
}

/// The card kind of a function's overloads.
fn fn_kind(sigs: &[FnSig]) -> HoverKind {
    let all = |k: FnKind| !sigs.is_empty() && sigs.iter().all(|s| s.kind == k);
    if all(FnKind::Aggregate) {
        HoverKind::Aggregate
    } else if all(FnKind::Window) {
        HoverKind::WindowFunction
    } else if all(FnKind::Procedure) {
        HoverKind::Procedure
    } else {
        HoverKind::Function
    }
}

fn set_signatures(card: &mut HoverInfo, d: &DialectCtx, sigs: &[FnSig]) {
    let rendered: Vec<Arc<str>> = sigs
        .iter()
        .filter_map(|s| render_sig(d.id, s))
        .map(Arc::from)
        .collect();
    card.signature_count = rendered.len();
    card.signatures = rendered.into_iter().take(MAX_SIGNATURES).collect();
}

/// One call form as SQL text: `name(arg TYPE, [opt TYPE], rest TYPE...) RETURNS TYPE`
/// (PostgreSQL writes `VARIADIC rest type` and `SETOF`); `None` for a name-only signature.
fn render_sig(d: DialectId, s: &FnSig) -> Option<String> {
    let args = s.args.as_ref()?;
    let pg = is_pg_family(d);
    let parts: Vec<String> = args
        .iter()
        .filter(|a| a.mode != ArgMode::Table)
        .map(|a| {
            let mut p = String::new();
            match a.mode {
                ArgMode::Out => p.push_str("OUT "),
                ArgMode::InOut => p.push_str("INOUT "),
                ArgMode::Variadic if pg => p.push_str("VARIADIC "),
                _ => {}
            }
            if let Some(n) = &a.name {
                p.push_str(n);
                p.push(' ');
            }
            p.push_str(&a.type_name);
            if a.mode == ArgMode::Variadic && !pg {
                p.push_str("...");
            }
            if a.has_default { format!("[{p}]") } else { p }
        })
        .collect();
    let mut out = format!("{}({})", s.name, parts.join(", "));
    if s.kind != FnKind::Procedure
        && let Some(r) = &s.returns
    {
        out.push_str(" RETURNS ");
        if s.returns_set {
            out.push_str("SETOF ");
        }
        out.push_str(r);
    }
    Some(out)
}

fn is_pg_family(d: DialectId) -> bool {
    matches!(d, DialectId::Postgres | DialectId::PgWire(_))
}

/// `schema.name` from stored names (`name` alone without a schema).
fn dotted(schema: &str, name: &str) -> Arc<str> {
    if schema.is_empty() {
        Arc::from(name)
    } else {
        Arc::from(format!("{schema}.{name}"))
    }
}

/// A node's text without trivia (`s . t` → `s.t`).
fn written_text(n: &SyntaxNode) -> String {
    n.descendants_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .filter(|t| !t.kind().is_trivia())
        .map(|t| t.text().to_owned())
        .collect()
}

/// Part `p` of a `QUALIFIED_NAME` as written (quotes undone).
fn part_text(q: &SyntaxNode, p: usize) -> String {
    path_of(q)
        .get(p)
        .map(|i| i.text.to_string())
        .unwrap_or_default()
}

fn part_is_quoted(q: &SyntaxNode, p: usize) -> bool {
    path_of(q).get(p).is_some_and(|i| i.quoted)
}

/// A name's text with one level of identifier quotes removed (display only).
fn unquoted(s: &str) -> String {
    let b = s.as_bytes();
    match (b.first(), b.last()) {
        (Some(b'"'), Some(b'"')) | (Some(b'`'), Some(b'`')) if s.len() >= 2 => {
            s[1..s.len() - 1].to_owned()
        }
        (Some(b'['), Some(b']')) if s.len() >= 2 => s[1..s.len() - 1].to_owned(),
        _ => s.to_owned(),
    }
}

/// Whether a qualifier spelled `q` is the relation's own name rather than an alias (display
/// only: ASCII-caseless).
fn names_relation(q: &str, rel: &RelRef) -> bool {
    q.eq_ignore_ascii_case(&rel.name)
}

/// `f(rel)` for the written `rel.f` (PostgreSQL's attribute notation, T21 C1).
fn possible_call(q: &SyntaxNode) -> Option<String> {
    let parts: Vec<SyntaxNode> = q
        .children()
        .filter(|n| matches!(n.kind(), SyntaxKind::NAME_REF | SyntaxKind::NAME))
        .collect();
    let (f, rel) = parts.split_last()?;
    if rel.is_empty() {
        return None;
    }
    let rel: Vec<String> = rel.iter().map(written_text).collect();
    Some(format!("{}({})", written_text(f), rel.join(".")))
}

/// How many arguments the call whose name is `q` passes (`None`: not a call, or one with
/// `DISTINCT`/`ALL`, a star or `VARIADIC` whose count the forms cannot be fitted to).
fn call_arg_count(q: &SyntaxNode) -> Option<usize> {
    let call = q.parent().filter(|c| c.kind() == SyntaxKind::CALL_EXPR)?;
    let list = call.children().find(|c| c.kind() == SyntaxKind::ARG_LIST)?;
    Some(
        list.children()
            .filter(|c| c.kind() == SyntaxKind::ARG)
            .count(),
    )
}

/// Whether a call with `n` arguments fits the form `s` (a name-only form fits nothing).
fn fits(s: &FnSig, n: usize) -> bool {
    let Some(args) = &s.args else {
        return false;
    };
    let inputs = args
        .iter()
        .filter(|a| matches!(a.mode, ArgMode::In | ArgMode::InOut | ArgMode::Variadic));
    let required = inputs
        .clone()
        .filter(|a| !a.has_default && a.mode != ArgMode::Variadic)
        .count();
    let variadic = inputs.clone().any(|a| a.mode == ArgMode::Variadic);
    let max = inputs.count();
    n >= required && (variadic || n <= max)
}

/// The first [`MAX_COMMENT_LINES`] lines of a comment, verbatim, each at most
/// [`MAX_COMMENT_LINE_CHARS`] characters (fr1 minor: lines end at `\n`, `\r\n`, a lone `\r`,
/// U+2028 and U+2029; a longer line is cut and ends in `…`).
fn clip_comment(c: &str) -> Arc<str> {
    // `\r\n` is one break.
    let c = c.replace("\r\n", "\n");
    let lines: Vec<String> = c
        .split(['\n', '\r', '\u{2028}', '\u{2029}'])
        .take(MAX_COMMENT_LINES)
        .map(|l| {
            if l.chars().count() > MAX_COMMENT_LINE_CHARS {
                let mut cut: String = l.chars().take(MAX_COMMENT_LINE_CHARS).collect();
                cut.push('…');
                cut
            } else {
                l.to_owned()
            }
        })
        .collect();
    Arc::from(lines.join("\n"))
}

/// The significant token at `off` (statement offsets), preferring the one starting there.
fn token_at(root: &SyntaxNode, off: TextSize) -> Option<SyntaxToken> {
    let t = root.token_at_offset(off);
    let right = t.clone().right_biased().filter(|t| !t.kind().is_trivia());
    right.or_else(|| t.left_biased().filter(|t| !t.kind().is_trivia()))
}
