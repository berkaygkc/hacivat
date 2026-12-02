//! A statement's effects on later statements (SQL-SEM-02; Task 22) and their folding under the
//! resolve modes of D-055 (SQL-RES-04).
//!
//! **Reading.** [`stmt_effects_in`] reads one statement's tree (never its `StmtKind`, which is not
//! a summary of what it does) into [`StmtEffects`]: the catalog changes as a [`DdlDelta`] (the
//! producer rules of `sql-catalog`'s `delta` module, ADR 0010 `## m5-t05`), what a rollback of
//! them leaves (`undo`), the session changes ([`SessionOp`]: PostgreSQL `SET search_path` /
//! `SET SCHEMA` / anything that moves `$user`, MySQL/MariaDB `USE`, SQLite `ATTACH`/`DETACH`) and
//! the transaction control ([`TxnOp`]). Whatever it cannot read is **unknown**, never "no
//! effect": an unmodelled statement (PostgreSQL `DO`, `CALL`, `EXECUTE`, `CREATE EXTENSION`, a
//! compound block, an admin statement, a tree with an error node, …) sets
//! [`StmtEffects::unknown`] and an `UnknownScope { schema: None }`.
//!
//! **What is not an effect (decisions, `## m5-t22`).** DML and queries change no catalog name
//! (SEM-02 step 5), except `SELECT … INTO` and `CREATE TABLE … AS`; user functions, triggers and
//! events are not followed (their bodies could do anything; the classifier, not this reading,
//! answers for safety). A PostgreSQL call of `set_config` makes the search path unknown.
//!
//! **Folding.** [`fold_effects`] answers the context before a statement: in
//! [`ResolveMode::Playground`] the start context as is (file effects ignored); in
//! [`ResolveMode::Script`] the start with the file's effects folded in order: catalog deltas
//! (each with the search path in force, so [`overlay_view`] places it as the server did), the
//! session's search path and database, and transactions (a PostgreSQL or SQLite `ROLLBACK`
//! appends the `undo` of every delta since its `BEGIN` or savepoint: the names become `Unknown`,
//! never `Missing`; MySQL/MariaDB DDL commits implicitly and is never undone; PostgreSQL settings
//! roll back with the transaction and `SET LOCAL` ends with it).

use std::sync::Arc;

use sql_catalog::delta::{CatOp, DdlDelta, ObjDef, ObjKind, ObjRef};
use sql_catalog::lookup::{Lookup, UnknownReason};
use sql_catalog::types::{ColumnInfo, GeneratedKind, IdentityKind, Name};
use sql_catalog::{CatalogView, OverlayView, SearchPathEntry};
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, PgWireFlavor};
use sql_ident::Ident;
use sql_ident::key::{IdentCtx, IdentKey, NameClass, match_key};
use sql_syntax::SyntaxKind as K;
use sql_syntax::SyntaxNode;
use sql_syntax::ast::{AstNode, Stmt};

use crate::context::{ResolveMode, StmtContext};

/// What one statement does to the context of later ones. No `Default`: an empty, known effect
/// set is a claim only a reading of a statement may make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StmtEffects {
    /// The catalog changes, in order (`sql-catalog`'s producer rules).
    pub delta: DdlDelta,
    /// What is left if a `ROLLBACK` undoes `delta`: every name it touched becomes `Unknown`
    /// (`Drop` + `UnknownScope`; ADR 0010 `## m5-t05`: "a rolled-back create is `Drop` +
    /// `UnknownScope`"). Empty when `delta` is.
    pub undo: DdlDelta,
    /// The session changes, in order.
    pub session: Vec<SessionOp>,
    /// The transaction control, in order (`COMMIT AND CHAIN` is a commit and a begin).
    pub txn: Vec<TxnOp>,
    /// The statement may have changed the context in a way nobody could read (an unmodelled
    /// statement, dynamic SQL, an unreadable tree): later lookups answer `Unknown`, the search
    /// path and the current database become unknown, and `delta` holds an
    /// `UnknownScope { schema: None }`.
    pub unknown: bool,
}

/// One session change a statement makes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SessionOp {
    /// PostgreSQL `SET [SESSION | LOCAL] search_path …`, `SET SCHEMA '…'`: the listed schemas
    /// in order (`pg_catalog` and the temporary schema are placed by the fold, as the server
    /// does), `None` when a part cannot be read (`$user`, an expression, a name whose key is
    /// server-dependent). Transactional: a rollback reverts it; `local` ends with the
    /// transaction (and has no effect outside one).
    SetSearchPath {
        listed: Option<Vec<IdentKey>>,
        local: bool,
    },
    /// The search path changed in a way nobody can read: `SET search_path TO DEFAULT`, `RESET
    /// search_path`, `RESET ALL`, `SET ROLE`, `SET SESSION AUTHORIZATION`, `RESET ROLE` (they move
    /// `$user`), a `set_config` call. PostgreSQL only, transactional like a `SET`.
    SearchPathUnknown { local: bool },
    /// MySQL/MariaDB `USE db`: the current database, as written and keyed.
    Use { database: Name, key: IdentKey },
    /// The current database changed to one nobody can read (an unreadable `USE`, psql `\c`).
    DatabaseUnknown,
    /// SQLite `ATTACH … AS schema` (`None`: the schema name cannot be read).
    Attach { schema: Option<IdentKey> },
    /// SQLite `DETACH schema`.
    Detach { schema: Option<IdentKey> },
    /// PostgreSQL: a temporary object was created, so the session's temporary schema exists
    /// and leads the search path from here on (the overlay's `pg_temp`).
    TempSchemaUsed,
}

/// Transaction control, with the dialect's rule for what a rollback undoes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TxnOp {
    /// `BEGIN`, `START TRANSACTION`.
    Begin,
    /// `COMMIT`, `END`. `ends_local_settings`: PostgreSQL's `SET LOCAL` ends here.
    Commit { ends_local_settings: bool },
    /// `ROLLBACK`, `ABORT`. `undoes_ddl`: PostgreSQL and SQLite (transactional DDL), not
    /// MySQL/MariaDB (DDL commits implicitly, SEM-02 step 4); `undoes_settings`: PostgreSQL.
    Rollback {
        undoes_ddl: bool,
        undoes_settings: bool,
    },
    /// `SAVEPOINT name` (the name folded as the dialect compares it).
    Savepoint(Arc<str>),
    /// `ROLLBACK TO [SAVEPOINT] name`.
    RollbackTo {
        savepoint: Arc<str>,
        undoes_ddl: bool,
        undoes_settings: bool,
    },
    /// `RELEASE [SAVEPOINT] name`.
    Release(Arc<str>),
}

impl StmtEffects {
    /// Effects nobody could read (fail closed).
    pub fn unknown() -> StmtEffects {
        StmtEffects {
            delta: DdlDelta(vec![CatOp::UnknownScope { schema: None }]),
            undo: DdlDelta::default(),
            session: Vec::new(),
            txn: Vec::new(),
            unknown: true,
        }
    }

    /// A reading that found nothing yet (crate-private: only a reading may claim "no effect").
    fn read_empty() -> StmtEffects {
        StmtEffects {
            delta: DdlDelta::default(),
            undo: DdlDelta::default(),
            session: Vec::new(),
            txn: Vec::new(),
            unknown: false,
        }
    }

    /// Whether the statement changes nothing later statements could see: no catalog change, no
    /// session change, no transaction end (a `COMMIT`, `ROLLBACK` or `ROLLBACK TO` may revert
    /// settings or changes the reader cannot see), and nothing unknown.
    pub fn leaves_context_unchanged(&self) -> bool {
        !self.unknown
            && self.delta.is_empty()
            && self.session.is_empty()
            && self
                .txn
                .iter()
                .all(|t| matches!(t, TxnOp::Begin | TxnOp::Savepoint(_) | TxnOp::Release(_)))
    }
}

/// The effects of `stmt`, keyed with an identifier context that pins nothing the dialect leaves
/// to the server (MySQL/MariaDB `lower_case_table_names`, PostgreSQL's encoding): names whose key
/// depends on it become `UnknownScope` (fail closed). Callers that know the connection's
/// [`IdentCtx`] (the catalog's) use [`stmt_effects_in`].
pub fn stmt_effects(stmt: &Stmt, d: &DialectCtx) -> StmtEffects {
    stmt_effects_in(stmt, d, &unpinned_ident_ctx(d.id))
}

/// The effects of `stmt` under `ident` (the connection's identifier context: delta keys must
/// match the catalog's).
pub fn stmt_effects_in(stmt: &Stmt, d: &DialectCtx, ident: &IdentCtx) -> StmtEffects {
    let mut r = Reader {
        d,
        ident,
        default_schema: None,
        out: StmtEffects::read_empty(),
    };
    r.stmt(stmt.syntax());
    r.finish()
}

/// An identifier context that pins nothing server-dependent: MySQL/MariaDB with an unknown
/// `lower_case_table_names` (no stored-name rule for databases and tables), no encoding.
pub(crate) fn unpinned_ident_ctx(d: DialectId) -> IdentCtx {
    IdentCtx {
        dialect: d,
        lower_case_table_names: u8::MAX,
        encoding: None,
    }
}

/// The effects of a client command (psql `\cmd`, a mysql client command, sqlite3 `.cmd`) of a
/// script, by its text. A command that only formats or prints output, sets a client variable,
/// changes the delimiter or ends a statement has none; every other one (psql `\c`, `\i`,
/// `\gexec`; mysql `source`, `connect`, `use`; sqlite3 `.open`, `.read`, …) is unknown.
pub fn client_command_effects(text: &str, flavor: ClientFlavor) -> StmtEffects {
    let word = text.trim_start();
    let head: &str = word
        .split(|c: char| c.is_ascii_whitespace())
        .next()
        .unwrap_or("");
    let harmless: &[&str] = match flavor {
        ClientFlavor::Psql => &[
            "\\echo", "\\qecho", "\\warn", "\\set", "\\unset", "\\pset", "\\timing", "\\x", "\\a",
            "\\t", "\\p", "\\r", "\\g", "\\gx", "\\;", "\\f", "\\H", "\\T", "\\C",
        ],
        ClientFlavor::MySqlCli => &[
            "delimiter",
            "\\d",
            "\\g",
            "\\G",
            "\\c",
            "warnings",
            "\\W",
            "nowarning",
            "\\w",
            "prompt",
            "\\R",
            "pager",
            "\\P",
            "nopager",
            "\\n",
            "print",
            "\\p",
        ],
        ClientFlavor::Sqlite3 => &[
            ".mode",
            ".headers",
            ".header",
            ".echo",
            ".timer",
            ".width",
            ".separator",
            ".nullvalue",
            ".print",
            ".changes",
            ".bail",
        ],
        _ => &[],
    };
    // psql's and sqlite3's commands are case-sensitive; the mysql client's words are not.
    let known = harmless.iter().any(|h| match flavor {
        ClientFlavor::MySqlCli => h.eq_ignore_ascii_case(head),
        _ => *h == head,
    });
    if known && !head.is_empty() {
        StmtEffects::read_empty()
    } else {
        StmtEffects::unknown()
    }
}

