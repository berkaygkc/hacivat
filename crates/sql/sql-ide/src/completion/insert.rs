//! Qualification and verified insertion (Task 33b; alg/12 SQL-COMPL-04): the exact text an
//! accepted item inserts.
//!
//! [`render_insertion`] writes one item:
//! 1. **Columns** take the table policy (`completion.qualify.table`, for an aliased item and a
//!    plain one alike): `Always` → `ref.col`, `Never` → `col`, `OnCollisions` (default) →
//!    `ref.col` only when another visible item, of this level or an outer one, has a column of
//!    the same key.
//! 2. **Relations** take the schema policy (`completion.qualify.schema`): `Always` →
//!    `schema.name`, `Never` → `name`, `OnCollisions` → `schema.name` when the name is in more
//!    than one schema of the suggestion scope ([`SuggestScope`]); the database policy adds
//!    PostgreSQL's `db.` (`Always`, the session's database). Built-ins in a system schema
//!    (`pg_catalog`, …) are never qualified by policy. **Routines** take the schema policy the
//!    same way, against the overloads the function lookup finds.
//! 3. Each part is **quoted** by `sql_ident::quote::quote_at` for its position (the session's
//!    PostgreSQL `server_encoding` wired from the catalog's identifier context, R-M5-52), in the
//!    catalog's exact spelling; an opened quote keeps the name quoted and is closed. A part
//!    whose key is `ServerDependent` (MySQL/MariaDB: a non-ASCII capital under a caseless
//!    `lower_case_table_names`, or an unknown one) is inserted **fully qualified and quoted**.
//! 4. **Verify.** The inserted text is lexed with the dialect's lexer (the "scratch copy" of
//!    what will be in the buffer) and must spell exactly the intended parts, then re-resolved
//!    at the caret: a column through the scopes the position sees
//!    (`sql_resolve::visible::resolve_column_at`, the resolver's own column rule), a relation
//!    through the visible CTEs (a CTE of the name shadows it) and the layered catalog lookup
//!    (SQL-RES-03). A column binds to **its own item** only when the resolution is
//!    unambiguous, at the item's level (`ColumnAt::level`), and to that item's column (a
//!    catalog relation's, a derived table's or a CTE's body's; other sources cannot be proven).
//!    A text that certainly binds elsewhere, is ambiguous or misses escalates one level and is
//!    tried again (at most three; a column also tries the levels below the policy's, since an
//!    inner item may capture its qualifier but not its bare name). Only an **unknown** binding
//!    (an uncertain level, an unprovable source, an unknown lookup) is offered, as the policy
//!    writes it (a relation schema-qualified), its detail code marked `-unverified` (never
//!    preselected); a text that binds elsewhere at every level is not offered (fix round 1).
//! 5. **Keywords** in `completion.keyword_case`: `AsTyped` (default: a keyword item in the case
//!    of the typed prefix, a keyword inside another item's text, `AS`/`OVER`, in the case of
//!    the statement's own keywords), `Upper` or `Lower`; ASCII only.
//! 6. **Functions**: `name(┃)`; a call that takes no argument `name()┃`; a window-only function
//!    `name() OVER (┃)` (`name(┃) OVER ()` when it takes arguments); aggregates `name(┃)`.
//!
//! **SQLite and DQS.** SQLite reads an unresolvable `"x"` in an expression as a string literal,
//! so a double-quoted scope column or relation is offered only when step 4 proves it names
//! the object (R-M5-86's rule: only where the catalog proves existence). Every other quoted
//! name is one that exists where it is offered (a target relation's catalog column, a
//! select-list alias the clause sees, a listed schema or type), so SQLite resolves it as the
//! name.
//!
//! **Cost.** A scope column's re-resolution reads every column the position sees, so relations
//! and scope columns are rendered after ranking, for the kept items only ([`Deferred`],
//! [`render_deferred`]; 4,000 visible columns in 9 ms, release).
//!
//! Aliases (SQL-COMPL-03) come from [`super::alias::generate_alias`]; this module renders them
//! (`tbl a`, `tbl AS a`, SQLite's DML targets `AS a`) where the position takes one.

use std::collections::HashMap;
use std::sync::Arc;

use sql_catalog::lookup::Lookup;
use sql_catalog::types::{FnSig, RelRef};
use sql_catalog::{CatalogView, OverlayView};
use sql_dialect::{DialectCtx, DialectId};
use sql_ident::key::{FoldRule, IdentCtx, NameClass, match_key};
use sql_ident::quote::{PgEncodingClass, Position, QuoteCtx, quote_at};
use sql_ident::{Ident, fold::fold, ident_eq};
use sql_lexer::{LexState, TokenKind};
use sql_resolve::visible::{VisibleColumn, VisibleCte, VisibleItem, VisibleSource};
use sql_resolve::{CatalogLookup, LevelId, NamePart, RelationLookup, Resolved};

use super::InsertText;
use super::alias::{AliasRequest, CustomAliases, collides, generate_alias};
use super::context::{Detected, is_pg};

// --- settings -------------------------------------------------------------------------------

/// When an inserted name carries its qualifier (`completion.qualify.*`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum QualifyPolicy {
    Always,
    /// Only where the bare name would be ambiguous or name something else (default).
    #[default]
    OnCollisions,
    /// Never by policy; a name that would resolve elsewhere bare is still qualified (step 4).
    Never,
}

