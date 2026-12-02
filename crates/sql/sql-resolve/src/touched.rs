//! The objects a statement touches (SQL-RES-05 over the own tree; Task 22; M8 A4 through the
//! facade), for object-level authorization, AI tool policy, audit and masking.
//!
//! **Every node is visited** (`sql_syntax::visit::walk`, iterative pre-order: no node kind is
//! skipped, the CVE-2026-85620 lesson): each `QUALIFIED_NAME` is classified by where it stands
//! (a relation read or written, a DDL target, a function called, a sequence advanced, a column, a
//! type or a setting); a name in a position this module does not know is recorded as a read and
//! makes the list incomplete. Write targets are what the statement may write: INSERT/REPLACE,
//! UPDATE (every table before `SET`), DELETE (every table after `FROM`, and MySQL's named
//! targets), MERGE, TRUNCATE, `COPY … FROM`, `LOAD DATA`, `SELECT … INTO`, `CREATE TABLE … AS`,
//! `REFRESH MATERIALIZED VIEW`, MariaDB `NEXT VALUE FOR`, `LOCK`, and every table of a query
//! with a locking clause (`FOR UPDATE` needs the UPDATE privilege). Data-modifying CTEs, `COPY
//! (DELETE … RETURNING …)`, `EXPLAIN` bodies and routine, trigger and event bodies are walked
//! like any other subtree.
//!
//! **CTE names are scoped lexically** (no Task 21): a one-part name in a read position is a CTE
//! reference only when a `WITH` it is certainly visible from defines it (the main body sees every
//! CTE; a CTE body the earlier ones, and itself under `RECURSIVE`); a write target is never a
//! CTE. A doubtful case is a table (a superset).
//!
//! **Resolution** goes through the **pinned** session (never the text's own `SET`/`USE`) and the
//! catalog view: an unqualified relation walks the search path (the first `Found` wins only when
//! no earlier entry answered `Unknown`), a qualified one is probed (`Unknown(ServerDependent)`
//! where the server's rule is not pinned, R-M4-41). Without a catalog every object is `Unknown`.
//!
//! **Fail closed.** The list is incomplete ([`TouchedObjects::incomplete`]) when the statement
//! holds something unread (an error node, an opaque clause, an executable comment), dynamic SQL
//! (`DO`, `EXECUTE`, `PREPARE … FROM`), a cursor's query (`FETCH`), a name of four parts or more
//! (another server), or a statement that runs code over objects it does not name (`CREATE
//! EXTENSION`, `VACUUM`/`ANALYZE`/`REINDEX` of everything). PostgreSQL attribute notation (`t.f`,
//! `(x).f`) may call `f(t)` (T21 C1): it is a call unless the catalog proves `f` a column.
//! `calls` lists the calls written in the statement; a caller treats every function it has not
//! vetted as touching anything (its body, dynamic SQL in its arguments), and stored code that
//! runs implicitly (triggers, defaults, checks, index expressions, view bodies, rules) is not
//! listed.

use std::sync::Arc;

use sql_catalog::CatalogView;
use sql_catalog::lookup::{Lookup, UnknownReason};
use sql_catalog::overlay::probe_relation;
use sql_catalog::types::RelRef;
use sql_dialect::{DialectCtx, DialectId};
use sql_ident::key::{NameClass, match_key};
use sql_ident::{Ident, QualifiedName};
use sql_syntax::ast::{self, AstNode, Stmt};
use sql_syntax::visit::{Visit, Walk, walk};
use sql_syntax::{NodeOrToken, SyntaxKind as K, SyntaxNode, TextRange, TextSize};

use crate::context::PinnedSession;
use crate::effects::syn;
use crate::effects::{explain_executes, mysql_like, pg_like, pg_rule};

/// How an object is touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TouchedAccess {
    /// Its rows (or metadata) are read.
    Read,
    /// Its rows (or a sequence's value) may be written, or it is locked for writing.
    Write,
    /// It is created, altered, dropped, renamed, granted on or maintained.
    Ddl,
    /// It is called.
    Call,
}

/// What kind of object a name denotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TouchedKind {
    /// A table, view, materialized view or foreign table.
    Relation,
    Function,
    Procedure,
    Sequence,
    Schema,
    Type,
    /// A trigger, an event, an operator, … (DDL targets only).
    Other,
}

/// One touched object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TouchedObject {
    pub access: TouchedAccess,
    pub kind: TouchedKind,
    /// The name as written, outermost part first, quotes undone (byte-exact).
    pub name: QualifiedName,
    /// The catalog object it names through the pinned session (`schema`, exact `name`; for a
    /// function, its schema and name): `Unknown` without a catalog, through an unknown search
    /// path, or where the server's rule for the text is not pinned.
    pub resolved: Lookup<RelRef>,
    /// Where it is written in the statement's text.
    pub range: TextRange,
    /// `false` for a PostgreSQL attribute-notation call (`t.f`, `(x).f`) that may be a column
    /// or field instead.
    pub certain: bool,
}

/// The syntactic role of a column reference (masking input, ALG-MASK-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColumnRole {
    /// A select (or `RETURNING`) item that is the column itself.
    ProjectionDirect,
    /// Inside a select item's expression.
    ProjectionExpression,
    /// `WHERE`, `HAVING`, `FILTER`, a conflict target's `WHERE`.
    Predicate,
    /// `ON`, `USING`.
    Join,
    /// `GROUP BY`, `ORDER BY`, `PARTITION BY`, `DISTINCT ON`, a window.
    GroupOrder,
    /// The direct argument of `count(…)`.
    AggregateCount,
    /// The operand of `IS [NOT] NULL`, `ISNULL`, `NOTNULL`.
    NullTest,
    /// A column written: `SET` targets, an `INSERT` column list.
    WriteTarget,
    /// A value written: a `SET` value.
    WriteSource,
    Other,
}

/// One column reference (unresolved: the qualifier is as written, an alias or a table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TouchedColumn {
    /// The parts before the column, as written (empty when unqualified).
    pub qualifier: Vec<Ident>,
    /// The column; `None` for `*` (every column of the qualifier, or of every item).
    pub name: Option<Ident>,
    pub role: ColumnRole,
    pub range: TextRange,
}

/// Why a touched-object list may miss objects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum IncompleteWhy {
    /// The statement was not read (the default of [`TouchedObjects::unknown`]).
    NotRead,
    /// It does not parse (Strict), or holds a node the parser could not read.
    Unparsed,
    /// A parse limit was hit.
    TooComplex,
    /// The splitter cannot tell where it ends.
    AmbiguousBoundary,
    /// Dynamic SQL: `DO`, `EXECUTE`, `PREPARE … FROM`.
    DynamicSql,
    /// A cursor's query (`FETCH`, `MOVE`) declared elsewhere.
    CursorQuery,
    /// A statement or clause whose contents are opaque to the tree (an admin statement's
    /// arguments, a PostgreSQL partition bound, an exclusion constraint, …), or an unknown
    /// statement.
    Opaque,
    /// A name in a position this module does not classify (recorded as a read).
    UnmodelledName,
    /// A name of four parts or more: another server.
    RemoteName,
    /// A MySQL/MariaDB executable comment: the server runs text the tree does not hold.
    ExecutableComment,
    /// It runs code over objects it does not name (`CREATE EXTENSION`, `VACUUM`, `ANALYZE`,
    /// `REINDEX` of everything, a SQLite `PRAGMA`).
    ImplicitObjects,
    /// An earlier statement of the same text changed the session or the catalog: names are not
    /// resolved through the pinned session.
    ContextChanged,
}

