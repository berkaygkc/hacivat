//! M5 Task 14a: the PostgreSQL DML grammar (SQL-PARSE-02 PG, alg/11's DML row: INSERT, UPDATE,
//! DELETE, MERGE, ON CONFLICT, RETURNING with PG 18 `OLD`/`NEW`), as goldens
//! (`tests/golden/pg/dml/*.txt`: the construct, the kind, an optional server version, the
//! statement and its tree's text dump; `HACIVAT_BLESS=1` rewrites the trees, which a reviewer
//! then reads) and as the plan's cases. The review probes are in `tests/golden/pg/probes.txt`
//! (Task 13's file, checked by `pg_query.rs` and, against libpg_query, by
//! `sql-safety/tests/pg_query_oracle.rs`).

#[path = "support/core.rs"]
mod core;

use std::path::{Path, PathBuf};

use core::*;
use sql_dialect::{DialectCtx, DialectId, PgWireFlavor, ServerVersion};
use sql_parser::{ParseErrorCode as E, StrictParseError, validate_strict};
use sql_syntax::{StmtKind, SyntaxKind as K, SyntaxNode, meets_requirements};

/// PostgreSQL at a known major version.
fn pg_at(major: u16) -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(major, 0, 0)))
}

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/pg/dml")
}

/// One golden: `-- construct: …`, `-- kind: …`, an optional `-- version: N` (the server's major
/// version; none: unknown), the statement, `----`, the tree dump.
struct Golden {
    path: PathBuf,
    construct: String,
    kind: String,
    version: Option<u16>,
    sql: String,
    tree: String,
}

impl Golden {
    fn ctx(&self) -> DialectCtx {
        match self.version {
            Some(v) => pg_at(v),
            None => pg(),
        }
    }
}

fn goldens() -> Vec<Golden> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(golden_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap();
            let (head, tree) = text
                .split_once("\n----\n")
                .unwrap_or_else(|| panic!("{}: no ---- line", path.display()));
            let mut lines = head.lines().peekable();
            let construct = lines
                .next()
                .and_then(|l| l.strip_prefix("-- construct: "))
                .unwrap_or_else(|| panic!("{}: no construct line", path.display()))
                .to_string();
            let kind = lines
                .next()
                .and_then(|l| l.strip_prefix("-- kind: "))
                .unwrap_or_else(|| panic!("{}: no kind line", path.display()))
                .to_string();
            let version = lines
                .peek()
                .and_then(|l| l.strip_prefix("-- version: "))
                .map(|v| v.parse::<u16>().unwrap());
            if version.is_some() {
                lines.next();
            }
            let sql = lines.collect::<Vec<_>>().join("\n");
            Golden {
                path,
                construct,
                kind,
                version,
                sql,
                tree: tree.to_string(),
            }
        })
        .collect()
}

/// Clean in Tolerant mode, accepted by Strict as `kind`, every node meeting its rule.
fn accepts_in(text: &str, ctx: DialectCtx, kind: StmtKind) {
    let p = tolerant(text, ctx);
    assert_lossless(&p, text);
    assert!(
        p.errors.is_empty() && p.classifier_unsupported.is_empty(),
        "{text}: {:?} {:?}\n{}",
        p.errors,
        p.classifier_unsupported,
        dump(&root(&p))
    );
    let s = strict(text, ctx);
    assert_eq!(
        validate_strict(&s, &ctx),
        Ok(kind),
        "{text}\n{}",
        dump(&root(&s))
    );
    for n in root(&s).descendants() {
        assert!(meets_requirements(&n), "{text}: {:?}", n.kind());
    }
}

fn accepts(text: &str, kind: StmtKind) {
    accepts_in(text, pg(), kind);
}

/// Tolerant reports an error or a classifier-unsupported range (lossless), and Strict rejects.
fn rejects_in(text: &str, ctx: DialectCtx) {
    let p = tolerant(text, ctx);
    assert_lossless(&p, text);
    assert!(
        !p.errors.is_empty() || !p.classifier_unsupported.is_empty(),
        "{text}: no error\n{}",
        dump(&root(&p))
    );
    let s = strict(text, ctx);
    assert!(
        validate_strict(&s, &ctx).is_err(),
        "{text}: Strict accepted\n{}",
        dump(&root(&s))
    );
}

fn rejects(text: &str) {
    rejects_in(text, pg());
}

