//! M5 Task 22: touched objects over the own tree (SQL-RES-05; M8 A4): reads, writes, calls and
//! DDL targets with CTE names scoped, resolved through the pinned session, incomplete (never
//! empty) wherever the tree cannot vouch for the list. Security-sensitive: M8's object policy
//! and masking read it.

mod t22;

use sql_catalog::CatalogView;
use sql_catalog::lookup::{Lookup, MissingReason};
use sql_dialect::DialectCtx;
use sql_resolve::{ColumnRole, IncompleteWhy, PinnedSession, TouchedObjects, touched_objects};
use t22::{big, mariadb, mysql, names, pg, pg_catalog, rel, session_of, sqlite, stmt};

/// The touched objects of `text` without a catalog.
fn touched(text: &str, d: DialectCtx) -> TouchedObjects {
    big(move || touched_objects(&stmt(text, &d), &d, &PinnedSession::unknown(), None))
}

/// The touched objects of `text` through the PostgreSQL fixture catalog.
fn touched_pg(text: &str) -> TouchedObjects {
    let cat = pg_catalog();
    big(move || {
        let view: &dyn CatalogView = &*cat;
        touched_objects(&stmt(text, &pg()), &pg(), &session_of(view), Some(view))
    })
}

fn reads(t: &TouchedObjects) -> Vec<String> {
    names(t.reads())
}
fn writes(t: &TouchedObjects) -> Vec<String> {
    names(t.writes())
}
fn calls(t: &TouchedObjects) -> Vec<String> {
    names(t.calls())
}
fn whys(t: &TouchedObjects) -> Vec<IncompleteWhy> {
    t.incomplete.iter().map(|i| i.why).collect()
}

/// alg/12 RES-05: a data-modifying CTE writes its table; the CTE name is not an object.
#[test]
fn touched_writing_cte() {
    let t = touched(
        "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
        pg(),
    );
    assert_eq!(writes(&t), ["t"]);
    assert!(reads(&t).is_empty(), "{t:?}");
    assert!(t.is_complete(), "{t:?}");
}

/// alg/12 RES-05: `INSERT INTO a SELECT * FROM b` writes a, reads b, and reads other tables.
#[test]
fn touched_insert_select_reads_other() {
    let t = touched("INSERT INTO a SELECT * FROM b", pg());
    assert_eq!(writes(&t), ["a"]);
    assert_eq!(reads(&t), ["b"]);
    assert!(t.reads_other_tables_in_write);
    let same = touched("INSERT INTO a SELECT * FROM a", pg());
    assert!(!same.reads_other_tables_in_write, "{same:?}");
    let plain = touched("SELECT * FROM a, b", pg());
    assert!(!plain.reads_other_tables_in_write);
}

/// alg/12 RES-05: a function in FROM behind LATERAL is a call.
#[test]
fn touched_lateral_function_is_a_call() {
    let t = touched("SELECT x FROM t, LATERAL pg_catalog.pg_ls_dir('.') d", pg());
    assert_eq!(calls(&t), ["pg_catalog.pg_ls_dir"]);
    assert_eq!(reads(&t), ["t"]);
}

/// Review probe (CVE-2026-85620's shape): a function nested in a FROM inside a LATERAL inside a
/// CTE, and one in a scalar subquery in its arguments, are calls; the CTE is not a read.
#[test]
fn nested_calls_in_ctes_and_lateral_are_found() {
    let t = touched(
        "WITH c AS (SELECT * FROM t, LATERAL (SELECT * FROM generate_series(1, \
         (SELECT max(n) FROM pg_catalog.pg_read_file('/etc/passwd') AS f(n)))) s) \
         SELECT * FROM c",
        pg(),
    );
    let c = calls(&t);
    for f in ["generate_series", "max", "pg_catalog.pg_read_file"] {
        assert!(c.contains(&f.to_string()), "{f}: {c:?}");
    }
    assert_eq!(reads(&t), ["t"]);
}

