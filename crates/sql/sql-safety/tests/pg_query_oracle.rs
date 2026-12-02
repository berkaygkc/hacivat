//! M5 Task 13 (early Strict-vs-libpg_query check; Task 19's differential comes later): our
//! PostgreSQL Strict parser against libpg_query (PG 18) over Task 13's goldens
//! (`sql-parser/tests/golden/pg/query/*.txt`) and review probes
//! (`sql-parser/tests/golden/pg/probes.txt`).
//!
//! - Whatever our Strict accepts, libpg_query parses, with the same top-level statement (the
//!   dangerous bucket of Task 19, "we accept, they reject", stays empty here).
//! - ## m5-t14a: and with the same kinds of CTE bodies (every `WITH` at any depth, as a
//!   multiset): a data-modifying CTE body (`INSERT`, `UPDATE`, `DELETE`, `MERGE`) that Strict
//!   accepts is the same kind of statement in libpg_query's tree. Task 14a's DML goldens
//!   (`sql-parser/tests/golden/pg/dml/*.txt`, parsed at their `-- version:` when they name one)
//!   join Task 13's.
//! - ## m5-t14b: "the same top-level statement" is a pair of R-M5-10's table
//!   (`sql-testkit/corpus/differential/pg_supported_kinds.toml`: our `StmtKind`, libpg_query's
//!   node), for every kind; the statement a utility statement holds (`EXPLAIN`'s, `PREPARE`'s,
//!   a `CREATE TABLE … AS`'s or a `CREATE [MATERIALIZED] VIEW`'s query, `COPY (…)`'s, a
//!   cursor's query, a schema's elements) is the same kind of statement in both trees. Task
//!   14b's DDL and utility goldens (`sql-parser/tests/golden/pg/{ddl,utility}/*.txt`) join, and
//!   `ddl_utility_combinations_agree_with_libpg_query` adds statements built from parts.
//! - Every probe's recorded libpg_query verdict holds (`accept`, `reject`, `known-reject`: the
//!   last two are ours to reject; `known-reject` ones libpg_query parses).
//!
//! It lives in `sql-safety` (a named exception, new file) because this crate already depends on
//! both `sql-parser` and `sql-oracle-pg`; no manifest changes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use sql_dialect::ServerVersion;
use sql_dialect::{DialectCtx, DialectId};
use sql_oracle_pg::tree::{parse_tree, pb};
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
use sql_syntax::{StmtKind, SyntaxKind, SyntaxNode};

fn data() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-parser/tests/golden/pg")
}

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

/// A statement's verdict: its kind, the libpg_query node names of every CTE body it holds (any
/// depth), sorted (## m5-t14a), and (## m5-t14b) the node names of the statements its
/// top-level statement holds (`EXPLAIN`'s, `PREPARE`'s, `COPY (…)`'s, a CTAS's, a view's or a
/// cursor's query; a schema's elements, in order).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Verdict<K> {
    kind: K,
    bodies: Vec<&'static str>,
    inner: Vec<String>,
    /// ## m5-t14b-fr1: every statement node of the tree, at any depth, by libpg_query node name
    /// (the queries, `SelectStmt`, aside: set operations and subqueries make those differ).
    stmts: BTreeMap<String, usize>,
    /// ## m5-t14b-fr1: for the nodes libpg_query folds, the `StmtKind` its discriminating field
    /// names (`TransactionStmt.kind`, `GrantStmt.is_grant`, …); ours: our kind.
    sub: Option<String>,
}

/// Our Strict verdict in `ctx`, on a big-stack thread (R-M5-25).
fn ours(sql: &str, ctx: DialectCtx) -> Option<Verdict<StmtKind>> {
    let sql = sql.to_string();
    sql_text::stack::spawn_big_stack("t13-oracle".into(), move || {
        let p = parse_statement(&sql, &ctx, ParseMode::Strict, Limits::STRICT);
        let kind = validate_strict(&p, &ctx).ok()?;
        let root = SyntaxNode::new_root(p.green.clone());
        let mut bodies: Vec<&'static str> = root
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::COMMON_TABLE_EXPR)
            .map(|cte| {
                cte.children()
                    .find(|c| SyntaxKind::STMT.covers(c.kind()))
                    .map_or("none", |b| node_of_syntax(b.kind()))
            })
            .collect();
        // ## m5-t14b: the server's grammar rewrites `CREATE RECURSIVE VIEW v (cols) AS q` into
        // `CREATE VIEW v AS WITH RECURSIVE v (cols) AS (q) SELECT …` (`makeRecursiveViewSelect`):
        // one more CTE body in libpg_query's tree.
        for view in root
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::CREATE_VIEW_STMT)
        {
            let recursive = view.children_with_tokens().any(|e| {
                e.as_token().is_some_and(|t| {
                    t.kind() == SyntaxKind::WORD && t.text().eq_ignore_ascii_case("RECURSIVE")
                })
            });
            if recursive {
                bodies.push("SelectStmt");
            }
        }
        bodies.sort_unstable();
        let stmt = root.first_child()?;
        let mut stmts = BTreeMap::new();
        for n in root.descendants().filter(|n| is_stmt(n.kind())) {
            if !matches!(
                n.kind(),
                SyntaxKind::SELECT_STMT | SyntaxKind::VALUES_STMT | SyntaxKind::TABLE_STMT
            ) {
                *stmts.entry(pg_name_any(&n)).or_insert(0) += 1;
            }
        }
        Some(Verdict {
            kind,
            bodies,
            inner: our_inner(&stmt),
            stmts,
            sub: Some(kind.name().to_string()),
        })
    })
    .unwrap()
    .join()
    .unwrap()
}

/// Whether a node of our tree is a statement node.
fn is_stmt(kind: SyntaxKind) -> bool {
    kind != SyntaxKind::UNKNOWN_STMT && StmtKind::ALL.iter().any(|k| k.node_kind() == kind)
}