fn kind_named(name: &str) -> StmtKind {
    *StmtKind::ALL
        .iter()
        .find(|k| format!("{k:?}") == name)
        .unwrap_or_else(|| panic!("no StmtKind {name}"))
}

/// The statement node of a one-statement parse.
fn stmt(text: &str, ctx: DialectCtx) -> SyntaxNode {
    root(&tolerant(text, ctx)).first_child().unwrap()
}

#[test]
fn dml_goldens_match_their_trees() {
    let bless = std::env::var("HACIVAT_BLESS").is_ok();
    let all = goldens();
    assert!(all.len() >= 20, "{} goldens", all.len());
    for g in all {
        accepts_in(&g.sql, g.ctx(), kind_named(&g.kind));
        let tree = dump(&root(&tolerant(&g.sql, g.ctx())));
        if bless {
            let version = g
                .version
                .map(|v| format!("-- version: {v}\n"))
                .unwrap_or_default();
            let text = format!(
                "-- construct: {}\n-- kind: {}\n{version}{}\n----\n{tree}",
                g.construct, g.kind, g.sql
            );
            std::fs::write(&g.path, text).unwrap();
        } else {
            assert!(
                tree == g.tree,
                "{}: the tree changed (HACIVAT_BLESS=1 rewrites it)\n{tree}",
                g.path.display()
            );
        }
    }
}

/// alg/11 PARSE-02's per-dialect matrix, PG DML ("INSERT/UPDATE/DELETE/MERGE, ON CONFLICT,
/// RETURNING (PG18 OLD/NEW)") and the rest of Task 14a's scope: each has a golden.
#[test]
fn every_alg11_pg_dml_construct_has_a_golden() {
    let constructs: Vec<String> = goldens().into_iter().map(|g| g.construct).collect();
    for c in [
        "INSERT",
        "INSERT SELECT",
        "INSERT VALUES query",
        "DEFAULT VALUES",
        "OVERRIDING",
        "UPDATE",
        "UPDATE FROM",
        "WHERE CURRENT OF",
        "DELETE",
        "DELETE USING",
        "MERGE",
        "MERGE BY SOURCE/TARGET",
        "MERGE INSERT",
        "ON CONFLICT DO NOTHING",
        "ON CONFLICT DO UPDATE",
        "RETURNING",
        "RETURNING OLD/NEW",
        "RETURNING WITH",
        "data-modifying CTE with RETURNING",
        "MERGE in a CTE",
        "WITH before DML",
    ] {
        assert!(
            constructs.iter().any(|x| x == c),
            "no golden for {c}: {constructs:?}"
        );
    }
}

// ---------------------------------------------------------------- the plan's cases

