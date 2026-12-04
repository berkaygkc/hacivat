//! M5 Task 17: the SQLite grammar (SQL-PARSE-02 SQLite, P3): queries (window functions,
//! `INDEXED BY`, `VALUES`, set operations, `WITH [RECURSIVE]`), DML (`INSERT OR …`, `REPLACE`,
//! upsert, `UPDATE … FROM` from 3.33, `RETURNING` from 3.35), DDL (tables with `WITHOUT ROWID`,
//! `STRICT` and generated columns, views, indexes, triggers with their statements as children,
//! virtual tables with opaque module arguments, `ALTER TABLE`, `DROP`) and utility statements
//! (`PRAGMA`, `ATTACH`/`DETACH`, `VACUUM [INTO]`, `REINDEX`, `ANALYZE`, transactions,
//! `EXPLAIN`), as goldens (`tests/golden/sqlite/<part>/*.txt`: the statement and its tree's text
//! dump; `HACIVAT_BLESS=1` rewrites the trees, which a reviewer then reads) and as the plan's
//! cases. `tests/golden/sqlite/probes.txt` holds review probes with the verdict our Strict
//! reader gives; `hacivat-exec/tests/sqlite_parse_accept_t17.rs` checks every golden and probe
//! against the bundled SQLite's own parser (`sqlite3_prepare`).

#[path = "support/core.rs"]
mod core;

use std::path::{Path, PathBuf};

use core::*;
use sql_dialect::{DialectCtx, DialectId, ServerVersion};
use sql_parser::limits::{STACK_BUDGET, last_parse_stack};
use sql_parser::pool::{PARSER_STACK_BYTES, ParsePool};
use sql_parser::{
    Fragment, LimitKind, Limits, ParseErrorCode as E, ParseMode, StrictParseError, parse_statement,
    validate_fragment, validate_strict,
};
use sql_syntax::ast::AstNode;
use sql_syntax::{StmtKind, SyntaxKind as K, SyntaxNode, meets_requirements};

/// The bundled SQLite (`libsqlite3-sys` 0.40): what the goldens are read as.
const BUNDLED: ServerVersion = ServerVersion::new(3, 54, 1);

fn lite_at(v: Option<ServerVersion>) -> DialectCtx {
    DialectCtx::new(DialectId::Sqlite, v)
}

fn lite() -> DialectCtx {
    lite_at(Some(BUNDLED))
}

fn v(major: u16, minor: u16, patch: u16) -> Option<ServerVersion> {
    Some(ServerVersion::new(major, minor, patch))
}

/// Clean in Tolerant mode, accepted by Strict as `kind`, every node meeting its rule.
fn accepts_in(text: &str, ctx: DialectCtx, kind: StmtKind) -> SyntaxNode {
    let p = tolerant(text, ctx);
    assert_lossless(&p, text);
    assert!(
        p.errors.is_empty(),
        "{text}: {:?}\n{}",
        p.errors,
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
    root(&s)
}

fn accepts(text: &str, kind: StmtKind) -> SyntaxNode {
    accepts_in(text, lite(), kind)
}

/// Tolerant reports an error (lossless) and Strict rejects.
fn rejects_in(text: &str, ctx: DialectCtx) {
    let p = tolerant(text, ctx);
    assert_lossless(&p, text);
    // An error, a classifier-unsupported mark, or an unknown head (an `UNKNOWN_STMT`, which the
    // engine reports with no error).
    assert!(
        !p.errors.is_empty()
            || !p.classifier_unsupported.is_empty()
            || find(&root(&p), K::UNKNOWN_STMT).is_some(),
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
    rejects_in(text, lite());
}

fn kind_named(name: &str) -> StmtKind {
    *StmtKind::ALL
        .iter()
        .find(|k| format!("{k:?}") == name)
        .unwrap_or_else(|| panic!("no StmtKind {name}"))
}

fn golden_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/sqlite")
}

/// One golden: `-- construct: …`, `-- kind: …`, the statement, `----`, the tree dump.
struct Golden {
    path: PathBuf,
    construct: String,
    kind: String,
    sql: String,
    tree: String,
}

/// Every statement golden (`tests/golden/sqlite/<part>/*.txt`).
fn goldens() -> Vec<Golden> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for part in std::fs::read_dir(golden_root()).unwrap() {
        let part = part.unwrap().path();
        if !part.is_dir() {
            continue;
        }
        for e in std::fs::read_dir(&part).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "txt") {
                paths.push(p);
            }
        }
    }
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path)
                .unwrap()
                .replace("\r\n", "\n");
            let (head, tree) = text
                .split_once("\n----\n")
                .unwrap_or_else(|| panic!("{}: no ---- line", path.display()));
            let mut lines = head.lines();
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
            let sql = lines.collect::<Vec<_>>().join("\n");
            Golden {
                path,
                construct,
                kind,
                sql,
                tree: tree.to_string(),
            }
        })
        .collect()
}

// ---------------------------------------------------------------- the plan's cases

