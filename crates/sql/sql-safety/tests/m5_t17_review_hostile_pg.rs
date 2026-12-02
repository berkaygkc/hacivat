//! Throwaway (T17 review): do T17's shared-rule changes let PG/MySQL Strict accept new shapes?
use sql_dialect::{DialectCtx, DialectId};
use sql_oracle_pg::tree::parse_tree;
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};

fn strict(id: DialectId, sql: &str) -> Option<String> {
    let sql = sql.to_string();
    sql_text::stack::spawn_big_stack("t17-pg".into(), move || {
        let c = DialectCtx::new(id, None);
        let p = parse_statement(&sql, &c, ParseMode::Strict, Limits::STRICT);
        validate_strict(&p, &c).ok().map(|k| format!("{k:?}"))
    })
    .unwrap()
    .join()
    .unwrap()
}

#[test]
fn hostile_t17_pg_mysql_shared_rules() {
    let cases = [
        "SELECT a NOT NULL FROM t",
        "SELECT a NOT NULL",
        "SELECT a NOTNULL NOT NULL FROM t",
        "SELECT CAST(a AS foo bar) FROM t",
        "SELECT CAST(a AS unsigned big int) FROM t",
        "SELECT a::foo bar FROM t",
        "SELECT CAST(a AS varchar(10) x) FROM t",
        "SELECT raise(ABORT, 'x')",
        "SELECT RAISE(IGNORE)",
        "SELECT count(*) FILTER (WHERE a) OVER w FROM t",
        "SELECT main.f(1)",
        "SELECT f(*, 1)",
        "SELECT f(t.*)",
        "SELECT count(DISTINCT *)",
        "PRAGMA x",
        "ATTACH 'x' AS y",
        "DETACH y",
        "VACUUM",
        "VACUUM t",
        "ANALYZE t",
        "REINDEX TABLE t",
        "CREATE VIRTUAL TABLE x USING fts5(a)",
        "CREATE TRIGGER x INSERT ON t EXECUTE FUNCTION f()",
        "CREATE TRIGGER x BEFORE INSERT ON t FOR EACH ROW EXECUTE FUNCTION f()",
        "EXPLAIN PRAGMA x",
        "EXPLAIN VACUUM",
        "SELECT * FROM t INDEXED BY i",
        "SELECT a FROM t WHERE a GLOB 'x'",
        "SELECT indexed FROM t",
        "SELECT rollback FROM t",
        "SELECT a ->> 'x' FROM t",
        "VALUES (1) ORDER BY 1",
        "SELECT 1 COLLATE FROM t",
        "SELECT a COLLATE \"C\" FROM t",
    ];
    let mut bad = vec![];
    for c in cases {
        let pg = strict(DialectId::Postgres, c);
        let lib = parse_tree(c).is_ok();
        let my = strict(DialectId::MySql, c);
        let maria = strict(DialectId::MariaDb, c);
        println!("PGMY pg={pg:?} libpg={lib} mysql={my:?} mariadb={maria:?} | {c}");
        if pg.is_some() && !lib {
            bad.push(c);
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}