/// One policy per level (`completion.qualify.{database,schema,table}`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct QualifyConfig {
    pub database: QualifyPolicy,
    pub schema: QualifyPolicy,
    /// A column qualified by its item's alias or name.
    pub table: QualifyPolicy,
}

/// `completion.aliases` (R-M5-24): a relation completed where an alias may follow gets none,
/// a plain one (`customers c`, default) or one with `AS`. A relation the statement already
/// names (a self-join) always gets one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AliasMode {
    Off,
    #[default]
    Plain,
    WithAs,
}

/// `completion.keyword_case` (ASCII only).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum KeywordCase {
    /// Lower case when the typed prefix is all lower case, else upper (default).
    #[default]
    AsTyped,
    Upper,
    Lower,
}

/// Which schemas an unqualified relation position lists (SQL-COMPL-04 step 2's "suggestion
/// scope").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SuggestScope {
    /// The search path (default).
    #[default]
    SearchPath,
    /// Every schema the catalog lists.
    AllSchemas,
}

/// How accepted items are written (SQL-COMPL-03/04 settings; Task 38 maps the app's settings).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct InsertConfig {
    pub qualify: QualifyConfig,
    pub aliases: AliasMode,
    pub keyword_case: KeywordCase,
    pub suggest_scope: SuggestScope,
    pub custom_aliases: CustomAliases,
}

// --- rendering ------------------------------------------------------------------------------

/// What is inserted.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Target<'t> {
    /// A catalog relation.
    Relation(&'t RelRef),
    /// A visible CTE (its index in `Visible::ctes`).
    Cte(&'t VisibleCte, usize),
    /// A relation the file's DDL created (no catalog).
    FileRelation(&'t str),
    /// A column of a visible item; `collides`: another visible item has a column of its key.
    Column {
        item: &'t VisibleItem,
        column: &'t VisibleColumn,
        collides: bool,
        /// The query block the item belongs to (`VisibleLevel::level`).
        level: LevelId,
    },
    /// A bare name at `pos` (a target column list, a schema, a type, an output alias).
    Name(&'t str, Position),
    /// A routine's overloads (one schema and name), and whether it is a built-in.
    Function {
        group: &'t [&'t FnSig],
        builtin: bool,
    },
    /// A keyword, by its upper-case text.
    Keyword(&'t str),
}

/// The rendered insertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Rendered {
    /// The text re-resolves to the item.
    Proven(InsertText),
    /// The text could not be re-resolved (an uncertain scope, an unknown lookup): offered as
    /// the policy writes it, marked unverified.
    Unproven(InsertText),
    /// No text names the item here: not offered.
    Refused,
}

impl Rendered {
    pub(crate) fn text(self) -> Option<InsertText> {
        match self {
            Rendered::Proven(t) | Rendered::Unproven(t) => Some(t),
            Rendered::Refused => None,
        }
    }
}

/// Per request: the suggestion scope's schemas and, for a wide scope, how many of them hold
/// each relation key.
#[derive(Debug, Default)]
pub(crate) struct NameSchemas {
    schemas: Vec<sql_ident::key::IdentKey>,
    counts: Option<HashMap<String, u32>>,
}

/// Up to this many schemas in scope, a kept relation looks its name up in each; past it, every
/// relation of the scope is counted once per request.
const COUNT_FROM: usize = 8;

/// The quoting facts the statement's catalog knows (PostgreSQL's `server_encoding`, wired from
/// `ServerFacts` through the catalog's identifier context).
pub(crate) fn quote_ctx(ident: &IdentCtx) -> QuoteCtx {
    QuoteCtx {
        pg_server_encoding: ident.encoding.as_deref().and_then(PgEncodingClass::of),
        ..QuoteCtx::default()
    }
}

/// An insertion rendered after ranking, for the kept items only (its re-resolution is the
/// costly part: a scope column's is linear in the columns the position sees).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Deferred {
    /// A catalog relation.
    Relation(RelRef),
    /// `Visible::levels[level].items[item].columns[column]` of the request's `Detected`.
    Column {
        level: usize,
        item: usize,
        column: usize,
        collides: bool,
    },
}

/// Renders a kept candidate's deferred insertion in place: its text, and its detail code marked
/// `-unverified` when the text could not be re-proven. `false`: no text names the item at the
/// caret, so it is dropped.
pub(crate) fn render_deferred(det: &Detected, c: &mut super::Candidate) -> bool {
    let rendered = match &c.defer {
        None => return true,
        Some(Deferred::Relation(rel)) => render_insertion(det, Target::Relation(rel)),
        Some(Deferred::Column {
            level,
            item,
            column,
            collides,
        }) => {
            let found = det.visible.as_ref().and_then(|v| {
                let lv = v.levels.get(*level)?;
                let it = lv.items.get(*item)?;
                Some((lv.level, it, it.columns.as_ref()?.get(*column)?))
            });
            let Some((lv, it, col)) = found else {
                return false;
            };
            render_insertion(
                det,
                Target::Column {
                    item: it,
                    column: col,
                    collides: *collides,
                    level: lv,
                },
            )
        }
    };
    match rendered {
        Rendered::Proven(t) => c.insert = t,
        Rendered::Unproven(t) => {
            c.insert = t;
            if let Some(m) = &mut c.detail
                && !m.code.ends_with("-unverified")
            {
                m.code = Arc::from(format!("{}-unverified", m.code));
            }
        }
        Rendered::Refused => return false,
    }
    // ## m5-t38 (named lines): a relation's detail carries its row estimate when the catalog
    // has one (`compl.detail.relation [schema, rows]`, "table · public · ~12,345 rows"), read
    // for the kept items only.
    if let Some(Deferred::Relation(rel)) = &c.defer
        && let Some(m) = &mut c.detail
        && m.code.starts_with("compl.detail.relation")
        && let Some(rows) = det.view.as_ref().and_then(|v| v.row_estimate(rel))
    {
        m.args.push(sql_syntax::DiagArg::Int(
            i64::try_from(rows).unwrap_or(i64::MAX),
        ));
    }
    true
}

/// The text `target` inserts at the request's caret (module docs).
pub(crate) fn render_insertion(det: &Detected, target: Target<'_>) -> Rendered {
    let r = Renderer::new(det);
    match target {
        Target::Relation(rel) => r.relation(rel),
        Target::Cte(cte, i) => r.cte(cte, i),
        Target::FileRelation(name) => r.file_relation(name),
        Target::Column {
            item,
            column,
            collides,
            level,
        } => r.column(item, column, collides, level),
        Target::Name(name, pos) => r.name(name, pos),
        Target::Function { group, builtin } => r.function(group, builtin),
        Target::Keyword(k) => Rendered::Proven(plain(r.keyword(k))),
    }
}

/// ## m5-t33b (Task 34's JOIN items): the joined relation of a JOIN item.
pub(crate) struct JoinOperand {
    /// The relation's verified text (SQL-COMPL-04 steps 2-4), without its alias.
    pub text: String,
    /// The alias the conditions qualify by, if one is written.
    pub alias: Option<String>,
    /// What follows the relation: ` a` or ` AS a` (empty without an alias).
    pub suffix: String,
}

/// The relation `rel` as a JOIN item writes it (SQL-COMPL-02 step 3e): its verified text, and
/// an alias when `use_aliases` (`completion.aliases` on) or when an item of the same FROM level
/// already answers to its name (a self-join: required, `t` → `t2`), never one that would
/// rebind a qualifier the statement block writes (fix round 1, I3). `None`: no text names it.
pub(crate) fn join_operand(det: &Detected, rel: &RelRef, use_aliases: bool) -> Option<JoinOperand> {
    let r = Renderer::new(det);
    let text = r.relation_with(rel, None).text()?.text.to_string();
    let own = Ident {
        text: rel.name.clone(),
        quoted: true,
    };
    // ## m5-t38 (C-M5-11): an outer-bound qualifier of the name requires an alias too; without
    // one there is no JOIN item.
    let rebinds = r.rebinds_outer(&rel.name);
    let required = r.named_in_level(&own, Some(rel)) || rebinds;
    let alias = if !(use_aliases || required) || (!required && r.qualifies_by(&own)) {
        None
    } else {
        r.alias(Some(&rel.schema), &rel.name, &own, required)
    };
    if rebinds && alias.is_none() {
        return None;
    }
    let suffix = match &alias {
        Some(a) if r.cfg.aliases == AliasMode::WithAs => {
            format!(" {} {a}", r.inner_keyword("AS"))
        }
        Some(a) => format!(" {a}"),
        None => String::new(),
    };
    Some(JoinOperand {
        text,
        alias,
        suffix,
    })
}

/// The alias suggestions at an alias position (A8): SQL-COMPL-03's output for the relation
/// written before it.
pub(crate) fn alias_suggestion(
    det: &Detected,
    schema: Option<&str>,
    written: &Ident,
) -> Option<String> {
    let r = Renderer::new(det);
    r.alias(
        schema,
        &written.text,
        written,
        r.named_in_level(written, None),
    )
}

fn plain(text: String) -> InsertText {
    InsertText {
        text: Arc::from(text),
        caret: None,
    }
}

struct Renderer<'a> {
    det: &'a Detected,
    cfg: &'a InsertConfig,
    d: DialectId,
    ident: IdentCtx,
    qctx: QuoteCtx,
}