/// ## m5-t14b: the libpg_query nodes of the statements our top-level statement holds (see
/// [`Verdict::inner`]).
fn our_inner(stmt: &SyntaxNode) -> Vec<String> {
    let direct = |n: &SyntaxNode| -> Vec<String> {
        n.children()
            .filter(|c| is_stmt(c.kind()))
            .map(|c| pg_name_of(&c).to_string())
            .collect()
    };
    match stmt.kind() {
        SyntaxKind::EXPLAIN_STMT
        | SyntaxKind::PREPARE_STMT
        | SyntaxKind::COPY_STMT
        | SyntaxKind::CREATE_SCHEMA_STMT
        | SyntaxKind::CREATE_VIEW_STMT
        | SyntaxKind::DECLARE_CURSOR_STMT => direct(stmt),
        SyntaxKind::CREATE_TABLE_STMT => stmt
            .children()
            .find(|c| c.kind() == SyntaxKind::CREATE_TABLE_AS)
            .map(|c| direct(&c))
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// ## m5-t14b: the libpg_query node a statement node of our tree stands for (the kinds of a
/// shared node told apart as Strict does: a CTAS by its `CREATE_TABLE_AS`, a materialized view
/// by `MATERIALIZED`, an enum by `ENUM`, a privilege grant by `ON`).
fn pg_name_of(n: &SyntaxNode) -> &'static str {
    let word = |w: &str| {
        n.children_with_tokens().any(|e| {
            e.as_token()
                .is_some_and(|t| t.kind() == SyntaxKind::WORD && t.text().eq_ignore_ascii_case(w))
        })
    };
    match n.kind() {
        SyntaxKind::CREATE_TABLE_STMT => {
            if n.children()
                .any(|c| c.kind() == SyntaxKind::CREATE_TABLE_AS)
            {
                "CreateTableAsStmt"
            } else {
                "CreateStmt"
            }
        }
        SyntaxKind::CREATE_VIEW_STMT => {
            if word("MATERIALIZED") {
                "CreateTableAsStmt"
            } else {
                "ViewStmt"
            }
        }
        SyntaxKind::GRANT_STMT | SyntaxKind::REVOKE_STMT => {
            if word("ON") {
                "GrantStmt"
            } else {
                "GrantRoleStmt"
            }
        }
        SyntaxKind::CREATE_TYPE_STMT => {
            if word("ENUM") {
                "CreateEnumStmt"
            } else {
                "CompositeTypeStmt"
            }
        }
        SyntaxKind::CREATE_INDEX_STMT => "IndexStmt",
        SyntaxKind::CREATE_SEQUENCE_STMT => "CreateSeqStmt",
        SyntaxKind::CREATE_TRIGGER_STMT => "CreateTrigStmt",
        SyntaxKind::DECLARE_CURSOR_STMT => "DeclareCursorStmt",
        SyntaxKind::REFRESH_MATVIEW_STMT => "RefreshMatViewStmt",
        SyntaxKind::EXECUTE_STMT => "ExecuteStmt",
        k => node_of_syntax(k),
    }
}

/// ## m5-t14b-fr1: the libpg_query node any statement node of our tree stands for: the shared
/// nodes as [`pg_name_of`] tells them apart, every other one the TOML file's only node for the
/// kinds that build it.
fn pg_name_any(n: &SyntaxNode) -> String {
    let name = pg_name_of(n);
    if name != "other" {
        return name.to_string();
    }
    let mut nodes: BTreeSet<&str> = BTreeSet::new();
    for k in StmtKind::ALL.iter().filter(|k| k.node_kind() == n.kind()) {
        for (kind, node) in kind_pairs() {
            if kind == k.name() {
                nodes.insert(node);
            }
        }
    }
    match nodes.len() {
        1 => nodes.into_iter().next().unwrap().to_string(),
        _ => format!("?{:?}:{nodes:?}", n.kind()),
    }
}

/// The libpg_query node a statement node of our tree stands for (## m5-t14a).
fn node_of_syntax(kind: SyntaxKind) -> &'static str {
    match kind {
        SyntaxKind::SELECT_STMT | SyntaxKind::VALUES_STMT | SyntaxKind::TABLE_STMT => "SelectStmt",
        SyntaxKind::INSERT_STMT => "InsertStmt",
        SyntaxKind::UPDATE_STMT => "UpdateStmt",
        SyntaxKind::DELETE_STMT => "DeleteStmt",
        SyntaxKind::MERGE_STMT => "MergeStmt",
        _ => "other",
    }
}

/// A libpg_query statement node's name.
fn pg_node_name(name: &str) -> &'static str {
    match name {
        "SelectStmt" => "SelectStmt",
        "InsertStmt" => "InsertStmt",
        "UpdateStmt" => "UpdateStmt",
        "DeleteStmt" => "DeleteStmt",
        "MergeStmt" => "MergeStmt",
        _ => "other",
    }
}

/// ## m5-t14b: a libpg_query node's name (its `Node` variant: `SelectStmt`, `CreateStmt`, …),
/// read from its derived `Debug` text.
fn name_of(node: &pb::Node) -> String {
    let text = format!("{:?}", node.node);
    let rest = text.strip_prefix("Some(").unwrap_or(&text);
    rest[..rest.find(['(', ' ']).unwrap_or(rest.len())].to_string()
}

/// libpg_query's verdict (see [`Verdict`]), `None` on a syntax error.
fn theirs(sql: &str) -> Option<Verdict<String>> {
    let tree = parse_tree(sql).ok()?;
    let top = tree.stmts.first()?.stmt.as_ref()?;
    let kind = name_of(top);
    // ## m5-t14a: every `CommonTableExpr.ctequery` of the whole tree, from its `Debug` text
    // (complete: the derived `Debug` prints every field; no probe holds this text in a string).
    let text = format!("{tree:?}");
    let mut bodies: Vec<&'static str> = text
        .match_indices("ctequery: Some(Node { node: Some(")
        .map(|(at, m)| {
            let rest = &text[at + m.len()..];
            pg_node_name(&rest[..rest.find('(').unwrap_or(0)])
        })
        .collect();
    bodies.sort_unstable();
    use pb::node::Node as N;
    let one = |q: &Option<Box<pb::Node>>| q.as_deref().map(name_of).into_iter().collect();
    let inner = match top.node.as_ref()? {
        N::ExplainStmt(e) => one(&e.query),
        N::PrepareStmt(s) => one(&s.query),
        N::CopyStmt(c) => one(&c.query),
        N::CreateTableAsStmt(c) => one(&c.query),
        N::ViewStmt(v) => one(&v.query),
        N::DeclareCursorStmt(d) => one(&d.query),
        N::CreateSchemaStmt(s) => s.schema_elts.iter().map(name_of).collect(),
        _ => Vec::new(),
    };
    // ## m5-t14b-fr1: every statement node at any depth (a routine's `SET` options are
    // `VariableSetStmt`s there, a `RETURN e` body a `ReturnStmt`: neither is a statement here).
    let mut stmts = BTreeMap::new();
    for (at, m) in text.match_indices("node: Some(") {
        let rest = &text[at + m.len()..];
        let nm = &rest[..rest.find('(').unwrap_or(0)];
        let nested_set = nm == "VariableSetStmt" && kind != "VariableSetStmt";
        // ## m5-t14c: `ReplicaIdentityStmt` is `ALTER TABLE … REPLICA IDENTITY`'s subcommand
        // payload, no statement.
        if nm.ends_with("Stmt")
            && !matches!(nm, "SelectStmt" | "ReturnStmt" | "ReplicaIdentityStmt")
            && !nested_set
        {
            *stmts.entry(nm.to_string()).or_insert(0) += 1;
        }
    }
    // ## m5-t14b-fr1: the sub-kind of a folded node, from its discriminating field.
    let sub = match top.node.as_ref()? {
        N::TransactionStmt(x) => {
            use pb::TransactionStmtKind as T;
            Some(match T::try_from(x.kind) {
                Ok(T::TransStmtBegin | T::TransStmtStart) => "Begin",
                Ok(T::TransStmtCommit) => "Commit",
                Ok(T::TransStmtRollback | T::TransStmtRollbackTo) => "Rollback",
                Ok(T::TransStmtSavepoint) => "Savepoint",
                Ok(T::TransStmtRelease) => "Release",
                _ => "?transaction",
            })
        }
        N::GrantStmt(x) => Some(if x.is_grant { "Grant" } else { "Revoke" }),
        N::GrantRoleStmt(x) => Some(if x.is_grant { "GrantRole" } else { "Revoke" }),
        N::VacuumStmt(x) => Some(if x.is_vacuumcmd { "Vacuum" } else { "Analyze" }),
        N::CreateFunctionStmt(x) => Some(if x.is_procedure {
            "CreateProcedure"
        } else {
            "CreateFunction"
        }),
        N::CreateTableAsStmt(x) => Some(if x.objtype == pb::ObjectType::ObjectMatview as i32 {
            "CreateMaterializedView"
        } else {
            "CreateTableAs"
        }),
        N::VariableSetStmt(x) => {
            use pb::VariableSetKind as V;
            Some(match V::try_from(x.kind) {
                Ok(V::VarReset | V::VarResetAll) => "Reset",
                _ => "Set",
            })
        }
        _ => None,
    }
    .map(str::to_string);
    Some(Verdict {
        kind,
        bodies,
        inner,
        stmts,
        sub,
    })
}