// ------------------------------------------------------------------------------------------
// Reading one statement.

struct Reader<'a> {
    d: &'a DialectCtx,
    ident: &'a IdentCtx,
    /// The schema of a PostgreSQL `CREATE SCHEMA s` element's unqualified names.
    default_schema: Option<IdentKey>,
    out: StmtEffects,
}

/// The result of naming an object: the keyed reference and its spelling, or the schema of the
/// `UnknownScope` to write instead (`None`: every schema).
type Named = Result<(ObjRef, Name), Option<IdentKey>>;

/// What a `DROP` kind word run names.
enum DropKind {
    Obj(ObjKind),
    /// Not modelled by the overlay and changing no relation or routine name (an index, a
    /// trigger, a policy, an account, …).
    NoOp,
    /// Drops objects nobody can list (an extension's members, a server's foreign tables, …).
    Unknown,
}

impl Reader<'_> {
    fn dialect(&self) -> DialectId {
        self.d.id
    }

    fn pg(&self) -> bool {
        pg_like(self.d.id)
    }

    fn finish(mut self) -> StmtEffects {
        if self.out.unknown {
            self.out.delta.0.push(CatOp::UnknownScope { schema: None });
        }
        self.out
    }

    fn unknown(&mut self) {
        self.out.unknown = true;
    }

    /// Records `op` and what a rollback of it leaves.
    fn emit(&mut self, op: CatOp) {
        let mut undo: Vec<CatOp> = Vec::new();
        let mark = |schema: Option<IdentKey>| CatOp::UnknownScope { schema };
        match &op {
            CatOp::Create(def) | CatOp::Replace(def) => {
                undo.push(CatOp::Drop {
                    obj: def.obj.clone(),
                    if_exists: true,
                });
                undo.push(mark(match def.obj.kind {
                    ObjKind::Schema => None,
                    _ => def.obj.schema.clone(),
                }));
            }
            CatOp::Drop { obj, .. } => undo.push(mark(match obj.kind {
                ObjKind::Schema => Some(obj.name.clone()),
                _ => obj.schema.clone(),
            })),
            CatOp::Rename { obj, new_name } => match self.key(new_name, class_of(obj.kind)) {
                Some(name) => {
                    undo.push(CatOp::Drop {
                        obj: ObjRef {
                            kind: obj.kind,
                            schema: obj.schema.clone(),
                            name,
                        },
                        if_exists: true,
                    });
                    undo.push(mark(match obj.kind {
                        ObjKind::Schema => None,
                        _ => obj.schema.clone(),
                    }));
                }
                None => undo.push(mark(None)),
            },
            CatOp::AlterAddColumn { rel, .. }
            | CatOp::AlterDropColumn { rel, .. }
            | CatOp::AlterColumnType { rel, .. } => {
                undo.push(CatOp::Drop {
                    obj: rel.clone(),
                    if_exists: true,
                });
                undo.push(mark(rel.schema.clone()));
            }
            // A comment is display only; an unknown scope stays unknown.
            CatOp::Comment { .. } | CatOp::UnknownScope { .. } => {}
            // `CatOp` is non-exhaustive: an op this reader does not know undoes to "unknown".
            _ => undo.push(mark(None)),
        }
        if self.pg()
            && let CatOp::Create(def) | CatOp::Replace(def) = &op
            && (def.temporary
                || def
                    .obj
                    .schema
                    .as_ref()
                    .is_some_and(|s| s.as_str() == "pg_temp"))
            && !self.out.session.contains(&SessionOp::TempSchemaUsed)
        {
            self.out.session.push(SessionOp::TempSchemaUsed);
        }
        self.out.delta.0.push(op);
        self.out.undo.0.extend(undo);
    }

    fn unknown_scope(&mut self, schema: Option<IdentKey>) {
        self.out.delta.0.push(CatOp::UnknownScope { schema });
    }

    /// The relation `obj` exists, or not, with contents nobody can read: a tombstone made
    /// `Unknown` by the marker that follows (the overlay's rule for earlier tombstones).
    fn relation_unknown(&mut self, obj: &ObjRef) {
        self.emit(CatOp::Drop {
            obj: obj.clone(),
            if_exists: true,
        });
        self.unknown_scope(obj.schema.clone());
    }

    fn named_unknown(&mut self, named: &Named) {
        match named {
            Ok((obj, _)) => self.relation_unknown(obj),
            Err(schema) => self.unknown_scope(schema.clone()),
        }
    }

    fn key(&self, id: &Ident, class: NameClass) -> Option<IdentKey> {
        match_key(self.dialect(), self.ident, &id.text, id.quoted, class).ok()
    }

    /// The object `parts` names, of `kind`.
    fn obj(&self, parts: &[Ident], kind: ObjKind) -> Named {
        let class = class_of(kind);
        if kind == ObjKind::Schema {
            let [one] = parts else { return Err(None) };
            let name = self.key(one, NameClass::Schema).ok_or(None)?;
            return Ok((
                ObjRef {
                    kind,
                    schema: None,
                    name,
                },
                one.text.clone(),
            ));
        }
        match parts {
            [one] => {
                let schema = self.default_schema.clone();
                let name = self.key(one, class).ok_or_else(|| schema.clone())?;
                Ok((ObjRef { kind, schema, name }, one.text.clone()))
            }
            [s, n] => {
                let schema = self.key(s, NameClass::Schema).ok_or(None)?;
                let name = self.key(n, class).ok_or_else(|| Some(schema.clone()))?;
                Ok((
                    ObjRef {
                        kind,
                        schema: Some(schema),
                        name,
                    },
                    n.text.clone(),
                ))
            }
            // PostgreSQL's `db.schema.name` (the current database or an error: which one is
            // not known here) and anything longer.
            [_, s, _] if self.pg() => Err(self.key(s, NameClass::Schema)),
            _ => Err(None),
        }
    }

    fn obj_of(&self, qn: Option<SyntaxNode>, kind: ObjKind) -> Named {
        match qn.and_then(|q| syn::qualified(self.d, &q)) {
            Some(parts) => self.obj(&parts, kind),
            None => Err(None),
        }
    }

    // --------------------------------------------------------------------------------------
    // Statements.

    fn stmt(&mut self, n: &SyntaxNode) {
        if syn::has_unparsed(n) {
            self.unknown();
            return;
        }
        match n.kind() {
            K::SELECT_STMT => self.select_into(n),
            // Data changes, reads and utilities that rename nothing (SEM-02 step 5; the
            // classifier, not this reading, answers for what they do).
            K::VALUES_STMT
            | K::TABLE_STMT
            | K::INSERT_STMT
            | K::UPDATE_STMT
            | K::DELETE_STMT
            | K::MERGE_STMT
            | K::TRUNCATE_STMT
            | K::COPY_STMT
            | K::LOAD_DATA_STMT
            | K::SHOW_STMT
            | K::LOCK_STMT
            | K::UNLOCK_STMT
            | K::HANDLER_STMT
            | K::LISTEN_STMT
            | K::UNLISTEN_STMT
            | K::NOTIFY_STMT
            | K::GRANT_STMT
            | K::REVOKE_STMT
            | K::DECLARE_CURSOR_STMT
            | K::CLOSE_STMT
            | K::DEALLOCATE_STMT
            | K::PREPARE_STMT
            | K::REFRESH_MATVIEW_STMT
            | K::CHECKPOINT_STMT
            | K::VACUUM_STMT
            | K::ANALYZE_STMT
            | K::REINDEX_STMT
            | K::PRAGMA_STMT
            | K::XA_STMT
            | K::CREATE_POLICY_STMT
            | K::CREATE_TRIGGER_STMT
            | K::CREATE_INDEX_STMT
            | K::CREATE_USER_STMT
            | K::CREATE_ROLE_STMT
            | K::ALTER_SEQUENCE_STMT => {}
            K::CREATE_TABLE_STMT => self.create_table(n),
            K::CREATE_VIEW_STMT => self.create_view(n),
            K::CREATE_SCHEMA_STMT => self.create_schema(n),
            K::CREATE_FUNCTION_STMT => self.create_routine(n, ObjKind::Function),
            K::CREATE_PROCEDURE_STMT => self.create_routine(n, ObjKind::Procedure),
            K::CREATE_SEQUENCE_STMT => self.create_relation_like(n, ObjKind::Sequence),
            K::CREATE_VIRTUAL_TABLE_STMT => self.create_relation_like(n, ObjKind::Table),
            K::CREATE_TYPE_STMT | K::CREATE_DOMAIN_STMT => {
                let named = self.obj_of(syn::child(n, K::QUALIFIED_NAME), ObjKind::Type);
                match named {
                    Ok((obj, spelling)) => self.emit(CatOp::Create(ObjDef {
                        obj,
                        spelling,
                        columns: None,
                        temporary: false,
                    })),
                    Err(schema) => self.unknown_scope(schema),
                }
            }
            K::ALTER_TABLE_STMT => self.alter_table(n),
            K::ALTER_STMT => self.alter_other(n),
            K::RENAME_STMT => self.rename(n),
            K::DROP_STMT => self.drop(n),
            K::COMMENT_STMT => self.comment(n),
            K::SET_STMT => self.set(n),
            K::RESET_STMT => self.reset(n),
            K::USE_STMT => self.use_db(n),
            K::BEGIN_STMT => self.out.txn.push(TxnOp::Begin),
            K::COMMIT_STMT => {
                self.out.txn.push(TxnOp::Commit {
                    ends_local_settings: self.pg(),
                });
                if chains(n) {
                    self.out.txn.push(TxnOp::Begin);
                }
            }
            K::ROLLBACK_STMT => self.rollback(n),
            K::SAVEPOINT_STMT => match self.savepoint_name(n) {
                Some(s) => self.out.txn.push(TxnOp::Savepoint(s)),
                None => self.unknown(),
            },
            K::RELEASE_STMT => match self.savepoint_name(n) {
                Some(s) => self.out.txn.push(TxnOp::Release(s)),
                None => self.unknown(),
            },
            K::EXPLAIN_STMT => self.explain(n),
            K::ATTACH_STMT => {
                let schema = self.attach_schema(n, true);
                self.out.session.push(SessionOp::Attach { schema });
            }
            K::DETACH_STMT => {
                let schema = self.attach_schema(n, false);
                self.out.session.push(SessionOp::Detach { schema });
            }
            K::DISCARD_STMT => {
                // `DISCARD ALL | TEMP` drop the session's temporary objects (and ALL resets
                // the settings); PLANS and SEQUENCES rename nothing.
                if syn::has_word(n, &["ALL", "TEMP", "TEMPORARY"]) {
                    self.unknown();
                }
            }
            // MySQL/MariaDB `DO expr, …` evaluates expressions; PostgreSQL's `DO` runs a block.
            K::DO_STMT if syn::has_token(n, &[K::STRING, K::DOLLAR_STRING]) => self.unknown(),
            K::DO_STMT => {}
            // `CALL`, `EXECUTE`, `CREATE EXTENSION`, `CREATE EVENT`, compound and procedural
            // statements, admin statements, `UNKNOWN_STMT`, and any statement node this reader
            // does not know.
            _ => self.unknown(),
        }
        // `set_config('search_path', …)` sets the path; `pg_reload_conf()` gives the session
        // every setting it has not overridden itself.
        // ## m5-t22-fr1 (C2): `set_config` may set any setting, `client_encoding` included: the
        // rest of the text may lex differently, so its effects are unknown.
        if self.pg() && syn::calls_named(n, "set_config") {
            self.unknown();
        }
        // ## m5-t22-fr2 (R1): a call whose name cannot be read (`U&"set_c\006fnfig"`) may be
        // `set_config`. (R2): a write to `pg_settings` sets a setting, `client_encoding` and
        // `search_path` included.
        if syn::has_unreadable_call(n) || (self.pg() && syn::writes_pg_settings(n)) {
            self.unknown();
        }
        if self.pg() && syn::calls_named(n, "pg_reload_conf") {
            self.out
                .session
                .push(SessionOp::SearchPathUnknown { local: false });
        }
    }

    /// `SELECT … INTO [TEMP | UNLOGGED] [TABLE] t` (PostgreSQL): creates `t` with the query's
    /// output names. MySQL's `INTO OUTFILE | DUMPFILE | @v` change no catalog.
    fn select_into(&mut self, n: &SyntaxNode) {
        let core = syn::child(n, K::SELECT_CORE);
        let into_table = n
            .children()
            .chain(core.iter().flat_map(SyntaxNode::children))
            .filter(|c| c.kind() == K::INTO_CLAUSE)
            .find_map(|c| syn::child(&c, K::INTO_TABLE));
        let Some(it) = into_table else { return };
        let temporary = syn::has_word(&it, &["TEMP", "TEMPORARY"]);
        let named = self.obj_of(syn::child(&it, K::QUALIFIED_NAME), ObjKind::Table);
        match named {
            Ok((obj, spelling)) => {
                let columns = self.output_columns(n);
                self.emit(CatOp::Create(ObjDef {
                    obj,
                    spelling,
                    columns,
                    temporary,
                }));
            }
            Err(schema) => self.unknown_scope(schema),
        }
    }

    fn create_table(&mut self, n: &SyntaxNode) {
        let temporary = syn::has_word(n, &["TEMP", "TEMPORARY"]);
        let replace = syn::child(n, K::OR_REPLACE).is_some();
        let if_not_exists = syn::child(n, K::IF_NOT_EXISTS).is_some();
        let on_commit_drop =
            syn::child(n, K::ON_COMMIT_CLAUSE).is_some_and(|c| syn::has_word(&c, &["DROP"]));
        let named = self.obj_of(syn::child(n, K::QUALIFIED_NAME), ObjKind::Table);
        let Ok((obj, spelling)) = named else {
            self.named_unknown(&named);
            return;
        };
        if if_not_exists || on_commit_drop {
            // `IF NOT EXISTS` over an existing table changes nothing, and the fold has no
            // catalog to tell (T5 carry); `ON COMMIT DROP` drops it at the transaction's end.
            self.relation_unknown(&obj);
            return;
        }
        let elements = syn::child(n, K::TABLE_ELEMENT_LIST);
        let columns = if let Some(ctas) = syn::child(n, K::CREATE_TABLE_AS) {
            match (&elements, syn::child(&ctas, K::SELECT_STMT)) {
                (None, Some(q)) => self.output_columns(&q),
                _ => None,
            }
        } else if [K::PARTITION_OF, K::INHERITS_CLAUSE, K::LIKE_TABLE]
            .iter()
            .any(|k| syn::child(n, *k).is_some())
        {
            None
        } else {
            elements.and_then(|e| self.element_columns(&e))
        };
        let def = ObjDef {
            obj,
            spelling,
            columns,
            temporary,
        };
        self.emit(if replace {
            CatOp::Replace(def)
        } else {
            CatOp::Create(def)
        });
    }

    fn create_view(&mut self, n: &SyntaxNode) {
        let kind = if syn::has_word(n, &["MATERIALIZED"]) {
            ObjKind::MaterializedView
        } else {
            ObjKind::View
        };
        let temporary = syn::has_word(n, &["TEMP", "TEMPORARY"]);
        let replace = syn::child(n, K::OR_REPLACE).is_some();
        let named = self.obj_of(syn::child(n, K::QUALIFIED_NAME), kind);
        let Ok((obj, spelling)) = named else {
            self.named_unknown(&named);
            return;
        };
        if syn::child(n, K::IF_NOT_EXISTS).is_some() {
            self.relation_unknown(&obj);
            return;
        }
        let columns = self.view_columns(n);
        let def = ObjDef {
            obj,
            spelling,
            columns,
            temporary,
        };
        self.emit(if replace {
            CatOp::Replace(def)
        } else {
            CatOp::Create(def)
        });
    }

    /// A view's columns: its column list, then the query's output names past it.
    fn view_columns(&self, n: &SyntaxNode) -> Option<Vec<ColumnInfo>> {
        let outputs = syn::child(n, K::SELECT_STMT).and_then(|q| self.output_columns(&q));
        let Some(list) = syn::child(n, K::COLUMN_ALIAS_LIST) else {
            return outputs;
        };
        let mut names = Vec::new();
        for name in syn::children(&list, K::NAME) {
            let id = syn::ident_of(self.d, &name)?;
            names.push(self.column_info(&id, "")?);
        }
        let outputs = outputs?;
        if names.len() > outputs.len() {
            return None;
        }
        names.extend(outputs.into_iter().skip(names.len()));
        self.distinct(names)
    }

    fn create_schema(&mut self, n: &SyntaxNode) {
        // `CREATE SCHEMA AUTHORIZATION role` names the schema after the role.
        let name = syn::child(n, K::NAME).and_then(|x| syn::ident_of(self.d, &x));
        let Some(id) = name else {
            self.unknown();
            return;
        };
        let Ok((obj, spelling)) = self.obj(std::slice::from_ref(&id), ObjKind::Schema) else {
            // Its elements' unqualified names would land nobody knows where.
            self.unknown();
            return;
        };
        if syn::child(n, K::IF_NOT_EXISTS).is_some() {
            // It may exist already, with objects of its own: unknown, never empty.
            self.unknown_scope(Some(obj.name));
            return;
        }
        let schema = obj.name.clone();
        self.emit(CatOp::Create(ObjDef {
            obj,
            spelling,
            columns: None,
            temporary: false,
        }));
        let elements: Vec<SyntaxNode> = n.children().filter(|c| Stmt::can_cast(c.kind())).collect();
        if elements.is_empty() {
            return;
        }
        let saved = self.default_schema.replace(schema);
        for e in &elements {
            self.stmt(e);
        }
        self.default_schema = saved;
    }

    fn create_routine(&mut self, n: &SyntaxNode, kind: ObjKind) {
        let replace = syn::child(n, K::OR_REPLACE).is_some();
        match self.obj_of(syn::child(n, K::QUALIFIED_NAME), kind) {
            Ok((obj, spelling)) => {
                let def = ObjDef {
                    obj,
                    spelling,
                    columns: None,
                    temporary: false,
                };
                self.emit(if replace {
                    CatOp::Replace(def)
                } else {
                    CatOp::Create(def)
                });
            }
            Err(schema) => self.unknown_scope(schema),
        }
    }

    /// A sequence or a SQLite virtual table: a relation whose columns are not read.
    fn create_relation_like(&mut self, n: &SyntaxNode, kind: ObjKind) {
        let temporary = syn::has_word(n, &["TEMP", "TEMPORARY"]);
        let replace = syn::child(n, K::OR_REPLACE).is_some();
        let named = self.obj_of(syn::child(n, K::QUALIFIED_NAME), kind);
        let Ok((obj, spelling)) = named else {
            self.named_unknown(&named);
            return;
        };
        if syn::child(n, K::IF_NOT_EXISTS).is_some() {
            self.relation_unknown(&obj);
            return;
        }
        let def = ObjDef {
            obj,
            spelling,
            columns: None,
            temporary,
        };
        self.emit(if replace {
            CatOp::Replace(def)
        } else {
            CatOp::Create(def)
        });
    }

    fn alter_table(&mut self, n: &SyntaxNode) {
        let named = self.obj_of(syn::child(n, K::QUALIFIED_NAME), ObjKind::Table);
        let Ok((rel, _)) = named else {
            self.named_unknown(&named);
            return;
        };
        let actions: Vec<SyntaxNode> = n
            .children()
            .filter(|c| !matches!(c.kind(), K::QUALIFIED_NAME | K::IF_EXISTS))
            .collect();
        let moves = actions
            .iter()
            .any(|a| matches!(a.kind(), K::RENAME_TABLE | K::SET_SCHEMA));
        if moves && actions.len() > 1 {
            // A rename among other actions (MySQL): the order the server applies them in is
            // not modelled; the old name is gone and the new one has unknown columns.
            self.relation_unknown(&rel);
            match actions.iter().find(|a| a.kind() == K::RENAME_TABLE) {
                Some(rt) => {
                    let target = self.obj_of(syn::child(rt, K::QUALIFIED_NAME), ObjKind::Table);
                    self.create_unknown_columns(target);
                }
                None => self.unknown_scope(None),
            }
            return;
        }
        for a in &actions {
            match a.kind() {
                K::ADD_COLUMN => {
                    match syn::child(a, K::COLUMN_DEF).and_then(|cd| self.column_def(&cd, &[])) {
                        Some(col) => self.emit(CatOp::AlterAddColumn {
                            rel: rel.clone(),
                            col,
                        }),
                        None => self.relation_unknown(&rel),
                    }
                }
                K::DROP_COLUMN => {
                    match syn::child(a, K::NAME_REF).and_then(|x| syn::ident_of(self.d, &x)) {
                        Some(col) => self.emit(CatOp::AlterDropColumn {
                            rel: rel.clone(),
                            col,
                        }),
                        None => self.relation_unknown(&rel),
                    }
                }
                K::ALTER_COLUMN => {
                    let col = syn::child(a, K::NAME_REF).and_then(|x| syn::ident_of(self.d, &x));
                    let action = syn::child(a, K::ALTER_COLUMN_ACTION);
                    let ty = action
                        .as_ref()
                        .filter(|x| syn::has_word(x, &["TYPE"]))
                        .and_then(|x| syn::child(x, K::TYPE_REF));
                    match (col, ty) {
                        (Some(col), Some(ty)) => self.emit(CatOp::AlterColumnType {
                            rel: rel.clone(),
                            col,
                            type_text: syn::compact_text(&ty),
                        }),
                        // Defaults, nullability, storage, identity and expressions: not
                        // modelled by the op set, so the relation is unknown.
                        _ => self.relation_unknown(&rel),
                    }
                }
                // Constraints change no name (the overlay already answers a file-created
                // relation's foreign keys `Unknown`); owners and options neither.
                K::ADD_CONSTRAINT | K::DROP_CONSTRAINT | K::OWNER_TO | K::TABLE_OPTION => {}
                K::RENAME_TABLE => {
                    let parts =
                        syn::child(a, K::QUALIFIED_NAME).and_then(|q| syn::qualified(self.d, &q));
                    match parts.as_deref() {
                        Some([new]) => self.emit(CatOp::Rename {
                            obj: rel.clone(),
                            new_name: new.clone(),
                        }),
                        Some(parts) => {
                            let target = self.obj(parts, ObjKind::Table);
                            self.emit(CatOp::Drop {
                                obj: rel.clone(),
                                if_exists: false,
                            });
                            self.create_unknown_columns(target);
                        }
                        None => self.relation_unknown(&rel),
                    }
                }
                K::SET_SCHEMA => self.set_schema(&rel, a),
                // `MODIFY`, `CHANGE`, `RENAME COLUMN` (order, types and names move), and any
                // action not read.
                _ => self.relation_unknown(&rel),
            }
        }
    }

    /// `… SET SCHEMA s`: `obj` moves to `s` with unknown columns.
    fn set_schema(&mut self, obj: &ObjRef, set_schema: &SyntaxNode) {
        let schema = syn::child(set_schema, K::NAME).and_then(|x| syn::ident_of(self.d, &x));
        let target = match schema.and_then(|s| self.key(&s, NameClass::Schema)) {
            Some(s) => Ok((
                ObjRef {
                    kind: obj.kind,
                    schema: Some(s),
                    name: obj.name.clone(),
                },
                Name::from(obj.name.as_str()),
            )),
            None => Err(None),
        };
        self.emit(CatOp::Drop {
            obj: obj.clone(),
            if_exists: false,
        });
        self.create_unknown_columns(target);
    }

    /// A relation (or routine, type) that now exists under `target`, contents unknown.
    fn create_unknown_columns(&mut self, target: Named) {
        match target {
            Ok((obj, spelling)) => self.emit(CatOp::Create(ObjDef {
                obj,
                spelling,
                columns: None,
                temporary: false,
            })),
            Err(schema) => self.unknown_scope(schema),
        }
    }

    /// `ALTER_STMT`: `ALTER kind name SET SCHEMA s`, MySQL's `ALTER VIEW … AS`, and the forms
    /// that rename nothing.
    fn alter_other(&mut self, n: &SyntaxNode) {
        if let Some(ss) = syn::child(n, K::SET_SCHEMA) {
            let kind = match self.drop_kind(n) {
                DropKind::Obj(k) if k != ObjKind::Schema => k,
                _ => {
                    self.unknown();
                    return;
                }
            };
            match self.obj_of(syn::child(n, K::QUALIFIED_NAME), kind) {
                Ok((obj, _)) => self.set_schema(&obj, &ss),
                Err(schema) => self.unknown_scope(schema),
            }
        } else if syn::has_word(n, &["VIEW"]) && syn::child(n, K::SELECT_STMT).is_some() {
            match self.obj_of(syn::child(n, K::QUALIFIED_NAME), ObjKind::View) {
                Ok((obj, spelling)) => {
                    let columns = self.view_columns(n);
                    self.emit(CatOp::Replace(ObjDef {
                        obj,
                        spelling,
                        columns,
                        temporary: false,
                    }));
                }
                Err(schema) => self.unknown_scope(schema),
            }
        } else if syn::has_word(n, &["EVENT"]) {
            self.unknown();
        } else if syn::has_word(n, &["USER", "DATABASE", "SCHEMA", "PROCEDURE", "FUNCTION"]) {
            // Options and accounts: no name changes.
        } else {
            self.unknown();
        }
    }

    fn rename(&mut self, n: &SyntaxNode) {
        let pairs: Vec<SyntaxNode> = syn::children(n, K::RENAME_PAIR).collect();
        if !pairs.is_empty() {
            if !syn::has_word(n, &["TABLE", "TABLES"]) {
                return; // `RENAME USER`
            }
            for p in pairs {
                let mut qs = syn::children(&p, K::QUALIFIED_NAME);
                let (Some(old), Some(new)) = (qs.next(), qs.next()) else {
                    self.unknown_scope(None);
                    continue;
                };
                let old_parts = syn::qualified(self.d, &old);
                let new_parts = syn::qualified(self.d, &new);
                let from = match &old_parts {
                    Some(p) => self.obj(p, ObjKind::Table),
                    None => Err(None),
                };
                match (from, old_parts.as_deref(), new_parts.as_deref()) {
                    (Ok((obj, _)), Some([_]), Some([to])) => self.emit(CatOp::Rename {
                        obj,
                        new_name: to.clone(),
                    }),
                    (Ok((obj, _)), _, Some(to)) => {
                        let target = self.obj(to, ObjKind::Table);
                        self.emit(CatOp::Drop {
                            obj,
                            if_exists: false,
                        });
                        self.create_unknown_columns(target);
                    }
                    (from, _, _) => {
                        self.named_unknown(&from);
                        self.unknown_scope(None);
                    }
                }
            }
            return;
        }
        // PostgreSQL `ALTER kind name RENAME [COLUMN | CONSTRAINT] [old] TO new`.
        let kind = self.drop_kind(n);
        let column_or_constraint =
            syn::has_word(n, &["COLUMN", "CONSTRAINT"]) || syn::child(n, K::NAME_REF).is_some();
        match kind {
            DropKind::Obj(kind) => {
                let named = self.obj_of(syn::child(n, K::QUALIFIED_NAME), kind);
                if column_or_constraint {
                    if !syn::has_word(n, &["CONSTRAINT"]) {
                        self.named_unknown(&named);
                    }
                    return;
                }
                let new = syn::child(n, K::NAME).and_then(|x| syn::ident_of(self.d, &x));
                match (named, new) {
                    (Ok((obj, _)), Some(new_name)) => {
                        self.emit(CatOp::Rename { obj, new_name });
                    }
                    (named, _) => {
                        self.named_unknown(&named);
                        self.unknown_scope(None);
                    }
                }
            }
            DropKind::NoOp => {}
            DropKind::Unknown => self.unknown(),
        }
    }

    /// What the `OBJECT_KIND` word run of `n` names.
    fn drop_kind(&self, n: &SyntaxNode) -> DropKind {
        let Some(k) = syn::child(n, K::OBJECT_KIND) else {
            return DropKind::Unknown;
        };
        let words: Vec<String> = syn::tokens(&k)
            .map(|t| t.text().to_ascii_uppercase())
            .collect();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["TABLE"] | ["FOREIGN", "TABLE"] => DropKind::Obj(ObjKind::Table),
            ["VIEW"] => DropKind::Obj(ObjKind::View),
            ["MATERIALIZED", "VIEW"] => DropKind::Obj(ObjKind::MaterializedView),
            ["SEQUENCE"] => DropKind::Obj(ObjKind::Sequence),
            ["SCHEMA"] => DropKind::Obj(ObjKind::Schema),
            ["DATABASE"] if mysql_like(self.dialect()) => DropKind::Obj(ObjKind::Schema),
            // Another PostgreSQL database: nothing of this one.
            ["DATABASE"] => DropKind::NoOp,
            ["FUNCTION"] | ["AGGREGATE"] | ["ROUTINE"] => DropKind::Obj(ObjKind::Function),
            ["PROCEDURE"] => DropKind::Obj(ObjKind::Procedure),
            ["TYPE"] | ["DOMAIN"] => DropKind::Obj(ObjKind::Type),
            ["INDEX"]
            | ["TRIGGER"]
            | ["POLICY"]
            | ["RULE"]
            | ["EVENT"]
            | ["USER"]
            | ["ROLE"]
            | ["GROUP"]
            | ["PUBLICATION"]
            | ["SUBSCRIPTION"]
            | ["STATISTICS"]
            | ["COLLATION"]
            | ["CONVERSION"]
            | ["TABLESPACE"]
            | ["CAST"]
            | ["LANGUAGE"]
            | ["OPERATOR"]
            | ["SERVER"]
            | ["PREPARE"] => DropKind::NoOp,
            _ => DropKind::Unknown,
        }
    }

    fn drop(&mut self, n: &SyntaxNode) {
        let if_exists = syn::child(n, K::IF_EXISTS).is_some();
        let cascade = syn::has_word(n, &["CASCADE"]);
        match self.drop_kind(n) {
            DropKind::Obj(kind) => {
                for t in syn::children(n, K::DROP_TARGET) {
                    let Some(qn) = syn::child(&t, K::QUALIFIED_NAME) else {
                        continue; // an account (`DROP USER`)
                    };
                    match self.obj_of(Some(qn), kind) {
                        Ok((obj, _)) => self.emit(CatOp::Drop { obj, if_exists }),
                        Err(schema) => self.unknown_scope(schema),
                    }
                }
            }
            DropKind::NoOp => {}
            DropKind::Unknown => self.unknown(),
        }
        if cascade {
            // Dependent objects (views, keys, routines) anywhere may go with it.
            self.unknown_scope(None);
        }
    }

    fn comment(&mut self, n: &SyntaxNode) {
        let DropKind::Obj(
            kind @ (ObjKind::Table | ObjKind::View | ObjKind::MaterializedView | ObjKind::Sequence),
        ) = self.drop_kind(n)
        else {
            return;
        };
        let text = match syn::first_token_of(n, &[K::STRING]) {
            Some(t) => match syn::unquote_string(self.d, t.text()) {
                Some(s) => Some(Name::from(s.as_str())),
                None => return,
            },
            None => None,
        };
        if let Ok((obj, _)) = self.obj_of(syn::child(n, K::QUALIFIED_NAME), kind) {
            self.emit(CatOp::Comment { obj, text });
        }
    }

    fn set(&mut self, n: &SyntaxNode) {
        for a in syn::children(n, K::SET_ASSIGNMENT) {
            // ## m5-t22-fr1 (C2): a client-encoding change (`SET NAMES`, `SET CHARACTER SET`,
            // `character_set_client`, PostgreSQL `client_encoding`) re-lexes the rest of the
            // text on the server (a gbk/SJIS 0x5C trailing byte): nothing after it is read as
            // the server reads it.
            if syn::has_word(&a, &["NAMES"]) || syn::child(&a, K::CHARACTER_SET_CLAUSE).is_some() {
                self.unknown();
                continue;
            }
            let lowered = a.text().to_string().to_ascii_lowercase();
            if lowered.contains("character_set_client") || lowered.contains("client_encoding") {
                self.unknown();
                continue;
            }
            if mysql_like(self.dialect()) {
                // `sql_mode` changes how later statements lex and parse.
                if lowered.contains("sql_mode") {
                    self.unknown();
                }
                continue;
            }
            if !self.pg() {
                continue;
            }
            let local = syn::has_word(&a, &["LOCAL"]);
            if let Some(target) = syn::child(&a, K::QUALIFIED_NAME) {
                let Some(parts) = syn::qualified(self.d, &target) else {
                    // ## m5-t22-fr1 (C1): a name nobody can read (`U&"…"`) may be
                    // `search_path`, `role` or `client_encoding`.
                    self.unknown();
                    continue;
                };
                let [name] = parts.as_slice() else {
                    continue; // a custom placeholder (`myapp.x`)
                };
                let name = name.text.to_ascii_lowercase();
                match name.as_str() {
                    "search_path" => {
                        let op = if syn::has_word(&a, &["CURRENT"]) {
                            SessionOp::SearchPathUnknown { local }
                        } else {
                            match syn::child(&a, K::SET_VALUE) {
                                Some(v) => self.search_path_value(&v, local),
                                None => SessionOp::SearchPathUnknown { local },
                            }
                        };
                        self.out.session.push(op);
                    }
                    "role" | "session_authorization" => {
                        self.out
                            .session
                            .push(SessionOp::SearchPathUnknown { local });
                    }
                    "standard_conforming_strings" => self.unknown(),
                    _ => {}
                }
            } else if syn::has_word(&a, &["ROLE", "AUTHORIZATION"]) {
                self.out
                    .session
                    .push(SessionOp::SearchPathUnknown { local });
            } else if syn::has_word(&a, &["SCHEMA"]) {
                let op = match syn::child(&a, K::SET_VALUE) {
                    Some(v) => self.search_path_value(&v, local),
                    None => SessionOp::SearchPathUnknown { local },
                };
                self.out.session.push(op);
            }
        }
    }

    /// A `SET search_path` value: names, quoted names and strings (a string is the server's
    /// list syntax: `'a, "B"'` is `a` and `B`); `DEFAULT`, `$user` and anything else unknown.
    fn search_path_value(&self, v: &SyntaxNode, local: bool) -> SessionOp {
        let mut listed: Vec<IdentKey> = Vec::new();
        let mut readable = !syn::has_word(v, &["DEFAULT"]);
        for e in v.children_with_tokens() {
            if !readable {
                break;
            }
            let ids: Option<Vec<Ident>> = match &e {
                sql_syntax::NodeOrToken::Token(t) => match t.kind() {
                    K::COMMA => continue,
                    k if k.is_trivia() => continue,
                    _ => syn::ident_of_token(self.d, t).map(|i| vec![i]),
                },
                sql_syntax::NodeOrToken::Node(x) => match x.kind() {
                    K::COLUMN_REF => syn::child(x, K::QUALIFIED_NAME)
                        .and_then(|q| syn::qualified(self.d, &q))
                        .filter(|p| p.len() == 1),
                    K::LITERAL => syn::first_token_of(x, &[K::STRING])
                        .filter(|_| syn::tokens(x).count() == 1)
                        .and_then(|t| syn::unquote_string(self.d, t.text()))
                        .and_then(|s| pg_ident_list(&s)),
                    _ => None,
                },
            };
            match ids {
                Some(ids) => {
                    for id in ids {
                        if id.text.contains('$') && id.text.eq_ignore_ascii_case("$user") {
                            readable = false;
                            break;
                        }
                        match self.key(&id, NameClass::Schema) {
                            Some(k) => listed.push(k),
                            None => readable = false,
                        }
                    }
                }
                None => readable = false,
            }
        }
        if readable && !listed.is_empty() {
            SessionOp::SetSearchPath {
                listed: Some(listed),
                local,
            }
        } else {
            SessionOp::SetSearchPath {
                listed: None,
                local,
            }
        }
    }

    fn reset(&mut self, n: &SyntaxNode) {
        if !self.pg() {
            self.unknown();
            return;
        }
        if syn::has_word(n, &["ALL"]) {
            self.unknown(); // `standard_conforming_strings` and every setting
            return;
        }
        if syn::has_word(n, &["AUTHORIZATION"]) {
            self.out
                .session
                .push(SessionOp::SearchPathUnknown { local: false });
            return;
        }
        let Some(target) = syn::child(n, K::QUALIFIED_NAME) else {
            return; // `RESET TIME ZONE`, `RESET TRANSACTION ISOLATION LEVEL`
        };
        let Some(parts) = syn::qualified(self.d, &target) else {
            // ## m5-t22-fr1 (C1): an unreadable name may be any setting.
            self.unknown();
            return;
        };
        let name = match parts.as_slice() {
            [one] => one.text.to_ascii_lowercase(),
            _ => return, // a custom placeholder
        };
        match name.as_str() {
            "search_path" | "role" | "session_authorization" => self
                .out
                .session
                .push(SessionOp::SearchPathUnknown { local: false }),
            // ## m5-t22-fr1 (C2): `client_encoding` re-lexes the rest of the text.
            "standard_conforming_strings" | "client_encoding" => self.unknown(),
            _ => {}
        }
    }

    fn use_db(&mut self, n: &SyntaxNode) {
        let id = syn::child(n, K::NAME).and_then(|x| syn::ident_of(self.d, &x));
        match id.and_then(|i| self.key(&i, NameClass::Database).map(|k| (i, k))) {
            Some((i, key)) => self.out.session.push(SessionOp::Use {
                database: i.text,
                key,
            }),
            None => self.out.session.push(SessionOp::DatabaseUnknown),
        }
    }

    fn rollback(&mut self, n: &SyntaxNode) {
        let undoes_ddl = !mysql_like(self.dialect());
        let undoes_settings = self.pg();
        if syn::has_word(n, &["TO"]) {
            match self.savepoint_name(n) {
                Some(savepoint) => self.out.txn.push(TxnOp::RollbackTo {
                    savepoint,
                    undoes_ddl,
                    undoes_settings,
                }),
                None => self.unknown(),
            }
            return;
        }
        self.out.txn.push(TxnOp::Rollback {
            undoes_ddl,
            undoes_settings,
        });
        if chains(n) {
            self.out.txn.push(TxnOp::Begin);
        }
    }

    /// A savepoint's name, folded as the dialect compares it (PostgreSQL folds unquoted names;
    /// SQLite and MySQL compare ASCII-caselessly).
    fn savepoint_name(&self, n: &SyntaxNode) -> Option<Arc<str>> {
        let id = syn::child(n, K::NAME).and_then(|x| syn::ident_of(self.d, &x))?;
        Some(if self.pg() {
            sql_ident::fold(self.dialect(), &id.text, id.quoted)
        } else {
            Arc::from(id.text.to_ascii_lowercase())
        })
    }

    fn explain(&mut self, n: &SyntaxNode) {
        let Some(inner) = n.children().find(|c| Stmt::can_cast(c.kind())) else {
            return; // `DESCRIBE t`, `EXPLAIN t` (MySQL): a table's columns
        };
        match explain_executes(self.d, n) {
            Some(true) => self.stmt(&inner),
            Some(false) => {}
            None => self.unknown(),
        }
    }

    /// SQLite `ATTACH … AS schema` / `DETACH schema`: the schema as a name or a string.
    fn attach_schema(&self, n: &SyntaxNode, attach: bool) -> Option<IdentKey> {
        let exprs: Vec<SyntaxNode> = n
            .children()
            .filter(|c| !matches!(c.kind(), K::ERROR))
            .collect();
        let e = if attach { exprs.get(1) } else { exprs.first() }?;
        let id = match e.kind() {
            K::COLUMN_REF => syn::child(e, K::QUALIFIED_NAME)
                .and_then(|q| syn::qualified(self.d, &q))
                .and_then(|p| match p.as_slice() {
                    [one] => Some(one.clone()),
                    _ => None,
                }),
            K::LITERAL => syn::first_token_of(e, &[K::STRING])
                .and_then(|t| syn::unquote_string(self.d, t.text()))
                .map(|s| Ident {
                    text: Arc::from(s.as_str()),
                    quoted: true,
                }),
            _ => None,
        }?;
        self.key(&id, NameClass::Schema)
    }

    // --------------------------------------------------------------------------------------
    // Columns.

    /// The stored name of column `id` with type `type_name`; `None` when the server's stored
    /// name is not known (a key that is server-dependent).
    fn column_info(&self, id: &Ident, type_name: &str) -> Option<ColumnInfo> {
        self.key(id, NameClass::Column)?;
        let stored = if self.pg() {
            sql_ident::fold(self.dialect(), &id.text, id.quoted)
        } else {
            id.text.clone()
        };
        Some(ColumnInfo::named(&stored, type_name))
    }

    /// A table element list's columns; `None` when one cannot be read (or a `LIKE` copies
    /// columns nobody listed).
    fn element_columns(&self, list: &SyntaxNode) -> Option<Vec<ColumnInfo>> {
        if syn::child(list, K::LIKE_TABLE).is_some() {
            return None;
        }
        let pk: Vec<IdentKey> = list
            .descendants()
            .filter(|x| x.kind() == K::TABLE_PRIMARY_KEY)
            .flat_map(|x| {
                x.descendants()
                    .filter(|c| c.kind() == K::COLUMN_REF)
                    .collect::<Vec<_>>()
            })
            .filter_map(|c| {
                let parts = syn::qualified(self.d, &syn::child(&c, K::QUALIFIED_NAME)?)?;
                match parts.as_slice() {
                    [one] => self.key(one, NameClass::Column),
                    _ => None,
                }
            })
            .collect();
        let mut cols = Vec::new();
        for cd in syn::children(list, K::COLUMN_DEF) {
            cols.push(self.column_def(&cd, &pk)?);
        }
        self.distinct(cols)
    }

    fn distinct(&self, cols: Vec<ColumnInfo>) -> Option<Vec<ColumnInfo>> {
        let mut seen: Vec<IdentKey> = Vec::with_capacity(cols.len());
        for c in &cols {
            let k = self.key(
                &Ident {
                    text: c.name.clone(),
                    quoted: true,
                },
                NameClass::Column,
            )?;
            if seen.contains(&k) {
                return None; // the server refuses the statement
            }
            seen.push(k);
        }
        Some(cols)
    }

    fn column_def(&self, cd: &SyntaxNode, table_pk: &[IdentKey]) -> Option<ColumnInfo> {
        let id = syn::child(cd, K::NAME).and_then(|x| syn::ident_of(self.d, &x))?;
        let ty = syn::child(cd, K::TYPE_REF)
            .map(|t| syn::compact_text(&t))
            .unwrap_or_default();
        let mut col = self.column_info(&id, &ty)?;
        if self
            .key(&id, NameClass::Column)
            .is_some_and(|k| table_pk.contains(&k))
        {
            col.in_pk = true;
            if !matches!(self.dialect(), DialectId::Sqlite) {
                col.nullable = false;
            }
        }
        for cc in syn::children(cd, K::COLUMN_CONSTRAINT) {
            for kind in cc.children() {
                match kind.kind() {
                    K::NOT_NULL_CONSTRAINT => col.nullable = false,
                    K::NULL_CONSTRAINT => col.nullable = true,
                    K::PRIMARY_KEY_CONSTRAINT => {
                        col.in_pk = true;
                        // SQLite keeps NULLs allowed in most primary keys.
                        if !matches!(self.dialect(), DialectId::Sqlite) {
                            col.nullable = false;
                        }
                    }
                    K::DEFAULT_CONSTRAINT => {
                        col.default_raw = kind.children().next().map(|e| syn::compact_text(&e));
                    }
                    K::GENERATED_CONSTRAINT => {
                        if syn::has_word(&kind, &["IDENTITY"]) {
                            col.identity = Some(if syn::has_word(&kind, &["ALWAYS"]) {
                                IdentityKind::Always
                            } else {
                                IdentityKind::ByDefault
                            });
                            col.nullable = false;
                        } else {
                            col.generated =
                                Some(if syn::has_word(&kind, &["STORED", "PERSISTENT"]) {
                                    GeneratedKind::Stored
                                } else {
                                    GeneratedKind::Virtual
                                });
                        }
                    }
                    K::AUTO_INCREMENT => col.identity = Some(IdentityKind::AutoIncrement),
                    _ => {}
                }
            }
        }
        Some(col)
    }

    /// A query's output columns by name (types unknown: empty); `None` unless every output
    /// has a name the server is certain to give (an alias, or a plain column reference).
    fn output_columns(&self, select: &SyntaxNode) -> Option<Vec<ColumnInfo>> {
        let mut body = select.children().find(|c| {
            matches!(
                c.kind(),
                K::SELECT_CORE | K::SET_OPERATION | K::PAREN_QUERY | K::VALUES_STMT | K::TABLE_STMT
            )
        })?;
        // A set operation's names are its first operand's; a parenthesised query's its own.
        loop {
            body = match body.kind() {
                K::SET_OPERATION => body.children().next()?,
                K::PAREN_QUERY => {
                    let inner = syn::child(&body, K::SELECT_STMT)?;
                    inner.children().find(|c| {
                        matches!(
                            c.kind(),
                            K::SELECT_CORE | K::SET_OPERATION | K::PAREN_QUERY | K::VALUES_STMT
                        )
                    })?
                }
                K::SELECT_CORE => break,
                _ => return None,
            };
        }
        let targets = syn::child(&body, K::TARGET_LIST)?;
        let mut cols = Vec::new();
        for t in syn::children(&targets, K::TARGET) {
            if syn::child(&t, K::STAR).is_some() {
                return None;
            }
            let id = if let Some(alias) = syn::child(&t, K::ALIAS) {
                match syn::child(&alias, K::NAME) {
                    Some(name) => syn::ident_of(self.d, &name)?,
                    None => {
                        let s = syn::first_token_of(&alias, &[K::STRING])?;
                        Ident {
                            text: Arc::from(syn::unquote_string(self.d, s.text())?.as_str()),
                            quoted: true,
                        }
                    }
                }
            } else {
                let cr = t.children().next().filter(|c| c.kind() == K::COLUMN_REF)?;
                syn::qualified(self.d, &syn::child(&cr, K::QUALIFIED_NAME)?)?.pop()?
            };
            cols.push(self.column_info(&id, "")?);
        }
        self.distinct(cols)
    }
}