/// The most qualification levels tried (bare, schema, database: SQL-COMPL-04 step 4's "max 3").
const MAX_LEVELS: usize = 3;

impl<'a> Renderer<'a> {
    fn new(det: &'a Detected) -> Self {
        let ident = det.ident_ctx();
        Renderer {
            det,
            cfg: &det.insertion,
            d: det.dialect.id,
            qctx: quote_ctx(&ident),
            ident,
        }
    }

    fn dialect(&self) -> &DialectCtx {
        &self.det.dialect
    }

    fn view(&self) -> Option<&OverlayView> {
        self.det.view.as_ref()
    }

    fn lookup(&self) -> Option<CatalogLookup<'_>> {
        self.view()
            .map(|v| CatalogLookup::overlay(v, &self.det.stmt_ctx))
    }

    // --- parts ---------------------------------------------------------------------------

    /// `name` inside `d`'s quote character (a forced quote: a CTE written quoted, a
    /// server-dependent name).
    fn forced(&self, name: &str) -> String {
        let q = if matches!(self.d, DialectId::MySql | DialectId::MariaDb) {
            '`'
        } else {
            '"'
        };
        quoted_with(name, q, q)
    }

    /// The last part as typed: inside the user's opened quote (closed), else quoted where `pos`
    /// needs it. `None`: no rule can write it (a NUL; a dialect without a quoting rule and a
    /// name that is no plain word).
    fn last_part(&self, name: &str, pos: Position) -> Option<String> {
        if let Some(q) = self.det.ctx.quote {
            if name.contains('\0') {
                return None;
            }
            return Some(quoted_with(name, q, close_of(q)));
        }
        self.part(name, pos)
    }

    /// A qualifier or name part quoted where `pos` needs it.
    fn part(&self, name: &str, pos: Position) -> Option<String> {
        match quote_at(self.d, name, pos, &self.qctx) {
            Ok(s) => Some(s),
            // No verified rule for the dialect: the bare name, if the lexer reads it as one
            // word naming itself (checked by `spells`).
            Err(_) if !name.contains('\0') => Some(name.to_owned()),
            Err(_) => None,
        }
    }

    /// Whether `name`'s key under `class` is pinned (else the server's rule decides, R-M4-41).
    fn pinned(&self, name: &str, class: NameClass) -> bool {
        match_key(self.d, &self.ident, name, true, class).is_ok()
    }

    /// The written parts of `text` as the dialect's lexer reads them: words and quoted
    /// identifiers separated by dots, nothing else. `None` for anything else (the text would not
    /// be read as one name).
    fn lex_path(&self, text: &str) -> Option<Vec<Ident>> {
        let profile = sql_dialect::lex_profile(self.dialect()).ok()?;
        let lexed = sql_lexer::lex(text, profile, self.dialect().modes, &LexState::Initial);
        if !lexed.errors().is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        let mut want_name = true;
        for i in 0..lexed.len() {
            let s = &text[lexed.range(i)];
            match (lexed.kind(i), want_name) {
                (TokenKind::Word, true) => parts.push(Ident {
                    text: Arc::from(s),
                    quoted: false,
                }),
                (TokenKind::QuotedIdent, true) => parts.push(unquote(s)?),
                (TokenKind::Dot, false) => {}
                _ => return None,
            }
            want_name = !want_name;
        }
        (!want_name).then_some(parts)
    }

    /// Whether the written `part` names the stored `name` exactly (never a quoted or bare
    /// spelling that changes identity): PostgreSQL's fold of the part is the stored name; every
    /// other dialect's text is the stored name byte for byte.
    fn spells(&self, part: &Ident, name: &str) -> bool {
        if is_pg(self.d) {
            *fold(self.d, &part.text, part.quoted) == *name
        } else {
            *part.text == *name
        }
    }

    /// Whether `parts` spell `names` one by one.
    fn spells_all(&self, parts: &[Ident], names: &[&str]) -> bool {
        parts.len() == names.len() && parts.iter().zip(names).all(|(p, n)| self.spells(p, n))
    }

    // --- relations ---------------------------------------------------------------------------

    fn relation(&self, rel: &RelRef) -> Rendered {
        let alias = self.alias_text(Some(&rel.schema), &rel.name, Some(rel));
        // ## m5-t38 (C-M5-11): never inserted bare where it would take over a qualifier an
        // outer item answers today.
        if alias.is_none() && self.rebinds_outer(&rel.name) {
            return Rendered::Refused;
        }
        self.relation_with(rel, alias)
    }

    /// A relation's verified text (steps 2-4), followed by `alias` (` a`, ` AS a`) if any.
    fn relation_with(&self, rel: &RelRef, alias: Option<String>) -> Rendered {
        let Some(name) = self.last_part(&rel.name, Position::Relation) else {
            return Rendered::Refused;
        };
        let with_alias = |t: String| {
            let mut t = t;
            if let Some(a) = &alias {
                t.push_str(a);
            }
            t
        };
        let lookup = self.lookup();
        let found = |parts: &[Ident]| {
            lookup
                .as_ref()
                .map(|l| l.relation(parts))
                .unwrap_or(Lookup::Unknown(sql_catalog::UnknownReason::NotLoaded))
        };
        // A qualifier typed before the part: the name only (the qualifier stays).
        if !self.det.ctx.qualifier.is_empty() {
            let mut path = self.det.ctx.qualifier.clone();
            let Some(parts) = self.lex_path(&name) else {
                return Rendered::Refused;
            };
            if !self.spells_all(&parts, &[&*rel.name]) {
                return Rendered::Refused;
            }
            path.extend(parts);
            let text = with_alias(name);
            return match found(&path) {
                Lookup::Found(hit) if hit.info.name == *rel => Rendered::Proven(plain(text)),
                // Certainly another relation, or none (## m5-t33b-fr1 I2).
                Lookup::Found(_) | Lookup::Missing(_) => Rendered::Refused,
                Lookup::Unknown(_) => self.unproven(text),
            };
        }
        // The levels: bare, schema, PostgreSQL's database.
        // A part whose key the server's rule decides (R-M4-41) is quoted exactly as the catalog
        // spells it, and the name is then inserted fully qualified.
        let name_dependent = !self.pinned(&rel.name, NameClass::Table);
        let schema_dependent = !self.pinned(&rel.schema, NameClass::Schema);
        let server_dependent = name_dependent || schema_dependent;
        let name = if name_dependent && self.det.ctx.quote.is_none() {
            self.forced(&rel.name)
        } else {
            name
        };
        let schema = if schema_dependent {
            self.forced(&rel.schema)
        } else {
            match self.part(&rel.schema, Position::Relation) {
                Some(s) => s,
                None => return Rendered::Refused,
            }
        };
        let mut levels: Vec<(String, Vec<&str>)> = vec![
            (name.clone(), vec![&*rel.name]),
            (format!("{schema}.{name}"), vec![&*rel.schema, &*rel.name]),
        ];
        let database = self.det.stmt_ctx.session.database.clone();
        if is_pg(self.d)
            && let Some(db) = &database
            && let Some(dbt) = self.part(db, Position::Relation)
        {
            levels.push((
                format!("{dbt}.{schema}.{name}"),
                vec![&**db, &*rel.schema, &*rel.name],
            ));
        }
        levels.truncate(MAX_LEVELS);
        let system = super::providers::is_system_schema(&rel.schema);
        let mut start = match self.cfg.qualify.schema {
            _ if server_dependent => 1,
            _ if system => 0,
            QualifyPolicy::Always => 1,
            QualifyPolicy::Never => 0,
            QualifyPolicy::OnCollisions => usize::from(self.in_several_schemas(rel)),
        };
        if self.cfg.qualify.database == QualifyPolicy::Always && levels.len() > 2 && !system {
            start = 2;
        }
        // Each level from the policy's: proven, certainly something else (a CTE of the name, another
        // relation, none: escalate), or unknown (## m5-t33b-fr1 I2: only that is unverified).
        let mut unknown: Option<usize> = None;
        for (i, (text, names)) in levels.iter().enumerate().skip(start) {
            let Some(parts) = self.lex_path(text) else {
                continue;
            };
            if !self.spells_all(&parts, names) {
                continue;
            }
            if parts.len() == 1 && self.cte_shadows(&parts[0]).is_some() {
                continue;
            }
            match found(&parts) {
                Lookup::Found(hit) if hit.info.name == *rel => {
                    return Rendered::Proven(plain(with_alias(text.clone())));
                }
                Lookup::Found(_) | Lookup::Missing(_) => {}
                // The schema-qualified text is preferred over a bare one nobody can prove.
                Lookup::Unknown(_) => {
                    if unknown.is_none_or(|u| u == 0) {
                        unknown = Some(i);
                    }
                }
            }
        }
        match unknown {
            Some(i) => self.unproven(with_alias(levels[i].0.clone())),
            None => Rendered::Refused,
        }
    }

    /// The visible CTE a one-part relation name would resolve to (the innermost first).
    fn cte_shadows(&self, part: &Ident) -> Option<usize> {
        self.det
            .visible
            .as_ref()?
            .ctes
            .iter()
            .position(|c| ident_eq(self.d, &c.name, part))
    }

    /// The view the suggestion scope's lists are read from (the connection's after an unread
    /// effect, as the provider reads them).
    fn list_view(&self) -> Option<&dyn CatalogView> {
        let view = self.view()?;
        Some(if self.det.stmt_ctx.effects_unknown {
            &**view.base()
        } else {
            view
        })
    }

    /// Whether the relation's name is held by more than one schema of the suggestion scope.
    fn in_several_schemas(&self, rel: &RelRef) -> bool {
        let Some(rule) = FoldRule::for_names(self.d, &self.ident, NameClass::Table) else {
            return true;
        };
        let Some(view) = self.list_view() else {
            return false;
        };
        let ns = self
            .det
            .name_schemas
            .get_or_init(|| self.name_schemas(view, rule));
        if ns.schemas.len() < 2 {
            return false;
        }
        let key = rule.key(&rel.name);
        match &ns.counts {
            Some(counts) => counts.get(key.as_str()).is_some_and(|&n| n > 1),
            None => {
                ns.schemas
                    .iter()
                    .filter(|s| matches!(view.relation(s, &key), Lookup::Found(_)))
                    .count()
                    > 1
            }
        }
    }

    /// The suggestion scope's schemas; past [`COUNT_FROM`] of them, every relation key with the
    /// number of schemas holding it (one pass over the lists the provider read).
    fn name_schemas(&self, view: &dyn CatalogView, rule: FoldRule) -> NameSchemas {
        let schemas = super::providers::scope_schemas(
            view,
            &self.det.stmt_ctx,
            self.cfg,
            self.d,
            &self.ident,
        );
        let counts = (schemas.len() > COUNT_FROM).then(|| {
            let mut out: HashMap<String, u32> = HashMap::new();
            for key in &schemas {
                if let Lookup::Found(list) = view.relations(key) {
                    let mut seen = std::collections::HashSet::new();
                    for r in list.iter() {
                        let k = rule.key(&r.name.name).as_str().to_owned();
                        if seen.insert(k.clone()) {
                            *out.entry(k).or_insert(0) += 1;
                        }
                    }
                }
            }
            out
        });
        NameSchemas { schemas, counts }
    }

    fn cte(&self, cte: &VisibleCte, index: usize) -> Rendered {
        let text = if self.det.ctx.quote.is_some() {
            self.last_part(&cte.name.text, Position::Relation)
        } else if cte.name.quoted {
            Some(self.forced(&cte.name.text))
        } else {
            self.part(&cte.name.text, Position::Relation)
        };
        let Some(text) = text else {
            return Rendered::Refused;
        };
        let Some(parts) = self.lex_path(&text) else {
            return Rendered::Refused;
        };
        // The name names this CTE: the first visible CTE it matches.
        let [part] = parts.as_slice() else {
            return Rendered::Refused;
        };
        if self.cte_shadows(part) != Some(index) {
            return Rendered::Refused;
        }
        let mut text = text;
        match self.alias_text(None, &cte.name.text, None) {
            Some(a) => text.push_str(&a),
            // ## m5-t38 (C-M5-11)
            None if self.rebinds_outer(&cte.name.text) => return Rendered::Refused,
            None => {}
        }
        Rendered::Proven(plain(text))
    }

    /// A relation the file's DDL created, with no catalog to re-resolve it against.
    fn file_relation(&self, name: &str) -> Rendered {
        let Some(mut text) = self.last_part(name, Position::Relation) else {
            return Rendered::Refused;
        };
        match self.lex_path(&text) {
            Some(parts) if self.spells_all(&parts, &[name]) => {}
            _ => return Rendered::Refused,
        }
        match self.alias_text(None, name, None) {
            Some(a) => text.push_str(&a),
            // ## m5-t38 (C-M5-11)
            None if self.rebinds_outer(name) => return Rendered::Refused,
            None => {}
        }
        self.unproven(text)
    }

    /// An insertion that could not be re-proven: offered marked, except a double-quoted name on
    /// SQLite, which DQS may read as a string (R-M5-86: only where the catalog proves it).
    fn unproven(&self, text: String) -> Rendered {
        if self.d == DialectId::Sqlite && text.contains('"') {
            Rendered::Refused
        } else {
            Rendered::Unproven(plain(text))
        }
    }

    // --- aliases -----------------------------------------------------------------------------

    /// The text after an inserted relation where the position takes an alias: ` a`, ` AS a`
    /// (## m5-t33b-fr1 I3: an alias never changes how a name already written binds).
    /// - Another item of the same FROM level answers to the name (a self-join): an alias is
    ///   required, whatever the mode.
    /// - Otherwise, when the statement block the new item belongs to writes the name as a
    ///   qualifier (`SELECT users.name FROM use┃`, `… FROM use┃ WHERE users.id = 1`), no alias:
    ///   it would hide the name those qualifiers mean.
    /// - Otherwise per `completion.aliases`.
    fn alias_text(&self, schema: Option<&str>, name: &str, rel: Option<&RelRef>) -> Option<String> {
        if !self.det.ctx.takes_alias {
            return None;
        }
        let own = Ident {
            text: Arc::from(name),
            quoted: true,
        };
        // ## m5-t38 (C-M5-11): a qualifier of the name that an outer item answers today would
        // move to the new item if it came in bare, so it takes an alias as a self-join does.
        let required = self.named_in_level(&own, rel) || self.rebinds_outer(name);
        if !required && self.qualifies_by(&own) {
            return None;
        }
        let mode = match self.cfg.aliases {
            AliasMode::Off if required => AliasMode::Plain,
            AliasMode::Off => return None,
            m => m,
        };
        let a = self.alias(schema, name, &own, required)?;
        Some(if self.det.ctx.alias_as || mode == AliasMode::WithAs {
            format!(" {} {a}", self.inner_keyword("AS"))
        } else {
            format!(" {a}")
        })
    }

    // ## m5-t38 (C-M5-11)
    /// Whether an unaliased item named `name` would take over a qualifier: the statement block
    /// that owns the new item writes `name.` and an item of an outer level answers to `name`
    /// today (`SELECT … FROM users WHERE EXISTS (SELECT 1 FROM use┃ WHERE users.id = …)`).
    fn rebinds_outer(&self, name: &str) -> bool {
        let own = Ident {
            text: Arc::from(name),
            quoted: true,
        };
        self.qualifies_by(&own)
            && self.det.visible.as_ref().is_some_and(|v| {
                v.levels.iter().filter(|l| l.depth > 0).any(|l| {
                    l.items.iter().any(|it| {
                        it.refname
                            .as_ref()
                            .is_some_and(|r| collides(self.d, &self.ident, r, &own))
                    })
                })
            })
    }

    /// Whether the statement block that owns the new item writes `own` as a qualifier.
    fn qualifies_by(&self, own: &Ident) -> bool {
        self.det
            .owner_qualifiers
            .iter()
            .any(|q| collides(self.d, &self.ident, q, own))
    }

    /// Whether the new item needs an alias against the caret's own level (its FROM list): another
    /// item there answers to `own`, the name an unaliased new item would be referenced by (two
    /// items may not share one), or is the same relation `rel` (a self-join, which R-M5-24
    /// always aliases).
    fn named_in_level(&self, own: &Ident, rel: Option<&RelRef>) -> bool {
        let Some(level) = self.det.visible.as_ref().and_then(|v| v.levels.first()) else {
            return false;
        };
        level.depth == 0
            && level.items.iter().any(|it| {
                let marker = it
                    .refname
                    .as_ref()
                    .is_some_and(|r| r.text.contains(super::context::MARKER));
                !marker
                    && (it
                        .refname
                        .as_ref()
                        .is_some_and(|r| collides(self.d, &self.ident, r, own))
                        || matches!((&it.source, rel), (VisibleSource::Relation(r), Some(rel)) if r == rel))
            })
    }

    /// SQL-COMPL-03's alias of `name` against the statement's names (`own`, the relation's own
    /// name as written, is compared by step 6, not as a taken name); `required` where the
    /// position needs one (a self-join).
    fn alias(
        &self,
        schema: Option<&str>,
        name: &str,
        own: &Ident,
        required: bool,
    ) -> Option<String> {
        let taken: Vec<NamePart> = self
            .taken_names()
            .into_iter()
            .filter(|t| !ident_eq(self.d, t, own))
            .collect();
        generate_alias(&AliasRequest {
            dialect: self.dialect(),
            ident: &self.ident,
            quote: &self.qctx,
            schema,
            name,
            taken: &taken,
            custom: &self.cfg.custom_aliases,
            required,
        })
    }

    /// The names an alias must not collide with: the statement's aliases, relations and CTEs.
    fn taken_names(&self) -> Vec<NamePart> {
        let mut t = self.det.aliases_in_use.clone();
        t.extend(self.det.mentioned.iter().cloned());
        if let Some(v) = &self.det.visible {
            t.extend(v.ctes.iter().map(|c| c.name.clone()));
        }
        t
    }

    // --- columns -----------------------------------------------------------------------------

    fn column(
        &self,
        item: &VisibleItem,
        col: &VisibleColumn,
        collides: bool,
        level: LevelId,
    ) -> Rendered {
        let Some(name) = self.last_part(&col.name, Position::Column) else {
            return Rendered::Refused;
        };
        // The written name must spell the column.
        match self.lex_path(&name) {
            Some(parts) if self.spells_all(&parts, &[&*col.name]) => {}
            _ => return Rendered::Refused,
        }
        // How `text` (after the typed qualifier, if any) binds at the caret.
        let proof = |text: &str| -> Proof {
            let mut path = self.det.ctx.qualifier.clone();
            let Some(parts) = self.lex_path(text) else {
                return Proof::Other;
            };
            path.extend(parts);
            let at = sql_resolve::visible::resolve_column_at(
                &self.det.scopes,
                self.det.scope_at,
                &path,
                &self.det.stmt_ctx,
            );
            prove(item, col, level, &at)
        };
        // A qualifier typed before the part: the name only.
        if !self.det.ctx.qualifier.is_empty() {
            return match proof(&name) {
                Proof::Is => Rendered::Proven(plain(name)),
                Proof::Other => Rendered::Refused,
                Proof::Unknown => self.unproven(name),
            };
        }
        let qualified = item.refname.as_ref().and_then(|r| {
            let q = if r.quoted {
                self.forced(&r.text)
            } else {
                let pos = if item.aliased {
                    Position::Alias
                } else {
                    Position::Relation
                };
                self.part(&r.text, pos)?
            };
            Some(format!("{q}.{name}"))
        });
        // The table policy (one key for a table and an alias: `completion.qualify.table`, the
        // spec's `table_or_alias`).
        let start = match self.cfg.qualify.table {
            QualifyPolicy::Always => 1,
            QualifyPolicy::Never => 0,
            QualifyPolicy::OnCollisions => usize::from(collides),
        };
        let levels: Vec<String> = std::iter::once(name).chain(qualified).collect();
        let start = start.min(levels.len() - 1);
        // From the policy's level up, then down (a qualifier an inner item of the same name
        // captures leaves the bare name: `… users x … (… posts x WHERE name┃)`).
        let order: Vec<usize> = (start..levels.len()).chain((0..start).rev()).collect();
        let mut unknown: Option<usize> = None;
        for &i in &order {
            match proof(&levels[i]) {
                Proof::Is => return Rendered::Proven(plain(levels[i].clone())),
                Proof::Unknown => {
                    unknown.get_or_insert(i);
                }
                Proof::Other => {}
            }
        }
        // ## m5-t33b-fr1 I2: a text that certainly binds elsewhere is never offered; only an
        // unknown binding is (marked).
        match unknown {
            Some(i) => self.unproven(levels[i].clone()),
            None => Rendered::Refused,
        }
    }

    // --- other names -------------------------------------------------------------------------

    /// A bare name at `pos`, spelled exactly. Every such name exists where it is offered (a
    /// target relation's catalog column, a select-list alias the clause sees, a listed schema,
    /// database or type), so SQLite resolves a quoted one as the name (R-M5-86).
    fn name(&self, name: &str, pos: Position) -> Rendered {
        let Some(text) = self.last_part(name, pos) else {
            return Rendered::Refused;
        };
        match self.lex_path(&text) {
            Some(parts) if self.spells_all(&parts, &[name]) => Rendered::Proven(plain(text)),
            _ => Rendered::Refused,
        }
    }

    // --- functions ---------------------------------------------------------------------------

    /// A routine's call: `group` holds its overloads (one schema, one name); `builtin` for a
    /// built-in (the built-ins layer, `pg_catalog`, a schema-less snapshot row), which is
    /// written in its own spelling, never quoted or qualified (## m5-t34). The call's shape
    /// (parentheses, the caret, `OVER ()` for a window-only function, the bare form of a
    /// special function) is Task 34's `functions::function_insert`; `OVER` takes the
    /// configured keyword case.
    fn function(&self, group: &[&FnSig], builtin: bool) -> Rendered {
        let Some(f) = group.first() else {
            return Rendered::Refused;
        };
        let head = if builtin {
            f.name.to_string()
        } else {
            let Some(name) = self.last_part(&f.name, Position::Function) else {
                return Rendered::Refused;
            };
            match self.lex_path(&name) {
                Some(parts) if self.spells_all(&parts, &[&*f.name]) => {}
                _ => return Rendered::Refused,
            }
            let system = super::providers::is_system_schema(&f.schema);
            let mut head = name.clone();
            if self.det.ctx.qualifier.is_empty() && !system && !f.schema.is_empty() {
                let elsewhere = || match self.lookup().map(|l| {
                    l.functions(&[Ident {
                        text: f.name.clone(),
                        quoted: true,
                    }])
                }) {
                    Some(Lookup::Found(hit)) => hit.overloads.iter().any(|o| o.schema != f.schema),
                    Some(Lookup::Missing(_)) => true,
                    _ => false,
                };
                let qualify = match self.cfg.qualify.schema {
                    QualifyPolicy::Always => true,
                    QualifyPolicy::OnCollisions | QualifyPolicy::Never => elsewhere(),
                };
                if qualify && let Some(s) = self.part(&f.schema, Position::Relation) {
                    head = format!("{s}.{name}");
                }
            }
            head
        };
        let mut insert = super::functions::function_insert(self.d, group, &head, builtin);
        // `name() OVER ()`: the window keyword in the configured case (same length, so the
        // caret does not move).
        if let Some(stem) = insert.text.strip_suffix(" OVER ()") {
            let over = self.inner_keyword("OVER");
            insert.text = Arc::from(format!("{stem} {over} ()"));
        }
        Rendered::Proven(insert)
    }

    // --- keywords ----------------------------------------------------------------------------

    /// A keyword written inside another item's text (`AS` before an alias, `OVER`): the
    /// configured case; for `AsTyped` the case of the keywords the statement already writes
    /// (the last one before the caret; upper case when there is none): the typed prefix is the
    /// name's, not the keyword's.
    fn inner_keyword(&self, upper: &str) -> String {
        let lower = match self.cfg.keyword_case {
            KeywordCase::Lower => true,
            KeywordCase::Upper => false,
            KeywordCase::AsTyped => self.det.keywords_lower == Some(true),
        };
        if lower {
            upper.to_ascii_lowercase()
        } else {
            upper.to_ascii_uppercase()
        }
    }

    /// A keyword item (upper-case text) in the configured case (ASCII only).
    fn keyword(&self, upper: &str) -> String {
        let prefix = &self.det.ctx.prefix;
        let lower = match self.cfg.keyword_case {
            KeywordCase::Upper => false,
            KeywordCase::Lower => true,
            KeywordCase::AsTyped => {
                prefix.bytes().all(|b| !b.is_ascii_uppercase())
                    && prefix.bytes().any(|b| b.is_ascii_lowercase())
            }
        };
        if lower {
            upper.to_ascii_lowercase()
        } else {
            upper.to_ascii_uppercase()
        }
    }
}