/// PG 18's `RETURNING WITH (OLD AS o, NEW AS n)` and the `old`/`new` row references: a known
/// older server rejects the clause (`UnsupportedFeature`); an unknown version reads both and
/// marks them classifier-unsupported (Strict rejects: the references mean another relation
/// before 18). A PG-wire product's version is not PostgreSQL's (unknown).
#[test]
fn returning_old_new_only_from_pg18() {
    let with = "UPDATE t SET a = a + 1 RETURNING WITH (OLD AS o, NEW AS n) o.a, n.a";
    // Server 17: an error (the clause is PG 18's).
    let p = tolerant(with, pg_at(17));
    assert!(has_error(&p, E::UnsupportedFeature), "{:?}", p.errors);
    assert_eq!(
        error_text(&p, with, E::UnsupportedFeature).as_deref(),
        Some("WITH")
    );
    assert!(validate_strict(&strict(with, pg_at(17)), &pg_at(17)).is_err());
    // Server 18: clean.
    accepts_in(with, pg_at(18), StmtKind::Update);
    let w = stmt(with, pg_at(18));
    let ret = find(&w, K::RETURNING_CLAUSE).unwrap();
    assert!(ret.children().any(|c| c.kind() == K::RETURNING_WITH));
    // Unknown version: read, marked, rejected by Strict.
    let p = tolerant(with, pg());
    assert!(p.errors.is_empty(), "{:?}", p.errors);
    assert!(!p.classifier_unsupported.is_empty());
    assert!(matches!(
        validate_strict(&strict(with, pg()), &pg()),
        Err(StrictParseError::ClassifierUnsupported { .. })
    ));

    // The default `old`/`new` references (no WITH clause).
    for text in [
        "UPDATE t SET a = a + 1 RETURNING old.a, new.a",
        "DELETE FROM t RETURNING old.*",
        "INSERT INTO t VALUES (1) ON CONFLICT (a) DO UPDATE SET b = 2 RETURNING new.b + 1",
        "MERGE INTO t USING s ON t.a = s.a WHEN MATCHED THEN DELETE RETURNING f(OLD.a)",
        "UPDATE t SET a = 1 RETURNING \"old\".a",
        "UPDATE t SET a = 1 RETURNING (SELECT new.a)",
        "UPDATE t SET a = 1 RETURNING new",
    ] {
        accepts_in(text, pg_at(18), kind_of_head(text));
        // On 17 they are table qualifiers (`UPDATE t AS old … RETURNING old.a`): the server's
        // grammar reads them, the resolver decides (Task 21).
        accepts_in(text, pg_at(17), kind_of_head(text));
        let p = tolerant(text, pg());
        assert!(p.errors.is_empty(), "{text}: {:?}", p.errors);
        assert!(!p.classifier_unsupported.is_empty(), "{text}");
        assert!(matches!(
            validate_strict(&strict(text, pg()), &pg()),
            Err(StrictParseError::ClassifierUnsupported { .. })
        ));
        let cockroach = DialectCtx::new(
            DialectId::PgWire(PgWireFlavor::Cockroach),
            Some(ServerVersion::new(23, 1, 0)),
        );
        assert!(validate_strict(&strict(text, cockroach), &cockroach).is_err());
    }
    // Not a row reference: a later name part, a label, an unrelated word.
    for text in [
        "UPDATE t SET a = 1 RETURNING t.old",
        "UPDATE t SET a = 1 RETURNING a AS old",
        "UPDATE t SET a = 1 RETURNING older.a",
        "UPDATE t SET a = 1 RETURNING 'old.a'",
    ] {
        accepts(text, StmtKind::Update);
    }
    // In a data-modifying CTE body too.
    let cte = "WITH d AS (DELETE FROM t RETURNING old.a) SELECT * FROM d";
    accepts_in(cte, pg_at(18), StmtKind::Select);
    rejects(cte);
    // The clause's shape: OLD/NEW AS a name, at least one, in parentheses.
    for text in [
        "UPDATE t SET a = 1 RETURNING WITH (OLD o) o.a",
        "UPDATE t SET a = 1 RETURNING WITH () a",
        "UPDATE t SET a = 1 RETURNING WITH (MID AS m) a",
        "UPDATE t SET a = 1 RETURNING WITH (OLD AS o)",
    ] {
        rejects_in(text, pg_at(18));
    }
}

/// The dispatch head's kind (the probes and goldens are one statement each).
fn kind_of_head(text: &str) -> StmtKind {
    match text.split_whitespace().next().unwrap() {
        "INSERT" => StmtKind::Insert,
        "UPDATE" => StmtKind::Update,
        "DELETE" => StmtKind::Delete,
        "MERGE" => StmtKind::Merge,
        _ => StmtKind::Select,
    }
}

