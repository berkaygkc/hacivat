//! The completion providers (Task 33a; alg/12 SQL-COMPL-01 steps 5 and 9, SQL-COMPL-03 for
//! the alias of an inserted relation, SQL-COMPL-05 step 3 for the scores a provider knows).
//!
//! One provider per role: relations (with the visible CTEs and, in FROM, set-returning
//! functions), schemas, columns (the scope's levels, outer ones marked "outer"; one target's
//! columns for `INSERT INTO t (`, `UPDATE t SET`, `ALTER TABLE t … COLUMN`; `USING (`'s common
//! names), functions, types, settings and MySQL system variables, SQLite `PRAGMA` names,
//! databases, enum labels inside a string, alias names at an alias position, keywords.
//!
//! **Scores** (step 3 as written, A1 of `compl.toml`): the primary role +100; a keyword −20
//! with no prefix typed; a column of the current level +60, of an outer level +30; a relation
//! already mentioned +20 (in a JOIN operand: not yet mentioned +10); a CTE +40 in relation
//! positions; the first search-path schema +15, a later one +10 − its index, `public` +2, a
//! system schema −40; a NOT NULL column in WHERE +5; a column not yet written in a select list
//! +5.
//!
//! **Insertion** (## m5-t33b): every item's text comes from [`super::insert::render_insertion`]
//! (SQL-COMPL-04: qualification policies, quoting, re-resolution at the caret, keyword case,
//! function snippets) and relation aliases from [`super::alias::generate_alias`]
//! (SQL-COMPL-03). A column whose text cannot be re-proven is marked `-unverified`; one no text
//! names is not offered.
//!
//! **Fail closed.** An `Unknown` answer adds nothing and marks the result incomplete.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sql_catalog::lookup::Lookup;
use sql_catalog::types::{ColumnInfo, GeneratedKind, IdentityKind, Name, RelKind, RelRef};
use sql_catalog::{
    CatOp, CatalogView, FnKind, FnSig, ObjKind, OverlayView, SearchPathEntry, TypeKind,
};
use sql_dialect::{DialectId, keyword_text};
use sql_ident::key::{FoldRule, IdentCtx, IdentKey, NameClass, match_key};
use sql_ident::quote::Position;
use sql_ident::{Ident, ident_eq};
use sql_resolve::visible::QualMatch;
use sql_resolve::{CatalogLookup, NamePart, RelationLookup, Resolved, StmtContext};
use sql_sema::{Analysis, Cancelled, FileId};
use sql_syntax::DiagArg;

use super::context::{Clause, ColumnSource, Detected, EnumTarget, Role, is_pg};
use super::insert::{Deferred, InsertConfig, SuggestScope, Target, render_insertion};
use super::keywords::SQLITE_PRAGMAS;
use super::{Candidate, InsertText, ItemKind};
use crate::Msg;

/// What the providers found.
pub(crate) struct Provided {
    pub candidates: Vec<Candidate>,
    /// Something the position needs is not known (an unloaded namespace, unknown columns, no
    /// catalog): the list is incomplete.
    pub incomplete: bool,
    // ## m5-t38
    /// The position takes names no catalog list holds, or the statement is not read
    /// (`CompletionList::unavailable`).
    pub unavailable: bool,
}

struct P<'a> {
    a: &'a Analysis,
    file: FileId,
    det: &'a Detected,
    d: DialectId,
    ident: IdentCtx,
    out: Vec<Candidate>,
    incomplete: bool,
    /// The primary role (its items get +100).
    primary: Role,
    /// The first candidate the current provider read from an unverified list.
    unverified_from: Option<usize>,
    /// A cancellation the loops saw ([`P::push`]).
    cancelled: Option<Cancelled>,
}

/// How many candidates a provider adds between two cancellation checks.
const CHECK_EVERY: usize = 1024;

/// Every candidate of the position (module docs).
pub(crate) fn provide(a: &Analysis, file: FileId, det: &Detected) -> Result<Provided, Cancelled> {
    let ident = det.ident_ctx();
    let mut p = P {
        a,
        file,
        det,
        d: det.dialect.id,
        ident,
        out: Vec::new(),
        incomplete: false,
        primary: det.ctx.role,
        unverified_from: None,
        cancelled: None,
    };
    let roles = det.ctx.roles.clone();
    let from_item = det.ctx.set_returning;
    // ## m5-t38: whether the position has no list to wait for (`CompletionList::unavailable`).
    let mut unavailable = false;
    // A statement the grammar does not read yet: what is offered is never the whole answer.
    if det.ctx.unmodelled {
        p.incomplete = true;
        unavailable = true;
    }
    for role in roles {
        match role {
            Role::Relation => p.relations(),
            Role::Schema => p.schemas(),
            Role::Column => p.columns(),
            Role::Function => p.functions(from_item),
            Role::Type => p.types(),
            Role::Setting => p.settings(),
            Role::Pragma => p.pragmas(),
            Role::Database => p.databases(),
            Role::Alias => p.alias_names(),
            Role::EnumLabel => p.enum_labels()?,
            Role::Keyword => p.keywords(),
            // No catalog list of roles, indexes, sequences, variables: never "nothing there".
            Role::RoleName | Role::ObjectName => {
                p.incomplete = true;
                unavailable = true;
            }
            _ => {}
        }
        if let Some(c) = p.cancelled {
            return Err(c);
        }
        if let Some(from) = p.unverified_from.take() {
            p.mark_unverified(from);
        }
        // A cancellation point between providers (the request's snapshot).
        a.is_large(file)?;
    }
    Ok(Provided {
        candidates: p.out,
        incomplete: p.incomplete,
        unavailable,
    })
}

/// The system schemas of SQL-COMPL-05 step 3 (−40; SQL-COMPL-04 step 2: never qualified by
/// policy).
pub(crate) fn is_system_schema(name: &str) -> bool {
    [
        "pg_catalog",
        "information_schema",
        "pg_toast",
        "sys",
        "mysql",
        "performance_schema",
    ]
    .iter()
    .any(|s| s.eq_ignore_ascii_case(name))
}