/// `RETURNING` is SQLite 3.35's: accepted from 3.35.0 on, a `VersionGate` (R-M5-88) before it
/// (the clause is still in the tree, lossless). ## m5-t16d (named exception, R-M5-88): read when
/// the version is unknown (it was rejected there).
#[test]
fn returning_gated_by_version() {
    let cases = [
        ("DELETE FROM t WHERE a = 1 RETURNING *", StmtKind::Delete),
        (
            "INSERT INTO t (a) VALUES (1) RETURNING a, b AS x",
            StmtKind::Insert,
        ),
        (
            "REPLACE INTO t (a) VALUES (1) RETURNING rowid",
            StmtKind::Replace,
        ),
        ("UPDATE t SET a = 1 RETURNING a + 1", StmtKind::Update),
        (
            "INSERT INTO t (a) VALUES (1) ON CONFLICT (a) DO UPDATE SET a = excluded.a RETURNING *",
            StmtKind::Insert,
        ),
        (
            "INSERT INTO t (a) VALUES (1) ON CONFLICT DO NOTHING RETURNING a",
            StmtKind::Insert,
        ),
    ];
    for (text, kind) in cases {
        for ok in [v(3, 35, 0), v(3, 35, 5), v(3, 54, 1), v(4, 0, 0)] {
            let r = accepts_in(text, lite_at(ok), kind);
            assert!(find(&r, K::RETURNING_CLAUSE).is_some(), "{text}");
        }
        for old in [v(3, 34, 1), v(3, 0, 0), v(2, 99, 0)] {
            let p = tolerant(text, lite_at(old));
            assert_lossless(&p, text);
            assert_eq!(codes(&p), [E::VersionGate], "{text} at {old:?}");
            assert_eq!(
                error_text(&p, text, E::VersionGate).as_deref(),
                Some("RETURNING"),
                "{text}"
            );
            assert!(find(&root(&p), K::RETURNING_CLAUSE).is_some(), "{text}");
            rejects_in(text, lite_at(old));
        }
        // ## m5-t16d: an unknown version reads it.
        let r = accepts_in(text, lite_at(None), kind);
        assert!(find(&r, K::RETURNING_CLAUSE).is_some(), "{text}");
    }
}

/// `PRAGMA name`, `PRAGMA schema.name` (read forms: no `PRAGMA_ASSIGN`) and `= value`,
/// `(value)` (assignment and call forms: one `PRAGMA_ASSIGN` with its `PRAGMA_VALUE`).
#[test]
fn pragma_read_and_assign_forms() {
    for read in [
        "PRAGMA foreign_keys",
        "PRAGMA main.journal_mode",
        "pragma \"temp\".table_list",
    ] {
        let r = accepts(read, StmtKind::Pragma);
        let stmt = find(&r, K::PRAGMA_STMT).unwrap();
        assert!(find(&stmt, K::PRAGMA_ASSIGN).is_none(), "{read}");
        assert!(stmt.children().any(|c| c.kind() == K::QUALIFIED_NAME));
    }
    for (assign, value) in [
        ("PRAGMA foreign_keys = ON", "ON"),
        ("PRAGMA main.journal_mode = WAL", "WAL"),
        ("PRAGMA cache_size = -2000", "-2000"),
        ("PRAGMA cache_size = +2000", "+2000"),
        ("PRAGMA user_version = 7", "7"),
        ("PRAGMA journal_mode = DELETE", "DELETE"),
        ("PRAGMA synchronous = FULL", "FULL"),
        ("PRAGMA encoding = 'UTF-8'", "'UTF-8'"),
        ("PRAGMA table_info(t)", "t"),
        ("PRAGMA main.index_list('t')", "'t'"),
        ("PRAGMA wal_checkpoint(TRUNCATE)", "TRUNCATE"),
        ("PRAGMA locking_mode = EXCLUSIVE", "EXCLUSIVE"),
        ("PRAGMA secure_delete = DEFAULT", "DEFAULT"),
        ("PRAGMA mmap_size(-1)", "-1"),
        // SQLite's tokenizer reads `==` as `=`.
        ("PRAGMA user_version == 8", "8"),
    ] {
        let r = accepts(assign, StmtKind::Pragma);
        let a = find(&r, K::PRAGMA_ASSIGN).unwrap_or_else(|| panic!("{assign}"));
        let val = find(&a, K::PRAGMA_VALUE).unwrap();
        assert_eq!(compact(&val), value, "{assign}");
        // The value's words are names (IDENT) except the three keywords nmnum names.
        for t in val.children_with_tokens().filter_map(|e| e.into_token()) {
            if t.kind() == K::WORD {
                assert!(
                    ["ON", "DELETE", "DEFAULT"]
                        .iter()
                        .any(|w| t.text().eq_ignore_ascii_case(w)),
                    "{assign}: {t:?}"
                );
            }
        }
    }
    for bad in [
        "PRAGMA",
        "PRAGMA a.b.c",
        "PRAGMA x =",
        "PRAGMA x = 1 2",
        "PRAGMA x(1",
        "PRAGMA x = (1)",
        "PRAGMA x = 1 + 1",
        "PRAGMA x = SELECT",
        "PRAGMA x = - y",
        "PRAGMA x != 1",
    ] {
        rejects(bad);
    }
}