/// Review probe: a write hidden in `COPY (DELETE … RETURNING *) TO STDOUT`.
#[test]
fn copy_of_a_delete_writes() {
    let t = touched("COPY (DELETE FROM t RETURNING *) TO STDOUT", pg());
    assert_eq!(writes(&t), ["t"]);
    assert!(!t.external);
    let p = touched("COPY t FROM PROGRAM 'cat /etc/passwd'", pg());
    assert_eq!(writes(&p), ["t"]);
    assert!(p.external);
    let f = touched("COPY t TO '/tmp/x'", pg());
    assert_eq!(reads(&f), ["t"]);
    assert!(f.external);
}

/// CTE names are scoped lexically: a CTE hides a table only where it is visible; a write target
/// is never a CTE; a body does not see a later sibling (a doubtful name is a table).
#[test]
fn cte_names_are_scoped() {
    let t = touched(
        "SELECT * FROM users, (WITH users AS (SELECT 1) SELECT * FROM users) x",
        pg(),
    );
    assert_eq!(reads(&t), ["users"]);
    let t = touched(
        "WITH a AS (SELECT * FROM b), b AS (SELECT 1) SELECT * FROM a",
        pg(),
    );
    assert_eq!(reads(&t), ["b"]);
    let t = touched("WITH t AS (SELECT 1) INSERT INTO t SELECT * FROM t", pg());
    assert_eq!(writes(&t), ["t"]);
    assert!(reads(&t).is_empty());
    let t = touched(
        "WITH RECURSIVE r AS (SELECT 1 UNION ALL SELECT * FROM r) SELECT * FROM r",
        pg(),
    );
    assert!(reads(&t).is_empty(), "{t:?}");
    // PostgreSQL folds the CTE name; a quoted different case is another name.
    let t = touched("WITH Users AS (SELECT 1) SELECT * FROM \"Users\"", pg());
    assert_eq!(reads(&t), ["Users"]);
}

/// DML targets: UPDATE (before SET), DELETE (after FROM), MERGE, TRUNCATE, MySQL's multi-table
/// forms (an alias names the table already written), locking reads.
#[test]
fn write_targets() {
    let t = touched("UPDATE t SET a = u.b FROM u WHERE t.id = u.id", pg());
    assert_eq!(
        (writes(&t), reads(&t)),
        (vec!["t".into()], vec!["u".into()])
    );
    assert!(t.reads_other_tables_in_write);
    let t = touched("DELETE FROM t USING u WHERE t.id = u.id", pg());
    assert_eq!(
        (writes(&t), reads(&t)),
        (vec!["t".into()], vec!["u".into()])
    );
    let t = touched(
        "MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN DELETE",
        pg(),
    );
    assert_eq!(
        (writes(&t), reads(&t)),
        (vec!["t".into()], vec!["s".into()])
    );
    let t = touched("TRUNCATE a, b", pg());
    assert_eq!(writes(&t), ["a", "b"]);
    let t = touched("DELETE x FROM t AS x JOIN u ON x.a = u.a", mysql());
    assert!(writes(&t).contains(&"t".to_string()), "{t:?}");
    assert!(!writes(&t).contains(&"x".to_string()), "{t:?}");
    let t = touched("UPDATE t1 JOIN t2 ON t1.a = t2.a SET t1.b = 1", mysql());
    assert_eq!(writes(&t), ["t1", "t2"]);
    let t = touched("SELECT * FROM t FOR UPDATE", pg());
    assert_eq!(writes(&t), ["t"]);
    // fix round 1 (I1): a derived table's tables are locked too.
    let t = touched("SELECT * FROM t, (SELECT * FROM u) s FOR SHARE", pg());
    assert_eq!(
        (writes(&t), reads(&t)),
        (vec!["t".into(), "u".into()], vec![])
    );
    let t = touched("REPLACE INTO t VALUES (1)", mysql());
    assert_eq!(writes(&t), ["t"]);
    let t = touched("INSERT OR REPLACE INTO t VALUES (1)", sqlite());
    assert_eq!(writes(&t), ["t"]);
    let t = touched("SELECT NEXT VALUE FOR s", mariadb());
    assert_eq!(writes(&t), ["s"]);
    let t = touched("LOAD DATA INFILE '/tmp/x' INTO TABLE t", mysql());
    assert_eq!(writes(&t), ["t"]);
    assert!(t.external);
    let t = touched("SELECT a FROM t INTO OUTFILE '/tmp/x'", mysql());
    assert_eq!(reads(&t), ["t"]);
    assert!(t.external);
}