fn msg(code: &str, args: &[&str]) -> Option<Msg> {
    Some(Msg {
        code: Arc::from(code),
        args: args.iter().map(|a| DiagArg::Sql(Arc::from(*a))).collect(),
    })
}

/// The schemas an unqualified relation position lists (SQL-COMPL-04 step 2's suggestion
/// scope): the search path in force, or every schema of `view` ([`SuggestScope::AllSchemas`])
/// after the search path's.
pub(crate) fn scope_schemas(
    view: &dyn CatalogView,
    stmt_ctx: &StmtContext,
    cfg: &InsertConfig,
    d: DialectId,
    ident: &IdentCtx,
) -> Vec<IdentKey> {
    let path = match &stmt_ctx.session.search_path {
        Lookup::Found(p) => Lookup::Found(p.clone()),
        _ => view.search_path(),
    };
    let mut out: Vec<IdentKey> = match path {
        Lookup::Found(p) => p.iter().map(|e| e.schema.clone()).collect(),
        _ => Vec::new(),
    };
    if cfg.suggest_scope == SuggestScope::AllSchemas
        && let Some(rule) = FoldRule::for_names(d, ident, NameClass::Schema)
        && let Lookup::Found(list) = view.schemas()
    {
        for s in list.iter() {
            let k = rule.key(&s.name);
            if !out.contains(&k) {
                out.push(k);
            }
        }
    }
    out
}

/// ## m5-t34: overloads grouped by routine key (one item per name and schema), in first-seen
/// order.
fn group_by_name<'s>(rows: &[&'s FnSig], key: &impl Fn(&Name) -> Arc<str>) -> Vec<Vec<&'s FnSig>> {
    let mut at: HashMap<(Arc<str>, Arc<str>), usize> = HashMap::new();
    let mut groups: Vec<Vec<&FnSig>> = Vec::new();
    for f in rows {
        let k = (f.schema.clone(), key(&f.name));
        match at.get(&k) {
            Some(&i) => groups[i].push(f),
            None => {
                at.insert(k, groups.len());
                groups.push(vec![f]);
            }
        }
    }
    groups
}