/// A trigger's `BEGIN … END` holds its statements as child statement nodes (the classifier must
/// see them), each with its `;`; what a trigger program may not hold is an error.
#[test]
fn trigger_body_statements_are_children() {
    let text = "CREATE TEMP TRIGGER IF NOT EXISTS main.tr AFTER UPDATE OF a, b ON t \
                FOR EACH ROW WHEN new.a > 1 BEGIN \
                INSERT INTO log (x) VALUES (new.a); \
                UPDATE u SET n = n + 1 WHERE id = old.id; \
                DELETE FROM v WHERE id = old.id; \
                SELECT RAISE(ABORT, 'no') WHERE new.a < 0; \
                INSERT OR REPLACE INTO w SELECT * FROM t WHERE true ON CONFLICT DO NOTHING; \
                REPLACE INTO w VALUES (1); \
                END";
    let r = accepts(text, StmtKind::CreateTrigger);
    let body = find(&r, K::TRIGGER_BODY).unwrap();
    let kinds: Vec<K> = body.children().map(|c| c.kind()).collect();
    assert_eq!(
        kinds,
        [
            K::INSERT_STMT,
            K::UPDATE_STMT,
            K::DELETE_STMT,
            K::SELECT_STMT,
            K::INSERT_STMT,
            K::INSERT_STMT,
        ]
    );
    // Each `;` is the body's token, right after its statement.
    let semis = body
        .children_with_tokens()
        .filter(|e| e.kind() == K::SEMICOLON)
        .count();
    assert_eq!(semis, 6);
    assert!(find(&body, K::RAISE_EXPR).is_some());
    // The trigger's table is its `table` (the second qualified name), never a body's.
    let stmt = find(&r, K::CREATE_TRIGGER_STMT).unwrap();
    let tr = sql_syntax::ast::CreateTriggerStmt::cast(stmt).unwrap();
    assert_eq!(compact(tr.table().unwrap().syntax()), "t");
    // A trigger with no timing, no FOR EACH ROW and no WHEN.
    accepts(
        "CREATE TRIGGER tr DELETE ON t BEGIN DELETE FROM u WHERE id = old.id; END",
        StmtKind::CreateTrigger,
    );
    accepts(
        "CREATE TRIGGER tr INSTEAD OF INSERT ON v BEGIN INSERT INTO t VALUES (new.a); END",
        StmtKind::CreateTrigger,
    );
    for bad in [
        // An empty program, a missing `;`, a missing END.
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN END",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN DELETE FROM u END",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN DELETE FROM u;",
        // Only INSERT, REPLACE, UPDATE, DELETE and SELECT, never another statement.
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN DROP TABLE u; END",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN PRAGMA x = 1; END",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN CREATE TABLE u (a); END",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN ATTACH 'f' AS g; END",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN BEGIN; END",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN VACUUM; END",
        // No WITH, no RETURNING, no schema-qualified target, no INDEXED BY on a target.
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN WITH x AS (SELECT 1) DELETE FROM u; END",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN DELETE FROM u RETURNING *; END",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN DELETE FROM main.u; END",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN UPDATE main.u SET a = 1; END",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN INSERT INTO main.u VALUES (1); END",
        "CREATE TRIGGER tr AFTER INSERT ON t BEGIN DELETE FROM u INDEXED BY i; END",
        // A trigger has one event.
        "CREATE TRIGGER tr AFTER INSERT OR DELETE ON t BEGIN SELECT 1; END",
        // No PostgreSQL or MySQL forms.
        "CREATE TRIGGER tr AFTER INSERT ON t EXECUTE FUNCTION f()",
        "CREATE TRIGGER tr AFTER INSERT ON t FOR EACH ROW DELETE FROM u",
        "CREATE TRIGGER tr AFTER INSERT ON t FOR EACH STATEMENT BEGIN SELECT 1; END",
        "CREATE OR REPLACE TRIGGER tr AFTER INSERT ON t BEGIN SELECT 1; END",
    ] {
        rejects(bad);
    }
}

/// `UPDATE … FROM` is SQLite 3.33's: accepted from 3.33.0 on, a `VersionGate` (R-M5-88) at `FROM`
/// before it. ## m5-t16d (named exception, R-M5-88): read when the version is unknown.
#[test]
fn update_from_gated_by_3_33() {
    let text = "UPDATE t SET a = u.a FROM u WHERE u.id = t.id";
    for ok in [v(3, 33, 0), v(3, 34, 1), v(3, 54, 1)] {
        let r = accepts_in(text, lite_at(ok), StmtKind::Update);
        let upd = find(&r, K::UPDATE_STMT).unwrap();
        assert!(upd.children().any(|c| c.kind() == K::FROM_CLAUSE));
    }
    for old in [v(3, 32, 3), v(3, 0, 0)] {
        let p = tolerant(text, lite_at(old));
        assert_lossless(&p, text);
        assert_eq!(codes(&p), [E::VersionGate], "{old:?}");
        assert_eq!(
            error_text(&p, text, E::VersionGate).as_deref(),
            Some("FROM")
        );
        rejects_in(text, lite_at(old));
    }
    accepts_in(text, lite_at(None), StmtKind::Update);
    // A join in the FROM clause, and the gate inside a trigger program too.
    accepts(
        "UPDATE OR IGNORE t AS x INDEXED BY i SET (a, b) = (u.a, u.b) FROM u JOIN w ON w.k = u.k \
         WHERE u.id = x.id",
        StmtKind::Update,
    );
    let trig = "CREATE TRIGGER tr AFTER INSERT ON t BEGIN UPDATE u SET a = 1 FROM w; END";
    accepts(trig, StmtKind::CreateTrigger);
    rejects_in(trig, lite_at(v(3, 32, 0)));
    accepts_in(trig, lite_at(None), StmtKind::CreateTrigger);
}