/// `… AND CHAIN` (not `AND NO CHAIN`).
fn chains(n: &SyntaxNode) -> bool {
    syn::has_word(n, &["CHAIN"]) && !syn::words_before(n, "CHAIN").contains(&"NO".to_string())
}

/// Whether an `EXPLAIN` runs its statement: `ANALYZE`/`ANALYSE` as a flag or as an option
/// (PostgreSQL option names compared ASCII-caselessly, quoted or not: `("ANALYZE")` is read the
/// conservative way), with a boolean value; `None` when an option value cannot be read.
pub(crate) fn explain_executes(d: &DialectCtx, n: &SyntaxNode) -> Option<bool> {
    let Some(opts) = syn::child(n, K::EXPLAIN_OPTIONS) else {
        return Some(false);
    };
    let mut runs = false;
    for f in syn::children(&opts, K::EXPLAIN_FLAG) {
        if syn::has_word(&f, &["ANALYZE", "ANALYSE"]) {
            runs = true;
        }
    }
    for o in syn::children(&opts, K::EXPLAIN_OPTION) {
        // An option name nobody can read could be ANALYZE.
        let name = syn::child(&o, K::NAME).and_then(|x| syn::ident_of(d, &x))?;
        if !(name.text.eq_ignore_ascii_case("analyze") || name.text.eq_ignore_ascii_case("analyse"))
        {
            continue;
        }
        let value: Vec<String> = o
            .descendants_with_tokens()
            .filter_map(|e| e.into_token())
            .filter(|t| !t.kind().is_trivia())
            .skip(1)
            .map(|t| t.text().to_ascii_lowercase())
            .collect();
        match value
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            []
            | ["true"]
            | ["on"]
            | ["1"]
            | ["yes"]
            | ["'true'"]
            | ["'on'"]
            | ["'yes'"]
            | ["'1'"] => runs = true,
            ["false"] | ["off"] | ["0"] | ["no"] | ["'false'"] | ["'off'"] | ["'no'"] | ["'0'"] => {
            }
            _ => return None,
        }
    }
    Some(runs)
}