impl P<'_> {
    /// Adds a candidate; every [`CHECK_EVERY`] candidates a cancellation point (a read of the
    /// request's snapshot). `false`: the request was cancelled, the provider stops.
    fn push(&mut self, c: Candidate) -> bool {
        self.out.push(c);
        if self.out.len().is_multiple_of(CHECK_EVERY)
            && let Err(e) = self.a.is_large(self.file)
        {
            self.cancelled = Some(e);
            return false;
        }
        true
    }

    fn role_bonus(&self, role: Role) -> i32 {
        if self.primary == role { 100 } else { 0 }
    }

    fn view(&self) -> Option<&OverlayView> {
        self.det.view.as_ref()
    }

    /// The view the lists are read from, and whether they are unverified: after an effect
    /// nobody could read (R-M5-82's viewport-only tier folds one before every statement but
    /// the first), the statement's overlay lists nothing for certain, so the lists come from
    /// the connection's catalog, marked unverified, and the result is incomplete. Inserted
    /// relations are then qualified (the re-resolution through the overlay is `Unknown`).
    fn listing(&mut self) -> Option<Arc<dyn CatalogView>> {
        let Some(view) = self.det.view.clone() else {
            self.incomplete = true;
            return None;
        };
        if self.det.stmt_ctx.effects_unknown {
            self.incomplete = true;
            self.unverified_from.get_or_insert(self.out.len());
            return Some(view.base().clone());
        }
        Some(Arc::new(view))
    }

    /// Marks the candidates from `from` on as read from an unverified list.
    fn mark_unverified(&mut self, from: usize) {
        for c in &mut self.out[from..] {
            if let Some(m) = &mut c.detail {
                m.code = Arc::from(format!("{}-unverified", m.code));
            }
        }
    }

    fn lookup(&self) -> Option<CatalogLookup<'_>> {
        self.view()
            .map(|v| CatalogLookup::overlay(v, &self.det.stmt_ctx))
    }

    /// The search order in force (the statement context's, else the view's; after an unread
    /// effect, the connection's, for the unverified lists).
    fn search_path(&self) -> Lookup<Arc<[SearchPathEntry]>> {
        match (&self.det.stmt_ctx.session.search_path, self.view()) {
            (Lookup::Found(p), _) => Lookup::Found(p.clone()),
            (_, Some(v)) if self.det.stmt_ctx.effects_unknown => v.base().search_path(),
            (_, Some(v)) => v.search_path(),
            (other, None) => other.clone(),
        }
    }

    fn schema_rule(&self) -> Option<FoldRule> {
        FoldRule::for_names(self.d, &self.ident, NameClass::Schema)
    }

    /// The search-path and schema scores of an object in `schema`.
    fn schema_bonus(&self, schema: &Name, path: &[SearchPathEntry]) -> i32 {
        let mut b = 0;
        if let Some(rule) = self.schema_rule() {
            let key = rule.key(schema);
            if let Some(i) = path.iter().position(|e| e.schema == key) {
                b += if i == 0 { 15 } else { (10 - i as i32).max(0) };
            }
        }
        if schema.eq_ignore_ascii_case("public") {
            b += 2;
        }
        if is_system_schema(schema) {
            b -= 40;
        }
        b
    }

    /// A name rendered for `pos` (## m5-t33b: `render_insertion`'s quoting and spelling check;
    /// `None` where no text names it exactly).
    fn render_name(&self, name: &str, pos: Position) -> Option<InsertText> {
        render_insertion(self.det, Target::Name(name, pos)).text()
    }

    fn plain(&self, text: String) -> InsertText {
        InsertText {
            text: Arc::from(text),
            caret: None,
        }
    }

    // --- relations ---------------------------------------------------------------------------

    fn relations(&mut self) {
        let det = self.det;
        let ctx = &det.ctx;
        let bonus_role = self.role_bonus(Role::Relation);
        // CTEs (unqualified only): +40 in relation positions.
        if ctx.qualifier.is_empty()
            && let Some(v) = &self.det.visible
        {
            for (i, cte) in v.ctes.iter().enumerate() {
                // ## m5-t33b: a CTE an inner one of the same name shadows is not offered.
                let Some(insert) = render_insertion(det, Target::Cte(cte, i)).text() else {
                    continue;
                };
                if !self.push(Candidate {
                    label: cte.name.text.clone(),
                    kind: ItemKind::Cte,
                    detail: msg("compl.detail.cte", &[]),
                    bonus: bonus_role + 40,
                    insert,
                    defer: None,
                }) {
                    return;
                }
            }
        }
        if self.view().is_none() {
            // No catalog: the file's own DDL before the statement, then nothing certain.
            self.incomplete = true;
            if ctx.qualifier.is_empty() {
                self.file_ddl_relations(bonus_role);
            }
            return;
        }
        let Some(view) = self.listing() else {
            return;
        };
        let path = self.search_path();
        let path_entries: Arc<[SearchPathEntry]> = match &path {
            Lookup::Found(p) => p.clone(),
            _ => {
                self.incomplete = true;
                Arc::from([])
            }
        };
        // The schemas to list.
        let mut schemas: Vec<IdentKey> = Vec::new();
        match ctx.qualifier.as_slice() {
            [] => {
                schemas.extend(path_entries.iter().map(|e| e.schema.clone()));
                // ## m5-t33b: `completion.suggest_scope = "all_schemas"` lists every schema.
                if det.insertion.suggest_scope == SuggestScope::AllSchemas {
                    for k in
                        scope_schemas(&*view, &det.stmt_ctx, &det.insertion, self.d, &self.ident)
                    {
                        if !schemas.contains(&k) {
                            schemas.push(k);
                        }
                    }
                }
            }
            [s] => match match_key(self.d, &self.ident, &s.text, s.quoted, NameClass::Schema) {
                Ok(k) => schemas.push(k),
                Err(_) => self.incomplete = true,
            },
            [db, s] if is_pg(self.d) => {
                let same_db = self
                    .det
                    .stmt_ctx
                    .session
                    .database
                    .as_ref()
                    .is_some_and(|cur| {
                        ident_eq(
                            self.d,
                            &Ident {
                                text: cur.clone(),
                                quoted: true,
                            },
                            db,
                        )
                    });
                match match_key(self.d, &self.ident, &s.text, s.quoted, NameClass::Schema) {
                    Ok(k) if same_db => schemas.push(k),
                    _ => self.incomplete = true,
                }
            }
            _ => self.incomplete = true,
        }
        let mut seen: HashSet<RelRef> = HashSet::new();
        for key in schemas {
            match view.relations(&key) {
                Lookup::Found(list) => {
                    for r in list.iter() {
                        if !seen.insert(r.name.clone()) {
                            continue;
                        }
                        let kind = match r.kind {
                            RelKind::View | RelKind::MaterializedView => ItemKind::View,
                            _ => ItemKind::Table,
                        };
                        let mut bonus =
                            bonus_role + self.schema_bonus(&r.name.schema, &path_entries);
                        let mentioned = self.det.mentioned.iter().any(|m| {
                            ident_eq(
                                self.d,
                                m,
                                &Ident {
                                    text: r.name.name.clone(),
                                    quoted: true,
                                },
                            )
                        });
                        if ctx.join_operand {
                            if !mentioned {
                                bonus += 10;
                            }
                        } else if mentioned {
                            bonus += 20;
                        }
                        // The insertion (a lookup and an alias) is rendered for the kept items
                        // only, after ranking ([`render_deferred`]).
                        if !self.push(Candidate {
                            label: r.name.name.clone(),
                            kind,
                            detail: msg("compl.detail.relation", &[&r.name.schema]),
                            bonus,
                            insert: InsertText {
                                text: r.name.name.clone(),
                                caret: None,
                            },
                            defer: Some(Deferred::Relation(r.name.clone())),
                        }) {
                            return;
                        }
                    }
                }
                Lookup::Unknown(_) => self.incomplete = true,
                Lookup::Missing(_) => {}
            }
        }
    }

    /// No catalog: the relations the file's DDL before the statement created (Script mode).
    fn file_ddl_relations(&mut self, bonus_role: i32) {
        let mut names: Vec<Name> = Vec::new();
        for delta in &self.det.stmt_ctx.deltas {
            for op in delta.ops() {
                match op {
                    CatOp::Create(def) | CatOp::Replace(def)
                        if matches!(
                            def.obj.kind,
                            ObjKind::Table | ObjKind::View | ObjKind::MaterializedView
                        ) =>
                    {
                        if !names.contains(&def.spelling) {
                            names.push(def.spelling.clone());
                        }
                    }
                    CatOp::Drop { obj, .. } => {
                        names.retain(|n| n.as_ref() != obj.name.as_str());
                    }
                    _ => {}
                }
            }
        }
        for n in names {
            let Some(insert) = render_insertion(self.det, Target::FileRelation(&n)).text() else {
                continue;
            };
            if !self.push(Candidate {
                label: n.clone(),
                kind: ItemKind::Table,
                detail: msg("compl.detail.file-ddl", &[]),
                bonus: bonus_role,
                insert,
                defer: None,
            }) {
                return;
            }
        }
    }

    // --- schemas and databases ---------------------------------------------------------------

    fn schemas(&mut self) {
        if !self.det.ctx.qualifier.is_empty() {
            return;
        }
        let Some(view) = self.listing() else {
            return;
        };
        let bonus_role = self.role_bonus(Role::Schema);
        match view.schemas() {
            Lookup::Found(list) => {
                for s in list.iter() {
                    let mut bonus = bonus_role;
                    if s.name.eq_ignore_ascii_case("public") {
                        bonus += 2;
                    }
                    if s.is_system || is_system_schema(&s.name) {
                        bonus -= 40;
                    }
                    let Some(insert) = self.render_name(&s.name, Position::Relation) else {
                        continue;
                    };
                    if !self.push(Candidate {
                        label: s.name.clone(),
                        kind: ItemKind::Schema,
                        detail: msg("compl.detail.schema", &[]),
                        bonus,
                        insert,
                        defer: None,
                    }) {
                        return;
                    }
                }
            }
            Lookup::Unknown(_) => self.incomplete = true,
            Lookup::Missing(_) => {}
        }
    }

    fn databases(&mut self) {
        let Some(view) = self.listing() else {
            return;
        };
        let bonus = self.role_bonus(Role::Database);
        match view.databases() {
            Lookup::Found(list) => {
                for n in list.iter() {
                    let Some(insert) = self.render_name(n, Position::Relation) else {
                        continue;
                    };
                    if !self.push(Candidate {
                        label: n.clone(),
                        kind: ItemKind::Database,
                        detail: msg("compl.detail.database", &[]),
                        bonus,
                        insert,
                        defer: None,
                    }) {
                        return;
                    }
                }
            }
            Lookup::Unknown(_) => self.incomplete = true,
            Lookup::Missing(_) => {}
        }
    }

    // --- columns -----------------------------------------------------------------------------

    fn columns(&mut self) {
        match self.det.ctx.columns.clone() {
            ColumnSource::Scope => self.scope_columns(),
            ColumnSource::Target {
                path,
                listed,
                settable,
            } => self.target_columns(&path, &listed, settable),
            ColumnSource::Using {
                left,
                right,
                listed,
                unknown,
            } => {
                if unknown {
                    self.incomplete = true;
                }
                if !right.is_empty() {
                    self.using_columns(&left, &right, &listed);
                }
            }
        }
    }

    /// The catalog columns of `rel` (cached per relation).
    fn rel_columns(
        &self,
        cache: &mut HashMap<RelRef, Option<Arc<[ColumnInfo]>>>,
        rel: &RelRef,
    ) -> Option<Arc<[ColumnInfo]>> {
        cache
            .entry(rel.clone())
            .or_insert_with(|| self.view().and_then(|v| v.columns(rel).found()))
            .clone()
    }

    fn scope_columns(&mut self) {
        let Some(visible) = self.det.visible.clone() else {
            self.incomplete = true;
            return;
        };
        let ctx = &self.det.ctx;
        let qualified = !ctx.qualifier.is_empty();
        let bonus_role = self.role_bonus(Role::Column);
        // How many visible items hold each column name (OnCollisions, SQL-COMPL-04 step 1).
        let mut counts: HashMap<Arc<str>, usize> = HashMap::new();
        for l in &visible.levels {
            for it in &l.items {
                if it.name_only {
                    continue;
                }
                if let Some(cols) = &it.columns {
                    for c in cols {
                        *counts.entry(self.col_key(&c.name)).or_default() += 1;
                    }
                }
            }
        }
        let mut cache = HashMap::new();
        for (li, l) in visible.levels.iter().enumerate() {
            if l.uncertain {
                self.incomplete = true;
            }
            let outer = l.depth > 0;
            if !qualified && l.depth == 0 {
                // The select aliases this clause sees as bare names (an input column of the
                // same name is offered once, as the column).
                for alias in &l.aliases {
                    let shadowed = l.items.iter().any(|it| {
                        it.columns.as_ref().is_some_and(|cs| {
                            cs.iter()
                                .any(|c| self.col_key(&c.name) == self.col_key(alias))
                        })
                    });
                    if shadowed {
                        continue;
                    }
                    let Some(insert) = self.render_name(alias, Position::Column) else {
                        continue;
                    };
                    if !self.push(Candidate {
                        label: alias.clone(),
                        kind: ItemKind::Column,
                        detail: msg("compl.detail.output-column", &[]),
                        bonus: bonus_role + 60,
                        insert,
                        defer: None,
                    }) {
                        return;
                    }
                }
            }
            for (ii, it) in l.items.iter().enumerate() {
                let take = match it.qualifier {
                    QualMatch::Yes => true,
                    QualMatch::Maybe => {
                        self.incomplete = true;
                        true
                    }
                    QualMatch::No => false,
                };
                if !take {
                    continue;
                }
                let Some(cols) = &it.columns else {
                    self.incomplete = true;
                    continue;
                };
                if it.columns_partial {
                    self.incomplete = true;
                }
                let owner: Arc<str> = it
                    .refname
                    .as_ref()
                    .map_or_else(|| Arc::from(""), |r| r.text.clone());
                for (ci, c) in cols.iter().enumerate() {
                    let info = c.catalog.as_ref().and_then(|(rel, col)| {
                        self.rel_columns(&mut cache, rel)
                            .and_then(|list| list.iter().find(|i| i.name == *col).cloned())
                    });
                    let mut bonus = bonus_role + if outer { 30 } else { 60 };
                    if ctx.clause == Clause::Where && info.as_ref().is_some_and(|i| !i.nullable) {
                        bonus += 5;
                    }
                    if ctx.clause == Clause::Select
                        && !self.det.mentioned_columns.iter().any(|m| {
                            ident_eq(
                                self.d,
                                m,
                                &Ident {
                                    text: c.name.clone(),
                                    quoted: true,
                                },
                            )
                        })
                    {
                        bonus += 5;
                    }
                    // ## m5-t33b: the table policy and the re-resolution at the caret
                    // (SQL-COMPL-04 steps 1 and 4) are rendered for the kept items only; one
                    // that cannot be re-proven is marked `-unverified`, one no text names is
                    // dropped ([`render_deferred`]).
                    let collides = counts.get(&self.col_key(&c.name)).copied().unwrap_or(0) > 1;
                    let code = if outer {
                        "compl.detail.outer-column"
                    } else {
                        "compl.detail.column"
                    };
                    if !self.push(Candidate {
                        label: c.name.clone(),
                        kind: ItemKind::Column,
                        detail: msg(code, &[&owner]),
                        bonus,
                        insert: self.plain(c.name.to_string()),
                        defer: Some(Deferred::Column {
                            level: li,
                            item: ii,
                            column: ci,
                            collides,
                        }),
                    }) {
                        return;
                    }
                }
            }
        }
        if visible.levels.is_empty() {
            self.incomplete = true;
        }
    }

    /// A column name's comparison key (the dialect's stored-name rule; exact otherwise).
    fn col_key(&self, name: &Name) -> Arc<str> {
        match FoldRule::for_names(self.d, &self.ident, NameClass::Column) {
            Some(rule) => Arc::from(rule.key(name).as_str()),
            None => name.clone(),
        }
    }

    /// The relation `path` names and its catalog columns.
    fn columns_of_path(&mut self, path: &[NamePart]) -> Option<(RelRef, Arc<[ColumnInfo]>)> {
        let Some(l) = self.lookup() else {
            self.incomplete = true;
            return None;
        };
        let rel = match l.relation(path) {
            Lookup::Found(hit) => hit.info.name,
            Lookup::Unknown(_) => {
                self.incomplete = true;
                return None;
            }
            Lookup::Missing(_) => return None,
        };
        match l.columns(&rel) {
            Lookup::Found(cols) => Some((rel, cols)),
            Lookup::Unknown(_) => {
                self.incomplete = true;
                None
            }
            Lookup::Missing(_) => None,
        }
    }

    fn is_listed(&self, name: &Name, listed: &[NamePart]) -> bool {
        listed.iter().any(|l| {
            ident_eq(
                self.d,
                &Ident {
                    text: name.clone(),
                    quoted: true,
                },
                l,
            )
        })
    }

    /// `INSERT INTO t (`, `UPDATE t SET`, `ALTER TABLE t … COLUMN`: one relation's columns.
    fn target_columns(&mut self, path: &[NamePart], listed: &[NamePart], settable: bool) {
        let Some((rel, cols)) = self.columns_of_path(path) else {
            return;
        };
        let bonus = self.role_bonus(Role::Column) + 60;
        for c in cols.iter() {
            if self.is_listed(&c.name, listed) {
                continue;
            }
            if settable
                && (c.identity == Some(IdentityKind::Always)
                    || matches!(
                        c.generated,
                        Some(GeneratedKind::Stored | GeneratedKind::Virtual)
                    ))
            {
                continue;
            }
            let Some(insert) = self.render_name(&c.name, Position::Column) else {
                continue;
            };
            if !self.push(Candidate {
                label: c.name.clone(),
                kind: ItemKind::Column,
                detail: msg("compl.detail.column", &[&rel.name]),
                bonus,
                insert,
                defer: None,
            }) {
                return;
            }
        }
    }

    /// `JOIN … USING (`: the names the joined relation shares with the left operand.
    fn using_columns(&mut self, left: &[Vec<NamePart>], right: &[NamePart], listed: &[NamePart]) {
        let Some((rrel, rcols)) = self.columns_of_path(right) else {
            return;
        };
        let mut lcols: Vec<Arc<[ColumnInfo]>> = Vec::new();
        for p in left {
            match self.columns_of_path(p) {
                Some((_, c)) => lcols.push(c),
                None => {
                    self.incomplete = true;
                    return;
                }
            }
        }
        let bonus = self.role_bonus(Role::Column) + 60;
        for c in rcols.iter() {
            if self.is_listed(&c.name, listed) {
                continue;
            }
            let k = self.col_key(&c.name);
            let shared = lcols
                .iter()
                .any(|cols| cols.iter().any(|lc| self.col_key(&lc.name) == k));
            if !shared {
                continue;
            }
            let Some(insert) = self.render_name(&c.name, Position::Column) else {
                continue;
            };
            if !self.push(Candidate {
                label: c.name.clone(),
                kind: ItemKind::Column,
                detail: msg("compl.detail.column", &[&rrel.name]),
                bonus,
                insert,
                defer: None,
            }) {
                return;
            }
        }
    }

    // --- functions and types -----------------------------------------------------------------

    /// The routines of the search path (`set_returning` in a FROM item).
    /// The routines of the search path, or of the schema written as the qualifier
    /// (`public.my┃`, `FROM public.ge┃`); `set_returning` in a FROM item.
    fn functions(&mut self, set_returning: bool) {
        let schemas: Vec<IdentKey> = match self.det.ctx.qualifier.as_slice() {
            [] => Vec::new(),
            [s] => match match_key(self.d, &self.ident, &s.text, s.quoted, NameClass::Schema) {
                Ok(k) => vec![k],
                Err(_) => {
                    self.incomplete = true;
                    return;
                }
            },
            _ => return,
        };
        let Some(view) = self.listing() else {
            return;
        };
        let path = match self.search_path() {
            Lookup::Found(p) => p,
            _ if !schemas.is_empty() => Arc::from([]),
            // ## m5-t38 (named lines): a built-in is called by its own name whatever the search
            // path (a MySQL console with no database chosen); the stored routines need the
            // path, so none is listed and the list stays incomplete.
            _ => {
                self.incomplete = true;
                Arc::from([])
            }
        };
        let unqualified = schemas.is_empty();
        let keys: Vec<IdentKey> = if unqualified {
            path.iter()
                .filter(|e| !e.relations_only)
                .map(|e| e.schema.clone())
                .collect()
        } else {
            schemas
        };
        let bonus_role = self.role_bonus(Role::Function);
        // ## m5-t34: an unqualified name may call a curated built-in (MySQL, MariaDB, SQLite;
        // PostgreSQL's are `pg_catalog`'s, on the search path). On MySQL/MariaDB the built-in
        // wins an unqualified call, so a stored routine of a built-in's name is not offered
        // bare (M4's snapshots also list the built-in names in every schema).
        let routine_rule = FoldRule::for_names(self.d, &self.ident, NameClass::Routine);
        let rkey = |n: &Name| -> Arc<str> {
            match routine_rule {
                Some(r) => Arc::from(r.key(n).as_str()),
                None => n.clone(),
            }
        };
        let mut builtin_names: HashSet<Arc<str>> = HashSet::new();
        if unqualified {
            match super::functions::builtins(self.det) {
                Lookup::Found(rows) => {
                    let rows: Vec<&FnSig> = rows
                        .iter()
                        .filter(|f| f.kind != FnKind::Procedure)
                        .filter(|f| !set_returning || f.returns_set)
                        .collect();
                    for group in group_by_name(&rows, &rkey) {
                        builtin_names.insert(rkey(&group[0].name));
                        // A built-in is called by its own spelling, never quoted: a quoted
                        // name is a stored routine's (MySQL `ROW_NUMBER` is reserved, and
                        // `ROW_NUMBER()` is still the built-in). Behind an opened quote none
                        // is offered. ## m5-t34-fr1: one newer than the known server is not.
                        if self.det.ctx.quote.is_some()
                            || !super::functions::available(&self.det.dialect, &group[0].name)
                        {
                            continue;
                        }
                        if !self.push_builtin(&group, bonus_role) {
                            return;
                        }
                    }
                }
                Lookup::Unknown(_) => self.incomplete = true,
                Lookup::Missing(_) => {}
            }
        }
        let shadows = matches!(self.d, DialectId::MySql | DialectId::MariaDb) && unqualified;
        for key in keys {
            match view.functions_in(&key) {
                Lookup::Found(list) => {
                    let rows: Vec<&FnSig> = list
                        .iter()
                        .filter(|f| f.kind != FnKind::Procedure)
                        .filter(|f| !set_returning || f.returns_set)
                        .filter(|f| !(shadows && builtin_names.contains(&rkey(&f.name))))
                        .collect();
                    for group in group_by_name(&rows, &rkey) {
                        let f = group[0];
                        // ## m5-t34-fr1 (I7): a MySQL/MariaDB snapshot row without a schema is
                        // a built-in the curated core does not hold (`CHAR`, `INSERT`,
                        // `UTC_DATE`): its own spelling, unquoted, once.
                        if shadows && f.schema.is_empty() {
                            if self.det.ctx.quote.is_none()
                                && builtin_names.insert(rkey(&f.name))
                                && !self.push_builtin(&group, bonus_role)
                            {
                                return;
                            }
                            continue;
                        }
                        // ## m5-t34-fr2: after a qualifier (`hv.`) a schema-less built-in is
                        // not offered: a qualified call names a stored routine.
                        if !unqualified
                            && f.schema.is_empty()
                            && matches!(self.d, DialectId::MySql | DialectId::MariaDb)
                        {
                            continue;
                        }
                        let builtin = super::functions::pg_like(self.d)
                            && f.schema.eq_ignore_ascii_case("pg_catalog");
                        // ## m5-t33b: SQL-COMPL-04 (quoting, the schema policy, the call shape).
                        let target = Target::Function {
                            group: &group,
                            builtin,
                        };
                        let Some(insert) = render_insertion(self.det, target).text() else {
                            continue;
                        };
                        if !self.push(Candidate {
                            label: f.name.clone(),
                            kind: ItemKind::Function,
                            detail: msg("compl.detail.function", &[&f.schema]),
                            bonus: bonus_role + self.schema_bonus(&f.schema, &path),
                            insert,
                            defer: None,
                        }) {
                            return;
                        }
                    }
                }
                Lookup::Unknown(_) => {
                    self.incomplete = true;
                    // ## m5-t34: PostgreSQL's `pg_catalog` not loaded: its curated built-ins
                    // (names, kinds, the window flag) are offered, and the list stays
                    // incomplete (the rest of `pg_catalog` is not known).
                    if unqualified
                        && key.as_str() == "pg_catalog"
                        && super::functions::pg_like(self.d)
                    {
                        let rows = super::functions::pg_curated_sigs(self.d);
                        let rows: Vec<&FnSig> = rows
                            .iter()
                            .filter(|f| f.kind != FnKind::Procedure)
                            .filter(|f| !set_returning || f.returns_set)
                            .collect();
                        for group in group_by_name(&rows, &rkey) {
                            if self.det.ctx.quote.is_some() {
                                break;
                            }
                            if !self.push_builtin(&group, bonus_role) {
                                return;
                            }
                        }
                    }
                }
                Lookup::Missing(_) => {}
            }
        }
    }

    /// ## m5-t34: a built-in's item: its own spelling (never quoted), the built-in detail.
    fn push_builtin(&mut self, group: &[&FnSig], bonus: i32) -> bool {
        // ## m5-t33b: the call shape through `render_insertion` (a built-in is never qualified
        // or quoted; `OVER` in the configured keyword case).
        let target = Target::Function {
            group,
            builtin: true,
        };
        let Some(insert) = render_insertion(self.det, target).text() else {
            return true;
        };
        self.push(Candidate {
            label: group[0].name.clone(),
            kind: ItemKind::Function,
            detail: msg("compl.detail.builtin-function", &[]),
            bonus,
            insert,
            defer: None,
        })
    }

    fn types(&mut self) {
        let Some(view) = self.listing() else {
            return;
        };
        let path = match self.search_path() {
            Lookup::Found(p) => p,
            _ => {
                self.incomplete = true;
                return;
            }
        };
        let schemas: Vec<IdentKey> = match self.det.ctx.qualifier.as_slice() {
            [] => path.iter().map(|e| e.schema.clone()).collect(),
            [s] => match match_key(self.d, &self.ident, &s.text, s.quoted, NameClass::Schema) {
                Ok(k) => vec![k],
                Err(_) => {
                    self.incomplete = true;
                    return;
                }
            },
            _ => return,
        };
        let bonus_role = self.role_bonus(Role::Type);
        for key in schemas {
            let schema_name: Name = Arc::from(key.as_str());
            match view.types(&key) {
                Lookup::Found(list) => {
                    for t in list.iter() {
                        let Some(insert) = self.render_name(&t.name, Position::Relation) else {
                            continue;
                        };
                        if !self.push(Candidate {
                            label: t.name.clone(),
                            kind: ItemKind::Type,
                            detail: msg("compl.detail.type", &[&schema_name]),
                            bonus: bonus_role + self.schema_bonus(&schema_name, &path),
                            insert,
                            defer: None,
                        }) {
                            return;
                        }
                    }
                }
                Lookup::Unknown(_) => self.incomplete = true,
                Lookup::Missing(_) => {}
            }
        }
    }

    // --- settings, pragmas, enum labels, aliases, keywords ----------------------------------

    fn settings(&mut self) {
        let Some(view) = self.listing() else {
            return;
        };
        let bonus = self.role_bonus(Role::Setting);
        match view.settings() {
            Lookup::Found(list) => {
                for s in list.iter() {
                    if !self.push(Candidate {
                        label: s.name.clone(),
                        kind: ItemKind::Setting,
                        detail: msg("compl.detail.setting", &[]),
                        bonus,
                        insert: self.plain(s.name.to_string()),
                        defer: None,
                    }) {
                        return;
                    }
                }
            }
            Lookup::Unknown(_) => self.incomplete = true,
            Lookup::Missing(_) => {}
        }
    }

    fn pragmas(&mut self) {
        let bonus = self.role_bonus(Role::Pragma);
        for p in SQLITE_PRAGMAS {
            if !self.push(Candidate {
                label: Arc::from(p),
                kind: ItemKind::Setting,
                detail: msg("compl.detail.pragma", &[]),
                bonus,
                insert: self.plain(p.to_owned()),
                defer: None,
            }) {
                return;
            }
        }
    }

    /// The labels of the enum the string is compared with (`col = '┃'`).
    fn enum_labels(&mut self) -> Result<(), Cancelled> {
        if let Some((table, col)) = self.det.ctx.enum_target.clone() {
            // An assignment: the target relation's column, by name or by position.
            let Some((rel, cols)) = self.columns_of_path(&table) else {
                return Ok(());
            };
            let info = match &col {
                EnumTarget::Name(n) => cols
                    .iter()
                    .find(|c| {
                        ident_eq(
                            self.d,
                            &Ident {
                                text: c.name.clone(),
                                quoted: true,
                            },
                            n,
                        )
                    })
                    .cloned(),
                EnumTarget::Ordinal(i) => cols.get(*i).cloned(),
            };
            let Some(info) = info else {
                return Ok(());
            };
            return self.enum_labels_of_column(&rel, &info);
        }
        let Some(col_range) = self.det.ctx.enum_column else {
            return Ok(());
        };
        let Some((idx, _)) = self.det.ctx.stmt else {
            return Ok(());
        };
        // Fix round 1 (I4): whatever is not known (the column's resolution, its catalog
        // entry, its type) makes the answer incomplete; only a certain non-enum or a certain
        // miss is an empty, complete one. The type is read through `listing`, so the labels
        // are unverified after an unread effect.
        let names = self.a.names(self.file, idx)?;
        let Some(hit) = names.iter().find(|n| col_range.contains_range(n.range)) else {
            self.incomplete = true;
            return Ok(());
        };
        let res = match &hit.resolution {
            Lookup::Found(res) => res,
            Lookup::Missing(_) => return Ok(()),
            Lookup::Unknown(_) => {
                self.incomplete = true;
                return Ok(());
            }
        };
        let Resolved::Column { rel, column } = &res.target else {
            self.incomplete = true;
            return Ok(());
        };
        let Some(view) = self.listing() else {
            return Ok(());
        };
        let info = match view.columns(rel) {
            Lookup::Found(cs) => cs.iter().find(|c| c.name == *column).cloned(),
            _ => None,
        };
        let Some(info) = info else {
            self.incomplete = true;
            return Ok(());
        };
        let rel = rel.clone();
        self.enum_labels_of_column(&rel, &info)
    }

    /// The labels of `info`'s type, when it is an enum (incomplete when that is not known).
    fn enum_labels_of_column(&mut self, rel: &RelRef, info: &ColumnInfo) -> Result<(), Cancelled> {
        let Some(view) = self.listing() else {
            return Ok(());
        };
        let path = match self.search_path() {
            Lookup::Found(p) => p,
            _ => Arc::from([]),
        };
        let labels = match enum_labels_of(&*view, self.d, &self.ident, rel, &info.type_name, &path)
        {
            EnumAnswer::Labels(l) => l,
            EnumAnswer::NotEnum => return Ok(()),
            EnumAnswer::Unknown => {
                self.incomplete = true;
                return Ok(());
            }
        };
        let q = self.det.ctx.quote.unwrap_or('\'');
        let bonus = self.role_bonus(Role::EnumLabel);
        for l in labels.iter() {
            let Some(text) = escape_label(l, q, self.det.ctx.string_backslash) else {
                // Not spellable without knowing the session's backslash mode.
                self.incomplete = true;
                continue;
            };
            if !self.push(Candidate {
                label: l.clone(),
                kind: ItemKind::Value,
                detail: msg("compl.detail.enum-label", &[&info.type_name]),
                bonus,
                insert: self.plain(text),
                defer: None,
            }) {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Alias names at an alias position (A8; SQL-COMPL-03's output).
    fn alias_names(&mut self) {
        let Some(path) = self.det.ctx.alias_for.clone() else {
            return;
        };
        let Some(name) = path.last() else { return };
        let schema = path.len().checked_sub(2).map(|i| path[i].text.clone());
        // ## m5-t33b: SQL-COMPL-03 (`generate_alias`) against the statement's names.
        if let Some(a) = super::insert::alias_suggestion(self.det, schema.as_deref(), name) {
            // One item: a cancellation it may see is answered after the provider.
            let _ = self.push(Candidate {
                label: Arc::from(a.as_str()),
                kind: ItemKind::Alias,
                detail: msg("compl.detail.alias", &[&name.text]),
                bonus: self.role_bonus(Role::Alias),
                insert: self.plain(a),
                defer: None,
            });
        }
    }

    fn keywords(&mut self) {
        let ctx = &self.det.ctx;
        let typed = !ctx.prefix.is_empty();
        let bonus = self.role_bonus(Role::Keyword) - if typed { 0 } else { 20 };
        for k in ctx.keywords.clone() {
            let label = keyword_text(k);
            // ## m5-t33b: `completion.keyword_case` (SQL-COMPL-04 step 5).
            let Some(insert) = render_insertion(self.det, Target::Keyword(label)).text() else {
                continue;
            };
            if !self.push(Candidate {
                label: Arc::from(label),
                kind: ItemKind::Keyword,
                detail: None,
                bonus,
                insert,
                defer: None,
            }) {
                return;
            }
        }
    }
}

/// The insertion of a kept candidate whose rendering was deferred (## m5-t33b: a catalog
/// relation or a scope column, SQL-COMPL-04's policies, re-resolution and escalation, and a
/// relation's alias), for the items the ranking keeps; `false` drops the item.
pub(crate) fn render_deferred(det: &Detected, c: &mut Candidate) -> bool {
    super::insert::render_deferred(det, c)
}

/// The enum labels of a column type: a catalog enum type (PostgreSQL, by its name in the
/// relation's schema or the search path) or MySQL's `enum('a','b')` / `set(…)` column type.
/// `label` as the text inside a string quoted with `q` (fix round 2): the quote doubled, and a
/// backslash doubled where it escapes; `None` where the session's backslash mode is not known
/// and the label holds a backslash (no spelling is right under both modes).
fn escape_label(label: &str, q: char, backslash: Option<bool>) -> Option<String> {
    let quoted = |s: &str| s.replace(q, &format!("{q}{q}"));
    match backslash {
        Some(false) => Some(quoted(label)),
        Some(true) => Some(quoted(&label.replace('\\', "\\\\"))),
        None if label.contains('\\') => None,
        None => Some(quoted(label)),
    }
}

/// What a column type says about enum labels.
enum EnumAnswer {
    Labels(Arc<[Name]>),
    /// Certainly not an enum (a built-in type, a catalog type of another kind).
    NotEnum,
    Unknown,
}

/// PostgreSQL's and MySQL's built-in type names (without modifiers or array brackets): never
/// enums, whatever `pg_catalog` says.
const BUILTIN_TYPES: [&str; 40] = [
    "bigint",
    "int8",
    "integer",
    "int",
    "int4",
    "smallint",
    "int2",
    "tinyint",
    "mediumint",
    "numeric",
    "decimal",
    "real",
    "float4",
    "double precision",
    "float8",
    "double",
    "float",
    "boolean",
    "bool",
    "text",
    "varchar",
    "character varying",
    "char",
    "character",
    "bpchar",
    "bytea",
    "blob",
    "date",
    "time",
    "timestamp",
    "timestamp with time zone",
    "timestamptz",
    "timestamp without time zone",
    "interval",
    "uuid",
    "json",
    "jsonb",
    "binary",
    "varbinary",
    "datetime",
];

fn enum_labels_of(
    view: &dyn CatalogView,
    d: DialectId,
    ident: &IdentCtx,
    rel: &RelRef,
    type_name: &str,
    path: &[SearchPathEntry],
) -> EnumAnswer {
    let lower = type_name.trim().to_ascii_lowercase();
    let base = lower
        .split('(')
        .next()
        .unwrap_or("")
        .trim_end_matches("[]")
        .trim();
    if BUILTIN_TYPES.contains(&base) || lower.ends_with("[]") {
        return EnumAnswer::NotEnum;
    }
    if matches!(d, DialectId::MySql | DialectId::MariaDb) {
        if !(lower.starts_with("enum(") || lower.starts_with("set(")) {
            return EnumAnswer::NotEnum;
        }
        let (Some(open), Some(close)) = (type_name.find('('), type_name.rfind(')')) else {
            return EnumAnswer::Unknown;
        };
        let Some(body) = type_name.get(open + 1..close) else {
            return EnumAnswer::Unknown;
        };
        let mut labels: Vec<Name> = Vec::new();
        let mut cur = String::new();
        let mut in_q = false;
        let mut chars = body.chars().peekable();
        while let Some(c) = chars.next() {
            match (in_q, c) {
                (false, '\'') => in_q = true,
                (true, '\'') if chars.peek() == Some(&'\'') => {
                    chars.next();
                    cur.push('\'');
                }
                // MySQL prints a label's backslash escaped in COLUMN_TYPE (`\\` for `\`).
                (true, '\\') => {
                    if let Some(n) = chars.next() {
                        cur.push(n);
                    }
                }
                (true, '\'') => {
                    in_q = false;
                    labels.push(Arc::from(std::mem::take(&mut cur)));
                }
                (true, c) => cur.push(c),
                _ => {}
            }
        }
        return EnumAnswer::Labels(labels.into());
    }
    let (schema, name) = match type_name.rsplit_once('.') {
        Some((s, n)) => (Some(s.trim_matches('"')), n.trim_matches('"')),
        None => (None, type_name.trim_matches('"')),
    };
    let Some(rule) = FoldRule::for_names(d, ident, NameClass::Schema) else {
        return EnumAnswer::Unknown;
    };
    // A qualified type in its schema; else the relation's schema, then the search path.
    let mut keys = vec![rule.key(&Arc::from(schema.unwrap_or(&rel.schema)))];
    if schema.is_none() {
        keys.extend(path.iter().map(|e| e.schema.clone()));
    }
    let mut unknown = false;
    for k in keys {
        match view.types(&k) {
            Lookup::Found(list) => {
                if let Some(t) = list.iter().find(|t| &*t.name == name) {
                    return match &t.kind {
                        TypeKind::Enum { labels } => EnumAnswer::Labels(labels.clone()),
                        _ => EnumAnswer::NotEnum,
                    };
                }
            }
            Lookup::Unknown(_) => unknown = true,
            Lookup::Missing(_) => {}
        }
    }
    if unknown {
        EnumAnswer::Unknown
    } else {
        EnumAnswer::NotEnum
    }
}