/// Every MERGE branch form parses into its `MERGE_WHEN { … MERGE_ACTION }`; a matched branch
/// takes UPDATE, DELETE or DO NOTHING, a not-matched one INSERT or DO NOTHING (the server's
/// `merge_when_tgt_matched` / `merge_when_tgt_not_matched`); `BY SOURCE` is a matched branch,
/// `BY TARGET` a not-matched one.
#[test]
fn merge_branches_each_parse() {
    let text = "MERGE INTO t AS x USING (SELECT * FROM s) AS y ON x.id = y.id \
                WHEN MATCHED AND y.gone THEN DELETE \
                WHEN MATCHED THEN UPDATE SET a = y.a, (b, c) = (y.b, DEFAULT) \
                WHEN MATCHED THEN DO NOTHING \
                WHEN NOT MATCHED BY SOURCE AND x.old THEN UPDATE SET a = DEFAULT \
                WHEN NOT MATCHED BY SOURCE THEN DELETE \
                WHEN NOT MATCHED THEN INSERT (id, a) VALUES (y.id, DEFAULT) \
                WHEN NOT MATCHED BY TARGET AND y.a > 0 THEN INSERT OVERRIDING SYSTEM VALUE VALUES (1) \
                WHEN NOT MATCHED THEN INSERT DEFAULT VALUES \
                WHEN NOT MATCHED THEN DO NOTHING \
                RETURNING merge_action(), x.*";
    // `(b, c) = (y.b, DEFAULT)`: DEFAULT is a value only on its own (stricter than the server).
    rejects(text);
    let text = text.replace("(y.b, DEFAULT)", "(y.b, 1)");
    accepts(&text, StmtKind::Merge);
    let m = stmt(&text, pg());
    assert_eq!(m.kind(), K::MERGE_STMT);
    let whens = find_all(&m, K::MERGE_WHEN);
    assert_eq!(whens.len(), 9);
    let actions: Vec<String> = whens
        .iter()
        .map(|w| {
            let a = w.children().find(|c| c.kind() == K::MERGE_ACTION).unwrap();
            compact(&a).split_whitespace().next().unwrap().to_string()
        })
        .collect();
    assert_eq!(
        actions,
        [
            "DELETE", "UPDATE", "DO", "UPDATE", "DELETE", "INSERT", "INSERT", "INSERT", "DO"
        ]
    );
    assert!(m.children().any(|c| c.kind() == K::RETURNING_CLAUSE));
    assert!(m.children().any(|c| c.kind() == K::SUBQUERY_REF));

    // Wrong branch for the action, a missing branch, a branch with nothing after THEN.
    for text in [
        "MERGE INTO t USING s ON true",
        "MERGE INTO t USING s ON true WHEN MATCHED THEN INSERT VALUES (1)",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED THEN DELETE",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED THEN UPDATE SET a = 1",
        "MERGE INTO t USING s ON true WHEN MATCHED BY SOURCE THEN DELETE",
        "MERGE INTO t USING s ON true WHEN MATCHED BY TARGET THEN DELETE",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED BY TARGET THEN DELETE",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED BY SOURCE THEN INSERT VALUES (1)",
        "MERGE INTO t USING s ON true WHEN MATCHED THEN",
        "MERGE INTO t USING s ON true WHEN MATCHED DELETE",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED THEN INSERT VALUES (1), (2)",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED THEN INSERT VALUES ()",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED THEN INSERT (a) DEFAULT VALUES",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED THEN INSERT SELECT 1",
        "MERGE INTO t USING s ON true WHEN MATCHED THEN UPDATE SET a = 1 WHERE b",
        "MERGE INTO t USING s, u ON true WHEN MATCHED THEN DELETE",
        "MERGE INTO t USING s WHEN MATCHED THEN DELETE",
        "MERGE t USING s ON true WHEN MATCHED THEN DELETE",
        "MERGE INTO t * USING s ON true WHEN MATCHED THEN DELETE",
        "MERGE INTO t (a) USING s ON true WHEN MATCHED THEN DELETE",
        "MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE RETURNING",
    ] {
        rejects(text);
    }
    // Version gates (a known older server): MERGE is 15, `BY SOURCE|TARGET`, RETURNING and a
    // MERGE CTE body 17. An unknown version reads them (the server decides).
    let base = "MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE";
    rejects_in(base, pg_at(14));
    accepts_in(base, pg_at(15), StmtKind::Merge);
    for text in [
        "MERGE INTO t USING s ON true WHEN NOT MATCHED BY SOURCE THEN DELETE",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED BY TARGET THEN DO NOTHING",
        "MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE RETURNING *",
        "WITH m AS (MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE) SELECT 1",
    ] {
        rejects_in(text, pg_at(16));
        accepts_in(text, pg_at(17), kind_of_head(text));
        accepts(text, kind_of_head(text));
    }
    // A MERGE after WITH is a MERGE; a MERGE body is a MERGE_STMT in its CTE.
    accepts(
        "WITH x AS (SELECT 1 AS a) MERGE INTO t USING x ON t.a = x.a WHEN MATCHED THEN DELETE",
        StmtKind::Merge,
    );
    let w = stmt(
        "WITH m AS (MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE) SELECT 1",
        pg(),
    );
    let cte = find(&w, K::COMMON_TABLE_EXPR).unwrap();
    assert!(cte.children().any(|c| c.kind() == K::MERGE_STMT));
}