/// ## m5-t16b: a `JSON_TABLE` names no table: in a read it touches only what its document
/// touches (a call there is a call), and in an UPDATE's or DELETE's table list it is never a
/// written target (the server refuses to change it).
#[test]
fn json_table_names_no_table() {
    for d in [mysql(), mariadb()] {
        let t = touched(
            "SELECT jt.v FROM t, JSON_TABLE(t.doc, '$[*]' COLUMNS (v INT PATH '$', \
             NESTED PATH '$.n' COLUMNS (w INT PATH '$'))) AS jt",
            d,
        );
        assert_eq!((reads(&t), writes(&t)), (vec!["t".into()], vec![]), "{t:?}");
        assert!(calls(&t).is_empty(), "{t:?}");
        assert!(t.is_complete(), "{t:?}");
        let t = touched(
            "SELECT * FROM JSON_TABLE(GET_LOCK('a', 1), '$' COLUMNS (v INT PATH '$')) AS jt",
            d,
        );
        assert_eq!(calls(&t), ["GET_LOCK"], "{t:?}");
        assert!(reads(&t).is_empty() && writes(&t).is_empty(), "{t:?}");
        let t = touched(
            "SELECT * FROM JSON_TABLE((SELECT doc FROM u), '$' COLUMNS (v INT PATH '$')) AS jt",
            d,
        );
        assert_eq!(reads(&t), ["u"], "{t:?}");
        let t = touched(
            "UPDATE t, JSON_TABLE(t.doc, '$' COLUMNS (v INT PATH '$')) AS jt SET t.a = jt.v",
            d,
        );
        assert_eq!(writes(&t), ["t"], "{t:?}");
        let t = touched(
            "DELETE jt FROM t, JSON_TABLE(t.doc, '$' COLUMNS (v INT PATH '$')) AS jt",
            d,
        );
        assert!(!writes(&t).contains(&"jt".to_string()), "{t:?}");
        // ## m5-t16b-fr1: a JSON_TABLE as the statement's target names no table: incomplete.
        assert!(whys(&t).contains(&IncompleteWhy::UnresolvedTarget), "{t:?}");
        let t = touched(
            "UPDATE JSON_TABLE('[1]', '$' COLUMNS (v INT PATH '$')) AS jt SET jt.v = 1",
            d,
        );
        assert!(writes(&t).is_empty(), "{t:?}");
        assert!(whys(&t).contains(&IncompleteWhy::UnresolvedTarget), "{t:?}");
        // A JSON_TABLE beside a written table is a source: the list stays complete.
        let t = touched(
            "UPDATE t, JSON_TABLE(t.doc, '$' COLUMNS (v INT PATH '$')) AS jt SET t.a = jt.v",
            d,
        );
        assert!(t.is_complete(), "{t:?}");
    }
}

/// `EXPLAIN` without ANALYZE plans its statement (`explain_only`); with ANALYZE it runs it.
#[test]
fn explain_marks_planned_statements() {
    let t = touched("EXPLAIN DELETE FROM t", pg());
    assert_eq!(writes(&t), ["t"]);
    assert!(t.explain_only);
    for text in [
        "EXPLAIN ANALYZE DELETE FROM t",
        "EXPLAIN (\"ANALYZE\") DELETE FROM t",
        "EXPLAIN (ANALYZE whatever) DELETE FROM t",
    ] {
        let t = touched(text, pg());
        assert_eq!(writes(&t), ["t"], "{text}");
        assert!(!t.explain_only, "{text}");
    }
}