/// One reason a list is incomplete, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Incomplete {
    pub why: IncompleteWhy,
    pub range: Option<TextRange>,
}

/// The objects one statement touches. There is no `Default`: an empty, complete list is a
/// claim only a reading of a statement may make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TouchedObjects {
    /// Every object, in text order (one entry per occurrence and access).
    pub objects: Vec<TouchedObject>,
    pub columns: Vec<TouchedColumn>,
    /// Why the list may miss objects; empty when it is complete.
    pub incomplete: Vec<Incomplete>,
    /// A statement that writes or defines objects reads others (`INSERT … SELECT`, `UPDATE …
    /// FROM`, `CREATE TABLE … AS`); `true` where that cannot be ruled out.
    pub reads_other_tables_in_write: bool,
    /// An `EXPLAIN` that does not run its statement: the objects are the planned statement's,
    /// none of them is read or written.
    pub explain_only: bool,
    /// It reads or writes outside the database: a server or client file (`COPY … 'file'`,
    /// `INTO OUTFILE`, `LOAD DATA`, `ATTACH`, `VACUUM INTO`) or a program (`COPY … PROGRAM`).
    pub external: bool,
}

impl TouchedObjects {
    /// A statement nobody read: incomplete, never "touches nothing".
    pub fn unknown() -> TouchedObjects {
        TouchedObjects::unknown_because(IncompleteWhy::NotRead, None)
    }

    /// An unread statement, with why.
    pub fn unknown_because(why: IncompleteWhy, range: Option<TextRange>) -> TouchedObjects {
        TouchedObjects {
            objects: Vec::new(),
            columns: Vec::new(),
            incomplete: vec![Incomplete { why, range }],
            reads_other_tables_in_write: true,
            explain_only: false,
            external: false,
        }
    }

    /// Whether the list holds every object the statement names.
    pub fn is_complete(&self) -> bool {
        self.incomplete.is_empty()
    }

    fn with(&self, access: TouchedAccess) -> impl Iterator<Item = &TouchedObject> {
        self.objects.iter().filter(move |o| o.access == access)
    }

    /// The objects read.
    pub fn reads(&self) -> impl Iterator<Item = &TouchedObject> {
        self.with(TouchedAccess::Read)
    }

    /// The objects written.
    pub fn writes(&self) -> impl Iterator<Item = &TouchedObject> {
        self.with(TouchedAccess::Write)
    }

    /// The objects called.
    pub fn calls(&self) -> impl Iterator<Item = &TouchedObject> {
        self.with(TouchedAccess::Call)
    }

    /// The objects defined, altered or dropped.
    pub fn ddl(&self) -> impl Iterator<Item = &TouchedObject> {
        self.with(TouchedAccess::Ddl)
    }

    /// The objects that did not resolve to a catalog object (`Missing` or `Unknown`).
    pub fn unresolved(&self) -> impl Iterator<Item = &TouchedObject> {
        self.objects
            .iter()
            .filter(|o| !matches!(o.resolved, Lookup::Found(_)))
    }

    /// The same list with every range moved by `by` (a statement's start in a larger text).
    pub fn shifted(mut self, by: TextSize) -> TouchedObjects {
        for o in &mut self.objects {
            o.range += by;
        }
        for c in &mut self.columns {
            c.range += by;
        }
        for i in &mut self.incomplete {
            if let Some(r) = &mut i.range {
                *r += by;
            }
        }
        self
    }
}

/// The objects `stmt` touches, resolved through `pinned` and `cat`.
pub fn touched_objects(
    stmt: &Stmt,
    d: &DialectCtx,
    pinned: &PinnedSession,
    cat: Option<&dyn CatalogView>,
) -> TouchedObjects {
    touched_in(stmt.syntax(), d, pinned, cat, false)
}

/// [`touched_objects`]; `context_changed`: an earlier statement of the same text changed the
/// session or the catalog, so nothing resolves through `pinned` (the facade).
pub(crate) fn touched_in(
    stmt: &SyntaxNode,
    d: &DialectCtx,
    pinned: &PinnedSession,
    cat: Option<&dyn CatalogView>,
    context_changed: bool,
) -> TouchedObjects {
    let mut w = Walker {
        d,
        pinned,
        cat: if context_changed { None } else { cat },
        out: TouchedObjects {
            objects: Vec::new(),
            columns: Vec::new(),
            incomplete: Vec::new(),
            reads_other_tables_in_write: false,
            explain_only: false,
            external: false,
        },
    };
    if context_changed {
        w.incomplete(IncompleteWhy::ContextChanged, None);
    }
    if !Stmt::can_cast(stmt.kind()) {
        w.incomplete(IncompleteWhy::Unparsed, Some(stmt.text_range()));
    }
    if stmt.kind() == K::EXPLAIN_STMT
        && stmt.children().any(|c| Stmt::can_cast(c.kind()))
        && explain_executes(d, stmt) == Some(false)
    {
        w.out.explain_only = true;
    }
    walk(&mut w, stmt);
    w.tokens(stmt);
    w.finish()
}

struct Walker<'a> {
    d: &'a DialectCtx,
    pinned: &'a PinnedSession,
    cat: Option<&'a dyn CatalogView>,
    out: TouchedObjects,
}

/// What a qualified name in a position denotes.
enum Role {
    /// A relation; `cte`: a one-part name here may be a CTE reference.
    Relation { access: TouchedAccess, cte: bool },
    /// An object of `kind` touched with `access` (no catalog lookup but functions').
    Object(TouchedAccess, TouchedKind),
    /// A column written (`SET a = …`).
    WriteColumn,
    /// Not an object (a column reference, a type, a collation, a setting, an alias list).
    Ignore,
    /// A position this module does not classify.
    Unmodelled,
}