/// The name class a delta key of `kind` is built with.
fn class_of(kind: ObjKind) -> NameClass {
    match kind {
        ObjKind::Schema => NameClass::Schema,
        ObjKind::Table | ObjKind::View | ObjKind::MaterializedView | ObjKind::Sequence => {
            NameClass::Table
        }
        ObjKind::Function | ObjKind::Procedure => NameClass::Routine,
        ObjKind::Trigger => NameClass::Trigger,
        _ => NameClass::Other,
    }
}

pub(crate) fn pg_like(d: DialectId) -> bool {
    matches!(d, DialectId::Postgres | DialectId::PgWire(_))
}

/// PostgreSQL's own identifier rule (the forks with its parser).
pub(crate) fn pg_rule(d: DialectId) -> bool {
    matches!(
        d,
        DialectId::Postgres | DialectId::PgWire(PgWireFlavor::Timescale | PgWireFlavor::Yugabyte)
    )
}

pub(crate) fn mysql_like(d: DialectId) -> bool {
    matches!(d, DialectId::MySql | DialectId::MariaDb)
}

/// The server's list syntax of a `search_path` string (`SplitIdentifierString`): names split at
/// commas, trimmed, a double-quoted name exact (doubled quotes undone), an unquoted one as
/// written (the key folds it); `None` on anything else.
fn pg_ident_list(s: &str) -> Option<Vec<Ident>> {
    let mut out = Vec::new();
    let mut chars = s.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            chars.next();
        }
        let mut text = String::new();
        let quoted = chars.peek() == Some(&'"');
        if quoted {
            chars.next();
            loop {
                match chars.next()? {
                    '"' if chars.peek() == Some(&'"') => {
                        chars.next();
                        text.push('"');
                    }
                    '"' => break,
                    c => text.push(c),
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ',' || c.is_ascii_whitespace() {
                    break;
                }
                text.push(c);
                chars.next();
            }
        }
        while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            chars.next();
        }
        if text.is_empty() {
            return None;
        }
        out.push(Ident {
            text: Arc::from(text.as_str()),
            quoted,
        });
        match chars.next() {
            None => return Some(out),
            Some(',') => {}
            Some(_) => return None,
        }
    }
}