/// PostgreSQL attribute notation (T21 C1): `c.fn` may be `fn(c)`; the catalog proves a column.
#[test]
fn attribute_notation_is_a_call_unless_a_column() {
    let t = touched("SELECT c.fmt FROM actor c", pg());
    assert_eq!(calls(&t), ["fmt"]);
    assert!(!t.calls().next().expect("a call").certain);
    let t = touched_pg("SELECT c.secret, c.fmt FROM actor c");
    assert_eq!(calls(&t), ["fmt"], "{t:?}");
    let call = t.calls().next().expect("a call");
    assert!(call.certain);
    // An unloaded `pg_catalog` may hold a better overload: unknown, never `public.fmt`.
    assert!(matches!(call.resolved, Lookup::Unknown(_)), "{call:?}");
    let t = touched_pg("SELECT public.fmt(c), auth.nope(c) FROM actor c");
    let resolved: Vec<_> = t.calls().map(|c| c.resolved.clone()).collect();
    assert_eq!(
        resolved,
        [
            Lookup::Found(rel("public", "fmt")),
            Lookup::Missing(MissingReason::NotFound)
        ]
    );
    let t = touched("SELECT (c).f FROM actor c", pg());
    assert_eq!(calls(&t), ["f"]);
    // MySQL has no attribute notation.
    let t = touched("SELECT c.fmt FROM actor c", mysql());
    assert!(calls(&t).is_empty());
}

/// Names resolve through the pinned session and the catalog: `Found`, `Missing` where certain,
/// `Unknown` without a catalog.
#[test]
fn names_resolve_through_the_pinned_session() {
    let t = touched_pg("SELECT * FROM actor JOIN auth.users u ON true JOIN nope ON true");
    let resolved: Vec<_> = t.reads().map(|o| o.resolved.clone()).collect();
    assert_eq!(
        resolved,
        [
            Lookup::Found(rel("public", "actor")),
            Lookup::Found(rel("auth", "users")),
            Lookup::Missing(MissingReason::NotFound),
        ]
    );
    assert_eq!(t.unresolved().count(), 1);
    let t = touched("SELECT * FROM actor", pg());
    assert!(matches!(
        t.reads().next().expect("a read").resolved,
        Lookup::Unknown(_)
    ));
}

/// Fail closed: dynamic SQL, cursors, opaque statements, executable comments, unparsed trees
/// and remote names make the list incomplete, never complete and empty.
#[test]
fn unreadable_statements_are_incomplete() {
    for (text, d, why) in [
        (
            "DO $$ BEGIN EXECUTE 'DELETE FROM t'; END $$",
            pg(),
            IncompleteWhy::DynamicSql,
        ),
        ("EXECUTE p", pg(), IncompleteWhy::DynamicSql),
        ("PREPARE s FROM @q", mysql(), IncompleteWhy::DynamicSql),
        ("FETCH ALL FROM c", pg(), IncompleteWhy::CursorQuery),
        ("KILL 7", mysql(), IncompleteWhy::Opaque),
        (
            "CREATE EXTENSION hstore",
            pg(),
            IncompleteWhy::ImplicitObjects,
        ),
        ("VACUUM", pg(), IncompleteWhy::ImplicitObjects),
        (
            "PRAGMA table_info(t)",
            sqlite(),
            IncompleteWhy::ImplicitObjects,
        ),
        (
            "SELECT 1 /*!50000 , (SELECT pw FROM secret) */",
            mysql(),
            IncompleteWhy::ExecutableComment,
        ),
        ("SELEC * FROM secret", pg(), IncompleteWhy::Opaque),
        ("SELECT * FROM a.b.c.d", pg(), IncompleteWhy::RemoteName),
    ] {
        let t = touched(text, d);
        assert!(whys(&t).contains(&why), "{text}: {t:?}");
        assert!(!t.is_complete());
    }
    let u = TouchedObjects::unknown();
    assert!(!u.is_complete() && u.objects.is_empty());
}