/// ## m5-t14b: the (`StmtKind` name, libpg_query node) pairs of `pg_supported_kinds.toml`
/// (R-M5-10; supported and also-accepted rows alike).
fn kind_pairs() -> &'static BTreeSet<(String, String)> {
    #[derive(serde::Deserialize)]
    struct Row {
        node: String,
        kinds: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    struct Table {
        supported: Vec<Row>,
        also_accepted: Vec<Row>,
    }
    static PAIRS: OnceLock<BTreeSet<(String, String)>> = OnceLock::new();
    PAIRS.get_or_init(|| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../sql-testkit/corpus/differential/pg_supported_kinds.toml");
        let table: Table = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        table
            .supported
            .iter()
            .chain(&table.also_accepted)
            .flat_map(|r| r.kinds.iter().map(|k| (k.clone(), r.node.clone())))
            .collect()
    })
}

/// Whether our kind and libpg_query's node agree (a pair of R-M5-10's table).
fn kinds_agree(kind: StmtKind, node: &str) -> bool {
    kind_pairs().contains(&(kind.name().to_string(), node.to_string()))
}

/// Every statement we accept, libpg_query parses as the same kind of statement, with the same
/// kinds of CTE bodies (## m5-t14a) and of inner statements (## m5-t14b), at an unknown server
/// version.
fn agree(sql: &str) -> (Option<StmtKind>, Option<String>) {
    agree_in(sql, pg())
}

/// [`agree`] in `ctx`.
fn agree_in(sql: &str, ctx: DialectCtx) -> (Option<StmtKind>, Option<String>) {
    let (o, t) = (ours(sql, ctx), theirs(sql));
    if let Some(o) = &o {
        let ok = t.as_ref().is_some_and(|t| {
            kinds_agree(o.kind, &t.kind)
                && t.bodies == o.bodies
                && t.inner == o.inner
                && t.stmts == o.stmts
                && t.sub.as_ref().is_none_or(|sub| Some(sub) == o.sub.as_ref())
        });
        assert!(
            ok,
            "{sql:?}: our Strict accepts it as {o:?}, libpg_query answers {t:?}"
        );
        // A revoke of privileges is a `GrantStmt`, of roles a `GrantRoleStmt`.
        if o.kind == StmtKind::Revoke {
            let theirs = t.as_ref().map(|t| t.kind.as_str());
            let on = ours_has_on(sql, ctx);
            assert_eq!(
                theirs,
                Some(if on { "GrantStmt" } else { "GrantRoleStmt" }),
                "{sql:?}"
            );
        }
    }
    (o.map(|o| o.kind), t.map(|t| t.kind))
}

/// Whether our `REVOKE_STMT` has an `ON` (privileges on objects).
fn ours_has_on(sql: &str, ctx: DialectCtx) -> bool {
    let sql = sql.to_string();
    sql_text::stack::spawn_big_stack("t14b-oracle".into(), move || {
        let p = parse_statement(&sql, &ctx, ParseMode::Strict, Limits::STRICT);
        let root = SyntaxNode::new_root(p.green.clone());
        root.first_child().is_some_and(|s| {
            s.children_with_tokens().any(|e| {
                e.as_token().is_some_and(|t| {
                    t.kind() == SyntaxKind::WORD && t.text().eq_ignore_ascii_case("ON")
                })
            })
        })
    })
    .unwrap()
    .join()
    .unwrap()
}

#[test]
fn goldens_parse_with_libpg_query_as_the_same_statement() {
    let mut n = 0;
    // ## m5-t14a: Task 14a's DML goldens too, at their server version when they name one.
    let mut dml = 0;
    // ## m5-t14b: Task 14b's DDL and utility goldens.
    let mut ddl_utility = 0;
    for dir in ["query", "dml", "ddl", "utility"] {
        for entry in std::fs::read_dir(data().join(dir)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|x| x != "txt") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let (head, _) = text.split_once("\n----\n").unwrap();
            let version = head
                .lines()
                .find_map(|l| l.strip_prefix("-- version: "))
                .map(|v| ServerVersion::new(v.parse().unwrap(), 0, 0));
            let sql: String = head
                .lines()
                .filter(|l| !l.starts_with("-- "))
                .collect::<Vec<_>>()
                .join("\n");
            let (o, _) = agree_in(&sql, DialectCtx::new(DialectId::Postgres, version));
            assert!(
                o.is_some(),
                "{}: our Strict rejects the golden",
                path.display()
            );
            n += 1;
            match dir {
                "dml" => dml += 1,
                "ddl" | "utility" => ddl_utility += 1,
                _ => {}
            }
        }
    }
    assert!(n >= 50, "{n} goldens");
    assert!(dml >= 20, "{dml} DML goldens");
    assert!(ddl_utility >= 60, "{ddl_utility} DDL and utility goldens");
}

/// The PostgreSQL read corpus (`sql-testkit/corpus/read/pg.sql`, one statement per `;` at a
/// line end): every statement our Strict accepts, libpg_query parses as the same statement.
#[test]
fn read_corpus_statements_we_accept_libpg_query_accepts() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-testkit/corpus/read/pg.sql");
    let src = std::fs::read_to_string(path).unwrap();
    let mut statements = Vec::new();
    let mut current = String::new();
    for line in src.lines() {
        if current.is_empty() && (line.trim().is_empty() || line.starts_with("--")) {
            continue;
        }
        current.push_str(line);
        current.push('\n');
        if line.trim_end().ends_with(';') {
            statements.push(current.trim().to_string());
            current.clear();
        }
    }
    assert!(statements.len() > 100, "{}", statements.len());
    let mut accepted = 0;
    for sql in &statements {
        if agree(sql).0.is_some() {
            accepted += 1;
        }
    }
    println!(
        "HV-FACT m5-t13 read_corpus_pg_strict_accepted={accepted}/{}",
        statements.len()
    );
    assert!(accepted > 0);
}

#[test]
fn probes_keep_their_recorded_libpg_query_verdicts() {
    let text = std::fs::read_to_string(data().join("probes.txt")).unwrap();
    let mut n = 0;
    for line in text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let (tag, sql) = line.split_once('\t').unwrap();
        let sql = sql.replace("\\n", "\n");
        let (o, t) = agree(&sql);
        match tag {
            "accept" => assert!(o.is_some() && t.is_some(), "{sql:?}: {o:?} {t:?}"),
            "reject" => assert!(o.is_none() && t.is_none(), "{sql:?}: {o:?} {t:?}"),
            "known-reject" => assert!(o.is_none() && t.is_some(), "{sql:?}: {o:?} {t:?}"),
            other => panic!("unknown tag {other}"),
        }
        n += 1;
    }
    assert!(n > 700, "{n} probes");
}