/// `ON CONFLICT … DO UPDATE` reads the proposed row as `excluded.col` (a column reference the
/// resolver gives the `excluded` pseudo-relation, Task 21) in its SET values and its WHERE.
#[test]
fn on_conflict_do_update_sees_excluded() {
    let text = "INSERT INTO t AS x (id, n) VALUES (1, 2) \
                ON CONFLICT (id) WHERE x.live \
                DO UPDATE SET n = excluded.n + x.n, (a, b) = (SELECT excluded.a, 1) \
                WHERE excluded.n > x.n RETURNING *";
    accepts(text, StmtKind::Insert);
    let s = stmt(text, pg());
    let clause = find(&s, K::ON_CONFLICT_CLAUSE).unwrap();
    let target = find(&clause, K::CONFLICT_TARGET).unwrap();
    assert_eq!(compact(&target), "(id) WHERE x.live");
    let action = find(&clause, K::CONFLICT_ACTION).unwrap();
    let items = find_all(&action, K::SET_ITEM);
    assert_eq!(items.len(), 2);
    let excluded: Vec<String> = find_all(&action, K::COLUMN_REF)
        .iter()
        .map(compact)
        .filter(|c| c.starts_with("excluded."))
        .collect();
    assert_eq!(excluded, ["excluded.n", "excluded.a", "excluded.n"]);
    assert!(action.children().any(|c| c.kind() == K::WHERE_CLAUSE));
    // The other conflict targets and actions.
    for text in [
        "INSERT INTO t VALUES (1) ON CONFLICT DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (a, b) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT ON CONSTRAINT t_pkey DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (lower(a)) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT ((a + b)) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (a COLLATE \"C\") DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT ON CONSTRAINT k DO UPDATE SET a = excluded.a",
        "INSERT INTO t SELECT * FROM u ON CONFLICT (a) DO UPDATE SET a = DEFAULT",
    ] {
        accepts(text, StmtKind::Insert);
    }
    // The server's index_elem: a column, a call or a parenthesised expression, one COLLATE;
    // opclasses and orderings have no place in the tree (known-reject).
    for text in [
        "INSERT INTO t VALUES (1) ON CONFLICT () DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (a + b) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (t.a) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT ((SELECT 1)) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (f() OVER ()) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (a DESC) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (a s.ops) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (a) DO",
        "INSERT INTO t VALUES (1) ON CONFLICT (a) DO UPDATE b = 1",
        "INSERT INTO t VALUES (1) ON CONFLICT (a) DO NOTHING ON CONFLICT (b) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT ON CONSTRAINT DO NOTHING",
    ] {
        rejects(text);
    }
}

/// `DELETE … USING` and `UPDATE … FROM` take from-item lists (joins included); `WHERE CURRENT
/// OF` is its own clause; the target is one table (`ONLY`, `*`, an alias, no column list).
#[test]
fn delete_using_and_update_from() {
    let d =
        "DELETE FROM ONLY t AS x USING u, v JOIN w ON v.a = w.a WHERE x.id = u.id RETURNING x.id";
    accepts(d, StmtKind::Delete);
    let s = stmt(d, pg());
    let using = s.children().find(|c| c.kind() == K::DELETE_USING).unwrap();
    let items: Vec<K> = using.children().map(|c| c.kind()).collect();
    assert_eq!(items, [K::TABLE_REF, K::JOIN_EXPR]);
    let target = s.children().find(|c| c.kind() == K::TABLE_REF).unwrap();
    assert_eq!(compact(&target), "ONLY t AS x");

    let u =
        "UPDATE t * x SET a = u.a FROM u JOIN v ON u.id = v.id, LATERAL f(u.a) WHERE t.id = u.id";
    accepts(u, StmtKind::Update);
    let s = stmt(u, pg());
    let from = s.children().find(|c| c.kind() == K::FROM_CLAUSE).unwrap();
    let items: Vec<K> = from.children().map(|c| c.kind()).collect();
    assert_eq!(items, [K::JOIN_EXPR, K::FUNCTION_REF]);
    assert_eq!(
        compact(&s.children().find(|c| c.kind() == K::TABLE_REF).unwrap()),
        "t * x"
    );

    for (text, kind) in [
        ("UPDATE t SET a = 1 WHERE CURRENT OF c", StmtKind::Update),
        ("DELETE FROM t WHERE CURRENT OF c", StmtKind::Delete),
        ("DELETE FROM t WHERE current OF c", StmtKind::Delete),
        ("DELETE FROM t WHERE current = 1", StmtKind::Delete),
    ] {
        accepts(text, kind);
    }
    let s = stmt("DELETE FROM t WHERE CURRENT OF c", pg());
    assert!(s.children().any(|c| c.kind() == K::WHERE_CURRENT_OF));
    assert!(!s.children().any(|c| c.kind() == K::WHERE_CLAUSE));

    for text in [
        "DELETE t",
        "DELETE FROM t, u",
        "DELETE FROM t USING",
        "DELETE FROM t ORDER BY a LIMIT 1",
        "DELETE FROM t RETURNING",
        "DELETE FROM t (a)",
        "UPDATE t SET",
        "UPDATE t SET a = 1 FROM",
        "UPDATE t SET a = 1 WHERE CURRENT OF",
        "UPDATE t SET a = 1 ORDER BY a",
        "UPDATE t SET a = 1 LIMIT 1",
        "UPDATE t, u SET a = 1",
        "UPDATE t a (x) SET a = 1",
        "UPDATE t set SET a = 1",
        "UPDATE ONLY t * SET a = 1",
        "UPDATE t SET () = (1)",
        "UPDATE t SET a = 1 FROM u USING v",
    ] {
        rejects(text);
    }
}