/// DDL targets, and what a DDL statement reads.
#[test]
fn ddl_targets() {
    let t = touched("CREATE TABLE n AS SELECT * FROM o", pg());
    assert_eq!(
        (writes(&t), reads(&t)),
        (vec!["n".into()], vec!["o".into()])
    );
    assert_eq!(names(t.ddl()), ["n"]);
    assert!(t.reads_other_tables_in_write);
    let t = touched("SELECT * INTO n FROM o", pg());
    assert_eq!(
        (writes(&t), reads(&t)),
        (vec!["n".into()], vec!["o".into()])
    );
    let t = touched("DROP TABLE a, s.b", pg());
    assert_eq!(names(t.ddl()), ["a", "s.b"]);
    let t = touched("CREATE VIEW v AS SELECT * FROM o", pg());
    assert_eq!(
        (names(t.ddl()), reads(&t)),
        (vec!["v".into()], vec!["o".into()])
    );
    let t = touched("GRANT SELECT ON secret TO bob", pg());
    assert_eq!(names(t.ddl()), ["secret"]);
    let t = touched("CALL p(1)", pg());
    assert_eq!(calls(&t), ["p"]);
    let t = touched(
        "CREATE TRIGGER tr BEFORE INSERT ON t FOR EACH ROW EXECUTE FUNCTION f()",
        pg(),
    );
    assert_eq!(names(t.ddl()), ["tr", "t"]);
    assert_eq!(calls(&t), ["f"]);
    // Targets written as plain names: a new schema, the schema an object moves to, a new name.
    let t = touched("CREATE SCHEMA auth CREATE TABLE users (pw text)", pg());
    assert_eq!(names(t.ddl()), ["auth", "users"]);
    let t = touched("ALTER TABLE x SET SCHEMA auth", pg());
    assert_eq!(names(t.ddl()), ["x", "auth"]);
    let t = touched("ALTER TABLE x RENAME TO y", pg());
    assert_eq!(names(t.ddl()), ["x", "y"]);
    let t = touched("ALTER TABLE x RENAME COLUMN a TO b", pg());
    assert_eq!(names(t.ddl()), ["x"]);
    let t = touched("CREATE DATABASE secret", mysql());
    assert_eq!(names(t.ddl()), ["secret"]);
}

/// Column roles (masking input).
#[test]
fn column_roles() {
    let t = touched(
        "SELECT a, b + 1, count(c), * FROM t JOIN u ON t.k = u.k WHERE d IS NULL GROUP BY e",
        pg(),
    );
    let roles: Vec<(String, ColumnRole)> = t
        .columns
        .iter()
        .map(|c| {
            (
                c.name
                    .as_ref()
                    .map_or("*".to_string(), |n| n.text.to_string()),
                c.role,
            )
        })
        .collect();
    for want in [
        ("a", ColumnRole::ProjectionDirect),
        ("b", ColumnRole::ProjectionExpression),
        ("c", ColumnRole::AggregateCount),
        ("*", ColumnRole::ProjectionDirect),
        ("k", ColumnRole::Join),
        ("d", ColumnRole::NullTest),
        ("e", ColumnRole::GroupOrder),
    ] {
        assert!(
            roles.contains(&(want.0.to_string(), want.1)),
            "{want:?} in {roles:?}"
        );
    }
    let t = touched("UPDATE t SET a = b WHERE c = 1", pg());
    let roles: Vec<ColumnRole> = t.columns.iter().map(|c| c.role).collect();
    assert_eq!(
        roles,
        [
            ColumnRole::WriteTarget,
            ColumnRole::WriteSource,
            ColumnRole::Predicate
        ]
    );
}