// ------------------------------------------------------------------------------------------
// Folding.

/// The context before the next statement: `start` with `before`'s effects folded in under
/// `mode` (Playground ignores the file's own effects, D-055).
pub fn fold_effects(
    start: &StmtContext,
    before: &[Arc<StmtEffects>],
    mode: ResolveMode,
) -> StmtContext {
    match mode {
        ResolveMode::Playground => start.clone(),
        ResolveMode::Script => {
            let mut f = Fold::new(start);
            for e in before {
                f.apply(e);
            }
            f.finish()
        }
    }
}

/// An overlay of `base` with `ctx`'s deltas, each placed under the search path in force when it
/// was made (an in-file `SET search_path` between two creates puts them in different schemas),
/// answering `ctx`'s search path last when the file changed it.
pub fn overlay_view(base: Arc<dyn CatalogView>, ctx: &StmtContext) -> OverlayView {
    let base_path = base.search_path();
    let mut view = OverlayView::new(base, Vec::new());
    for (i, d) in ctx.deltas.iter().enumerate() {
        let path = ctx
            .delta_paths
            .get(i)
            .cloned()
            .flatten()
            .unwrap_or_else(|| base_path.clone());
        view = view.with_search_path(path).apply(d.clone());
    }
    if ctx.path_from_file {
        view.with_search_path(ctx.session.search_path.clone())
    } else {
        view.with_search_path(base_path)
    }
}