// ---------------------------------------------------------------- more of the scope

/// INSERT's target, column list, OVERRIDING, sources (a whole query: VALUES with a set
/// operation, parenthesised queries, TABLE, WITH) and DEFAULT VALUES, as the server's
/// `insert_rest` reads them.
#[test]
fn insert_forms_follow_the_server() {
    for text in [
        "INSERT INTO t VALUES (1)",
        "INSERT INTO s.t AS x VALUES (1)",
        "INSERT INTO t (a, b) VALUES (1, 2), (3, DEFAULT)",
        "INSERT INTO t SELECT * FROM u",
        "INSERT INTO t (SELECT 1)",
        "INSERT INTO t ((SELECT 1))",
        "INSERT INTO t (a) (SELECT 1) UNION (SELECT 2)",
        "INSERT INTO t TABLE u",
        "INSERT INTO t VALUES (1) ORDER BY 1",
        "INSERT INTO t VALUES (1) UNION SELECT 2",
        "INSERT INTO t WITH x AS (SELECT 1) SELECT * FROM x",
        "INSERT INTO t DEFAULT VALUES",
        "INSERT INTO t OVERRIDING SYSTEM VALUE VALUES (1)",
        "INSERT INTO t (a) OVERRIDING USER VALUE SELECT 1",
        "INSERT INTO t DEFAULT VALUES RETURNING id",
    ] {
        accepts(text, StmtKind::Insert);
    }
    // A plain VALUES source is a VALUES_STMT; a continued one a SELECT_STMT.
    let s = stmt("INSERT INTO t VALUES (1)", pg());
    assert!(s.children().any(|c| c.kind() == K::VALUES_STMT));
    let s = stmt("INSERT INTO t VALUES (1) UNION SELECT 2", pg());
    assert!(s.children().any(|c| c.kind() == K::SELECT_STMT));
    assert!(!s.children().any(|c| c.kind() == K::VALUES_STMT));
    for text in [
        "INSERT t VALUES (1)",
        "INSERT INTO t a VALUES (1)",
        "INSERT INTO ONLY t VALUES (1)",
        "INSERT INTO t () VALUES (1)",
        "INSERT INTO t (a) DEFAULT VALUES",
        "INSERT INTO t OVERRIDING SYSTEM VALUE DEFAULT VALUES",
        "INSERT INTO t OVERRIDING VALUE VALUES (1)",
        "INSERT INTO t OVERRIDING SYSTEM VALUES (1)",
        "INSERT INTO t VALUES (1) RETURNING",
        "INSERT INTO t",
        "INSERT INTO t (a[]) VALUES (1)",
        "INSERT INTO t (a.*) VALUES (1)",
        "INSERT INTO t VALUES (1) ON DUPLICATE KEY UPDATE a = 1",
    ] {
        rejects(text);
    }
    // ## m5-t14c: field and subscript targets (`insert_column_item: ColId opt_indirection`), and
    // a conflict target's operator class.
    for text in [
        "INSERT INTO t (a.b) VALUES (1)",
        "INSERT INTO t (a[1], b[1:2][3], c.d[4].e) VALUES (1, 2, 3)",
        "INSERT INTO t VALUES (1) ON CONFLICT (a text_pattern_ops) DO NOTHING",
    ] {
        accepts(text, StmtKind::Insert);
    }
    let s = stmt("INSERT INTO t (a[1:2], b) VALUES (1, 2)", pg());
    let list = find(&s, K::COLUMN_LIST).unwrap();
    let kinds: Vec<K> = list.children().map(|c| c.kind()).collect();
    assert_eq!(kinds, [K::COLUMN_TARGET, K::NAME_REF]);
}