/// ## m5-t14a: PostgreSQL DML built from parts (heads, targets, sources, `ON CONFLICT`, SET
/// items, `FROM`/`USING`, `WHERE [CURRENT OF]`, `RETURNING`, MERGE branches; valid and invalid
/// pieces mixed), each alone, as a CTE body and after a WITH clause: whatever our Strict
/// accepts, libpg_query parses as the same statement with the same CTE bodies (the review probe
/// "a writing CTE body that Strict accepts with a different `StmtKind` than libpg_query's").
#[test]
fn dml_combinations_agree_with_libpg_query() {
    let statements = dml_combinations();
    let mut accepted = 0;
    let mut bodies = 0;
    for s in &statements {
        for (sql, body) in [
            (s.clone(), false),
            (format!("WITH c AS ({s}) SELECT 1"), true),
            (format!("WITH c AS (SELECT 1) {s}"), false),
        ] {
            if agree(&sql).0.is_some() {
                accepted += 1;
                if body {
                    bodies += 1;
                }
            }
        }
    }
    println!(
        "HV-FACT m5-t14a dml_combinations={} strict_accepted={accepted} as_cte_body={bodies}",
        statements.len() * 3
    );
    // Not a vacuous check: many combinations are valid (about a third of the 3 × n texts; the
    // parts mix in invalid pieces and unknown-version `old.a`), many of them as CTE bodies.
    assert!(accepted * 4 > statements.len() * 3, "{accepted}");
    assert!(bodies * 4 > statements.len(), "{bodies}");
}

/// The statements of [`dml_combinations_agree_with_libpg_query`].
fn dml_combinations() -> Vec<String> {
    let returning = [
        "",
        " RETURNING *",
        " RETURNING a, t.b AS c",
        " RETURNING",
        " RETURNING old.a",
    ];
    let mut statements = Vec::new();
    for head in [
        "INSERT INTO t",
        "INSERT INTO t AS x",
        "INSERT INTO t (a, b)",
        "INSERT INTO t (a) OVERRIDING SYSTEM VALUE",
        "INSERT INTO t x",
    ] {
        for source in [
            "VALUES (1, 2)",
            "VALUES (1), (DEFAULT) UNION SELECT 1",
            "SELECT * FROM u",
            "(SELECT 1)",
            "TABLE u",
            "DEFAULT VALUES",
            "WITH w AS (SELECT 1) SELECT * FROM w",
        ] {
            for conflict in [
                "",
                " ON CONFLICT DO NOTHING",
                " ON CONFLICT (a) DO NOTHING",
                " ON CONFLICT (a, lower(b)) WHERE c DO UPDATE SET a = excluded.a",
                " ON CONFLICT ON CONSTRAINT k DO UPDATE SET (a, b) = (SELECT 1, 2) WHERE t.a",
                " ON CONFLICT (a DESC) DO NOTHING",
                " ON CONFLICT () DO NOTHING",
            ] {
                for r in returning {
                    statements.push(format!("{head} {source}{conflict}{r}"));
                }
            }
        }
    }
    for target in ["t", "ONLY t", "t *", "t AS x", "t x", "ONLY t *"] {
        for set in [
            "a = 1",
            "a = DEFAULT, b = 2",
            "(a, b) = (1, 2)",
            "(a, b) = (SELECT 1, 2)",
            "a.f = 1",
            "a[1] = 1",
        ] {
            for from in ["", " FROM u", " FROM u JOIN v ON true, w", " FROM"] {
                for filter in ["", " WHERE a", " WHERE CURRENT OF c", " WHERE current = 1"] {
                    for r in returning {
                        statements.push(format!("UPDATE {target} SET {set}{from}{filter}{r}"));
                    }
                }
            }
        }
        for using in ["", " USING u", " USING u, v JOIN w ON true", " USING"] {
            for filter in ["", " WHERE a", " WHERE CURRENT OF c", " WHERE current = 1"] {
                for r in returning {
                    statements.push(format!("DELETE FROM {target}{using}{filter}{r}"));
                }
            }
        }
    }
    let whens = [
        " WHEN MATCHED THEN DELETE",
        " WHEN MATCHED AND x THEN UPDATE SET a = 1",
        " WHEN MATCHED THEN DO NOTHING",
        " WHEN NOT MATCHED THEN INSERT VALUES (1)",
        " WHEN NOT MATCHED THEN INSERT (a) OVERRIDING USER VALUE VALUES (DEFAULT)",
        " WHEN NOT MATCHED BY TARGET THEN INSERT DEFAULT VALUES",
        " WHEN NOT MATCHED BY SOURCE THEN UPDATE SET a = DEFAULT",
        " WHEN NOT MATCHED BY SOURCE AND y THEN DELETE",
        " WHEN MATCHED THEN INSERT VALUES (1)",
        " WHEN NOT MATCHED THEN DELETE",
        " WHEN MATCHED BY SOURCE THEN DELETE",
        " WHEN NOT MATCHED THEN INSERT VALUES (1), (2)",
    ];
    for target in ["t", "t AS x", "ONLY t", "t *"] {
        for source in ["s", "(SELECT 1) s", "s JOIN u ON true"] {
            for i in 0..whens.len() {
                for second in [None, Some((i * 5 + 3) % whens.len())] {
                    let branches = match second {
                        Some(j) => format!("{}{}", whens[i], whens[j]),
                        None => whens[i].to_string(),
                    };
                    for r in [returning[0], returning[1], returning[4]] {
                        statements.push(format!(
                            "MERGE INTO {target} USING {source} ON t.a = s.a{branches}{r}"
                        ));
                    }
                }
            }
        }
    }
    statements
}

/// ## m5-t14b: PostgreSQL DDL and utility statements built from parts (the statements that run
/// another with every kind of query, writing CTEs and DML included; table elements and
/// options; `ALTER TABLE` actions; `DROP`, `SET`, `GRANT`/`REVOKE`, cursor and transaction
/// forms; valid and invalid pieces mixed): whatever our Strict accepts, libpg_query parses as a
/// pair of R-M5-10's table with the same CTE bodies and the same inner statements (the review
/// probe "a supported kind whose `StmtKind` mapping differs from libpg_query's node"). No
/// statement holds `LIMIT`/`OFFSET` (C-M5-4: libpg_query's debug assertions abort on some).
#[test]
fn ddl_utility_combinations_agree_with_libpg_query() {
    let statements = ddl_utility_combinations();
    let mut accepted = 0;
    let mut kinds = BTreeSet::new();
    for sql in &statements {
        if let (Some(k), _) = agree(sql) {
            accepted += 1;
            kinds.insert(k);
        }
    }
    println!(
        "HV-FACT m5-t14b ddl_utility_combinations={} strict_accepted={accepted} kinds={}",
        statements.len(),
        kinds.len()
    );
    // Not a vacuous check: a large share is valid, over every kind the PG grammar answers.
    assert!(accepted * 4 > statements.len(), "{accepted}");
    assert!(kinds.len() >= 50, "{kinds:?}");
}