type Path = Lookup<Arc<[SearchPathEntry]>>;

#[derive(Debug, Clone)]
struct PathState {
    session: Path,
    local: Option<Path>,
    /// The file set the path (a `SET`, `USE`, `ATTACH`): deltas record it for placement.
    by_file: bool,
}

struct Txn {
    /// `ctx.deltas.len()` at `BEGIN`.
    begin: usize,
    at_begin: PathState,
    /// Savepoints in order: name, `ctx.deltas.len()` and the path there.
    savepoints: Vec<(Arc<str>, usize, PathState)>,
    /// SQLite: the savepoint that opened the transaction (its `RELEASE` commits).
    opened_by: Option<Arc<str>>,
}

struct Fold {
    ctx: StmtContext,
    /// Where the file's deltas start in `ctx.deltas`.
    file_start: usize,
    /// For each of the file's deltas: what a rollback of it leaves, and the path it was placed
    /// under.
    undo: Vec<(Arc<DdlDelta>, Option<Path>)>,
    path: PathState,
    temp_lead: bool,
    txn: Option<Txn>,
}

fn unknown_path() -> Path {
    Lookup::Unknown(UnknownReason::NotLoaded)
}

impl Fold {
    fn new(start: &StmtContext) -> Fold {
        let mut ctx = start.clone();
        ctx.delta_paths.resize(ctx.deltas.len(), None);
        Fold {
            file_start: ctx.deltas.len(),
            undo: Vec::new(),
            path: PathState {
                session: ctx.session.search_path.clone(),
                local: None,
                by_file: false,
            },
            temp_lead: false,
            txn: None,
            ctx,
        }
    }

    fn effective(&self) -> Path {
        let p = self
            .path
            .local
            .clone()
            .unwrap_or_else(|| self.path.session.clone());
        match p {
            Lookup::Found(entries)
                if self.temp_lead && !entries.iter().any(|e| e.relations_only) =>
            {
                let lead = SearchPathEntry {
                    schema: pg_key("pg_temp"),
                    relations_only: true,
                    must_exist: true,
                };
                Lookup::Found(
                    std::iter::once(lead)
                        .chain(entries.iter().cloned())
                        .collect(),
                )
            }
            p => p,
        }
    }