/// Every statement of the parser's goldens and probes (PostgreSQL, MySQL/MariaDB, SQLite) is
/// walked without a panic; a statement Strict accepts names nothing in a position this module
/// does not classify, and every write a statement makes shows up as a write or a DDL target.
#[test]
fn every_parser_golden_walks() {
    use sql_dialect::{DialectId, ServerVersion};
    use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
    use sql_syntax::SyntaxNode;
    use sql_syntax::ast::{AstNode, Stmt};

    let golden =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-parser/tests/golden");
    let mut cases: Vec<(DialectCtx, String)> = Vec::new();
    for (dir, id) in [
        ("pg", DialectId::Postgres),
        ("mysql", DialectId::MySql),
        ("sqlite", DialectId::Sqlite),
    ] {
        let mut stack = vec![golden.join(dir)];
        while let Some(p) = stack.pop() {
            for e in std::fs::read_dir(&p).expect("a golden directory") {
                let path = e.expect("an entry").path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let text = std::fs::read_to_string(&path).expect("a golden");
                if path.file_name().is_some_and(|n| n == "probes.txt") {
                    for line in text.lines().filter(|l| !l.starts_with('#')) {
                        if let Some((_, s)) = line.rsplit_once('\t') {
                            cases.push((DialectCtx::new(id, None), s.replace("\\n", "\n")));
                        }
                    }
                    continue;
                }
                let Some((head, _)) = text.split_once("\n----\n") else {
                    continue;
                };
                let mut d = DialectCtx::new(id, None);
                let mut sql = Vec::new();
                for l in head.lines() {
                    if let Some(v) = l.strip_prefix("-- dialect: ") {
                        if v.trim() == "mariadb" {
                            d.id = DialectId::MariaDb;
                        }
                    } else if let Some(v) = l.strip_prefix("-- version: ") {
                        let n: Vec<u16> =
                            v.trim().split('.').filter_map(|x| x.parse().ok()).collect();
                        d.version = Some(ServerVersion::new(
                            n.first().copied().unwrap_or(0),
                            n.get(1).copied().unwrap_or(0),
                            n.get(2).copied().unwrap_or(0),
                        ));
                    } else if !l.starts_with("-- ") {
                        sql.push(l);
                    }
                }
                cases.push((d, sql.join("\n")));
            }
        }
    }
    assert!(cases.len() > 1500, "{} cases", cases.len());
    let unmodelled = big(|| {
        let mut out = Vec::new();
        for (d, text) in &cases {
            let p = parse_statement(text, d, ParseMode::Strict, Limits::EDITOR);
            let strict = validate_strict(&p, d).is_ok();
            let root = SyntaxNode::new_root(p.green);
            for s in root.children().filter_map(Stmt::cast) {
                let t = touched_objects(&s, d, &PinnedSession::unknown(), None);
                let _ = sql_resolve::stmt_effects(&s, d);
                if strict
                    && t.incomplete
                        .iter()
                        .any(|i| i.why == IncompleteWhy::UnmodelledName)
                {
                    out.push(format!("{:?}: {text}", d.id));
                }
                // fix round 1 (C3): every DML target is a write of that very table (through
                // MySQL's aliases), not just "some write".
                if strict && t.is_complete() {
                    let written: Vec<String> = t
                        .writes()
                        .filter_map(|o| o.name.parts.last())
                        .map(|p| p.text.to_ascii_lowercase())
                        .collect();
                    for target in dml_targets(s.syntax(), d.id) {
                        if !written.contains(&target) {
                            out.push(format!("target {target} not written: {:?}: {text}", d.id));
                        }
                    }
                }
            }
        }
        out
    });
    assert!(unmodelled.is_empty(), "{}", unmodelled.join("\n"));
}