/// P-2: the SQLite `parse_fragment` golden (`tests/golden/sqlite/fragment.txt`): an expression
/// with SQLite's operators and a sort list, each accepted by `validate_fragment`.
#[test]
fn fragment_golden_sqlite() {
    let path = golden_root().join("fragment.txt");
    let bless = std::env::var("HACIVAT_BLESS").is_ok();
    let cases: [(&str, Fragment); 3] = [
        (
            "a GLOB 'x*' AND b -> '$.k' == 1 AND c IS NOT DISTINCT FROM d OR e NOT NULL \
             OR f REGEXP '^g' OR h NOT MATCH 'i' OR j || k * 2 > 3 COLLATE nocase",
            Fragment::Expr,
        ),
        (
            "CASE WHEN x ISNULL THEN json_extract(y, '$.a') ->> 'b' ELSE z END IN () \
             OR w IN (SELECT a FROM t INDEXED BY i)",
            Fragment::Expr,
        ),
        (
            "a COLLATE nocase DESC NULLS LAST, b ->> '$.c' ASC, 3",
            Fragment::SortList,
        ),
    ];
    let mut out = String::new();
    for (text, frag) in cases {
        let t = fragment(text, frag, lite(), ParseMode::Tolerant);
        assert_lossless(&t, text);
        assert!(t.errors.is_empty(), "{text}: {:?}", t.errors);
        let s = fragment(text, frag, lite(), ParseMode::Strict);
        assert_eq!(validate_fragment(&s, frag, &lite()), Ok(()), "{text}");
        // A fragment is never a statement.
        assert!(validate_strict(&s, &lite()).is_err());
        out.push_str(&format!("-- {frag:?}: {text}\n{}", dump(&root(&t))));
    }
    for bad in ["a = 1; DROP TABLE t", "a = 1 -- x", "a = 1 /* x"] {
        let s = fragment(bad, Fragment::Expr, lite(), ParseMode::Strict);
        assert!(
            validate_fragment(&s, Fragment::Expr, &lite()).is_err(),
            "{bad}"
        );
    }
    if bless {
        std::fs::write(&path, &out).unwrap();
    } else {
        let want = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert!(
            want == out,
            "{}: the fragment trees changed (HACIVAT_BLESS=1 rewrites them)\n{out}",
            path.display()
        );
    }
}

// ---------------------------------------------------------------- goldens and probes