impl Walker<'_> {
    fn dialect(&self) -> DialectId {
        self.d.id
    }

    fn incomplete(&mut self, why: IncompleteWhy, range: Option<TextRange>) {
        let i = Incomplete { why, range };
        if !self.out.incomplete.contains(&i) {
            self.out.incomplete.push(i);
        }
    }

    fn finish(mut self) -> TouchedObjects {
        self.out.reads_other_tables_in_write = self.reads_other();
        // Text order (a node's own names are recorded before its children's).
        self.out.objects.sort_by_key(|o| o.range.start());
        self.out.columns.sort_by_key(|c| c.range.start());
        self.out
    }

    /// Whether a statement that writes or defines objects reads a relation that is not one of
    /// them (`true` where that cannot be ruled out).
    fn reads_other(&self) -> bool {
        let targets: Vec<&TouchedObject> = self
            .out
            .objects
            .iter()
            .filter(|o| matches!(o.access, TouchedAccess::Write | TouchedAccess::Ddl))
            .collect();
        if targets.is_empty() {
            return false;
        }
        self.out
            .objects
            .iter()
            .filter(|o| o.access == TouchedAccess::Read && o.kind == TouchedKind::Relation)
            .any(|r| !targets.iter().any(|t| self.same_object(r, t)))
    }

    fn same_object(&self, a: &TouchedObject, b: &TouchedObject) -> bool {
        if let (Lookup::Found(x), Lookup::Found(y)) = (&a.resolved, &b.resolved) {
            return x == y;
        }
        let fold = |i: &Ident| -> Arc<str> {
            if pg_like(self.dialect()) {
                sql_ident::fold(self.dialect(), &i.text, i.quoted)
            } else {
                i.text.clone()
            }
        };
        a.name.parts.len() == b.name.parts.len()
            && a.name
                .parts
                .iter()
                .zip(b.name.parts.iter())
                .all(|(x, y)| fold(x) == fold(y))
    }

    /// Token-level checks: executable comments and lexer errors.
    fn tokens(&mut self, stmt: &SyntaxNode) {
        let mysql = mysql_like(self.dialect());
        for t in stmt
            .descendants_with_tokens()
            .filter_map(NodeOrToken::into_token)
        {
            match t.kind() {
                K::EXECUTABLE_COMMENT if mysql => {
                    self.incomplete(IncompleteWhy::ExecutableComment, Some(t.text_range()));
                }
                K::UNKNOWN => self.incomplete(IncompleteWhy::Unparsed, Some(t.text_range())),
                _ => {}
            }
        }
    }

    fn push(
        &mut self,
        access: TouchedAccess,
        kind: TouchedKind,
        parts: Vec<Ident>,
        resolved: Lookup<RelRef>,
        range: TextRange,
        certain: bool,
    ) {
        if parts.len() >= 4 {
            self.incomplete(IncompleteWhy::RemoteName, Some(range));
        }
        self.out.objects.push(TouchedObject {
            access,
            kind,
            name: QualifiedName {
                parts: parts.into_iter().collect(),
            },
            resolved,
            range,
            certain,
        });
    }

    // --------------------------------------------------------------------------------------
    // Names by position.

    fn role(&self, qn: &SyntaxNode) -> Role {
        use TouchedAccess::{Call, Ddl, Read, Write};
        let Some(parent) = qn.parent() else {
            return Role::Unmodelled;
        };
        let rel = |access, cte| Role::Relation { access, cte };
        match parent.kind() {
            K::TABLE_REF => {
                let access = table_ref_access(&parent);
                rel(access, access == Read)
            }
            K::TABLE_STMT => rel(Read, true),
            K::INSERT_STMT | K::MERGE_STMT | K::TRUNCATE_STMT | K::LOAD_DATA_STMT => {
                rel(Write, false)
            }
            K::INTO_TABLE => rel(Write, false),
            K::DELETE_TARGETS => rel(Write, false),
            K::REFRESH_MATVIEW_STMT => rel(Write, false),
            K::COPY_STMT => {
                if syn::has_word(&parent, &["FROM"]) {
                    rel(Write, false)
                } else {
                    rel(Read, false)
                }
            }
            K::HANDLER_STMT | K::SHOW_STMT | K::SHOW_FROM | K::LIKE_TABLE => rel(Read, false),
            // `DESCRIBE t`.
            K::EXPLAIN_STMT => rel(Read, false),
            K::CREATE_TABLE_STMT => {
                if syn::child(&parent, K::CREATE_TABLE_AS).is_some() {
                    rel(Write, false)
                } else {
                    rel(Ddl, false)
                }
            }
            K::CREATE_VIEW_STMT
            | K::CREATE_INDEX_STMT
            | K::CREATE_POLICY_STMT
            | K::CREATE_VIRTUAL_TABLE_STMT
            | K::ALTER_TABLE_STMT
            | K::RENAME_TABLE
            | K::PARTITION_OF
            | K::INHERITS_CLAUSE
            | K::FOREIGN_KEY_CLAUSE
            | K::VACUUM_TARGET
            | K::ANALYZE_STMT
            | K::REINDEX_STMT
            | K::RENAME_PAIR => rel(Ddl, false),
            K::CREATE_TRIGGER_STMT => {
                // The trigger's own name first, then `ON table` and `FROM table`.
                let first = syn::child(&parent, K::QUALIFIED_NAME).as_ref() == Some(qn);
                if first {
                    Role::Object(Ddl, TouchedKind::Other)
                } else {
                    rel(Ddl, false)
                }
            }
            K::CREATE_FUNCTION_STMT => Role::Object(Ddl, TouchedKind::Function),
            K::CREATE_PROCEDURE_STMT => Role::Object(Ddl, TouchedKind::Procedure),
            K::CREATE_SEQUENCE_STMT | K::ALTER_SEQUENCE_STMT => {
                Role::Object(Ddl, TouchedKind::Sequence)
            }
            // `OWNED BY t.c`.
            K::SEQUENCE_OPTION => Role::Object(Ddl, TouchedKind::Other),
            K::CREATE_TYPE_STMT | K::CREATE_DOMAIN_STMT => Role::Object(Ddl, TouchedKind::Type),
            K::CREATE_EVENT_STMT => Role::Object(Ddl, TouchedKind::Other),
            K::DROP_TARGET | K::DROP_STMT | K::ALTER_STMT | K::RENAME_STMT | K::COMMENT_STMT => {
                let owner = if parent.kind() == K::DROP_TARGET {
                    parent.parent()
                } else {
                    Some(parent.clone())
                };
                let kind = owner.as_ref().map_or(TouchedKind::Other, object_kind);
                if parent.kind() == K::DROP_TARGET && syn::child(&parent, K::PARAM_LIST).is_some() {
                    Role::Object(Ddl, TouchedKind::Function)
                } else if kind == TouchedKind::Relation {
                    rel(Ddl, false)
                } else {
                    Role::Object(Ddl, kind)
                }
            }
            K::GRANT_STMT | K::REVOKE_STMT => {
                let kind = grant_kind(&parent);
                if kind == TouchedKind::Relation {
                    rel(Ddl, false)
                } else {
                    Role::Object(Ddl, kind)
                }
            }
            K::LOCK_STMT => rel(Write, false),
            K::CALL_EXPR => Role::Object(Call, TouchedKind::Function),
            K::CALL_STMT => Role::Object(Call, TouchedKind::Procedure),
            K::NEXT_VALUE_EXPR => Role::Object(Write, TouchedKind::Sequence),
            K::SET_ITEM => Role::WriteColumn,
            // Not objects: columns (read in `visit_column_ref`), `*` qualifiers, types,
            // collations, settings, locking clause aliases, operator schemas (handled in
            // `visit_operator_name`), a pragma's name (the statement is incomplete anyway).
            K::COLUMN_REF
            | K::STAR
            | K::TYPE_REF
            | K::COLLATE_EXPR
            | K::COLLATE_CONSTRAINT
            | K::SET_ASSIGNMENT
            | K::RESET_STMT
            | K::LOCKING_CLAUSE
            | K::OPERATOR_NAME
            | K::PRAGMA_STMT => Role::Ignore,
            _ => Role::Unmodelled,
        }
    }

    fn name(&mut self, qn: &SyntaxNode) {
        let range = qn.text_range();
        let role = self.role(qn);
        let Some(parts) = syn::qualified(self.d, qn) else {
            // A name that cannot be read (PostgreSQL's `U&"…"`) could be anything.
            if !matches!(role, Role::Ignore) {
                self.incomplete(IncompleteWhy::Unparsed, Some(range));
            }
            return;
        };
        match role {
            Role::Relation { access, cte } => {
                if cte && parts.len() == 1 && self.is_cte_ref(qn, &parts[0]) {
                    return;
                }
                if parent_is(qn, K::DELETE_TARGETS) && parts.len() == 1 {
                    // MySQL `DELETE x FROM t AS x`: an alias of a table already written.
                    let level = qn.parent().and_then(|p| p.parent());
                    let aliased = level.is_some_and(|l| {
                        range_items(&l).iter().any(|i| {
                            syn::child(i, K::ALIAS).is_some()
                                && self.item_name(i).is_some_and(|n| n.text == parts[0].text)
                        })
                    });
                    if aliased {
                        return;
                    }
                }
                let resolved = self.resolve_relation(&parts);
                self.push(access, TouchedKind::Relation, parts, resolved, range, true);
                if access == TouchedAccess::Write && parent_is(qn, K::INTO_TABLE) {
                    // `SELECT … INTO t` also creates it.
                    let o = self.out.objects.last().cloned();
                    if let Some(mut o) = o {
                        o.access = TouchedAccess::Ddl;
                        self.out.objects.push(o);
                    }
                }
                if access == TouchedAccess::Write && parent_is(qn, K::CREATE_TABLE_STMT) {
                    let o = self.out.objects.last().cloned();
                    if let Some(mut o) = o {
                        o.access = TouchedAccess::Ddl;
                        self.out.objects.push(o);
                    }
                }
            }
            Role::Object(access, kind) => {
                let resolved = match kind {
                    TouchedKind::Function | TouchedKind::Procedure => self.resolve_function(&parts),
                    TouchedKind::Sequence | TouchedKind::Relation => self.resolve_relation(&parts),
                    _ => Lookup::Unknown(UnknownReason::NotLoaded),
                };
                self.push(access, kind, parts, resolved, range, true);
            }
            Role::WriteColumn => {
                let mut parts = parts;
                let name = parts.pop();
                self.out.columns.push(TouchedColumn {
                    qualifier: parts,
                    name,
                    role: ColumnRole::WriteTarget,
                    range,
                });
            }
            Role::Ignore => {}
            Role::Unmodelled => {
                self.incomplete(IncompleteWhy::UnmodelledName, Some(range));
                let resolved = self.resolve_relation(&parts);
                self.push(
                    TouchedAccess::Read,
                    TouchedKind::Relation,
                    parts,
                    resolved,
                    range,
                    false,
                );
            }
        }
    }

    /// Whether the one-part relation name at `qn` is a CTE certainly visible there.
    fn is_cte_ref(&self, qn: &SyntaxNode, name: &Ident) -> bool {
        let at = qn.text_range();
        let mut node = qn.clone();
        while let Some(parent) = node.parent() {
            if let Some(with) = syn::child(&parent, K::WITH_CLAUSE) {
                let recursive = syn::has_word(&with, &["RECURSIVE"]);
                let ctes: Vec<SyntaxNode> = syn::children(&with, K::COMMON_TABLE_EXPR).collect();
                let visible: &[SyntaxNode] = if node == with {
                    // Inside a CTE body: the earlier ones (and itself under RECURSIVE).
                    match ctes.iter().position(|c| c.text_range().contains_range(at)) {
                        Some(i) if recursive => &ctes[..=i],
                        Some(i) => &ctes[..i],
                        None => &[],
                    }
                } else {
                    &ctes
                };
                if visible.iter().any(|c| {
                    syn::child(c, K::NAME)
                        .and_then(|n| syn::ident_of(self.d, &n))
                        .is_some_and(|c| self.cte_name_eq(&c, name))
                }) {
                    return true;
                }
            }
            node = parent;
        }
        false
    }

    /// A CTE name and a reference: PostgreSQL folds both; elsewhere only identical text counts
    /// (a doubtful match is a table, the superset).
    fn cte_name_eq(&self, cte: &Ident, r: &Ident) -> bool {
        if pg_like(self.dialect()) {
            sql_ident::fold(self.dialect(), &cte.text, cte.quoted)
                == sql_ident::fold(self.dialect(), &r.text, r.quoted)
        } else {
            cte.text == r.text
        }
    }

    // --------------------------------------------------------------------------------------
    // Resolution through the pinned session.

    fn unknown<T>() -> Lookup<T> {
        Lookup::Unknown(UnknownReason::NotLoaded)
    }

    /// The search order: the pinned session's, else (MySQL/MariaDB) its current database,
    /// else the catalog view's.
    fn path(&self, cat: &dyn CatalogView) -> Lookup<Arc<[sql_catalog::SearchPathEntry]>> {
        if let Lookup::Found(p) = &self.pinned.search_path {
            return Lookup::Found(p.clone());
        }
        if mysql_like(self.dialect())
            && let Some(db) = &self.pinned.database
            && let Ok(k) = match_key(
                self.dialect(),
                cat.ident_ctx(),
                db,
                true,
                NameClass::Database,
            )
        {
            return Lookup::Found(Arc::from(vec![sql_catalog::SearchPathEntry {
                schema: k,
                relations_only: false,
                must_exist: false,
            }]));
        }
        cat.search_path()
    }

    fn resolve_relation(&self, parts: &[Ident]) -> Lookup<RelRef> {
        let Some(cat) = self.cat else {
            return Self::unknown();
        };
        match parts {
            [n] => self.unqualified_relation(cat, n),
            [s, n] => probe_relation(cat, s, n).map(|r| r.name),
            [db, s, n] if pg_rule(self.dialect()) => {
                let same_db = self.pinned.database.as_ref().is_some_and(|cur| {
                    *sql_ident::fold(self.dialect(), &db.text, db.quoted) == **cur
                });
                if same_db {
                    probe_relation(cat, s, n).map(|r| r.name)
                } else {
                    Self::unknown()
                }
            }
            _ => Self::unknown(),
        }
    }

    fn unqualified_relation(&self, cat: &dyn CatalogView, n: &Ident) -> Lookup<RelRef> {
        let Lookup::Found(path) = self.path(cat) else {
            return Self::unknown();
        };
        if path.is_empty() {
            return Self::unknown();
        }
        let ctx = cat.ident_ctx();
        let Ok(key) = match_key(self.dialect(), ctx, &n.text, n.quoted, NameClass::Table) else {
            return Lookup::Unknown(UnknownReason::ServerDependent);
        };
        let mut blocked = false;
        for e in path.iter() {
            match cat.relation(&e.schema, &key) {
                Lookup::Found(r) if !blocked => return Lookup::Found(r.name),
                Lookup::Found(_) => return Self::unknown(),
                Lookup::Missing(_) => {}
                // PostgreSQL's own rule: every relation of `pg_catalog` is named `pg_*`, so an
                // unloaded `pg_catalog` cannot hold this one.
                Lookup::Unknown(_)
                    if pg_rule(self.dialect())
                        && e.schema.as_str() == "pg_catalog"
                        && !key.as_str().starts_with("pg_") => {}
                Lookup::Unknown(_) => blocked = true,
            }
        }
        if blocked {
            Self::unknown()
        } else {
            Lookup::Missing(sql_catalog::lookup::MissingReason::NotFound)
        }
    }

    fn resolve_function(&self, parts: &[Ident]) -> Lookup<RelRef> {
        let Some(cat) = self.cat else {
            return Self::unknown();
        };
        let ctx = cat.ident_ctx();
        let d = self.dialect();
        let key = |i: &Ident, c| match_key(d, ctx, &i.text, i.quoted, c).ok();
        let first = |l: Lookup<Arc<[sql_catalog::types::FnSig]>>| match l {
            Lookup::Found(list) => match list.first() {
                Some(f) => Lookup::Found(RelRef {
                    schema: f.schema.clone(),
                    name: f.name.clone(),
                }),
                None => Lookup::Missing(sql_catalog::lookup::MissingReason::NotFound),
            },
            Lookup::Missing(r) => Lookup::Missing(r),
            Lookup::Unknown(r) => Lookup::Unknown(r),
        };
        match parts {
            [s, f] => match (key(s, NameClass::Schema), key(f, NameClass::Routine)) {
                (Some(s), Some(f)) => first(cat.functions(&s, &f)),
                _ => Lookup::Unknown(UnknownReason::ServerDependent),
            },
            [f] if pg_rule(d) => {
                let Some(fk) = key(f, NameClass::Routine) else {
                    return Lookup::Unknown(UnknownReason::ServerDependent);
                };
                let Lookup::Found(path) = self.path(cat) else {
                    return Self::unknown();
                };
                // Overloads compete across the whole path: one schema with candidates is
                // certain, several are not.
                let mut hit: Option<RelRef> = None;
                for e in path.iter().filter(|e| !e.relations_only) {
                    match first(cat.functions(&e.schema, &fk)) {
                        Lookup::Found(r) if hit.is_none() => hit = Some(r),
                        Lookup::Found(_) | Lookup::Unknown(_) => return Self::unknown(),
                        Lookup::Missing(_) => {}
                    }
                }
                match hit {
                    Some(r) => Lookup::Found(r),
                    None if path.is_empty() => Self::unknown(),
                    None => Lookup::Missing(sql_catalog::lookup::MissingReason::NotFound),
                }
            }
            _ => Self::unknown(),
        }
    }

    /// The direct `NAME` children of `n`, each a DDL target of `kind` (unresolved).
    fn ddl_names(&mut self, n: &SyntaxNode, kind: TouchedKind) {
        for name in syn::children(n, K::NAME) {
            match syn::ident_of(self.d, &name) {
                Some(id) => self.push(
                    TouchedAccess::Ddl,
                    kind,
                    vec![id],
                    Self::unknown(),
                    name.text_range(),
                    true,
                ),
                None => self.incomplete(IncompleteWhy::Unparsed, Some(name.text_range())),
            }
        }
    }

    /// A call PostgreSQL's grammar makes for a construct (`pg_catalog.<name>`, never through
    /// the search path).
    fn pg_syntax_call(&mut self, name: &str, at: &SyntaxNode) {
        if !pg_like(self.dialect()) {
            return;
        }
        let parts = vec![ident_of_str("pg_catalog"), ident_of_str(name)];
        let resolved = self.resolve_function(&parts);
        self.push(
            TouchedAccess::Call,
            TouchedKind::Function,
            parts,
            resolved,
            at.text_range(),
            true,
        );
    }

    // --------------------------------------------------------------------------------------
    // Columns and attribute notation.

    fn column_ref(&mut self, cr: &SyntaxNode) {
        let Some(qn) = syn::child(cr, K::QUALIFIED_NAME) else {
            return;
        };
        let Some(mut parts) = syn::qualified(self.d, &qn) else {
            self.incomplete(IncompleteWhy::Unparsed, Some(qn.text_range()));
            return;
        };
        let range = cr.text_range();
        if pg_like(self.dialect()) && parts.len() >= 2 {
            self.attribute_call(cr, &parts, range);
        }
        let name = parts.pop();
        self.out.columns.push(TouchedColumn {
            qualifier: parts,
            name,
            role: column_role(cr),
            range,
        });
    }

    /// PostgreSQL reads `q.f` as `f(q)` when `q` is a range variable without a column `f`
    /// (attribute notation): a call unless the catalog proves the column.
    fn attribute_call(&mut self, cr: &SyntaxNode, parts: &[Ident], range: TextRange) {
        let Some(f) = parts.last() else { return };
        let certain = match parts {
            [q, col] => match self.qualifier_relation(cr, q) {
                Some(rel) => match self.cat.map(|c| c.columns(&rel)) {
                    Some(Lookup::Found(cols)) => {
                        let stored = sql_ident::fold(self.dialect(), &col.text, col.quoted);
                        if cols.iter().any(|c| *c.name == *stored) {
                            return; // a column
                        }
                        true
                    }
                    _ => false,
                },
                None => false,
            },
            _ => false,
        };
        let resolved = if certain {
            self.resolve_function(std::slice::from_ref(f))
        } else {
            Self::unknown()
        };
        self.push(
            TouchedAccess::Call,
            TouchedKind::Function,
            vec![f.clone()],
            resolved,
            range,
            certain,
        );
    }

    /// The catalog relation the range variable `q` names at `cr`, when it is certainly one
    /// table reference that resolves (the nearest query level that has `q` decides).
    fn qualifier_relation(&self, cr: &SyntaxNode, q: &Ident) -> Option<RelRef> {
        for level in cr.ancestors().filter(|a| {
            matches!(
                a.kind(),
                K::SELECT_CORE | K::UPDATE_STMT | K::DELETE_STMT | K::MERGE_STMT | K::INSERT_STMT
            )
        }) {
            let items = range_items(&level);
            let hits: Vec<&SyntaxNode> = items
                .iter()
                .filter(|i| self.item_name(i).is_some_and(|n| self.cte_name_eq(&n, q)))
                .collect();
            match hits.as_slice() {
                [] => continue,
                [one] if one.kind() == K::TABLE_REF => {
                    let qn = syn::child(one, K::QUALIFIED_NAME)?;
                    let parts = syn::qualified(self.d, &qn)?;
                    if parts.len() == 1 && self.is_cte_ref(&qn, &parts[0]) {
                        return None;
                    }
                    return self.resolve_relation(&parts).found();
                }
                _ => return None,
            }
        }
        None
    }

    /// The name a range item is known by: its alias, else (a table) its name's last part.
    fn item_name(&self, item: &SyntaxNode) -> Option<Ident> {
        if let Some(alias) = syn::child(item, K::ALIAS) {
            return syn::child(&alias, K::NAME).and_then(|n| syn::ident_of(self.d, &n));
        }
        if item.kind() == K::TABLE_REF {
            return syn::child(item, K::QUALIFIED_NAME)
                .and_then(|q| syn::qualified(self.d, &q))
                .and_then(|mut p| p.pop());
        }
        None
    }
}