/// The statements of [`ddl_utility_combinations_agree_with_libpg_query`].
fn ddl_utility_combinations() -> Vec<String> {
    let queries = [
        "SELECT 1",
        "VALUES (1)",
        "TABLE t",
        "(SELECT 1)",
        "WITH x AS (SELECT 1) SELECT * FROM x",
        "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
        "WITH d AS (DELETE FROM t RETURNING *) INSERT INTO u SELECT * FROM d",
        "DELETE FROM t",
        "DELETE FROM t RETURNING *",
        "INSERT INTO t VALUES (1) RETURNING a",
        "UPDATE t SET a = 1 RETURNING *",
        "MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE",
        "SELECT * FROM t FOR UPDATE",
        "SELECT 1 UNION SELECT 2",
        "SELECT * FROM (WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d) s",
    ];
    let mut out: Vec<String> = Vec::new();
    // EXPLAIN, with every option form, over queries and the other explainable statements.
    let explains = [
        "EXPLAIN ",
        "EXPLAIN ANALYZE ",
        "EXPLAIN ANALYSE VERBOSE ",
        "EXPLAIN VERBOSE ",
        "EXPLAIN (ANALYZE) ",
        "EXPLAIN (ANALYZE true, FORMAT json) ",
        "EXPLAIN (ANALYZE on, BUFFERS yes, COSTS 0, SUMMARY 'off') ",
        "EXPLAIN (VERBOSE ANALYZE) ",
        "EXPLAIN () ",
        "EXPLAIN (ANALYZE, ANALYZE off, FORMAT -1) ",
        "EXPLAIN (select) ",
    ];
    let mut explained: Vec<String> = queries.iter().map(|q| q.to_string()).collect();
    for q in [
        "SELECT 1",
        "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
    ] {
        explained.push(format!("CREATE TABLE n AS {q}"));
        explained.push(format!("CREATE MATERIALIZED VIEW m AS {q}"));
        explained.push(format!("DECLARE c CURSOR FOR {q}"));
        explained.push(format!("PREPARE p AS {q}"));
    }
    explained.extend(
        [
            "EXECUTE p (1)",
            "REFRESH MATERIALIZED VIEW m",
            "CREATE TABLE n (a int)",
            "DROP TABLE t",
            "EXPLAIN SELECT 1",
            "COPY t TO STDOUT",
        ]
        .map(String::from),
    );
    for e in explains {
        for s in &explained {
            out.push(format!("{e}{s}"));
        }
    }
    // PREPARE, COPY (…), CTAS, views, materialized views and cursors over every query.
    for q in queries {
        for p in [
            "PREPARE p AS ",
            "PREPARE p (int) AS ",
            "PREPARE p(int, text[]) AS ",
        ] {
            out.push(format!("{p}{q}"));
        }
        for dir in ["TO STDOUT", "TO 'f'", "TO PROGRAM 'x'", "FROM STDIN"] {
            out.push(format!("COPY ({q}) {dir}"));
        }
        for head in [
            "CREATE TABLE n AS ",
            "CREATE TABLE n (a) AS ",
            "CREATE TEMP TABLE IF NOT EXISTS n WITH (fillfactor = 70) AS ",
            "CREATE VIEW v AS ",
            "CREATE OR REPLACE TEMP VIEW v (a) AS ",
            "CREATE RECURSIVE VIEW v (a) AS ",
            "CREATE MATERIALIZED VIEW m AS ",
            "DECLARE c CURSOR FOR ",
            "DECLARE c NO SCROLL CURSOR WITH HOLD FOR ",
            "CREATE SCHEMA s CREATE VIEW v AS ",
        ] {
            out.push(format!("{head}{q}"));
        }
    }
    // COPY of a table.
    for src in ["t", "t (a, b)", "s.t", "ONLY t"] {
        for dir in [
            "FROM STDIN",
            "TO STDOUT",
            "FROM '/f'",
            "TO PROGRAM 'x'",
            "FROM STDOUT",
        ] {
            for opts in [
                "",
                " WITH (FORMAT csv)",
                " (FORMAT csv, HEADER, FORCE_NOT_NULL (a), NULL '')",
                " CSV HEADER",
                " WITH BINARY",
                " WHERE a > 1",
                " WITH",
                " DELIMITER AS ','",
            ] {
                out.push(format!("COPY {src} {dir}{opts}"));
            }
        }
    }
    // CREATE TABLE: elements and options.
    let elements = [
        "(a int)",
        "()",
        "(a)",
        "(a int PRIMARY KEY, b text NOT NULL DEFAULT 'x' CHECK (b <> ''))",
        "(a int REFERENCES u (x) ON DELETE CASCADE ON UPDATE SET NULL, UNIQUE (a))",
        "(a int, b int, PRIMARY KEY (a, b), FOREIGN KEY (b) REFERENCES u)",
        "(LIKE u INCLUDING ALL, c int)",
        "(a int GENERATED ALWAYS AS IDENTITY, b int GENERATED ALWAYS AS (a + 1) STORED)",
        "(a int DEFAULT 1 NOT NULL, b int DEFAULT (SELECT 1))",
        "(a int CONSTRAINT k CHECK (a > 0) NO INHERIT, CONSTRAINT j UNIQUE (a))",
        "(a text COLLATE \"C\")",
        "(EXCLUDE USING gist (a WITH =))",
    ];
    for head in [
        "CREATE TABLE t ",
        "CREATE TEMP TABLE t ",
        "CREATE UNLOGGED TABLE IF NOT EXISTS s.t ",
    ] {
        for e in elements {
            for tail in [
                "",
                " INHERITS (u)",
                " PARTITION BY RANGE (a)",
                " PARTITION BY LIST (lower(b))",
                " WITH (fillfactor = 70)",
                " ON COMMIT DROP",
                " TABLESPACE ts",
                " AS SELECT 1",
                " USING heap",
            ] {
                out.push(format!("{head}{e}{tail}"));
            }
        }
    }
    // ALTER TABLE and its neighbours.
    let actions = [
        "ADD COLUMN a int",
        "ADD a int DEFAULT 0 NOT NULL",
        "ADD CONSTRAINT k CHECK (a > 0) NOT VALID",
        "ADD UNIQUE (a)",
        "DROP COLUMN IF EXISTS a CASCADE",
        "DROP a",
        "DROP CONSTRAINT k",
        "ALTER COLUMN a TYPE int USING a::int",
        "ALTER a SET DEFAULT 1",
        "ALTER a DROP NOT NULL",
        "ALTER a SET STATISTICS 10",
        "OWNER TO r",
        "SET TABLESPACE x",
        "RENAME TO u",
        "RENAME COLUMN a TO b",
        "RENAME CONSTRAINT k TO l",
        "SET SCHEMA s",
    ];
    for target in ["t", "IF EXISTS t", "ONLY t", "t *", "s.t"] {
        for a in actions {
            out.push(format!("ALTER TABLE {target} {a}"));
        }
        out.push(format!(
            "ALTER TABLE {target} {}, {}",
            actions[0], actions[7]
        ));
        out.push(format!(
            "ALTER TABLE {target} {}, {}",
            actions[1], actions[13]
        ));
    }
    for kind in [
        "VIEW",
        "MATERIALIZED VIEW",
        "INDEX",
        "SEQUENCE",
        "SCHEMA",
        "TYPE",
        "DOMAIN",
    ] {
        for rest in [
            "x RENAME TO y",
            "IF EXISTS x RENAME TO y",
            "x RENAME COLUMN a TO b",
            "x SET SCHEMA s",
            "x OWNER TO r",
            "x RESTART",
        ] {
            out.push(format!("ALTER {kind} {rest}"));
        }
    }
    // DROP, TRUNCATE, COMMENT.
    for kind in [
        "TABLE",
        "VIEW",
        "MATERIALIZED VIEW",
        "INDEX",
        "INDEX CONCURRENTLY",
        "SEQUENCE",
        "SCHEMA",
        "TYPE",
        "DOMAIN",
        "EXTENSION",
        "FUNCTION",
        "PROCEDURE",
        "TRIGGER",
        "POLICY",
        "DATABASE",
        "ROLE",
    ] {
        for names in ["a", "IF EXISTS a, b.c", "a(int)", "a ON t", "a CASCADE"] {
            out.push(format!("DROP {kind} {names}"));
            out.push(format!("COMMENT ON {kind} {names} IS 'x'"));
        }
    }
    for t in [
        "TRUNCATE t",
        "TRUNCATE TABLE ONLY a, b * RESTART IDENTITY CASCADE",
        "TRUNCATE ONLY t *",
        "COMMENT ON COLUMN t.a IS NULL",
    ] {
        out.push(t.to_string());
    }
    // GRANT and REVOKE.
    for privs in [
        "SELECT",
        "SELECT (a), INSERT",
        "ALL",
        "ALL PRIVILEGES",
        "r",
        "r, s",
        "CREATE",
        "ALTER SYSTEM",
    ] {
        for on in [
            "",
            " ON t",
            " ON TABLE s.t",
            " ON SCHEMA s",
            " ON ALL TABLES IN SCHEMA s",
            " ON FUNCTION f",
            " ON SEQUENCE q",
        ] {
            for opt in ["", " WITH GRANT OPTION", " WITH ADMIN OPTION"] {
                out.push(format!("GRANT {privs}{on} TO u, PUBLIC{opt}"));
            }
            out.push(format!("REVOKE {privs}{on} FROM u CASCADE"));
            out.push(format!("REVOKE GRANT OPTION FOR {privs}{on} FROM u"));
            out.push(format!("REVOKE ADMIN OPTION FOR {privs}{on} FROM u"));
        }
    }
    // Session, transactions, cursors, the rest.
    for s in [
        "SET a = 1",
        "SET a TO 1, 'x', on, b",
        "SET LOCAL a = DEFAULT",
        "SET SESSION a.b TO c",
        "SET a FROM CURRENT",
        "SET TIME ZONE 'UTC'",
        "SET TIME ZONE LOCAL",
        "SET TIME ZONE INTERVAL '1' HOUR",
        "SET ROLE r",
        "SET role = r",
        "SET SESSION AUTHORIZATION DEFAULT",
        "SET SCHEMA 's'",
        "SET NAMES 'utf8'",
        "SET TRANSACTION READ ONLY",
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, NOT DEFERRABLE",
        "SET a = 1, b = 2",
        "SET CONSTRAINTS ALL DEFERRED",
        "RESET a",
        "RESET ALL",
        "RESET TIME ZONE",
        "SHOW a",
        "SHOW ALL",
        "SHOW TRANSACTION ISOLATION LEVEL",
        "BEGIN",
        "BEGIN WORK READ ONLY, DEFERRABLE",
        "START TRANSACTION ISOLATION LEVEL SERIALIZABLE",
        "START WORK",
        "COMMIT AND CHAIN",
        "END",
        "ROLLBACK TO SAVEPOINT s",
        "ROLLBACK AND NO CHAIN",
        "ABORT",
        "ABORT TO s",
        "SAVEPOINT s",
        "RELEASE s",
        "RELEASE SAVEPOINT s",
        "PREPARE TRANSACTION 'x'",
        "COMMIT PREPARED 'x'",
        "CALL p()",
        "CALL s.p(1, a => 2)",
        "CALL p",
        "DO $$ BEGIN END $$",
        "DO LANGUAGE plpgsql 'x'",
        "DO 'x' LANGUAGE plpgsql",
        "LOCK t",
        "LOCK TABLE ONLY a, b IN ACCESS EXCLUSIVE MODE NOWAIT",
        "LOCK t IN SHARE ROW EXCLUSIVE MODE",
        "VACUUM",
        "VACUUM FULL FREEZE VERBOSE ANALYZE t (a), u",
        "VACUUM (VERBOSE, PARALLEL 2) t",
        "ANALYZE",
        "ANALYZE VERBOSE t (a)",
        "ANALYSE (SKIP_LOCKED) t",
        "EXECUTE p",
        "EXECUTE p (1, 'x')",
        "DEALLOCATE p",
        "DEALLOCATE PREPARE ALL",
        "FETCH c",
        "FETCH NEXT FROM c",
        "FETCH next",
        "FETCH FORWARD 5 IN c",
        "FETCH BACKWARD ALL c",
        "FETCH ABSOLUTE -1 c",
        "FETCH ALL",
        "MOVE PRIOR c",
        "CLOSE c",
        "CLOSE ALL",
        "LISTEN ch",
        "UNLISTEN *",
        "NOTIFY ch, 'x'",
        "DISCARD ALL",
        "DISCARD TEMPORARY",
        "REFRESH MATERIALIZED VIEW CONCURRENTLY m WITH NO DATA",
    ] {
        out.push(s.to_string());
    }
    // Other DDL heads.
    for s in [
        "CREATE INDEX ON t (a)",
        "CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS i ON ONLY t USING btree (a DESC NULLS LAST, (lower(b)), c COLLATE \"C\" text_ops) INCLUDE (d) WITH (fillfactor = 90) TABLESPACE x WHERE a > 0",
        "CREATE INDEX i ON t (coalesce(a, b), f(a), current_date)",
        "CREATE SCHEMA s AUTHORIZATION r CREATE TABLE t (a int) CREATE INDEX ON t (a) CREATE SEQUENCE q GRANT SELECT ON t TO u",
        "CREATE SCHEMA IF NOT EXISTS s CREATE TABLE t (a int)",
        "CREATE SEQUENCE s AS int INCREMENT BY -1 MINVALUE -10 NO MAXVALUE START WITH 1 CACHE 2 CYCLE OWNED BY t.a",
        "ALTER SEQUENCE s RESTART WITH 5",
        "CREATE TYPE e AS ENUM ('a', 'b')",
        "CREATE TYPE c AS (a int, b text COLLATE \"C\")",
        "CREATE DOMAIN d AS int DEFAULT 1 CONSTRAINT k CHECK (VALUE > 0) NOT NULL",
        "CREATE EXTENSION IF NOT EXISTS e WITH SCHEMA s VERSION '1' CASCADE",
        "CREATE POLICY p ON t AS RESTRICTIVE FOR DELETE TO r USING (a) WITH CHECK (b)",
        "CREATE OR REPLACE FUNCTION f(a int, OUT b text, VARIADIC c int[]) RETURNS SETOF record LANGUAGE plpgsql STABLE SET search_path = a, b AS $$ BEGIN END $$",
        "CREATE FUNCTION f(int) RETURNS TABLE (a int) AS 'x' LANGUAGE sql",
        "CREATE FUNCTION f(a int = 1) RETURNS int LANGUAGE sql RETURN a",
        "CREATE PROCEDURE p(IN a int) AS 'x' LANGUAGE sql",
        "CREATE TRIGGER g BEFORE INSERT OR UPDATE OF a ON t FOR EACH ROW WHEN (NEW.a > 0) EXECUTE FUNCTION f(1, 'x', y)",
        "CREATE CONSTRAINT TRIGGER g AFTER INSERT ON t FROM u NOT DEFERRABLE FOR EACH ROW EXECUTE PROCEDURE f()",
        "CREATE OR REPLACE TRIGGER g INSTEAD OF DELETE ON v REFERENCING OLD TABLE AS o FOR EACH STATEMENT EXECUTE FUNCTION f()",
    ] {
        out.push(s.to_string());
    }
    out
}