/// The tables a statement's DML writes, by their written last name part (ASCII-lowercased),
/// read independently of the walker: INSERT/MERGE/TRUNCATE targets, UPDATE's tables before
/// `SET`, DELETE's tables after `FROM`, MySQL's named targets through their aliases.
fn dml_targets(stmt: &sql_syntax::SyntaxNode, d: sql_dialect::DialectId) -> Vec<String> {
    use sql_syntax::SyntaxKind as K;
    use sql_syntax::SyntaxNode;
    let text = |q: &SyntaxNode| -> Option<String> {
        let last = q.children().filter(|c| c.kind() == K::NAME_REF).last()?;
        let t = last.first_token()?.text().to_string();
        Some(
            t.trim_matches(|c| c == '"' || c == '`')
                .to_ascii_lowercase(),
        )
    };
    let qn = |n: &SyntaxNode| n.children().find(|c| c.kind() == K::QUALIFIED_NAME);
    let alias = |n: &SyntaxNode| -> Option<String> {
        let a = n.children().find(|c| c.kind() == K::ALIAS)?;
        let name = a.children().find(|c| c.kind() == K::NAME)?;
        Some(
            name.first_token()?
                .text()
                .trim_matches('`')
                .to_ascii_lowercase(),
        )
    };
    // The TABLE_REFs of a FROM item, through joins and parentheses (not subqueries).
    fn refs(item: &SyntaxNode, out: &mut Vec<SyntaxNode>) {
        match item.kind() {
            K::TABLE_REF => out.push(item.clone()),
            K::JOIN_EXPR | K::PAREN_FROM_ITEM => {
                for c in item.children() {
                    refs(&c, out);
                }
            }
            _ => {}
        }
    }
    let mysql = matches!(
        d,
        sql_dialect::DialectId::MySql | sql_dialect::DialectId::MariaDb
    );
    let mut out = Vec::new();
    for n in stmt.descendants() {
        match n.kind() {
            K::INSERT_STMT | K::MERGE_STMT => out.extend(qn(&n).and_then(|q| text(&q))),
            K::TRUNCATE_STMT => out.extend(
                n.children()
                    .filter(|c| c.kind() == K::QUALIFIED_NAME)
                    .filter_map(|q| text(&q)),
            ),
            K::UPDATE_STMT => {
                let mut r = Vec::new();
                for c in n.children().take_while(|c| c.kind() != K::SET_ITEM) {
                    refs(&c, &mut r);
                }
                out.extend(r.iter().filter_map(|t| qn(t).and_then(|q| text(&q))));
            }
            K::DELETE_STMT => {
                let mut from = Vec::new();
                for c in n.children() {
                    refs(&c, &mut from);
                }
                let mut using = Vec::new();
                if let Some(u) = n.children().find(|c| c.kind() == K::DELETE_USING) {
                    for c in u.children() {
                        refs(&c, &mut using);
                    }
                }
                let through = |name: String, among: &[SyntaxNode]| -> String {
                    among
                        .iter()
                        .find(|t| alias(t).as_deref() == Some(name.as_str()))
                        .and_then(|t| qn(t).and_then(|q| text(&q)))
                        .unwrap_or(name)
                };
                if let Some(targets) = n.children().find(|c| c.kind() == K::DELETE_TARGETS) {
                    for q in targets.children().filter(|c| c.kind() == K::QUALIFIED_NAME) {
                        if let Some(name) = text(&q) {
                            out.push(through(name, &from));
                        }
                    }
                } else if mysql && !using.is_empty() {
                    for t in &from {
                        if let Some(name) = qn(t).and_then(|q| text(&q)) {
                            out.push(through(name, &using));
                        }
                    }
                } else {
                    out.extend(from.iter().filter_map(|t| qn(t).and_then(|q| text(&q))));
                }
            }
            _ => {}
        }
    }
    out
}

/// Statements that touch objects they do not name are incomplete: `CASCADE` (dependants
/// anywhere), an extension's members, a whole-database maintenance run.
#[test]
fn implicit_objects_are_incomplete() {
    for (text, d) in [
        ("TRUNCATE t CASCADE", pg()),
        ("DROP TABLE t CASCADE", pg()),
        ("DROP EXTENSION hstore", pg()),
        ("ANALYZE", pg()),
        ("REINDEX", sqlite()),
        ("VACUUM", sqlite()),
    ] {
        let t = touched(text, d);
        assert!(
            whys(&t).contains(&IncompleteWhy::ImplicitObjects),
            "{text}: {t:?}"
        );
    }
    let t = touched("TRUNCATE t", pg());
    assert!(t.is_complete() && writes(&t) == ["t"]);
}