    fn placement(&self) -> Option<Path> {
        self.path.by_file.then(|| self.effective())
    }

    fn push_delta(&mut self, delta: DdlDelta, undo: DdlDelta) {
        if delta.is_empty() {
            return;
        }
        let place = self.placement();
        self.ctx.deltas.push(Arc::new(delta));
        self.ctx.delta_paths.push(place.clone());
        self.undo.push((Arc::new(undo), place));
    }

    /// Appends the undo of every file delta from `from` (an index into `ctx.deltas`).
    fn roll_back_ddl(&mut self, from: usize) {
        let first = from.max(self.file_start) - self.file_start;
        let undos: Vec<(Arc<DdlDelta>, Option<Path>)> = self
            .undo
            .get(first..)
            .map(<[_]>::to_vec)
            .unwrap_or_default();
        for (u, place) in undos {
            if u.is_empty() {
                continue;
            }
            self.ctx.deltas.push(u.clone());
            self.ctx.delta_paths.push(place.clone());
            // An undo is never undone again: it only makes names unknown.
            self.undo.push((Arc::new(DdlDelta::default()), place));
        }
    }

    fn apply(&mut self, e: &StmtEffects) {
        self.push_delta(e.delta.clone(), e.undo.clone());
        if e.unknown {
            self.ctx.effects_unknown = true;
            self.path.session = unknown_path();
            self.path.local = None;
            self.path.by_file = true;
            self.ctx.session.database = None;
        }
        for op in &e.session {
            self.session_op(op);
        }
        for op in &e.txn {
            self.txn_op(op);
        }
        self.ctx.session.search_path = self.effective();
    }

    fn session_op(&mut self, op: &SessionOp) {
        match op {
            SessionOp::SetSearchPath { listed, local } => {
                let next = match listed {
                    Some(l) => self.pg_path(l),
                    None => unknown_path(),
                };
                self.set_path(next, *local);
            }
            SessionOp::SearchPathUnknown { local } => self.set_path(unknown_path(), *local),
            SessionOp::Use { database, key } => {
                self.ctx.session.database = Some(database.clone());
                self.path = PathState {
                    session: Lookup::Found(Arc::from(vec![SearchPathEntry {
                        schema: key.clone(),
                        relations_only: false,
                        must_exist: false,
                    }])),
                    local: None,
                    by_file: true,
                };
            }
            SessionOp::DatabaseUnknown => {
                self.ctx.session.database = None;
                self.ctx.effects_unknown = true;
                self.path = PathState {
                    session: unknown_path(),
                    local: None,
                    by_file: true,
                };
            }
            SessionOp::Attach { schema } | SessionOp::Detach { schema } => {
                let attach = matches!(op, SessionOp::Attach { .. });
                let next = match (&self.path.session, schema, &self.txn) {
                    // SQLite refuses ATTACH/DETACH inside a transaction.
                    (Lookup::Found(entries), Some(s), None) => {
                        let mut v: Vec<SearchPathEntry> =
                            entries.iter().filter(|e| &e.schema != s).cloned().collect();
                        if attach {
                            v.push(SearchPathEntry {
                                schema: s.clone(),
                                relations_only: false,
                                must_exist: false,
                            });
                        }
                        Lookup::Found(Arc::from(v))
                    }
                    _ => unknown_path(),
                };
                self.path = PathState {
                    session: next,
                    local: None,
                    by_file: true,
                };
                if let (true, Some(s)) = (attach, schema) {
                    // The attached database's objects are not known: never `Missing` there.
                    let marker = DdlDelta(vec![CatOp::UnknownScope {
                        schema: Some(s.clone()),
                    }]);
                    self.push_delta(marker, DdlDelta::default());
                }
            }
            SessionOp::TempSchemaUsed => self.temp_lead = true,
        }
    }

    fn set_path(&mut self, next: Path, local: bool) {
        if local {
            if self.txn.as_ref().is_some_and(|t| t.opened_by.is_none()) {
                self.path.local = Some(next);
            } else {
                // ## m5-t22-fr1: with no `BEGIN` in the file, the session may have a transaction
                // open (the setting holds until it ends) or not (no effect): not known.
                self.path.local = Some(unknown_path());
            }
            self.path.by_file = true;
        } else {
            self.path.session = next;
            self.path.local = None;
            self.path.by_file = true;
        }
    }

    /// PostgreSQL's order for a listed path: the temporary schema first unless listed (the
    /// session's, as the current path names it), `pg_catalog` next unless listed, then the
    /// listed schemas. `Unknown` when the current path is (whether a temporary schema exists
    /// is not known then).
    fn pg_path(&self, listed: &[IdentKey]) -> Path {
        let Lookup::Found(cur) = self.path.local.as_ref().unwrap_or(&self.path.session) else {
            return unknown_path();
        };
        let temp = cur.iter().find(|e| e.relations_only).cloned();
        let catalog = pg_key("pg_catalog");
        let pg_temp = pg_key("pg_temp");
        let mut out: Vec<SearchPathEntry> = Vec::new();
        if !listed.contains(&pg_temp)
            && let Some(t) = &temp
        {
            out.push(t.clone());
        }
        if !listed.contains(&catalog) {
            out.push(SearchPathEntry {
                schema: catalog.clone(),
                relations_only: false,
                must_exist: true,
            });
        }
        for k in listed {
            out.push(if *k == pg_temp {
                temp.clone().unwrap_or(SearchPathEntry {
                    schema: pg_temp.clone(),
                    relations_only: true,
                    must_exist: false,
                })
            } else {
                SearchPathEntry {
                    schema: k.clone(),
                    relations_only: false,
                    must_exist: *k == catalog,
                }
            });
        }
        Lookup::Found(Arc::from(out))
    }

    fn txn_op(&mut self, op: &TxnOp) {
        match op {
            TxnOp::Begin => {
                if self.txn.is_none() {
                    self.txn = Some(Txn {
                        begin: self.ctx.deltas.len(),
                        at_begin: self.path.clone(),
                        savepoints: Vec::new(),
                        opened_by: None,
                    });
                }
            }
            TxnOp::Commit {
                ends_local_settings,
            } => {
                if self.txn.take().is_none() && *ends_local_settings && !self.path.by_file {
                    // A transaction the session opened before the file: its `SET LOCAL`
                    // (inside the pinned path) ends here.
                    self.path.session = unknown_path();
                    self.path.by_file = true;
                }
                self.path.local = None;
            }
            TxnOp::Rollback {
                undoes_ddl,
                undoes_settings,
            } => match self.txn.take() {
                Some(t) => {
                    if *undoes_ddl {
                        self.roll_back_ddl(t.begin);
                    }
                    if *undoes_settings {
                        self.path = t.at_begin;
                    }
                    self.path.local = None;
                }
                None => {
                    // No `BEGIN` in the file: the session may have opened one before it, which
                    // this rolls back with everything the file did since.
                    if *undoes_ddl {
                        self.roll_back_ddl(self.file_start);
                    }
                    if *undoes_settings {
                        self.path = PathState {
                            session: unknown_path(),
                            local: None,
                            by_file: true,
                        };
                    }
                }
            },
            TxnOp::Savepoint(name) => {
                if self.txn.is_none() {
                    // SQLite: a savepoint outside a transaction opens one.
                    self.txn = Some(Txn {
                        begin: self.ctx.deltas.len(),
                        at_begin: self.path.clone(),
                        savepoints: Vec::new(),
                        opened_by: Some(name.clone()),
                    });
                }
                let at = self.ctx.deltas.len();
                let state = self.path.clone();
                if let Some(t) = &mut self.txn {
                    t.savepoints.push((name.clone(), at, state));
                }
            }
            TxnOp::RollbackTo {
                savepoint,
                undoes_ddl,
                undoes_settings,
            } => {
                let found = self.txn.as_mut().and_then(|t| {
                    let i = t.savepoints.iter().rposition(|(n, ..)| n == savepoint)?;
                    t.savepoints.truncate(i + 1);
                    Some((t.savepoints[i].1, t.savepoints[i].2.clone()))
                });
                // ## m5-t22-fr1: a PostgreSQL savepoint with no `BEGIN` in the file lives in a
                // transaction the session may or may not have open (else both statements
                // fail): the settings after it are not known.
                let implicit = self.txn.as_ref().is_some_and(|t| t.opened_by.is_some());
                let (from, state) = match (found, &self.txn) {
                    (Some(_), _) if implicit && *undoes_settings => {
                        (self.txn.as_ref().map_or(self.file_start, |t| t.begin), None)
                    }
                    (Some(f), _) => (f.0, Some(f.1)),
                    // An unknown savepoint: everything since the transaction (or the file)
                    // began is uncertain.
                    (None, Some(t)) => (t.begin, None),
                    (None, None) => (self.file_start, None),
                };
                if *undoes_ddl {
                    self.roll_back_ddl(from);
                }
                if *undoes_settings {
                    self.path = state.unwrap_or(PathState {
                        session: unknown_path(),
                        local: None,
                        by_file: true,
                    });
                }
            }
            TxnOp::Release(name) => {
                let mut commit = false;
                if let Some(t) = &mut self.txn {
                    if let Some(i) = t.savepoints.iter().rposition(|(n, ..)| n == name) {
                        t.savepoints.truncate(i);
                    }
                    commit = t.savepoints.is_empty() && t.opened_by.as_ref() == Some(name);
                }
                if commit {
                    self.txn = None;
                    self.path.local = None;
                }
            }
        }
    }

    fn finish(mut self) -> StmtContext {
        self.ctx.session.search_path = self.effective();
        self.ctx.path_from_file |= self.path.by_file || self.temp_lead;
        self.ctx
    }
}

/// A PostgreSQL schema key of a fixed lower-case name (PostgreSQL's stored names are exact).
fn pg_key(name: &str) -> IdentKey {
    match match_key(
        DialectId::Postgres,
        &IdentCtx::new(DialectId::Postgres),
        name,
        true,
        NameClass::Schema,
    ) {
        Ok(k) => k,
        Err(_) => unreachable!("an ASCII name always has a PostgreSQL key"),
    }
}

// ------------------------------------------------------------------------------------------
// Tree helpers shared with `touched`.

pub(crate) mod syn {
    use std::sync::Arc;

    use sql_dialect::{DialectCtx, DialectId};
    use sql_ident::Ident;
    use sql_syntax::{NodeOrToken, SyntaxKind as K, SyntaxNode, SyntaxToken};

    pub(crate) fn child(n: &SyntaxNode, k: K) -> Option<SyntaxNode> {
        n.children().find(|c| c.kind() == k)
    }

    pub(crate) fn children(n: &SyntaxNode, k: K) -> impl Iterator<Item = SyntaxNode> {
        n.children().filter(move |c| c.kind() == k)
    }