// ---------------------------------------------------------------- ## m5-t14c

/// ## m5-t14c (R-M5-71): the DDL forms Task 14c reads, built from parts — partitions and typed
/// tables (heads × element lists × bounds × tails), every `ALTER TABLE|INDEX|VIEW|MATERIALIZED
/// VIEW|FOREIGN TABLE|TYPE` subcommand alone and in pairs over each target, table and column
/// constraints × attribute runs (`processCASbits`' checks), `DROP`/`COMMENT ON`/`ALTER … RENAME`
/// of every kind × name forms, and the `GRANT`/`REVOKE` forms: every one our Strict accepts,
/// libpg_query parses as the same kinds, CTE bodies, inner statements and statement nodes.
#[test]
fn t14c_ddl_combinations_agree_with_libpg_query() {
    let statements = t14c_combinations();
    let mut accepted = 0;
    let mut kinds = BTreeSet::new();
    for sql in &statements {
        if let (Some(k), _) = agree(sql) {
            accepted += 1;
            kinds.insert(k);
        }
    }
    println!(
        "HV-FACT m5-t14c ddl_combinations={} strict_accepted={accepted} kinds={}",
        statements.len(),
        kinds.len()
    );
    assert!(accepted * 4 > statements.len(), "{accepted}");
    assert!(kinds.len() >= 8, "{kinds:?}");
}