#[test]
fn goldens_match_their_trees() {
    let bless = std::env::var("HACIVAT_BLESS").is_ok();
    let all = goldens();
    assert!(all.len() >= 40, "{} goldens", all.len());
    for g in all {
        accepts(&g.sql, kind_named(&g.kind));
        let tree = dump(&root(&tolerant(&g.sql, lite())));
        if bless {
            let text = format!(
                "-- construct: {}\n-- kind: {}\n{}\n----\n{tree}",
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

/// alg/11 PARSE-02's per-dialect matrix (SQLite: "SELECT incl. window functions, INDEXED BY;
/// INSERT OR …, UPSERT, REPLACE, RETURNING (3.35+); CREATE TABLE … WITHOUT ROWID / STRICT,
/// VIRTUAL TABLE, TRIGGER (body inline); PRAGMA; ATTACH/DETACH; VACUUM; REINDEX; ANALYZE") and
/// the rest of Task 17's scope: each has a golden.
#[test]
fn every_scope_construct_has_a_golden() {
    let constructs: Vec<String> = goldens().into_iter().map(|g| g.construct).collect();
    for c in [
        "full SELECT",
        "window functions",
        "named windows",
        "INDEXED BY",
        "NOT INDEXED",
        "VALUES",
        "set operations",
        "WITH RECURSIVE",
        "MATERIALIZED CTE",
        "joins",
        "table-valued function",
        "SQLite operators",
        "IS DISTINCT FROM",
        "NOT NULL postfix",
        "CASE",
        "INSERT OR",
        "UPSERT",
        "REPLACE",
        "DEFAULT VALUES",
        "WITH INSERT",
        "UPDATE FROM",
        "UPDATE OR",
        "DELETE",
        "RETURNING",
        "CREATE TABLE",
        "WITHOUT ROWID",
        "STRICT",
        "generated columns",
        "table constraints",
        "CREATE TABLE AS",
        "CREATE VIEW",
        "CREATE INDEX",
        "CREATE TRIGGER",
        "CREATE VIRTUAL TABLE",
        "ALTER TABLE RENAME",
        "ALTER TABLE ADD COLUMN",
        "ALTER TABLE DROP COLUMN",
        "ALTER TABLE RENAME COLUMN",
        "DROP",
        "PRAGMA",
        "ATTACH",
        "DETACH",
        "VACUUM",
        "VACUUM INTO",
        "REINDEX",
        "ANALYZE",
        "BEGIN",
        "COMMIT",
        "END",
        "ROLLBACK",
        "SAVEPOINT",
        "RELEASE",
        "EXPLAIN",
        "EXPLAIN QUERY PLAN",
    ] {
        assert!(
            constructs.iter().any(|x| x == c),
            "no golden for {c}: {constructs:?}"
        );
    }
}

/// `tests/golden/sqlite/probes.txt`: our Strict verdict on every probe is the recorded one
/// (`ok\tKind\tsql`, `over\tKind\tsql`: accepted; `err\t-\tsql`, `gap\t-\tsql`: rejected; `\n`
/// in the text is a line break). The hacivat-exec test checks the same file against
/// `sqlite3_prepare` (`gap`: the server accepts; `over`: the server's later checks reject).
#[test]
fn probes_match_their_recorded_verdicts() {
    let text = std::fs::read_to_string(golden_root().join("probes.txt")).unwrap();
    let mut n = 0;
    for line in text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let mut cols = line.splitn(3, '\t');
        let (tag, kind, sql) = (
            cols.next().unwrap(),
            cols.next().unwrap(),
            cols.next().unwrap(),
        );
        let sql = sql.replace("\\n", "\n");
        match tag {
            "ok" | "over" => {
                accepts(&sql, kind_named(kind));
            }
            "err" | "gap" => rejects(&sql),
            other => panic!("tag {other}"),
        }
        n += 1;
    }
    assert!(n >= 60, "{n} probes");
}

// ---------------------------------------------------------------- SQLite specifics

/// The T4b carry: `x NOT NULL` is SQLite's postfix test (a `POSTFIX_EXPR` like `x NOTNULL`), and
/// a column definition's `NOT NULL` stays a constraint (`DEFAULT` takes a term, never an
/// expression with a postfix).
#[test]
fn not_null_postfix() {
    assert_eq!(shape("a NOT NULL", lite()), "NOT NULL(a)");
    assert_eq!(
        shape("a NOT NULL NOTNULL ISNULL", lite()),
        "NOT NULL NOTNULL ISNULL(a)"
    );
    assert_eq!(shape("a + 1 NOT NULL = 1", lite()), "=(NOT NULL(+(a,1)),1)");
    assert_eq!(shape("NOT a NOT NULL", lite()), "NOT(NOT NULL(a))");
    // `NOT` still negates the forms it negates.
    assert_eq!(shape("a NOT IN (1)", lite()), "NOT IN(a,1)");
    assert_eq!(shape("a NOT LIKE 'x'", lite()), "NOT LIKE(a,'x')");
    let r = accepts(
        "CREATE TABLE t (a INT DEFAULT 0 NOT NULL, b TEXT NOT NULL DEFAULT 'x')",
        StmtKind::CreateTable,
    );
    assert_eq!(find_all(&r, K::NOT_NULL_CONSTRAINT).len(), 2);
    assert!(find(&r, K::POSTFIX_EXPR).is_none());
    // Not PostgreSQL's or MySQL's.
    assert!(shape("a NOT NULL", pg()).contains("!"));
    assert!(shape("a NOT NULL", mysql()).contains("!"));
}

/// The reserved words (`grammar::sqlite::RESERVED`, from the bundled parser's fallback list):
/// the keywords that fall back to a name are names; the others are errors where a name is
/// read.
#[test]
fn reserved_words_follow_the_parser_fallback() {
    // Keywords with a fallback to ID, as column and table names.
    for w in [
        "key",
        "action",
        "abort",
        "plan",
        "query",
        "temp",
        "view",
        "rowid",
        "rollback",
        "replace",
        "row",
        "rows",
        "first",
        "last",
        "do",
        "pragma",
        "virtual",
        "without",
        "if",
        "explain",
        "attach",
        "conflict",
        "generated",
        "always",
        "materialized",
    ] {
        accepts(&format!("SELECT {w} FROM {w}"), StmtKind::Select);
        accepts(&format!("SELECT t.{w} FROM t"), StmtKind::Select);
    }
    for w in [
        "key",
        "action",
        "abort",
        "plan",
        "query",
        "temp",
        "view",
        "rowid",
        "end",
        "rollback",
        "glob",
        "like",
        "regexp",
        "replace",
        "row",
        "rows",
        "first",
        "last",
        "do",
        "filter",
        "over",
        "window",
        "generated",
        "match",
        "pragma",
        "virtual",
        "without",
        "offset",
        "asc",
        "desc",
        "nulls",
        "partition",
        "ignore",
        "cast",
        "raise",
        "current_date",
    ] {
        accepts(
            &format!("CREATE TABLE {w} ({w} INT)"),
            StmtKind::CreateTable,
        );
        accepts(&format!("DROP TABLE {w}"), StmtKind::Drop);
    }
    // `IF` after `CREATE TABLE` is always `IF NOT EXISTS` (the server's parser shifts it).
    rejects("CREATE TABLE if (a INT)");
    // `INDEXED` and the join keywords are names, never bare aliases.
    accepts("SELECT indexed, left FROM t", StmtKind::Select);
    accepts(
        "CREATE TABLE t (indexed INT, left INT)",
        StmtKind::CreateTable,
    );
    // Reserved: no fallback.
    for w in [
        "add",
        "all",
        "alter",
        "and",
        "as",
        "autoincrement",
        "between",
        "case",
        "check",
        "collate",
        "commit",
        "constraint",
        "create",
        "default",
        "deferrable",
        "delete",
        "distinct",
        "drop",
        "else",
        "escape",
        "except",
        "exists",
        "foreign",
        "from",
        "group",
        "having",
        "in",
        "index",
        "insert",
        "intersect",
        "into",
        "is",
        "isnull",
        "join",
        "limit",
        "not",
        "nothing",
        "notnull",
        "null",
        "on",
        "or",
        "order",
        "primary",
        "references",
        "returning",
        "select",
        "set",
        "table",
        "then",
        "to",
        "transaction",
        "union",
        "unique",
        "update",
        "using",
        "values",
        "when",
        "where",
    ] {
        rejects(&format!("CREATE TABLE {w} (a INT)"));
        rejects(&format!("CREATE TABLE t ({w} INT)"));
    }
}

/// A virtual table's module arguments are opaque (`MODULE_ARG` holds tokens only, words as
/// `IDENT`), split at top-level commas, parentheses balanced; nothing in them is a statement or
/// an expression.
#[test]
fn virtual_table_args_are_opaque() {
    let r = accepts(
        "CREATE VIRTUAL TABLE IF NOT EXISTS main.docs USING fts5(title, body, \
         tokenize = 'porter unicode61', prefix='2 3', content=\"\", columnsize=0)",
        StmtKind::CreateVirtualTable,
    );
    let args = find_all(&r, K::MODULE_ARG);
    assert_eq!(args.len(), 6);
    for a in &args {
        assert_eq!(a.children().count(), 0, "{}", compact(a));
        assert!(
            a.children_with_tokens()
                .all(|e| e.kind() != K::WORD && e.kind() != K::SEMICOLON)
        );
    }
    let r = accepts(
        "CREATE VIRTUAL TABLE r USING rtree(id, minx, maxx, +aux REAL, (a, (b, c)), \
         SELECT DROP)",
        StmtKind::CreateVirtualTable,
    );
    let args = find_all(&r, K::MODULE_ARG);
    assert_eq!(args.len(), 6);
    assert_eq!(compact(&args[4]), "(a, (b, c))");
    assert!(find(&r, K::SELECT_STMT).is_none() && find(&r, K::DROP_STMT).is_none());
    accepts(
        "CREATE VIRTUAL TABLE v USING m",
        StmtKind::CreateVirtualTable,
    );
    accepts(
        "CREATE VIRTUAL TABLE v USING m()",
        StmtKind::CreateVirtualTable,
    );
    accepts(
        "CREATE VIRTUAL TABLE v USING m(a,,b)",
        StmtKind::CreateVirtualTable,
    );
    for bad in [
        "CREATE VIRTUAL TABLE v USING m(a",
        "CREATE VIRTUAL TABLE v USING m(a))",
        "CREATE VIRTUAL TABLE v USING m(a) x",
        "CREATE VIRTUAL TABLE v",
        "CREATE TEMP VIRTUAL TABLE v USING m",
        "CREATE VIRTUAL TABLE v USING m(a {b})",
    ] {
        rejects(bad);
    }
}

/// Every SQLite dispatch row runs Task 17's grammar: no row answers `NotImplemented`.
#[test]
fn no_sqlite_row_is_still_a_stub() {
    for text in [
        "SELECT 1",
        "WITH x AS (SELECT 1) SELECT * FROM x",
        "VALUES (1)",
        "INSERT INTO t VALUES (1)",
        "REPLACE INTO t VALUES (1)",
        "UPDATE t SET a = 1",
        "DELETE FROM t",
        "CREATE TABLE t (a)",
        "CREATE TEMP TABLE t (a)",
        "CREATE TEMPORARY VIEW v AS SELECT 1",
        "CREATE VIEW v AS SELECT 1",
        "CREATE INDEX i ON t (a)",
        "CREATE UNIQUE INDEX i ON t (a)",
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END",
        "CREATE VIRTUAL TABLE v USING m",
        "ALTER TABLE t RENAME TO u",
        "DROP TABLE t",
        "PRAGMA x",
        "ATTACH 'f' AS g",
        "DETACH g",
        "VACUUM",
        "REINDEX",
        "ANALYZE",
        "BEGIN",
        "COMMIT",
        "END",
        "ROLLBACK",
        "SAVEPOINT s",
        "RELEASE s",
        "EXPLAIN SELECT 1",
    ] {
        let p = tolerant(text, lite());
        assert!(p.errors.is_empty(), "{text}: {:?}", p.errors);
        let s = strict(text, lite());
        assert!(
            !matches!(
                validate_strict(&s, &lite()),
                Err(StrictParseError::NotImplemented)
            ),
            "{text}"
        );
    }
}

/// What is outside Task 17's scope or the server's grammar is an error, never a wrong tree.
#[test]
fn what_sqlite_does_not_have_is_an_error() {
    for bad in [
        // Other dialects' forms.
        "SELECT a FROM t FOR UPDATE",
        "SELECT DISTINCT ON (a) a FROM t",
        "SELECT a::int FROM t",
        "SELECT a FROM t FETCH FIRST 1 ROWS ONLY",
        "SELECT a FROM t LIMIT ALL",
        "SELECT a FROM t TABLESAMPLE SYSTEM (1)",
        "SELECT a FROM LATERAL (SELECT 1) x",
        "SELECT a = ANY (SELECT 1)",
        "SELECT a FROM t OFFSET 1",
        "TABLE t",
        "INSERT INTO t SET a = 1",
        "INSERT INTO t VALUES (1) ON DUPLICATE KEY UPDATE a = 1",
        "INSERT INTO t OVERRIDING SYSTEM VALUE VALUES (1)",
        "DELETE FROM t USING u",
        "DELETE t FROM t",
        "UPDATE t SET a = 1 ORDER BY a LIMIT 1",
        "DELETE FROM t ORDER BY a LIMIT 1",
        "CREATE TABLE t (a INT) ENGINE = InnoDB",
        "CREATE OR REPLACE VIEW v AS SELECT 1",
        "CREATE MATERIALIZED VIEW v AS SELECT 1",
        "CREATE INDEX CONCURRENTLY i ON t (a)",
        "CREATE INDEX i ON t USING btree (a)",
        "DROP TABLE t CASCADE",
        "DROP TABLE t, u",
        "DROP SEQUENCE s",
        "BEGIN WORK",
        "START TRANSACTION",
        "COMMIT AND CHAIN",
        "EXPLAIN ANALYZE SELECT 1",
        "EXPLAIN EXPLAIN SELECT 1",
        "EXPLAIN (VERBOSE) SELECT 1",
        "ALTER TABLE t ADD COLUMN a INT, ADD COLUMN b INT",
        "ALTER TABLE t ALTER COLUMN a TYPE int",
        "ALTER TABLE IF EXISTS t RENAME TO u",
        // Not in Task 17's scope yet (fail closed). ## m5-t16d (named exception): `a IN t`,
        // `1 'alias'` and an aggregate's `ORDER BY` are read now (`tests/t16d.rs`).
        "CREATE TABLE 't' (a)",
        // Broken statements.
        "SELECT",
        "SELECT a FROM",
        "WITH x AS (SELECT 1)",
        "INSERT INTO t",
        "UPDATE t SET",
        "DELETE t",
        "CREATE TABLE t",
        "CREATE TABLE t ()",
        "CREATE VIEW v",
        "CREATE INDEX ON t (a)",
        "ALTER TABLE t",
        "DROP t",
        "ATTACH 'f'",
        "VACUUM INTO",
        "ROLLBACK TO",
        "SAVEPOINT",
    ] {
        rejects(bad);
    }
    // Two statements are two statement nodes (Tolerant reads both); Strict takes one.
    let s = strict("SELECT 1; SELECT 2", lite());
    assert_eq!(
        validate_strict(&s, &lite()),
        Err(StrictParseError::NotOneStatement)
    );
}

/// The SQLite rows of Task 4a's `strict_rejects_every_repaired_tree`, over Task 17's goldens
/// and probes: one to three token edits of each; a Tolerant parse with an error is rejected by
/// Strict, both trees are lossless and equal.
#[test]
fn strict_rejects_every_repaired_sqlite_tree() {
    use proptest::prelude::*;
    use proptest::test_runner::{Config, TestRunner};
    let seeds: Vec<String> = goldens().into_iter().map(|g| g.sql).collect();
    const VOCAB: &[&str] = &[
        "SELECT",
        "FROM",
        "WHERE",
        "a",
        "1",
        ",",
        "(",
        ")",
        "+",
        "=",
        "AND",
        "NOT",
        "NULL",
        "ON",
        "AS",
        "IN",
        "END",
        "BEGIN",
        ";",
        "UNION",
        "'s'",
        "IS",
        "INDEXED",
        "BY",
        "RETURNING",
        "CONFLICT",
        "DO",
        "OVER",
        "WINDOW",
        "PRAGMA",
        "TABLE",
        "TRIGGER",
        "DELETE",
        "VALUES",
        "SET",
        ".",
        "*",
        "->",
        "RAISE",
        "WITHOUT",
        "STRICT",
        "USING",
    ];
    let (repaired, accepted) = big(move || {
        let mut runner = TestRunner::new(Config {
            cases: 4_000,
            failure_persistence: None,
            ..Config::default()
        });
        let repaired = std::cell::Cell::new(0u32);
        let accepted = std::cell::Cell::new(0u32);
        let ctx = lite();
        runner
            .run(
                &(
                    0..seeds.len(),
                    prop::collection::vec((0..3u8, any::<usize>(), 0..VOCAB.len()), 1..4),
                ),
                |(seed, edits)| {
                    let mut toks: Vec<String> =
                        seeds[seed].split(' ').map(str::to_string).collect();
                    for (op, i, w) in edits {
                        let i = i % (toks.len() + 1);
                        match op {
                            0 if i < toks.len() => {
                                toks.remove(i);
                            }
                            1 => toks.insert(i, VOCAB[w].to_string()),
                            _ if i < toks.len() => toks[i] = VOCAB[w].to_string(),
                            _ => {}
                        }
                    }
                    let text = toks.join(" ");
                    let t = parse_statement(&text, &ctx, ParseMode::Tolerant, Limits::EDITOR);
                    let s = parse_statement(&text, &ctx, ParseMode::Strict, Limits::EDITOR);
                    prop_assert!(root(&t).text() == text.as_str());
                    prop_assert_eq!(&t.green, &s.green);
                    prop_assert_eq!(&t.errors, &s.errors);
                    let verdict = validate_strict(&s, &ctx);
                    if !t.errors.is_empty() {
                        repaired.set(repaired.get() + 1);
                        prop_assert!(verdict.is_err(), "{text}: {:?}", t.errors);
                    } else if verdict.is_ok() {
                        accepted.set(accepted.get() + 1);
                    }
                    Ok(())
                },
            )
            .unwrap();
        (repaired.get(), accepted.get())
    });
    assert!(repaired > 1_000, "{repaired}");
    assert!(accepted > 50, "{accepted}");
}

// ---------------------------------------------------------------- depth and stack

/// The address of a local in the caller's frame (the stack grows down on every target).
#[inline(always)]
fn stack_here() -> usize {
    let x = 0u8;
    std::hint::black_box(&raw const x).addr()
}

/// A SQLite recursion shape: `head`, then `units` × `open`, `1`, `units` × `close`, then
/// `tail`; `nests` depth units a unit (R-M5-65: a `Parser::nest` level is one, a query level,
/// `Parser::nest_query`, two).
struct Shape {
    name: &'static str,
    head: &'static str,
    open: &'static str,
    close: &'static str,
    tail: &'static str,
    nests: usize,
}

fn shapes() -> Vec<Shape> {
    let ladder = "(SELECT 1 FROM t INDEXED BY i WHERE a OR b AND c IS NOT DISTINCT FROM d = e \
                  GLOB f < g & h + i * j || k -> ";
    vec![
        Shape {
            name: "sqlite-heavy-ladder",
            head: "SELECT ",
            open: ladder,
            close: " LIMIT 1)",
            tail: "",
            nests: 2,
        },
        Shape {
            name: "sqlite-case-in-window-args-in-subqueries",
            head: "SELECT ",
            open: "(SELECT f(CASE WHEN ",
            close: " THEN 1 END) OVER (PARTITION BY a ORDER BY b ROWS 1 PRECEDING))",
            tail: "",
            nests: 4,
        },
        Shape {
            name: "sqlite-exists-in-subqueries",
            head: "SELECT ",
            open: "(SELECT 1 WHERE EXISTS (SELECT 1 WHERE a IN (SELECT ",
            close: ")))",
            tail: "",
            nests: 6,
        },
        Shape {
            name: "sqlite-ladder-in-a-trigger-body",
            head: "CREATE TRIGGER g AFTER INSERT ON t WHEN 1 BEGIN UPDATE u SET a = ",
            open: ladder,
            close: " LIMIT 1)",
            tail: " FROM w WHERE x NOT NULL RETURNING 1; END",
            nests: 2,
        },
        Shape {
            name: "sqlite-ladder-in-upsert",
            head: "INSERT INTO t SELECT 1 WHERE true ON CONFLICT (a) DO UPDATE SET a = ",
            open: ladder,
            close: " LIMIT 1)",
            tail: " WHERE b RETURNING 1",
            nests: 2,
        },
    ]
}

fn shape_text(s: &Shape, units: usize) -> String {
    format!(
        "{}{}1{}{}",
        s.head,
        s.open.repeat(units),
        s.close.repeat(units),
        s.tail
    )
}

/// R-M5-25, R-M5-64 for Task 17's shapes: at exactly `Limits::EDITOR.max_depth` nest levels a
/// SQLite parse uses at most half the parser stack from the pool job's entry, the stack guard
/// never fires, and two units more is `TooDeep` from the depth guard. Debug and release; the
/// bytes a unit are printed as `HV-FACT m5-t17` lines for ADR 0010 `m5-t17`.
#[test]
fn sqlite_shapes_fit_half_the_parser_stack() {
    let pool = ParsePool::new(1);
    let max = Limits::EDITOR.max_depth as usize;
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    for s in shapes() {
        let units_at_max = max / s.nests;
        let measure = |units: usize| {
            let text = shape_text(&s, units);
            pool.run(move || {
                let entry = stack_here();
                let p = parse_statement(&text, &lite(), ParseMode::Tolerant, Limits::EDITOR);
                let used = last_parse_stack();
                assert!(used.entry <= entry);
                let aborted = root(&p).children().any(|c| c.kind() == K::ERROR);
                (p.limits_hit, aborted, entry - used.deepest, used.bytes())
            })
            .unwrap()
        };
        let (_, aborted, from_job, at_max) = measure(units_at_max);
        assert!(!aborted, "{}: the stack guard stopped the parse", s.name);
        assert!(
            from_job <= PARSER_STACK_BYTES / 2,
            "{}: a max-depth parse used {from_job} bytes of the {PARSER_STACK_BYTES}-byte stack",
            s.name
        );
        // R-M5-65: at least 512 KiB under the stack guard's budget.
        assert!(
            at_max + (512 << 10) <= STACK_BUDGET,
            "{}: {at_max} bytes at max depth leave less than 512 KiB under {STACK_BUDGET}",
            s.name
        );
        let (hit, aborted, _, _) = measure(units_at_max + 2);
        assert_eq!(hit, Some(LimitKind::TooDeep), "{}", s.name);
        assert!(!aborted, "{}: the stack guard, not the depth guard", s.name);
        let (_, _, _, at_100) = measure(100 / s.nests);
        let per_unit = (at_max - at_100) / (units_at_max - 100 / s.nests);
        println!(
            "HV-FACT m5-t17 {profile} {} nests_per_unit={} bytes_per_unit={per_unit} \
             bytes_at_max_depth={at_max} from_job={from_job}",
            s.name, s.nests
        );
    }
}

/// 10,000 units of each shape: `TooDeep` from the depth guard (never the stack guard, never a
/// crash), lossless, and Strict rejects.
#[test]
fn deep_sqlite_shapes_are_too_deep_not_a_crash() {
    for s in shapes() {
        let text = shape_text(&s, 10_000);
        let p = tolerant(&text, lite());
        assert_eq!(p.limits_hit, Some(LimitKind::TooDeep), "{}", s.name);
        assert_lossless(&p, &text);
        assert!(
            !root(&p).children().any(|c| c.kind() == K::ERROR),
            "{}: the stack guard stopped the parse",
            s.name
        );
        let st = strict(&text, lite());
        assert!(validate_strict(&st, &lite()).is_err(), "{}", s.name);
    }
}