impl Visit for Walker<'_> {
    fn visit_node(&mut self, node: &SyntaxNode) -> Walk {
        // A node Tolerant mode repaired (a required child missing) may have lost names.
        if !sql_syntax::meets_requirements(node) {
            self.incomplete(IncompleteWhy::Unparsed, Some(node.text_range()));
        }
        sql_syntax::visit::dispatch(self, node)
    }

    fn visit_error(&mut self, node: &SyntaxNode) -> Walk {
        self.incomplete(IncompleteWhy::Unparsed, Some(node.text_range()));
        Walk::Children
    }

    fn visit_unknown_stmt(&mut self, node: &ast::UnknownStmt) -> Walk {
        self.incomplete(IncompleteWhy::Opaque, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_missing_expr(&mut self, node: &ast::MissingExpr) -> Walk {
        self.incomplete(IncompleteWhy::Unparsed, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_qualified_name(&mut self, node: &ast::QualifiedName) -> Walk {
        self.name(node.syntax());
        Walk::Children
    }

    fn visit_column_ref(&mut self, node: &ast::ColumnRef) -> Walk {
        self.column_ref(node.syntax());
        // Its qualified name is the column's (the role says `Ignore`).
        Walk::Children
    }

    fn visit_star(&mut self, node: &ast::Star) -> Walk {
        let n = node.syntax();
        let qualifier = syn::child(n, K::QUALIFIED_NAME)
            .and_then(|q| syn::qualified(self.d, &q))
            .unwrap_or_default();
        self.out.columns.push(TouchedColumn {
            qualifier,
            name: None,
            role: column_role(n),
            range: n.text_range(),
        });
        Walk::Children
    }

    fn visit_field_expr(&mut self, node: &ast::FieldExpr) -> Walk {
        // `(x).f`: a field of a composite value, or `f(x)` (PostgreSQL attribute notation).
        if pg_like(self.dialect()) {
            for nr in syn::children(node.syntax(), K::NAME_REF) {
                if let Some(f) = syn::ident_of(self.d, &nr) {
                    self.push(
                        TouchedAccess::Call,
                        TouchedKind::Function,
                        vec![f],
                        Self::unknown(),
                        nr.text_range(),
                        false,
                    );
                }
            }
        }
        Walk::Children
    }

    fn visit_column_list(&mut self, node: &ast::ColumnList) -> Walk {
        let n = node.syntax();
        let written = n
            .parent()
            .is_some_and(|p| matches!(p.kind(), K::INSERT_STMT | K::MERGE_ACTION | K::SET_ITEM));
        if written {
            for nr in syn::children(n, K::NAME_REF) {
                if let Some(id) = syn::ident_of(self.d, &nr) {
                    self.out.columns.push(TouchedColumn {
                        qualifier: Vec::new(),
                        name: Some(id),
                        role: ColumnRole::WriteTarget,
                        range: nr.text_range(),
                    });
                }
            }
        }
        Walk::Children
    }

    fn visit_operator_name(&mut self, node: &ast::OperatorName) -> Walk {
        // `OPERATOR(schema.op)`: the operator's function is called.
        let n = node.syntax();
        let mut parts = syn::child(n, K::QUALIFIED_NAME)
            .and_then(|q| syn::qualified(self.d, &q))
            .unwrap_or_default();
        if let Some(op) = syn::first_token_of(n, &[K::OP]) {
            parts.push(Ident {
                text: Arc::from(op.text()),
                quoted: true,
            });
        }
        self.push(
            TouchedAccess::Call,
            TouchedKind::Other,
            parts,
            Self::unknown(),
            n.text_range(),
            true,
        );
        Walk::Children
    }

    fn visit_special_form_call(&mut self, node: &ast::SpecialFormCall) -> Walk {
        // `EXTRACT(f FROM x)`, `SUBSTRING(a FROM b)`, `TRIM(…)`, `POSITION(a IN b)`,
        // `OVERLAY(…)`: PostgreSQL calls `pg_catalog.<fn>` for the SQL-syntax forms (a plain
        // argument list calls `<fn>` through the search path); elsewhere they are built-ins.
        let n = node.syntax();
        let Some(word) = syn::tokens(n).next() else {
            return Walk::Children;
        };
        let word = word.text().to_ascii_lowercase();
        let args: Vec<SyntaxNode> = syn::children(n, K::SPECIAL_FORM_ARG).collect();
        let sql_syntax = word == "extract"
            || word == "trim"
            || word == "position"
            || args.iter().any(|a| {
                syn::has_word(
                    a,
                    &[
                        "FROM", "FOR", "IN", "PLACING", "SIMILAR", "ESCAPE", "BOTH", "LEADING",
                        "TRAILING", "USING",
                    ],
                )
            });
        let name = if word == "trim" {
            if args.iter().any(|a| syn::has_word(a, &["LEADING"])) {
                "ltrim".to_string()
            } else if args.iter().any(|a| syn::has_word(a, &["TRAILING"])) {
                "rtrim".to_string()
            } else {
                "btrim".to_string()
            }
        } else {
            word
        };
        let parts = if pg_like(self.dialect()) && sql_syntax {
            vec![ident_of_str("pg_catalog"), ident_of_str(&name)]
        } else {
            vec![ident_of_str(&name)]
        };
        let resolved = self.resolve_function(&parts);
        self.push(
            TouchedAccess::Call,
            TouchedKind::Function,
            parts,
            resolved,
            n.text_range(),
            true,
        );
        Walk::Children
    }

    fn visit_at_time_zone_expr(&mut self, node: &ast::AtTimeZoneExpr) -> Walk {
        self.pg_syntax_call("timezone", node.syntax());
        Walk::Children
    }

    fn visit_like_expr(&mut self, node: &ast::LikeExpr) -> Walk {
        let n = node.syntax();
        if syn::has_word(n, &["SIMILAR"]) {
            self.pg_syntax_call("similar_to_escape", n);
        } else if syn::has_word(n, &["ESCAPE"]) {
            self.pg_syntax_call("like_escape", n);
        }
        Walk::Children
    }

    fn visit_is_expr(&mut self, node: &ast::IsExpr) -> Walk {
        let n = node.syntax();
        if syn::has_word(n, &["NORMALIZED"]) {
            self.pg_syntax_call("is_normalized", n);
        }
        Walk::Children
    }

    fn visit_table_sample(&mut self, node: &ast::TableSample) -> Walk {
        // The sampling method is a handler function.
        let n = node.syntax();
        if let Some(m) = syn::child(n, K::NAME_REF).and_then(|x| syn::ident_of(self.d, &x)) {
            self.push(
                TouchedAccess::Call,
                TouchedKind::Function,
                vec![m],
                Self::unknown(),
                n.text_range(),
                true,
            );
        }
        Walk::Children
    }

    fn visit_into_outfile(&mut self, _: &ast::IntoOutfile) -> Walk {
        self.out.external = true;
        Walk::Children
    }

    fn visit_into_dumpfile(&mut self, _: &ast::IntoDumpfile) -> Walk {
        self.out.external = true;
        Walk::Children
    }

    fn visit_load_data_stmt(&mut self, _: &ast::LoadDataStmt) -> Walk {
        self.out.external = true;
        Walk::Children
    }

    fn visit_attach_stmt(&mut self, _: &ast::AttachStmt) -> Walk {
        self.out.external = true;
        Walk::Children
    }

    fn visit_copy_stmt(&mut self, node: &ast::CopyStmt) -> Walk {
        let n = node.syntax();
        if !syn::has_word(n, &["STDIN", "STDOUT"]) {
            self.out.external = true; // a server file or a program
        }
        Walk::Children
    }

    fn visit_vacuum_stmt(&mut self, node: &ast::VacuumStmt) -> Walk {
        let n = node.syntax();
        if syn::has_word(n, &["INTO"]) {
            self.out.external = true;
        }
        if syn::child(n, K::VACUUM_TARGET).is_none() {
            self.incomplete(IncompleteWhy::ImplicitObjects, Some(n.text_range()));
        }
        Walk::Children
    }

    fn visit_analyze_stmt(&mut self, node: &ast::AnalyzeStmt) -> Walk {
        let n = node.syntax();
        if syn::child(n, K::QUALIFIED_NAME).is_none() && syn::child(n, K::VACUUM_TARGET).is_none() {
            self.incomplete(IncompleteWhy::ImplicitObjects, Some(n.text_range()));
        }
        Walk::Children
    }

    fn visit_reindex_stmt(&mut self, node: &ast::ReindexStmt) -> Walk {
        let n = node.syntax();
        if syn::child(n, K::QUALIFIED_NAME).is_none() {
            self.incomplete(IncompleteWhy::ImplicitObjects, Some(n.text_range()));
        }
        Walk::Children
    }

    fn visit_pragma_stmt(&mut self, node: &ast::PragmaStmt) -> Walk {
        self.incomplete(
            IncompleteWhy::ImplicitObjects,
            Some(node.syntax().text_range()),
        );
        Walk::Children
    }

    // DDL targets written as a plain name (not a qualified one): a new schema, the schema an
    // object moves to, a new name, an index.
    fn visit_create_schema_stmt(&mut self, node: &ast::CreateSchemaStmt) -> Walk {
        // `CREATE SCHEMA s`, `CREATE SCHEMA AUTHORIZATION role` (named after the role).
        self.ddl_names(node.syntax(), TouchedKind::Schema);
        Walk::Children
    }

    fn visit_set_schema(&mut self, node: &ast::SetSchema) -> Walk {
        self.ddl_names(node.syntax(), TouchedKind::Schema);
        Walk::Children
    }

    fn visit_create_index_stmt(&mut self, node: &ast::CreateIndexStmt) -> Walk {
        self.ddl_names(node.syntax(), TouchedKind::Other);
        Walk::Children
    }

    fn visit_rename_stmt(&mut self, node: &ast::RenameStmt) -> Walk {
        // PostgreSQL `ALTER kind name RENAME TO new`: the new name (a column or constraint
        // rename names no object).
        let n = node.syntax();
        let column =
            syn::has_word(n, &["COLUMN", "CONSTRAINT"]) || syn::child(n, K::NAME_REF).is_some();
        if !column {
            self.ddl_names(n, object_kind(n));
        }
        Walk::Children
    }

    fn visit_alter_stmt(&mut self, node: &ast::AlterStmt) -> Walk {
        // `ALTER DATABASE|SCHEMA name …` (MySQL).
        let n = node.syntax();
        if syn::child(n, K::OBJECT_KIND).is_none() && syn::has_word(n, &["DATABASE", "SCHEMA"]) {
            self.ddl_names(n, TouchedKind::Schema);
        }
        Walk::Children
    }

    fn visit_truncate_stmt(&mut self, node: &ast::TruncateStmt) -> Walk {
        // `CASCADE` empties every table that references these, unnamed.
        let n = node.syntax();
        if syn::has_word(n, &["CASCADE"]) {
            self.incomplete(IncompleteWhy::ImplicitObjects, Some(n.text_range()));
        }
        Walk::Children
    }

    fn visit_drop_stmt(&mut self, node: &ast::DropStmt) -> Walk {
        // `CASCADE` drops dependants anywhere; an extension, a server, a wrapper, a language
        // or an access method takes its member objects with it, unnamed.
        let n = node.syntax();
        let members = syn::child(n, K::OBJECT_KIND).is_some_and(|k| {
            syn::has_word(
                &k,
                &[
                    "EXTENSION",
                    "SERVER",
                    "WRAPPER",
                    "LANGUAGE",
                    "METHOD",
                    "OWNED",
                ],
            )
        });
        if members || syn::has_word(n, &["CASCADE"]) {
            self.incomplete(IncompleteWhy::ImplicitObjects, Some(n.text_range()));
        }
        Walk::Children
    }

    fn visit_create_extension_stmt(&mut self, node: &ast::CreateExtensionStmt) -> Walk {
        self.incomplete(
            IncompleteWhy::ImplicitObjects,
            Some(node.syntax().text_range()),
        );
        Walk::Children
    }

    fn visit_do_stmt(&mut self, node: &ast::DoStmt) -> Walk {
        let n = node.syntax();
        if syn::has_token(n, &[K::STRING, K::DOLLAR_STRING]) {
            self.incomplete(IncompleteWhy::DynamicSql, Some(n.text_range()));
        }
        Walk::Children
    }

    fn visit_execute_stmt(&mut self, node: &ast::ExecuteStmt) -> Walk {
        self.incomplete(IncompleteWhy::DynamicSql, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_prepare_stmt(&mut self, node: &ast::PrepareStmt) -> Walk {
        let n = node.syntax();
        if syn::has_word(n, &["FROM"]) {
            self.incomplete(IncompleteWhy::DynamicSql, Some(n.text_range()));
        }
        Walk::Children
    }

    fn visit_fetch_stmt(&mut self, node: &ast::FetchStmt) -> Walk {
        self.incomplete(IncompleteWhy::CursorQuery, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_fetch_cursor_stmt(&mut self, node: &ast::FetchCursorStmt) -> Walk {
        self.incomplete(IncompleteWhy::CursorQuery, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_open_stmt(&mut self, node: &ast::OpenStmt) -> Walk {
        self.incomplete(IncompleteWhy::CursorQuery, Some(node.syntax().text_range()));
        Walk::Children
    }

    // Opaque runs of tokens that may hold names or calls.
    fn visit_admin_stmt(&mut self, node: &ast::AdminStmt) -> Walk {
        self.incomplete(IncompleteWhy::Opaque, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_unknown_alter_action(&mut self, node: &ast::UnknownAlterAction) -> Walk {
        self.incomplete(IncompleteWhy::Opaque, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_partition_bound(&mut self, node: &ast::PartitionBound) -> Walk {
        self.incomplete(IncompleteWhy::Opaque, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_table_exclude(&mut self, node: &ast::TableExclude) -> Walk {
        self.incomplete(IncompleteWhy::Opaque, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_module_arg_list(&mut self, node: &ast::ModuleArgList) -> Walk {
        self.incomplete(IncompleteWhy::Opaque, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_identity_options(&mut self, node: &ast::IdentityOptions) -> Walk {
        self.incomplete(IncompleteWhy::Opaque, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_alter_column_action(&mut self, node: &ast::AlterColumnAction) -> Walk {
        // `SET STATISTICS n`, `SET EXPRESSION AS (…)`, `ADD GENERATED …`: an opaque run.
        let n = node.syntax();
        let opaque = syn::tokens(n).next().is_some_and(|t| t.kind() == K::IDENT);
        if opaque {
            self.incomplete(IncompleteWhy::Opaque, Some(n.text_range()));
        }
        Walk::Children
    }

    fn visit_routine_option(&mut self, node: &ast::RoutineOption) -> Walk {
        // `SUPPORT f` names a function in an opaque run.
        let n = node.syntax();
        if syn::tokens(n)
            .next()
            .is_some_and(|t| t.text().eq_ignore_ascii_case("SUPPORT"))
        {
            self.incomplete(IncompleteWhy::Opaque, Some(n.text_range()));
        }
        Walk::Children
    }
}

fn ident_of_str(s: &str) -> Ident {
    Ident {
        text: Arc::from(s),
        quoted: true,
    }
}

fn parent_is(n: &SyntaxNode, k: K) -> bool {
    n.parent().is_some_and(|p| p.kind() == k)
}

/// How a table reference is touched: walk up through the FROM-item structure to what holds it.
fn table_ref_access(table_ref: &SyntaxNode) -> TouchedAccess {
    let mut node = table_ref.clone();
    while let Some(parent) = node.parent() {
        match parent.kind() {
            K::JOIN_EXPR | K::PAREN_FROM_ITEM => node = parent,
            // UPDATE's tables before `SET`, DELETE's after `FROM` (not `USING`).
            K::UPDATE_STMT | K::DELETE_STMT => return TouchedAccess::Write,
            K::LOCK_STMT | K::LOCK_TABLES_ITEM => return TouchedAccess::Write,
            K::FROM_CLAUSE => {
                // A query with a locking clause locks (writes) its own tables.
                let locked = parent
                    .parent()
                    .filter(|c| c.kind() == K::SELECT_CORE)
                    .and_then(|c| c.parent())
                    .filter(|s| s.kind() == K::SELECT_STMT)
                    .is_some_and(|s| syn::child(&s, K::LOCKING_CLAUSE).is_some());
                return if locked {
                    TouchedAccess::Write
                } else {
                    TouchedAccess::Read
                };
            }
            _ => return TouchedAccess::Read,
        }
    }
    TouchedAccess::Read
}

/// The range items of one query level (its FROM items, MERGE's source, UPDATE/DELETE targets),
/// without entering nested queries.
fn range_items(level: &SyntaxNode) -> Vec<SyntaxNode> {
    let mut out = Vec::new();
    let mut walk = level.preorder();
    while let Some(ev) = walk.next() {
        let rowan::WalkEvent::Enter(n) = ev else {
            continue;
        };
        if n == *level {
            continue;
        }
        match n.kind() {
            K::TABLE_REF | K::SUBQUERY_REF | K::FUNCTION_REF => {
                out.push(n);
                walk.skip_subtree();
            }
            K::SELECT_STMT | K::SELECT_CORE | K::WITH_CLAUSE => walk.skip_subtree(),
            k if Stmt::can_cast(k) => walk.skip_subtree(),
            _ => {}
        }
    }
    out
}

/// The kind of object a `DROP`/`ALTER`/`COMMENT`/`RENAME` names, by its `OBJECT_KIND` words.
fn object_kind(owner: &SyntaxNode) -> TouchedKind {
    let Some(k) = syn::child(owner, K::OBJECT_KIND) else {
        return TouchedKind::Relation; // `ALTER TABLE … SET SCHEMA`, MySQL forms
    };
    let words: Vec<String> = syn::tokens(&k)
        .map(|t| t.text().to_ascii_uppercase())
        .collect();
    let last = words.last().map(String::as_str);
    match last {
        Some("TABLE" | "VIEW") => TouchedKind::Relation,
        Some("SEQUENCE") => TouchedKind::Sequence,
        Some("SCHEMA" | "DATABASE") => TouchedKind::Schema,
        Some("FUNCTION" | "AGGREGATE" | "ROUTINE") => TouchedKind::Function,
        Some("PROCEDURE") => TouchedKind::Procedure,
        Some("TYPE" | "DOMAIN") => TouchedKind::Type,
        _ => TouchedKind::Other,
    }
}

/// The kind of object a `GRANT`/`REVOKE` names: `ON [TABLE] t` (a relation by default), `ON
/// FUNCTION f`, `ON SCHEMA s`, `ON ALL TABLES IN SCHEMA s`, …
fn grant_kind(n: &SyntaxNode) -> TouchedKind {
    let words: Vec<String> = syn::tokens(n)
        .skip_while(|t| !t.text().eq_ignore_ascii_case("ON"))
        .skip(1)
        .take_while(|t| matches!(t.kind(), K::WORD | K::IDENT))
        .map(|t| t.text().to_ascii_uppercase())
        .collect();
    if words.iter().any(|w| w == "SCHEMA" || w == "DATABASE") {
        TouchedKind::Schema
    } else if words
        .iter()
        .any(|w| w == "FUNCTION" || w == "FUNCTIONS" || w == "ROUTINE" || w == "ROUTINES")
    {
        TouchedKind::Function
    } else if words.iter().any(|w| w == "PROCEDURE" || w == "PROCEDURES") {
        TouchedKind::Procedure
    } else if words.iter().any(|w| w == "SEQUENCE" || w == "SEQUENCES") {
        TouchedKind::Sequence
    } else if words.is_empty() || words.iter().any(|w| w == "TABLE" || w == "TABLES") {
        TouchedKind::Relation
    } else {
        TouchedKind::Other
    }
}

/// A column reference's role, by the nearest clause that holds it.
fn column_role(cr: &SyntaxNode) -> ColumnRole {
    let mut child = cr.clone();
    let mut direct = true;
    while let Some(p) = child.parent() {
        match p.kind() {
            K::TARGET => {
                return if direct {
                    ColumnRole::ProjectionDirect
                } else {
                    ColumnRole::ProjectionExpression
                };
            }
            K::ARG if direct => {
                let call = p.parent().and_then(|l| l.parent());
                let is_count = call
                    .filter(|c| c.kind() == K::CALL_EXPR)
                    .and_then(|c| syn::child(&c, K::QUALIFIED_NAME))
                    .and_then(|q| syn::children(&q, K::NAME_REF).last())
                    .is_some_and(|n| {
                        syn::tokens(&n).any(|t| t.text().eq_ignore_ascii_case("count"))
                    });
                if is_count {
                    return ColumnRole::AggregateCount;
                }
            }
            K::IS_EXPR | K::POSTFIX_EXPR if direct => {
                let null_test = syn::has_word(&p, &["NULL", "ISNULL", "NOTNULL"]);
                if null_test && p.children().next().as_ref() == Some(&child) {
                    return ColumnRole::NullTest;
                }
            }
            K::WHERE_CLAUSE | K::HAVING_CLAUSE | K::FILTER_CLAUSE | K::WHERE_CURRENT_OF => {
                return ColumnRole::Predicate;
            }
            K::ON_CONSTRAINT | K::USING_CONSTRAINT => return ColumnRole::Join,
            K::GROUP_BY_CLAUSE
            | K::ORDER_BY_CLAUSE
            | K::PARTITION_BY_CLAUSE
            | K::WINDOW_SPEC
            | K::DISTINCT_ON => return ColumnRole::GroupOrder,
            K::SET_ITEM => return ColumnRole::WriteSource,
            k if Stmt::can_cast(k) || k == K::SELECT_CORE => return ColumnRole::Other,
            _ => {}
        }
        direct = false;
        child = p;
    }
    ColumnRole::Other
}