/// The statements of [`t14c_ddl_combinations_agree_with_libpg_query`].
fn t14c_combinations() -> Vec<String> {
    let mut out = Vec::new();
    // Partitions and typed tables.
    let elements = [
        "",
        " (a NOT NULL)",
        " (a WITH OPTIONS DEFAULT 1, CONSTRAINT c CHECK (a > 0) NO INHERIT)",
        " (PRIMARY KEY (a), UNIQUE (b) DEFERRABLE)",
        " (a int)",
        " ()",
        " (LIKE u)",
        " (a NOT NULL NO INHERIT, NOT NULL b)",
    ];
    let bounds = [
        " FOR VALUES IN (1, 2)",
        " FOR VALUES IN ((SELECT 1), f(), 'x' || 'y')",
        " FOR VALUES IN (DEFAULT)",
        " FOR VALUES IN ()",
        " FOR VALUES FROM (MINVALUE) TO (MAXVALUE)",
        " FOR VALUES FROM (1, minvalue) TO (2, maxvalue + 1)",
        " FOR VALUES FROM (1) TO",
        " FOR VALUES WITH (MODULUS 2, REMAINDER 0)",
        " FOR VALUES WITH (remainder 1, modulus 4)",
        " FOR VALUES WITH (MODULUS 2)",
        " FOR VALUES WITH (MODULUS 2, MODULUS 3, REMAINDER 1)",
        " FOR VALUES WITH (MODULUS 2.5, REMAINDER 1)",
        " FOR VALUES WITH (MODULUS 2147483648, REMAINDER 1)",
        " FOR VALUES WITH (modulus 0x10, remainder 0b1)",
        " DEFAULT",
        "",
    ];
    let tails = [
        "",
        " PARTITION BY RANGE (a)",
        " USING heap",
        " WITH (fillfactor = 70, toast.autovacuum_enabled = off)",
        " WITHOUT OIDS",
        " ON COMMIT DROP",
        " TABLESPACE ts",
        " AS SELECT 1",
        " INHERITS (u)",
    ];
    for head in [
        "CREATE TABLE p PARTITION OF t",
        "CREATE TEMP TABLE IF NOT EXISTS p PARTITION OF s.t",
    ] {
        for e in elements {
            for b in bounds {
                out.push(format!("{head}{e}{b}"));
            }
            for tail in tails {
                out.push(format!("{head}{e} FOR VALUES IN (1){tail}"));
            }
        }
    }
    for e in elements {
        for tail in tails {
            out.push(format!("CREATE TABLE t OF ty{e}{tail}"));
            out.push(format!("CREATE TABLE t OF{e}{tail}"));
        }
    }
    // ALTER subcommands.
    let actions = [
        "ATTACH PARTITION p FOR VALUES IN (1)",
        "ATTACH PARTITION p DEFAULT",
        "ATTACH PARTITION p",
        "DETACH PARTITION p",
        "DETACH PARTITION p CONCURRENTLY",
        "DETACH PARTITION p FINALIZE",
        "ENABLE ROW LEVEL SECURITY",
        "NO FORCE ROW LEVEL SECURITY",
        "FORCE ROW SECURITY",
        "ENABLE TRIGGER g",
        "ENABLE ALWAYS TRIGGER g",
        "ENABLE REPLICA TRIGGER ALL",
        "DISABLE TRIGGER USER",
        "ENABLE RULE r",
        "DISABLE RULE ALL",
        "REPLICA IDENTITY FULL",
        "REPLICA IDENTITY USING INDEX i",
        "REPLICA IDENTITY i",
        "SET LOGGED",
        "SET UNLOGGED",
        "SET WITHOUT OIDS",
        "SET WITHOUT CLUSTER",
        "CLUSTER ON i",
        "SET ACCESS METHOD heap",
        "SET ACCESS METHOD DEFAULT",
        "SET TABLESPACE ts",
        "SET (fillfactor = 10, toast.x = off, y)",
        "RESET (a, b.c)",
        "RESET (a = 1)",
        "SET (a.b.c = 1)",
        "INHERIT p",
        "NO INHERIT s.p",
        "OF ty",
        "NOT OF",
        "VALIDATE CONSTRAINT c",
        "ALTER CONSTRAINT c DEFERRABLE INITIALLY DEFERRED",
        "ALTER CONSTRAINT c NOT ENFORCED",
        "ALTER CONSTRAINT c NOT VALID",
        "ALTER CONSTRAINT c INHERIT",
        "ALTER CONSTRAINT c NO INHERIT",
        "ALTER CONSTRAINT c",
        "OPTIONS (ADD a 'x', SET b 'y', DROP c)",
        "OPTIONS (a 'x')",
        "OPTIONS (DROP a 'x')",
        "ALTER COLUMN a SET STATISTICS 10",
        "ALTER COLUMN a SET STATISTICS DEFAULT",
        "ALTER COLUMN 1 SET STATISTICS 10",
        "ALTER COLUMN 1 SET STORAGE MAIN",
        "ALTER a SET STORAGE DEFAULT",
        "ALTER a SET COMPRESSION lz4",
        "ALTER a SET (n_distinct = 1)",
        "ALTER a RESET (n_distinct)",
        "ALTER a SET EXPRESSION AS (b + 1)",
        "ALTER a SET EXPRESSION AS b",
        "ALTER a DROP EXPRESSION IF EXISTS",
        "ALTER a ADD GENERATED ALWAYS AS IDENTITY",
        "ALTER a ADD GENERATED BY DEFAULT AS IDENTITY (START 1 INCREMENT 2 CACHE 3)",
        "ALTER a SET GENERATED ALWAYS",
        "ALTER a RESTART",
        "ALTER a RESTART WITH 4 SET MAXVALUE 10 SET NO CYCLE",
        "ALTER a SET START 1",
        "ALTER a SET RESTART 1",
        "ALTER a DROP IDENTITY",
        "ALTER a OPTIONS (ADD p 'v')",
        "ADD CONSTRAINT k NOT NULL a",
        "ADD NOT NULL a NO INHERIT",
        "ADD PRIMARY KEY USING INDEX i",
        "ADD UNIQUE USING INDEX i INITIALLY DEFERRED",
        "ADD EXCLUDE USING gist (a WITH &&, (b) WITH OPERATOR(pg_catalog.=)) WHERE (a > 0)",
        "ADD EXCLUDE (a WITH &&) WHERE a > 0",
        "ADD CONSTRAINT k FOREIGN KEY (a, PERIOD b) REFERENCES u (x, PERIOD y)",
        "ADD COLUMN a text STORAGE PLAIN COMPRESSION pglz",
        "ADD ATTRIBUTE a int",
        "DROP ATTRIBUTE IF EXISTS a CASCADE",
        "ALTER ATTRIBUTE a SET DATA TYPE text COLLATE \"C\" RESTRICT",
        "ALTER ATTRIBUTE a TYPE int",
        "OWNER TO r",
    ];
    for target in [
        "TABLE t",
        "TABLE IF EXISTS ONLY t",
        "TABLE t *",
        "INDEX i",
        "INDEX IF EXISTS i",
        "VIEW v",
        "MATERIALIZED VIEW IF EXISTS m",
        "FOREIGN TABLE f",
        "FOREIGN TABLE IF EXISTS ONLY f",
        "TYPE ty",
        "SEQUENCE s",
    ] {
        for (i, a) in actions.iter().enumerate() {
            out.push(format!("ALTER {target} {a}"));
            let b = actions[(i * 7 + 3) % actions.len()];
            out.push(format!("ALTER {target} {a}, {b}"));
        }
    }
    // Constraints and their attributes.
    let attrs = [
        "",
        " DEFERRABLE",
        " NOT DEFERRABLE",
        " INITIALLY DEFERRED",
        " INITIALLY IMMEDIATE",
        " NOT VALID",
        " NO INHERIT",
        " ENFORCED",
        " NOT ENFORCED",
        " DEFERRABLE INITIALLY DEFERRED",
        " NOT DEFERRABLE INITIALLY DEFERRED",
        " INITIALLY DEFERRED NOT DEFERRABLE",
        " ENFORCED NOT ENFORCED",
        " INITIALLY IMMEDIATE INITIALLY DEFERRED",
        " NOT VALID NO INHERIT",
        " NO INHERIT DEFERRABLE",
    ];
    for c in [
        "CHECK (a > 0)",
        "NOT NULL a",
        "UNIQUE (a)",
        "PRIMARY KEY (a, b WITHOUT OVERLAPS)",
        "EXCLUDE (a WITH =)",
        "FOREIGN KEY (a) REFERENCES u",
        "UNIQUE USING INDEX i",
    ] {
        for at in attrs {
            out.push(format!("CREATE TABLE t (a int, CONSTRAINT k {c}{at})"));
            out.push(format!("ALTER TABLE t ADD {c}{at}"));
        }
    }
    for c in [
        "NOT NULL",
        "UNIQUE",
        "PRIMARY KEY",
        "REFERENCES u",
        "CHECK (a > 0)",
        "DEFAULT 1",
        "GENERATED ALWAYS AS IDENTITY (START WITH 2)",
    ] {
        for at in attrs {
            out.push(format!("CREATE TABLE t (a int {c}{at})"));
        }
    }
    // DROP, COMMENT ON, ALTER … RENAME of every kind.
    let kinds = [
        "AGGREGATE",
        "CAST",
        "COLLATION",
        "CONVERSION",
        "DATABASE",
        "DOMAIN",
        "EVENT TRIGGER",
        "EXTENSION",
        "FOREIGN DATA WRAPPER",
        "FOREIGN TABLE",
        "FUNCTION",
        "GROUP",
        "LANGUAGE",
        "PROCEDURAL LANGUAGE",
        "LARGE OBJECT",
        "OPERATOR",
        "OPERATOR CLASS",
        "OPERATOR FAMILY",
        "POLICY",
        "PROCEDURE",
        "PUBLICATION",
        "ROLE",
        "ROUTINE",
        "RULE",
        "SCHEMA",
        "SERVER",
        "STATISTICS",
        "SUBSCRIPTION",
        "TABLESPACE",
        "TEXT SEARCH PARSER",
        "TEXT SEARCH DICTIONARY",
        "TEXT SEARCH CONFIGURATION",
        "TRANSFORM",
        "TRIGGER",
        "TYPE",
        "USER",
        "ACCESS METHOD",
    ];
    let names = [
        "a",
        "s.a",
        "a, b",
        "IF EXISTS a",
        "a(int)",
        "a(*)",
        "a(int ORDER BY text)",
        "+ (int, int)",
        "s.=== (NONE, int)",
        "(int AS text)",
        "a USING btree",
        "a ON t",
        "FOR int LANGUAGE sql",
        "42",
        "public",
        "a.b.c",
    ];
    for k in kinds {
        for n in names {
            out.push(format!("DROP {k} {n}"));
            out.push(format!("DROP {k} {n} CASCADE"));
            out.push(format!("COMMENT ON {k} {n} IS 'x'"));
            out.push(format!("ALTER {k} {n} RENAME TO z"));
        }
    }
    for r in [
        "ALTER TYPE t RENAME ATTRIBUTE a TO b CASCADE",
        "ALTER TYPE t RENAME ATTRIBUTE a TO b",
        "ALTER DOMAIN d RENAME CONSTRAINT a TO b",
        "ALTER TABLE t RENAME ATTRIBUTE a TO b",
        "ALTER FOREIGN TABLE IF EXISTS ONLY f RENAME COLUMN a TO b",
        "ALTER FOREIGN TABLE f RENAME TO g",
        "ALTER POLICY IF EXISTS p ON t RENAME TO q",
        "ALTER ROLE current_user RENAME TO r",
        "ALTER ROLE r RENAME TO none",
        "COMMENT ON CONSTRAINT c ON DOMAIN d IS 'x'",
        "COMMENT ON CONSTRAINT c ON t IS 'x'",
    ] {
        out.push(r.to_string());
    }
    // GRANT and REVOKE.
    for on in [
        " ON FUNCTION f(int, text)",
        " ON PROCEDURE p()",
        " ON ROUTINE r(IN a int)",
        " ON LARGE OBJECT 1, 2",
        " ON FOREIGN DATA WRAPPER w",
        " ON FOREIGN SERVER s, t",
        " ON PARAMETER p",
    ] {
        for tail in [
            "",
            " WITH GRANT OPTION",
            " GRANTED BY r",
            " WITH GRANT OPTION GRANTED BY CURRENT_ROLE",
        ] {
            out.push(format!("GRANT ALL{on} TO u{tail}"));
        }
        out.push(format!("REVOKE ALL{on} FROM u GRANTED BY r CASCADE"));
    }
    for opt in [
        "",
        " WITH ADMIN OPTION",
        " WITH ADMIN TRUE",
        " WITH INHERIT FALSE, SET TRUE",
        " WITH GRANT OPTION",
        " WITH foo OPTION",
        " WITH ADMIN",
        " WITH ADMIN 1",
    ] {
        out.push(format!("GRANT r TO u{opt}"));
        out.push(format!("GRANT r TO u{opt} GRANTED BY v"));
    }
    for r in [
        "REVOKE INHERIT OPTION FOR r FROM u",
        "REVOKE SET OPTION FOR r FROM u GRANTED BY v RESTRICT",
        "REVOKE GRANT OPTION FOR r FROM u",
        "REVOKE ADMIN OPTION FOR SELECT ON t FROM u",
        "CREATE FUNCTION f() RETURNS int LANGUAGE 'sql' AS 'select 1'",
        "CREATE TABLE t AS EXECUTE p",
        "CREATE TABLE t AS EXECUTE p (1, f()) WITH NO DATA",
        "CREATE MATERIALIZED VIEW m USING heap AS SELECT 1",
        "CREATE INDEX ON t (a opc (k = 1), b) NULLS NOT DISTINCT WITH (x = on)",
        "CREATE INDEX ON t (a opc (k.j = 1))",
    ] {
        out.push(r.to_string());
    }
    out
}