    /// `n`'s direct tokens that are not trivia.
    pub(crate) fn tokens(n: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> {
        n.children_with_tokens()
            .filter_map(NodeOrToken::into_token)
            .filter(|t| !t.kind().is_trivia())
    }

    /// Whether a direct word token of `n` spells one of `words` (ASCII-caselessly).
    pub(crate) fn has_word(n: &SyntaxNode, words: &[&str]) -> bool {
        tokens(n).any(|t| {
            matches!(t.kind(), K::WORD | K::IDENT)
                && words.iter().any(|w| t.text().eq_ignore_ascii_case(w))
        })
    }

    /// The upper-cased direct words of `n` before the first `word`.
    pub(crate) fn words_before(n: &SyntaxNode, word: &str) -> Vec<String> {
        tokens(n)
            .take_while(|t| !t.text().eq_ignore_ascii_case(word))
            .filter(|t| matches!(t.kind(), K::WORD | K::IDENT))
            .map(|t| t.text().to_ascii_uppercase())
            .collect()
    }

    pub(crate) fn has_token(n: &SyntaxNode, kinds: &[K]) -> bool {
        tokens(n).any(|t| kinds.contains(&t.kind()))
    }

    pub(crate) fn first_token_of(n: &SyntaxNode, kinds: &[K]) -> Option<SyntaxToken> {
        tokens(n).find(|t| kinds.contains(&t.kind()))
    }

    /// A node's text with runs of whitespace (and comments) collapsed to one space.
    pub(crate) fn compact_text(n: &SyntaxNode) -> Arc<str> {
        let mut out = String::new();
        let mut gap = false;
        for t in n
            .descendants_with_tokens()
            .filter_map(NodeOrToken::into_token)
        {
            if t.kind().is_trivia() {
                gap = !out.is_empty();
                continue;
            }
            if gap {
                out.push(' ');
                gap = false;
            }
            out.push_str(t.text());
        }
        Arc::from(out.as_str())
    }

    /// An identifier token as written: a word as is, a quoted one unquoted (`"…"`, `` `…` ``,
    /// `[…]`); `None` for anything else (PostgreSQL's `U&"…"` is not decoded).
    pub(crate) fn ident_of_token(d: &DialectCtx, t: &SyntaxToken) -> Option<Ident> {
        let _ = d;
        let text = t.text();
        match t.kind() {
            K::IDENT | K::WORD => {
                // A remapped quoted name keeps its quotes in the text; PostgreSQL's `U&"…"` is
                // not decoded.
                if text.len() > 1 && text.as_bytes()[..2].eq_ignore_ascii_case(b"u&") {
                    return None;
                }
                match text.chars().next() {
                    Some('"' | '`' | '[') => unquote_ident(text),
                    Some(_) => Some(Ident {
                        text: Arc::from(text),
                        quoted: false,
                    }),
                    None => None,
                }
            }
            K::QUOTED_IDENT => unquote_ident(text),
            _ => None,
        }
    }

    fn unquote_ident(text: &str) -> Option<Ident> {
        let open = text.chars().next()?;
        let close = match open {
            '"' => '"',
            '`' => '`',
            '[' => ']',
            _ => return None,
        };
        let inner = text.strip_prefix(open)?.strip_suffix(close)?;
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars().peekable();
        while let Some(c) = chars.next() {
            if c == close && open != '[' {
                // Only a doubled closing quote may stand inside.
                if chars.next() != Some(close) {
                    return None;
                }
            }
            out.push(c);
        }
        if out.is_empty() {
            return None;
        }
        Some(Ident {
            text: Arc::from(out.as_str()),
            quoted: true,
        })
    }

    /// The identifier a `NAME`/`NAME_REF` node holds.
    pub(crate) fn ident_of(d: &DialectCtx, n: &SyntaxNode) -> Option<Ident> {
        let mut ts = tokens(n);
        let t = ts.next()?;
        if ts.next().is_some() {
            return None;
        }
        ident_of_token(d, &t)
    }

    /// A `QUALIFIED_NAME`'s parts; `None` when one cannot be read.
    pub(crate) fn qualified(d: &DialectCtx, qn: &SyntaxNode) -> Option<Vec<Ident>> {
        let parts: Option<Vec<Ident>> =
            children(qn, K::NAME_REF).map(|p| ident_of(d, &p)).collect();
        parts.filter(|p| !p.is_empty())
    }

    /// A plain string literal's text: `'…'` with doubled quotes (MySQL also `"…"` without
    /// `ANSI_QUOTES`); `None` with a backslash where it may escape, a prefix (`E'…'`, `N'…'`,
    /// `_cs'…'`) or anything else.
    pub(crate) fn unquote_string(d: &DialectCtx, text: &str) -> Option<String> {
        let q = text.chars().next()?;
        if !(q == '\'' || q == '"' && matches!(d.id, DialectId::MySql | DialectId::MariaDb)) {
            return None;
        }
        let inner = text.strip_prefix(q)?.strip_suffix(q)?;
        let backslash_escapes = match d.id {
            DialectId::MySql | DialectId::MariaDb => !d.modes.no_backslash_escapes,
            DialectId::Postgres | DialectId::PgWire(_) => !d.modes.standard_conforming_strings,
            _ => false,
        };
        if backslash_escapes && inner.contains('\\') {
            return None;
        }
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == q && chars.next() != Some(q) {
                return None;
            }
            out.push(c);
        }
        Some(out)
    }

    /// Whether `n` holds anything the parser could not read: an `ERROR` or `UNKNOWN_STMT` node,
    /// an opaque `UNKNOWN_ALTER_ACTION`, a `MISSING_EXPR`, a node that misses a required child
    /// (Tolerant mode's repairs leave no node: `meets_requirements`, Strict's second line), or a
    /// lexer error token.
    pub(crate) fn has_unparsed(n: &SyntaxNode) -> bool {
        n.descendants_with_tokens().any(|e| match e {
            NodeOrToken::Node(x) => {
                matches!(
                    x.kind(),
                    K::ERROR | K::UNKNOWN_STMT | K::UNKNOWN_ALTER_ACTION | K::MISSING_EXPR
                ) || !sql_syntax::meets_requirements(&x)
            }
            NodeOrToken::Token(t) => matches!(t.kind(), K::UNKNOWN | K::EXECUTABLE_COMMENT),
        })
    }

    /// Whether `n` calls a function whose name cannot be read (PostgreSQL's `U&"…"`): it may be
    /// any function, `set_config` included.
    pub(crate) fn has_unreadable_call(n: &SyntaxNode) -> bool {
        n.descendants_with_tokens()
            .filter_map(NodeOrToken::into_node)
            .filter(|x| matches!(x.kind(), K::CALL_EXPR | K::CALL_STMT))
            .filter_map(|c| child(&c, K::QUALIFIED_NAME))
            .any(|q| {
                children(&q, K::NAME_REF).any(|p| {
                    tokens(&p).any(|t| {
                        !matches!(t.kind(), K::IDENT | K::WORD | K::QUOTED_IDENT)
                            || t.text().len() > 1
                                && t.text().as_bytes()[..2].eq_ignore_ascii_case(b"u&")
                    })
                })
            })
    }

    /// Whether `n` writes (INSERT, UPDATE, DELETE, MERGE, COPY, TRUNCATE) and names
    /// `pg_settings` (any qualification, ASCII-caselessly).
    pub(crate) fn writes_pg_settings(n: &SyntaxNode) -> bool {
        let writes = n.descendants().any(|x| {
            matches!(
                x.kind(),
                K::INSERT_STMT
                    | K::UPDATE_STMT
                    | K::DELETE_STMT
                    | K::MERGE_STMT
                    | K::COPY_STMT
                    | K::TRUNCATE_STMT
            )
        });
        writes
            && n.descendants()
                .filter(|x| x.kind() == K::QUALIFIED_NAME)
                .filter_map(|q| children(&q, K::NAME_REF).last())
                .any(|p| {
                    tokens(&p).any(|t| {
                        t.text()
                            .trim_matches('"')
                            .eq_ignore_ascii_case("pg_settings")
                    })
                })
    }

    /// Whether `n` calls a function whose last name part is `name` (ASCII-caselessly, any
    /// qualification).
    pub(crate) fn calls_named(n: &SyntaxNode, name: &str) -> bool {
        n.descendants()
            .filter(|x| x.kind() == K::CALL_EXPR)
            .any(|c| {
                child(&c, K::QUALIFIED_NAME)
                    .and_then(|q| children(&q, K::NAME_REF).last())
                    .is_some_and(|p| {
                        tokens(&p).any(|t| {
                            let s = t.text().trim_matches(|c| c == '"' || c == '`');
                            s.eq_ignore_ascii_case(name)
                        })
                    })
            })
    }
}

// ## m5-t25 (named exception in Task 22's file, ADR 0010 `## m5-t25`): the Script fold one
// statement at a time, for `sql-sema`'s per-statement contexts. `fold_effects` folds a whole
// prefix and copies its delta list: asked for every statement of a script it is O(n²) in time
// and memory (a 2 MB migration script held 37 GB). The fold only ever appends to its delta
// list, so one pass can hand out each statement's context without its deltas, and the deltas
// as one shared list.

/// [`fold_effects`] in [`ResolveMode::Script`], one statement at a time.
pub struct ScriptFold {
    fold: Fold,
}

impl ScriptFold {
    /// The fold of no statement: [`ScriptFold::context_light`] is `start`'s Script context.
    pub fn new(start: &StmtContext) -> ScriptFold {
        ScriptFold {
            fold: Fold::new(start),
        }
    }

    /// Folds one more statement's effects.
    pub fn apply(&mut self, e: &StmtEffects) {
        self.fold.apply(e);
    }

    /// The context before the next statement, as `fold_effects` answers it for the statements
    /// applied so far, **without its deltas**: `deltas` and `delta_paths` are empty; they are the
    /// first [`ScriptFold::deltas_len`] entries of [`ScriptFold::deltas`] and
    /// [`ScriptFold::delta_paths`] (the fold only appends to them).
    pub fn context_light(&self) -> StmtContext {
        let f = &self.fold;
        StmtContext {
            session: crate::context::PinnedSession {
                search_path: f.effective(),
                database: f.ctx.session.database.clone(),
            },
            deltas: Vec::new(),
            effects_unknown: f.ctx.effects_unknown,
            delta_paths: Vec::new(),
            path_from_file: f.ctx.path_from_file || f.path.by_file || f.temp_lead,
        }
    }

    /// How many deltas the context before the next statement holds.
    pub fn deltas_len(&self) -> usize {
        self.fold.ctx.deltas.len()
    }

    /// Every delta folded so far, in order.
    pub fn deltas(&self) -> &[Arc<DdlDelta>] {
        &self.fold.ctx.deltas
    }

    /// The search path each of [`ScriptFold::deltas`] was made under (`None`: the base view's).
    pub fn delta_paths(&self) -> &[Option<Lookup<Arc<[SearchPathEntry]>>>] {
        &self.fold.ctx.delta_paths
    }
}