/// SET items: one column (with field names) or a column list, `DEFAULT` only for a single
/// target; a subscripted target has no place in the tree (known-reject).
#[test]
fn set_items_follow_the_server() {
    for text in [
        "UPDATE t SET a = 1, b = DEFAULT",
        "UPDATE t SET a.f = 1",
        "UPDATE t SET (a, b) = (1, 2)",
        "UPDATE t SET (a, b) = (SELECT 1, 2)",
        "UPDATE t SET (a, b) = ROW(1, 2)",
        "UPDATE t SET (a) = ROW(1)",
    ] {
        accepts(text, StmtKind::Update);
    }
    let s = stmt("UPDATE t SET (a, b) = (SELECT 1, 2)", pg());
    let item = find(&s, K::SET_ITEM).unwrap();
    let kinds: Vec<K> = item.children().map(|c| c.kind()).collect();
    assert_eq!(kinds, [K::COLUMN_LIST, K::SUBQUERY_EXPR]);
    // ## m5-t14c: subscripted and field targets (`set_target: ColId opt_indirection`).
    for text in [
        "UPDATE t SET a[1] = 2",
        "UPDATE t SET a[1:2] = DEFAULT, f[5].q2 = 3",
        "UPDATE t SET (a.b, c[1]) = (1, 2)",
    ] {
        accepts(text, StmtKind::Update);
    }
    for text in [
        "UPDATE t SET a[] = 2",
        "UPDATE t SET (a, b) = (DEFAULT, 1)",
        "UPDATE t SET (a, b) = DEFAULT",
        "UPDATE t SET a == 1",
        "UPDATE t SET a 1",
        "UPDATE t SET = 1",
    ] {
        rejects(text);
    }
}

