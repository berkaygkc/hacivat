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
//! - Every probe's recorded libpg_query verdict holds (`accept`, `reject`, `known-reject`: the
//!   last two are ours to reject; `known-reject` ones libpg_query parses).
//!
//! It lives in `sql-safety` (a named exception, new file) because this crate already depends on
//! both `sql-parser` and `sql-oracle-pg`; no manifest changes.

use std::path::{Path, PathBuf};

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

/// A statement's verdict: its kind, and the libpg_query node names of every CTE body it holds
/// (any depth), sorted (## m5-t14a).
type Verdict<K> = (K, Vec<&'static str>);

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
        bodies.sort_unstable();
        Some((kind, bodies))
    })
    .unwrap()
    .join()
    .unwrap()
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

/// libpg_query's verdict: the top-level node of its one statement and the node of every CTE
/// body in its tree (sorted), `None` on a syntax error.
fn theirs(sql: &str) -> Option<Verdict<&'static str>> {
    let tree = parse_tree(sql).ok()?;
    let node = tree.stmts.first()?.stmt.as_ref()?.node.as_ref()?;
    let kind = match node {
        pb::node::Node::SelectStmt(_) => "SelectStmt",
        pb::node::Node::InsertStmt(_) => "InsertStmt",
        pb::node::Node::UpdateStmt(_) => "UpdateStmt",
        pb::node::Node::DeleteStmt(_) => "DeleteStmt",
        pb::node::Node::MergeStmt(_) => "MergeStmt",
        _ => "other",
    };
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
    Some((kind, bodies))
}

/// The libpg_query node our kind stands for (`VALUES` and `TABLE` are `SelectStmt`s there).
fn node_of(kind: StmtKind) -> &'static str {
    match kind {
        StmtKind::Select | StmtKind::Values | StmtKind::Table => "SelectStmt",
        StmtKind::Insert => "InsertStmt",
        StmtKind::Update => "UpdateStmt",
        StmtKind::Delete => "DeleteStmt",
        StmtKind::Merge => "MergeStmt",
        _ => "other",
    }
}

/// Every statement we accept, libpg_query parses as the same kind of statement, with the same
/// kinds of CTE bodies (## m5-t14a), at an unknown server version.
fn agree(sql: &str) -> (Option<StmtKind>, Option<&'static str>) {
    agree_in(sql, pg())
}

/// [`agree`] in `ctx`.
fn agree_in(sql: &str, ctx: DialectCtx) -> (Option<StmtKind>, Option<&'static str>) {
    let (o, t) = (ours(sql, ctx), theirs(sql));
    if let Some((kind, bodies)) = &o {
        assert_eq!(
            t,
            Some((node_of(*kind), bodies.clone())),
            "{sql:?}: our Strict accepts it as {kind:?} with CTE bodies {bodies:?}, libpg_query \
             answers {t:?}"
        );
    }
    (o.map(|(k, _)| k), t.map(|(k, _)| k))
}

#[test]
fn goldens_parse_with_libpg_query_as_the_same_statement() {
    let mut n = 0;
    // ## m5-t14a: Task 14a's DML goldens too, at their server version when they name one.
    let mut dml = 0;
    for dir in ["query", "dml"] {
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
            if dir == "dml" {
                dml += 1;
            }
        }
    }
    assert!(n >= 50, "{n} goldens");
    assert!(dml >= 20, "{dml} DML goldens");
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
