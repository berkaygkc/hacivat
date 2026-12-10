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
//!
//! **Fix round 1 (ADR 0010 `## m5-t22-fr1`):** a name nobody can read is never skipped; MySQL
//! multi-table `DELETE` targets resolve through their references; MySQL privilege levels;
//! locking clauses cover their whole level; PostgreSQL types are `Use` objects (fix round 2:
//! only the grammar's keyword types and `pg_catalog.` names exempt); sequence functions touch their sequence; account and role statements and
//! `NOTIFY`/`LISTEN`/`UNLISTEN` are incomplete.

use std::sync::Arc;

use sql_catalog::CatalogView;
use sql_catalog::lookup::{Lookup, UnknownReason};
use sql_catalog::overlay::probe_relation;
use sql_catalog::types::{RelInfo, RelKind, RelRef};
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
    /// ## m5-t22-fr1 (I3): a type it uses (a cast, a column or parameter type, a domain's
    /// base): the type's input, output and cast functions may run.
    Use,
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
    /// ## m5-t22-fr1 (R-M5-74): the catalog's kind of a resolved relation (a view or a foreign
    /// table runs stored code when read); `None` when not known.
    pub relation_kind: Option<RelKind>,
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
    // ## m5-t22-fr1
    /// A MySQL multi-table `DELETE` target that names none of the statement's references.
    UnresolvedTarget,
    /// A type that does not resolve to a catalog type (and is not a keyword type or `pg_catalog.`-qualified).
    UnresolvedType,
    /// A sequence function whose sequence is not a literal (`nextval(expr)`, `lastval()`).
    UnknownSequence,
    /// An account or role statement (`CREATE USER`, `GRANT role TO …`, `SET PASSWORD`): its
    /// objects are principals, which M8 gates by statement kind.
    Principal,
    /// A side effect outside the catalog's objects (`NOTIFY`, `LISTEN`, `UNLISTEN`).
    SideEffect,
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
    touched_in(stmt.syntax(), d, pinned, cat, Pinning::Pinned)
}

/// How far the pinned session still holds for a statement of a text (the facade, R-M5-74).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pinning {
    /// Every name resolves through the pinned session.
    Pinned,
    /// An earlier statement changed the session or the catalog: nothing resolves.
    Nothing,
}