/// How an inserted column text binds (## m5-t33b-fr1 I1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Proof {
    /// To the item's own column.
    Is,
    /// Certainly to something else: another item or level, an ambiguity, nothing.
    Other,
    /// Not known (an uncertain level, a source whose columns the resolver cannot tie to it).
    Unknown,
}

/// How `at` relates to the column `col` of `item` (in the query block `level`): the binding must
/// be unambiguous, at the item's own level, and to its own column: a catalog relation's column
/// (`Resolved::Column` of its relation), a derived table's (`LocalColumn` of its body), a CTE
/// reference's (`LocalColumn` of the CTE's body). Any other source (a function, a pseudo row,
/// an unknown or missing relation, a CTE whose body is not read) cannot be proven: a binding at
/// its level is `Unknown`, one elsewhere `Other`.
fn prove(
    item: &VisibleItem,
    col: &VisibleColumn,
    level: LevelId,
    at: &sql_resolve::visible::ColumnAt,
) -> Proof {
    let r = match &at.resolution {
        Lookup::Found(r) => r,
        Lookup::Missing(_) => return Proof::Other,
        Lookup::Unknown(_) => return Proof::Unknown,
    };
    if !r.ambiguous.is_empty() || at.level != Some(level) {
        return Proof::Other;
    }
    let own = |yes: bool| if yes { Proof::Is } else { Proof::Other };
    match (&item.source, &r.target) {
        (VisibleSource::Relation(rel), Resolved::Column { rel: t, column }) => own(t == rel
            && match &col.catalog {
                Some((_, c)) => c == column,
                None => *column == col.name,
            }),
        (VisibleSource::Derived(body), Resolved::LocalColumn { level: l, column }) => {
            own(l == body && *column == col.name)
        }
        (VisibleSource::Cte(_), Resolved::LocalColumn { level: l, column })
            if item.cte_body.is_some() =>
        {
            own(item.cte_body == Some(*l) && *column == col.name)
        }
        (VisibleSource::Relation(_) | VisibleSource::Derived(_), _) => Proof::Other,
        (VisibleSource::Cte(_), _) if item.cte_body.is_some() => Proof::Other,
        _ => Proof::Unknown,
    }
}

/// `name` inside `open`…`close`, `close` doubled inside.
fn quoted_with(name: &str, open: char, close: char) -> String {
    let mut s = String::with_capacity(name.len() + 2);
    s.push(open);
    for c in name.chars() {
        if c == close {
            s.push(close);
        }
        s.push(c);
    }
    s.push(close);
    s
}

fn close_of(q: char) -> char {
    if q == '[' { ']' } else { q }
}

/// A quoted identifier token as its name (quotes removed, the doubled closing quote undone).
fn unquote(s: &str) -> Option<Ident> {
    let open = s.chars().next()?;
    let close = match open {
        '"' | '`' => open,
        '[' => ']',
        _ => return None,
    };
    let inner = s.strip_prefix(open)?.strip_suffix(close)?;
    let doubled: String = [close, close].iter().collect();
    Some(Ident {
        text: Arc::from(inner.replace(&doubled, &close.to_string())),
        quoted: true,
    })
}