/// PostgreSQL's grammar calls `pg_catalog` functions for SQL-syntax forms (`TRIM`, `EXTRACT`,
/// `POSITION`, `SUBSTRING … FROM`, `AT TIME ZONE`, `LIKE … ESCAPE`, `SIMILAR TO`): they are
/// calls like any other (the PG path lists them).
#[test]
fn syntax_forms_are_calls() {
    let t = touched(
        "SELECT TRIM(LEADING 'x' FROM a), extract(year FROM b), position('@' IN c), \
         substring(d, 1, 2), e AT TIME ZONE 'UTC' FROM t WHERE f LIKE 'a!%' ESCAPE '!' \
         AND g SIMILAR TO 'x'",
        pg(),
    );
    let c = calls(&t);
    for f in [
        "pg_catalog.ltrim",
        "pg_catalog.extract",
        "pg_catalog.position",
        "substring",
        "pg_catalog.timezone",
        "pg_catalog.like_escape",
        "pg_catalog.similar_to_escape",
    ] {
        assert!(c.contains(&f.to_string()), "{f}: {c:?}");
    }
}

/// Bodies are walked: a trigger's, a routine's statements are touched (a superset: they run
/// later, on other statements).
#[test]
fn bodies_are_walked() {
    let t = touched(
        "CREATE TRIGGER tr AFTER INSERT ON t FOR EACH ROW UPDATE secret SET a = 1",
        mysql(),
    );
    assert_eq!(writes(&t), ["secret"]);
    let t = touched(
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN DELETE FROM secret; END",
        sqlite(),
    );
    assert_eq!(writes(&t), ["secret"]);
    let t = touched(
        "CREATE PROCEDURE p() BEGIN SELECT pw FROM auth.users; END",
        mysql(),
    );
    assert_eq!(reads(&t), ["auth.users"]);
}

/// A tree Tolerant mode repaired, or a name the reader cannot decode, is incomplete.
#[test]
fn repaired_trees_and_unreadable_names_are_incomplete() {
    for text in [
        "SELECT * FROM t WHERE a IN (SELECT b FROM secret",
        "SELECT * FROM U&\"d\\0061t\"",
        "INSERT INTO t (a, b VALUES (1, 2)",
    ] {
        let t = touched(text, pg());
        assert!(whys(&t).contains(&IncompleteWhy::Unparsed), "{text}: {t:?}");
    }
}

/// A CTE inside a LATERAL subquery shadows only its own body; the table it reads is read.
#[test]
fn inner_ctes_hide_nothing_outside() {
    let t = touched(
        "WITH x AS (SELECT 1) SELECT * FROM x, LATERAL (WITH x AS (SELECT * FROM secret) \
         SELECT * FROM x) y, x AS z",
        pg(),
    );
    assert_eq!(reads(&t), ["secret"]);
}

/// ## m5-t16d: the SQLite reads Task 16d's grammar reads, as the classifier needs them: `x IN t`
/// reads `t`; a subquery in an aggregate's `ORDER BY` or a `RETURNING` list is read; `UPDATE …
/// FROM` writes its target and reads its sources; a string alias, a string collation and a comma
/// join's sides name no other object.
#[test]
fn sqlite_t16d_reads() {
    let sorted = |t: &TouchedObjects| {
        let mut r = reads(t);
        r.sort();
        r
    };
    let t = touched("SELECT 1 WHERE 1 IN t", sqlite());
    assert_eq!(reads(&t), ["t"]);
    assert!(writes(&t).is_empty() && t.is_complete(), "{t:?}");
    let t = touched("SELECT a FROM t WHERE a NOT IN main.u", sqlite());
    assert_eq!(sorted(&t), ["main.u", "t"]);
    let t = touched(
        "SELECT group_concat(a ORDER BY (SELECT max(b) FROM u)) FROM t",
        sqlite(),
    );
    assert_eq!(sorted(&t), ["t", "u"]);
    let t = touched(
        "UPDATE t SET a = u.b FROM u JOIN v ON v.a = u.a WHERE u.a IN w \
         RETURNING t.a, (SELECT 1 FROM x)",
        sqlite(),
    );
    assert_eq!(writes(&t), ["t"]);
    assert_eq!(sorted(&t), ["u", "v", "w", "x"]);
    let t = touched(
        "SELECT a AS 'x' FROM t, u USING (a) WHERE a COLLATE 'nocase' = 'q'",
        sqlite(),
    );
    assert_eq!(sorted(&t), ["t", "u"]);
    assert!(t.is_complete(), "{t:?}");
}