/// [`touched_objects`] under `pinning` (the facade's statements after the first).
pub(crate) fn touched_in(
    stmt: &SyntaxNode,
    d: &DialectCtx,
    pinned: &PinnedSession,
    cat: Option<&dyn CatalogView>,
    pinning: Pinning,
) -> TouchedObjects {
    let mut w = Walker {
        d,
        pinned,
        cat: if pinning == Pinning::Nothing {
            None
        } else {
            cat
        },
        out: TouchedObjects {
            objects: Vec::new(),
            columns: Vec::new(),
            incomplete: Vec::new(),
            reads_other_tables_in_write: false,
            explain_only: false,
            external: false,
        },
        ranges: Default::default(),
    };
    if pinning == Pinning::Nothing {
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
    // ## m5-t43-perf
    /// [`range_items`] of each query level asked for (the tree does not change during a walk):
    /// every qualified column reference asks for its levels' items, and each ask walked the
    /// whole level (its select list included), quadratic in a long select list.
    ranges: std::cell::RefCell<std::collections::HashMap<SyntaxNode, std::rc::Rc<[SyntaxNode]>>>,
}

/// What a qualified name in a position denotes.
enum Role {
    /// A relation; `cte`: a one-part name here may be a CTE reference.
    Relation { access: TouchedAccess, cte: bool },
    /// An object of `kind` touched with `access` (no catalog lookup but functions').
    Object(TouchedAccess, TouchedKind),
    /// A column written (`SET a = …`).
    WriteColumn,
    /// A type used (I3).
    Type,
    /// Not an object (a column reference, a type, a collation, a setting, an alias list).
    Ignore,
    /// A position this module does not classify.
    Unmodelled,
}

impl Walker<'_> {
    fn dialect(&self) -> DialectId {
        self.d.id
    }

    // ## m5-t43-perf
    /// [`range_items`] of `level`, computed once per walk.
    fn range_items(&self, level: &SyntaxNode) -> std::rc::Rc<[SyntaxNode]> {
        if let Some(items) = self.ranges.borrow().get(level) {
            return items.clone();
        }
        let items: std::rc::Rc<[SyntaxNode]> = range_items(level).into();
        self.ranges
            .borrow_mut()
            .insert(level.clone(), items.clone());
        items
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
            relation_kind: None,
        });
    }

    /// A relation (or sequence) object, with the catalog's kind when it resolved.
    fn push_rel(
        &mut self,
        access: TouchedAccess,
        kind: TouchedKind,
        parts: Vec<Ident>,
        info: Lookup<RelInfo>,
        range: TextRange,
    ) {
        let rel_kind = match &info {
            Lookup::Found(i) => Some(i.kind),
            _ => None,
        };
        self.push(access, kind, parts, info.map(|i| i.name), range, true);
        if let Some(o) = self.out.objects.last_mut() {
            o.relation_kind = rel_kind;
        }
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
                // ## m5-t22-fr1 (I1): a locking clause locks (writes) the rows it covers.
                if access == Read && self.locked(&parent) {
                    rel(Write, true)
                } else {
                    rel(access, access == Read)
                }
            }
            K::TYPE_REF if pg_like(self.dialect()) => Role::Type,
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
            // ## m5-t14c: PostgreSQL's typed table `OF type` and `ALTER TABLE … [NOT] OF type`
            // name a type; the other `ALTER TABLE` subcommands' names are relations (`ATTACH|
            // DETACH PARTITION p`, `[NO] INHERIT p`): DDL on them.
            K::OF_TYPE => Role::Type,
            K::ALTER_TABLE_CMD => {
                if syn::has_word(&parent, &["OF"]) && !syn::has_word(&parent, &["PARTITION"]) {
                    Role::Type
                } else {
                    rel(Ddl, false)
                }
            }
            // ## m5-t14c: an object named by its signature (`DROP AGGREGATE a(*)`, `COMMENT ON
            // OPERATOR CLASS c USING m`): the kind its statement's words give.
            K::OBJECT_SIGNATURE => {
                let owner = parent.parent().map(|o| {
                    if o.kind() == K::DROP_TARGET {
                        o.parent().unwrap_or(o)
                    } else {
                        o
                    }
                });
                match owner.as_ref().map_or(TouchedKind::Other, object_kind) {
                    TouchedKind::Relation => rel(Ddl, false),
                    kind => Role::Object(Ddl, kind),
                }
            }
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
            // A name that cannot be read (PostgreSQL's `U&"…"`) could be anything: a table, a
            // function, a setting such as `search_path` (## m5-t22-fr1, C1/C4: never skipped).
            self.incomplete(IncompleteWhy::Unparsed, Some(range));
            return;
        };
        match role {
            Role::Relation { access, cte } => {
                if cte && parts.len() == 1 && self.is_cte_ref(qn, &parts[0]) {
                    return;
                }
                if parent_is(qn, K::DELETE_TARGETS) {
                    // MySQL `DELETE x FROM t AS x …`: a target names one of the references
                    // after `FROM`, all of them written already.
                    let level = qn.parent().and_then(|p| p.parent());
                    let item = level.and_then(|l| self.reference_of(&l, &parts));
                    if item.as_ref().is_some_and(|i| i.kind() == K::JSON_TABLE) {
                        // ## m5-t16b-fr1: a target naming a `JSON_TABLE` names no table (the
                        // server refuses it): nothing known is written.
                        self.incomplete(IncompleteWhy::UnresolvedTarget, Some(range));
                        return;
                    }
                    if item.is_none() {
                        self.incomplete(IncompleteWhy::UnresolvedTarget, Some(range));
                        let info = self.resolve_rel(&parts);
                        self.push_rel(access, TouchedKind::Relation, parts, info, range);
                    }
                    return;
                }
                if let Some(using) = self.mysql_delete_using(qn) {
                    // ## m5-t22-fr1 (C3): MySQL `DELETE FROM a USING orders AS a`: `a` names a
                    // reference of `USING`; that table is written.
                    match self.reference_of(&using, &parts) {
                        Some(item) if item.kind() == K::TABLE_REF => {
                            let target = syn::child(&item, K::QUALIFIED_NAME)
                                .and_then(|q| syn::qualified(self.d, &q));
                            match target {
                                Some(t) => {
                                    let info = self.resolve_rel(&t);
                                    self.push_rel(access, TouchedKind::Relation, t, info, range);
                                }
                                None => self.incomplete(IncompleteWhy::Unparsed, Some(range)),
                            }
                        }
                        _ => {
                            self.incomplete(IncompleteWhy::UnresolvedTarget, Some(range));
                            let info = self.resolve_rel(&parts);
                            self.push_rel(access, TouchedKind::Relation, parts, info, range);
                        }
                    }
                    return;
                }
                let info = self.resolve_rel(&parts);
                self.push_rel(access, TouchedKind::Relation, parts, info, range);
                let defines = parent_is(qn, K::INTO_TABLE) || parent_is(qn, K::CREATE_TABLE_STMT);
                if access == TouchedAccess::Write && defines {
                    // `SELECT … INTO t` and `CREATE TABLE t AS …` also create it.
                    let o = self.out.objects.last().cloned();
                    if let Some(mut o) = o {
                        o.access = TouchedAccess::Ddl;
                        self.out.objects.push(o);
                    }
                }
            }
            Role::Object(access, kind) => {
                match kind {
                    TouchedKind::Sequence | TouchedKind::Relation => {
                        let info = self.resolve_rel(&parts);
                        self.push_rel(access, kind, parts, info, range);
                    }
                    TouchedKind::Function | TouchedKind::Procedure => {
                        let resolved = self.resolve_function(&parts);
                        let call = access == TouchedAccess::Call && parent_is(qn, K::CALL_EXPR);
                        let fname = parts.last().cloned();
                        self.push(access, kind, parts, resolved, range, true);
                        if call && let (Some(f), Some(c)) = (fname, qn.parent()) {
                            self.sequence_call(&f, &c);
                        }
                    }
                    _ => {
                        self.push(access, kind, parts, Self::unknown(), range, true);
                    }
                }
                if parent_is(qn, K::NEXT_VALUE_EXPR)
                    && qn
                        .parent()
                        .is_some_and(|p| syn::has_word(&p, &["PREVIOUS"]))
                    && let Some(o) = self.out.objects.last_mut()
                {
                    // MariaDB `PREVIOUS VALUE FOR s` reads the sequence.
                    o.access = TouchedAccess::Read;
                }
            }
            Role::Type => self.type_use(parts, range),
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

    /// The `DELETE_USING` of a MySQL/MariaDB `DELETE FROM targets USING references` whose
    /// target `qn` is (the targets are names of the references, not tables).
    fn mysql_delete_using(&self, qn: &SyntaxNode) -> Option<SyntaxNode> {
        if !mysql_like(self.dialect()) {
            return None;
        }
        let table_ref = qn.parent().filter(|p| p.kind() == K::TABLE_REF)?;
        let mut top = table_ref;
        while let Some(p) = top.parent() {
            if matches!(p.kind(), K::JOIN_EXPR | K::PAREN_FROM_ITEM) {
                top = p;
            } else {
                break;
            }
        }
        let delete = top.parent().filter(|p| p.kind() == K::DELETE_STMT)?;
        syn::child(&delete, K::DELETE_USING)
    }

    /// The range item of `level` a written target names: by its alias, or (one part) by its
    /// table's last part, or (qualified) by its table's whole name; MySQL compares the text
    /// exactly (a doubtful match is no match).
    fn reference_of(&self, level: &SyntaxNode, target: &[Ident]) -> Option<SyntaxNode> {
        let items = self.range_items(level);
        let hits: Vec<SyntaxNode> = items
            .iter()
            .cloned()
            .filter(|i| match target {
                [one] => self.item_name(i).is_some_and(|n| self.cte_name_eq(&n, one)),
                _ => {
                    syn::child(i, K::ALIAS).is_none()
                        && syn::child(i, K::QUALIFIED_NAME)
                            .and_then(|q| syn::qualified(self.d, &q))
                            .is_some_and(|p| {
                                p.len() == target.len()
                                    && p.iter().zip(target).all(|(a, b)| self.cte_name_eq(a, b))
                            })
                }
            })
            .collect();
        match hits.as_slice() {
            [one] => Some(one.clone()),
            _ => None,
        }
    }

    /// ## m5-t22-fr1 (I4): a sequence function's sequence: PostgreSQL `nextval('s')`,
    /// `setval('s', …)` (writes), `currval('s')` (reads), MariaDB `NEXTVAL(s)`, `SETVAL(s, …)`,
    /// `LASTVAL(s)`; a sequence that is not a literal, and `lastval()`, are incomplete.
    fn sequence_call(&mut self, f: &Ident, call: &SyntaxNode) {
        let name = f.text.to_ascii_lowercase();
        let pg = pg_like(self.dialect());
        let maria = mysql_like(self.dialect());
        let access = match (name.as_str(), pg, maria) {
            ("nextval" | "setval", true, _) | ("nextval" | "setval", _, true) => {
                TouchedAccess::Write
            }
            ("currval", true, _) | ("lastval", _, true) => TouchedAccess::Read,
            ("lastval", true, _) => {
                self.incomplete(IncompleteWhy::UnknownSequence, Some(call.text_range()));
                return;
            }
            _ => return,
        };
        let first = syn::child(call, K::ARG_LIST)
            .and_then(|l| syn::child(&l, K::ARG))
            .and_then(|a| a.children().next());
        let mut seq: Option<Vec<Ident>> = None;
        if let Some(e) = first {
            if pg {
                // `'s'` or `'s'::regclass`.
                let lit = match e.kind() {
                    K::LITERAL => Some(e),
                    K::CAST_EXPR => e.children().find(|c| c.kind() == K::LITERAL),
                    _ => None,
                };
                seq = lit
                    .filter(|l| syn::tokens(l).count() == 1)
                    .and_then(|l| syn::first_token_of(&l, &[K::STRING]))
                    .and_then(|t| syn::unquote_string(self.d, t.text()))
                    .and_then(|s| sql_ident::parse_qualified(self.dialect(), &s))
                    .map(|q| q.parts.into_vec());
            } else if e.kind() == K::COLUMN_REF {
                seq = syn::child(&e, K::QUALIFIED_NAME).and_then(|q| syn::qualified(self.d, &q));
            }
        }
        match seq {
            Some(parts) if !parts.is_empty() => {
                let range = call.text_range();
                let info = self.resolve_rel(&parts);
                self.push_rel(access, TouchedKind::Sequence, parts, info, range);
            }
            _ => self.incomplete(IncompleteWhy::UnknownSequence, Some(call.text_range())),
        }
    }

    /// ## m5-t22-fr1 (I3): a PostgreSQL type used: a keyword type or a `pg_catalog.` name is exempt; any other type
    /// is an object resolved through the catalog, and incomplete when it does not resolve.
    fn type_use(&mut self, parts: Vec<Ident>, range: TextRange) {
        let folded: Vec<Arc<str>> = parts
            .iter()
            .map(|p| sql_ident::fold(self.dialect(), &p.text, p.quoted))
            .collect();
        // ## m5-t22-fr2 (I-a): exempt only the grammar's keyword types (always `pg_catalog`,
        // unquoted) and names qualified with `pg_catalog`; a plain name (`text`, `date`, `bool`)
        // resolves through the path, where an earlier schema or `pg_temp` can shadow it.
        let builtin = match (parts.as_slice(), folded.as_slice()) {
            ([one], [t]) => !one.quoted && is_pg_keyword_type(t),
            (_, [s, _]) => &**s == "pg_catalog",
            _ => false,
        };
        if builtin {
            return;
        }
        let resolved = self.resolve_type(&parts);
        if !matches!(resolved, Lookup::Found(_)) {
            self.incomplete(IncompleteWhy::UnresolvedType, Some(range));
        }
        self.push(
            TouchedAccess::Use,
            TouchedKind::Type,
            parts,
            resolved,
            range,
            true,
        );
    }

    /// A type through the catalog: qualified in its schema, else along the search path (the
    /// first schema that has it, no earlier entry unknown).
    fn resolve_type(&self, parts: &[Ident]) -> Lookup<RelRef> {
        let Some(cat) = self.cat else {
            return Self::unknown();
        };
        let ctx = cat.ident_ctx();
        let d = self.dialect();
        let in_schema = |s: &sql_ident::key::IdentKey, t: &Ident| -> Lookup<RelRef> {
            let stored = sql_ident::fold(d, &t.text, t.quoted);
            match cat.types(s) {
                Lookup::Found(list) => match list.iter().find(|x| *x.name == *stored) {
                    Some(x) => Lookup::Found(RelRef {
                        schema: Arc::from(s.as_str()),
                        name: x.name.clone(),
                    }),
                    None => Lookup::Missing(sql_catalog::lookup::MissingReason::NotFound),
                },
                Lookup::Missing(r) => Lookup::Missing(r),
                Lookup::Unknown(r) => Lookup::Unknown(r),
            }
        };
        match parts {
            [s, t] => match match_key(d, ctx, &s.text, s.quoted, NameClass::Schema) {
                Ok(sk) => in_schema(&sk, t),
                Err(_) => Lookup::Unknown(UnknownReason::ServerDependent),
            },
            [t] => {
                let Lookup::Found(path) = self.path(cat) else {
                    return Self::unknown();
                };
                for e in path.iter() {
                    match in_schema(&e.schema, t) {
                        Lookup::Found(r) => return Lookup::Found(r),
                        Lookup::Missing(_) => {}
                        Lookup::Unknown(_) => return Self::unknown(),
                    }
                }
                if path.is_empty() {
                    Self::unknown()
                } else {
                    Lookup::Missing(sql_catalog::lookup::MissingReason::NotFound)
                }
            }
            _ => Self::unknown(),
        }
    }

    /// I1: whether a locking clause covers the table reference `tr`: `FOR UPDATE|SHARE`
    /// without `OF` locks every table of its query level, derived tables and `LATERAL`
    /// subqueries included, and every operand of a set operation; with `OF x`, the item `x`.
    fn locked(&self, tr: &SyntaxNode) -> bool {
        // `named`: the item an `OF` list names (the table itself, or the derived table that
        // holds it); `item`: the FROM item at the top of its join structure.
        let mut named = tr.clone();
        let mut item = tr.clone();
        loop {
            // The FROM item at the top of its join structure.
            while let Some(p) = item.parent() {
                if matches!(p.kind(), K::JOIN_EXPR | K::PAREN_FROM_ITEM) {
                    item = p;
                } else {
                    break;
                }
            }
            let Some(core) = item
                .parent()
                .filter(|p| p.kind() == K::FROM_CLAUSE)
                .and_then(|f| f.parent())
                .filter(|c| c.kind() == K::SELECT_CORE)
            else {
                return false;
            };
            // Up through set operations and parenthesised queries to the query that owns it.
            let mut q = core;
            while let Some(p) = q.parent() {
                if !matches!(p.kind(), K::SET_OPERATION | K::PAREN_QUERY | K::SELECT_STMT) {
                    break;
                }
                if p.kind() == K::SELECT_STMT {
                    for lc in syn::children(&p, K::LOCKING_CLAUSE) {
                        let of: Vec<Ident> = syn::children(&lc, K::QUALIFIED_NAME)
                            .filter_map(|n| syn::qualified(self.d, &n).and_then(|mut v| v.pop()))
                            .collect();
                        if of.is_empty()
                            || self
                                .item_name(&named)
                                .is_some_and(|n| of.iter().any(|o| self.cte_name_eq(o, &n)))
                        {
                            return true;
                        }
                    }
                }
                q = p;
            }
            // A derived table: the outer level's lock covers it.
            match q.parent() {
                Some(p) if p.kind() == K::SUBQUERY_REF => {
                    named = p.clone();
                    item = p;
                }
                _ => return false,
            }
        }
    }

    /// Doc-hidden helper of `cte_references`: the one-part relation references the walk read
    /// as CTE references.
    fn cte_refs(&self, root: &SyntaxNode) -> Vec<Ident> {
        let mut out = Vec::new();
        for qn in root.descendants().filter(|n| n.kind() == K::QUALIFIED_NAME) {
            if let Role::Relation { cte: true, .. } = self.role(&qn)
                && let Some(parts) = syn::qualified(self.d, &qn)
                && let [one] = parts.as_slice()
                && self.is_cte_ref(&qn, one)
            {
                out.push(one.clone());
            }
        }
        out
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
        self.resolve_rel(parts).map(|i| i.name)
    }

    /// A relation through the pinned session and the catalog, with its catalog entry.
    fn resolve_rel(&self, parts: &[Ident]) -> Lookup<RelInfo> {
        let Some(cat) = self.cat else {
            return Self::unknown();
        };
        match parts {
            [n] => self.unqualified_relation(cat, n),
            [s, n] => probe_relation(cat, s, n),
            [db, s, n] if pg_rule(self.dialect()) => {
                let same_db = self.pinned.database.as_ref().is_some_and(|cur| {
                    *sql_ident::fold(self.dialect(), &db.text, db.quoted) == **cur
                });
                if same_db {
                    probe_relation(cat, s, n)
                } else {
                    Self::unknown()
                }
            }
            _ => Self::unknown(),
        }
    }

    fn unqualified_relation(&self, cat: &dyn CatalogView, n: &Ident) -> Lookup<RelInfo> {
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
                Lookup::Found(r) if !blocked => return Lookup::Found(r),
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

    /// The identifier a `NAME`/`NAME_REF` holds; an unreadable one makes the list incomplete
    /// (## m5-t22-fr1, C4: never skipped).
    fn ident_or_incomplete(&mut self, n: &SyntaxNode) -> Option<Ident> {
        let id = syn::ident_of(self.d, n);
        if id.is_none() {
            self.incomplete(IncompleteWhy::Unparsed, Some(n.text_range()));
        }
        id
    }

    /// A `GRANT`/`REVOKE` without `ON` grants a role (a principal, I5).
    fn principal_grant(&mut self, n: &SyntaxNode) {
        if !syn::has_word(n, &["ON"]) {
            self.incomplete(IncompleteWhy::Principal, Some(n.text_range()));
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
            let items = self.range_items(&level);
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
                if let Some(f) = self.ident_or_incomplete(&nr) {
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
        for nr in syn::children(n, K::NAME_REF) {
            // ## m5-t22-fr1 (C4): an unreadable name is never skipped.
            let id = self.ident_or_incomplete(&nr);
            if written && let Some(id) = id {
                self.out.columns.push(TouchedColumn {
                    qualifier: Vec::new(),
                    name: Some(id),
                    role: ColumnRole::WriteTarget,
                    range: nr.text_range(),
                });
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
        if let Some(m) = syn::child(n, K::NAME_REF).and_then(|x| self.ident_or_incomplete(&x)) {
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

    /// ## m5-t16b-fr1: a `JSON_TABLE` in an UPDATE's or DELETE's written table list where no
    /// table is written: the statement's target is no table (the server refuses it), so the
    /// list cannot vouch for what it writes.
    fn visit_json_table(&mut self, node: &ast::JsonTable) -> Walk {
        let n = node.syntax();
        if table_ref_access(n) == TouchedAccess::Write {
            let stmt = n
                .ancestors()
                .find(|a| matches!(a.kind(), K::UPDATE_STMT | K::DELETE_STMT));
            let writes_a_table = stmt.is_some_and(|s| {
                range_items(&s).iter().any(|i| {
                    i.kind() == K::TABLE_REF && table_ref_access(i) == TouchedAccess::Write
                })
            });
            if !writes_a_table {
                self.incomplete(IncompleteWhy::UnresolvedTarget, Some(n.text_range()));
            }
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
        if syn::has_word(n, &["USER"]) && syn::child(n, K::OBJECT_KIND).is_none() {
            // MySQL `RENAME USER` (I5).
            self.incomplete(IncompleteWhy::Principal, Some(n.text_range()));
        }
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

    // ## m5-t22-fr1 (C5): MySQL privilege levels.
    fn visit_priv_level(&mut self, node: &ast::PrivLevel) -> Walk {
        let n = node.syntax();
        match syn::child(n, K::NAME_REF) {
            // `db.*`: that schema.
            Some(nr) => {
                if let Some(db) = self.ident_or_incomplete(&nr) {
                    self.push(
                        TouchedAccess::Ddl,
                        TouchedKind::Schema,
                        vec![db],
                        Self::unknown(),
                        n.text_range(),
                        true,
                    );
                }
            }
            // `*.*` (every schema) and `*` (the current database, or every one): no object
            // names them.
            None => self.incomplete(IncompleteWhy::ImplicitObjects, Some(n.text_range())),
        }
        Walk::Children
    }

    // ## m5-t22-fr1 (I5): account and role statements; M8 gates them by statement kind.
    fn visit_grant_stmt(&mut self, node: &ast::GrantStmt) -> Walk {
        self.principal_grant(node.syntax());
        Walk::Children
    }

    fn visit_revoke_stmt(&mut self, node: &ast::RevokeStmt) -> Walk {
        self.principal_grant(node.syntax());
        Walk::Children
    }

    fn visit_create_user_stmt(&mut self, node: &ast::CreateUserStmt) -> Walk {
        self.incomplete(IncompleteWhy::Principal, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_create_role_stmt(&mut self, node: &ast::CreateRoleStmt) -> Walk {
        self.incomplete(IncompleteWhy::Principal, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_set_password(&mut self, node: &ast::SetPassword) -> Walk {
        self.incomplete(IncompleteWhy::Principal, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_user_spec(&mut self, node: &ast::UserSpec) -> Walk {
        // `ALTER USER`, MariaDB `GRANT … TO user IDENTIFIED BY …` (a grantee alone is not).
        let n = node.syntax();
        let grantee = n
            .ancestors()
            .skip(1)
            .take(2)
            .any(|p| matches!(p.kind(), K::GRANT_STMT | K::REVOKE_STMT));
        if !grantee || syn::child(n, K::AUTH_OPTION).is_some() {
            self.incomplete(IncompleteWhy::Principal, Some(n.text_range()));
        }
        Walk::Children
    }

    // ## m5-t22-fr1 (minor): a side effect outside the catalog's objects.
    fn visit_notify_stmt(&mut self, node: &ast::NotifyStmt) -> Walk {
        self.incomplete(IncompleteWhy::SideEffect, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_listen_stmt(&mut self, node: &ast::ListenStmt) -> Walk {
        self.incomplete(IncompleteWhy::SideEffect, Some(node.syntax().text_range()));
        Walk::Children
    }

    fn visit_unlisten_stmt(&mut self, node: &ast::UnlistenStmt) -> Walk {
        self.incomplete(IncompleteWhy::SideEffect, Some(node.syntax().text_range()));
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
        // `DROP USER|ROLE|GROUP` (I5).
        if syn::child(n, K::OBJECT_KIND)
            .is_some_and(|k| syn::has_word(&k, &["USER", "ROLE", "GROUP"]))
        {
            self.incomplete(IncompleteWhy::Principal, Some(n.text_range()));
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
            // A locking clause's writes are `Walker::locked`'s (I1).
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
            // ## m5-t16b: a `JSON_TABLE` (MySQL, MariaDB, PostgreSQL) or PostgreSQL `XMLTABLE`
            // is a range item named by its alias (it shadows a relation of that name further
            // out) and names no table: never a written target.
            K::TABLE_REF | K::SUBQUERY_REF | K::FUNCTION_REF | K::JSON_TABLE | K::XML_TABLE => {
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
    // The kind words between `ON` and the first object (a node): `ON t` has none (a table).
    let words: Vec<String> = n
        .children_with_tokens()
        .filter(|e| !e.kind().is_trivia())
        .skip_while(|e| {
            !e.as_token()
                .is_some_and(|t| t.text().eq_ignore_ascii_case("ON"))
        })
        .skip(1)
        .map_while(|e| e.into_token())
        .filter(|t| matches!(t.kind(), K::WORD | K::IDENT))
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

/// ## m5-t22-fr2 (I-a): the type names PostgreSQL's grammar reads as keywords and maps to
/// `pg_catalog` itself (`SystemTypeName`: `Numeric`, `Bit`, `Character`, `ConstDatetime`), never
/// through the search path. Multi-word forms (`double precision`, `character varying`,
/// `interval`) hold no qualified name and never reach the check.
fn is_pg_keyword_type(t: &str) -> bool {
    const KEYWORD_TYPES: &[&str] = &[
        "int",
        "integer",
        "smallint",
        "bigint",
        "real",
        "float",
        "decimal",
        "dec",
        "numeric",
        "boolean",
        "bit",
        "char",
        "character",
        "varchar",
        "nchar",
        "time",
        "timestamp",
    ];
    KEYWORD_TYPES.contains(&t)
}

/// The one-part relation references of `stmt` that the walk reads as CTE references (in scope
/// at their position), for the cross-check against the PostgreSQL path (`sql-safety`'s
/// `touched_cross_check`).
#[doc(hidden)]
pub fn cte_references(stmt: &Stmt, d: &DialectCtx) -> Vec<Ident> {
    let pinned = PinnedSession::unknown();
    let w = Walker {
        d,
        pinned: &pinned,
        cat: None,
        out: TouchedObjects::unknown(),
        ranges: Default::default(),
    };
    w.cte_refs(stmt.syntax())
}