/// Data-modifying CTE bodies run Task 14a's rows: RETURNING works there now, MERGE is a body
/// (PG 17), and every body ends at its CTE's `)` (Task 13's carry), so nothing after it is read
/// as part of the body or as another statement.
#[test]
fn cte_bodies_with_returning_end_at_their_parenthesis() {
    for text in [
        "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
        "WITH u AS (UPDATE t SET a = 1 RETURNING a) SELECT * FROM u",
        "WITH i AS (INSERT INTO t VALUES (1) RETURNING a) SELECT * FROM i",
        "WITH i AS (INSERT INTO t VALUES (1) ON CONFLICT DO NOTHING) SELECT 1",
        "WITH m AS (MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE RETURNING *) SELECT * FROM m",
        "WITH a AS (WITH b AS (SELECT 1) INSERT INTO u SELECT * FROM b RETURNING *) SELECT 1",
        "WITH a AS (WITH b AS (SELECT 1) DELETE FROM t) SELECT 1",
    ] {
        accepts(text, StmtKind::Select);
    }
    // A data-modifying body only in the top-level statement's WITH clause: the server's
    // analysis rejects one in a subquery, a nested WITH or an expression ("must be at the top
    // level"), libpg_query's raw parse does not (known-reject, fail closed).
    for text in [
        "WITH a AS (WITH b AS (DELETE FROM t RETURNING *) INSERT INTO u SELECT * FROM b RETURNING *) SELECT 1",
        "WITH a AS (WITH b AS (DELETE FROM t) SELECT 1) SELECT 1",
        "SELECT * FROM (WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d) s",
        "SELECT (WITH d AS (DELETE FROM t RETURNING 1) SELECT 1)",
        "SELECT EXISTS (WITH m AS (MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE) SELECT 1)",
        "WITH a AS (SELECT * FROM (WITH b AS (UPDATE t SET a = 1 RETURNING a) SELECT * FROM b) x) SELECT 1",
        "UPDATE t SET a = (WITH i AS (INSERT INTO u VALUES (1) RETURNING a) SELECT a FROM i)",
    ] {
        let p = tolerant(text, pg());
        assert!(
            has_error(&p, E::UnsupportedFeature),
            "{text}: {:?}",
            p.errors
        );
        rejects(text);
    }
    accepts(
        "WITH d AS (DELETE FROM t RETURNING *) INSERT INTO u SELECT * FROM d",
        StmtKind::Insert,
    );
    // The body's kinds, in order.
    let w = stmt(
        "WITH d AS (DELETE FROM t RETURNING *), u AS (UPDATE t SET a = 1 RETURNING a), \
         i AS (INSERT INTO t VALUES (1) RETURNING a), \
         m AS (MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE RETURNING *) SELECT 1",
        pg(),
    );
    let bodies: Vec<K> = find_all(&w, K::COMMON_TABLE_EXPR)
        .iter()
        .map(|c| {
            c.children()
                .find(|n| K::STMT.covers(n.kind()))
                .unwrap()
                .kind()
        })
        .collect();
    assert_eq!(
        bodies,
        [
            K::DELETE_STMT,
            K::UPDATE_STMT,
            K::INSERT_STMT,
            K::MERGE_STMT
        ]
    );
    // Leftovers stay in the body (an error), the outer statement goes on, nothing after the
    // `)` is a statement of its own.
    for text in [
        "WITH a AS (DELETE FROM t RETURNING * garbage) SELECT 1",
        "WITH a AS (UPDATE t SET a = 1 FROM u x y) SELECT 1",
        "WITH a AS (INSERT INTO t VALUES (1) ON CONFLICT DO NOTHING junk) SELECT 1",
        "WITH a AS (MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE x) SELECT 1",
    ] {
        let p = tolerant(text, pg());
        assert_lossless(&p, text);
        let r = root(&p);
        assert_eq!(r.children().count(), 1, "{text}\n{}", dump(&r));
        assert!(find(&r, K::SELECT_CORE).is_some(), "{text}\n{}", dump(&r));
        let cte = find(&r, K::COMMON_TABLE_EXPR).unwrap();
        assert!(
            cte.children_with_tokens().any(|c| c.kind() == K::R_PAREN),
            "{text}\n{}",
            dump(&r)
        );
        rejects(text);
    }
    for text in [
        "WITH a AS (DELETE FROM t RETURNING *)) DROP TABLE x",
        "WITH a AS (MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE)) DROP TABLE x",
        "WITH a AS (SELECT 1) MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE) DROP TABLE y",
        "WITH a AS (SELECT 1) INSERT INTO t VALUES (1) RETURNING a) DROP TABLE y",
    ] {
        let p = tolerant(text, pg());
        assert_lossless(&p, text);
        assert_eq!(root(&p).children().count(), 1, "{text}");
        rejects(text);
    }
}

/// The rows answer their own kinds (the per-row sets), never `NotImplemented` any more, and a
/// DML statement where only a query may stand is still an error.
#[test]
fn dml_rows_answer_their_kinds() {
    for (text, kind, node) in [
        ("INSERT INTO t VALUES (1)", StmtKind::Insert, K::INSERT_STMT),
        ("UPDATE t SET a = 1", StmtKind::Update, K::UPDATE_STMT),
        ("DELETE FROM t", StmtKind::Delete, K::DELETE_STMT),
        (
            "MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE",
            StmtKind::Merge,
            K::MERGE_STMT,
        ),
    ] {
        let p = tolerant(text, pg());
        assert_eq!(p.stmt_kinds, [kind]);
        assert_eq!(root(&p).first_child().unwrap().kind(), node);
        accepts(text, kind);
        // Lower case and a PG-wire server read the same.
        accepts(&text.to_ascii_lowercase(), kind);
        let wire = DialectCtx::new(DialectId::PgWire(PgWireFlavor::Other), None);
        accepts_in(text, wire, kind);
    }
    for text in [
        "MERGE",
        "MERGE INTO",
        "SELECT * FROM (MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE) x",
        "SELECT (DELETE FROM t RETURNING 1)",
        "SELECT 1 UNION DELETE FROM t",
        "INSERT INTO t DELETE FROM u",
    ] {
        let p = tolerant(text, pg());
        assert!(!has_error(&p, E::NotImplemented), "{text}");
        rejects(text);
    }
}
