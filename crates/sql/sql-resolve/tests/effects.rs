//! M5 Task 22: statement effects (SQL-SEM-02): what a statement does to the catalog and the
//! session of later statements, read from the tree, unknown where it cannot be read.

mod t22;

use std::sync::Arc;

use sql_catalog::delta::{CatOp, ObjKind};
use sql_catalog::lookup::{Lookup, MissingReason};
use sql_dialect::ClientFlavor;
use sql_resolve::{
    ResolveMode, SessionOp, StmtEffects, TxnOp, client_command_effects, stmt_effects,
    stmt_effects_in,
};
use t22::{big, last_read, mariadb, mysql, mysql_catalog, pg, pg_catalog, rel, sqlite, stmt};

/// SEM-02 step 4: a PostgreSQL ROLLBACK undoes the transaction's DDL: the table is `Unknown`
/// (the file cannot know what failed), never `Missing`, and never `Found`.
#[test]
fn pg_rollback_unknowns_the_created_table() {
    let cat = pg_catalog();
    let (rolled_back, committed) = big(|| {
        (
            last_read(
                "BEGIN; CREATE TABLE t(a int); ROLLBACK; SELECT * FROM t",
                &pg(),
                &cat,
                ResolveMode::Script,
            )
            .0,
            last_read(
                "BEGIN; CREATE TABLE t(a int); COMMIT; SELECT * FROM t",
                &pg(),
                &cat,
                ResolveMode::Script,
            )
            .0,
        )
    });
    assert!(matches!(rolled_back, Lookup::Unknown(_)), "{rolled_back:?}");
    assert_eq!(committed, Lookup::Found(rel("public", "t")));
}

/// SEM-02 step 4: MySQL's DDL commits implicitly, so a later ROLLBACK keeps it (Docker-verified
/// #mysql-ro).
#[test]
fn mysql_ddl_survives_rollback() {
    let cat = mysql_catalog();
    let found = big(|| {
        last_read(
            "START TRANSACTION; CREATE TABLE t(a int); ROLLBACK; SELECT * FROM t",
            &mysql(),
            &cat,
            ResolveMode::Script,
        )
        .0
    });
    assert_eq!(found, Lookup::Found(rel("app", "t")));
}

/// SEM-02 step 3: an unmodelled statement (PostgreSQL `DO`) makes everything after it unknown:
/// a name the catalog misses is `Unknown`, not `Missing` (no diagnostic).
#[test]
fn do_block_unknowns_everything_after() {
    let cat = pg_catalog();
    let text = "DO $$ BEGIN EXECUTE 'CREATE TABLE nope (a int)'; END $$; SELECT * FROM nope";
    let (script, play) = big(|| {
        (
            last_read(text, &pg(), &cat, ResolveMode::Script),
            last_read(text, &pg(), &cat, ResolveMode::Playground).0,
        )
    });
    assert!(matches!(script.0, Lookup::Unknown(_)), "{:?}", script.0);
    assert!(script.1.effects_unknown);
    assert_eq!(play, Lookup::Missing(MissingReason::NotFound));
}

/// ROLLBACK TO a savepoint undoes only what came after it.
#[test]
fn rollback_to_savepoint_unknowns_only_later_ddl() {
    let cat = pg_catalog();
    let text = "BEGIN; CREATE TABLE a (x int); SAVEPOINT s; CREATE TABLE b (y int); \
                ROLLBACK TO SAVEPOINT s; COMMIT";
    let (a, b) = big(|| {
        (
            last_read(
                &format!("{text}; SELECT * FROM a"),
                &pg(),
                &cat,
                ResolveMode::Script,
            )
            .0,
            last_read(
                &format!("{text}; SELECT * FROM b"),
                &pg(),
                &cat,
                ResolveMode::Script,
            )
            .0,
        )
    });
    assert_eq!(a, Lookup::Found(rel("public", "a")));
    assert!(matches!(b, Lookup::Unknown(_)), "{b:?}");
}

/// A ROLLBACK with no BEGIN in the file may end a transaction the session opened before it:
/// everything the file did is unknown, never `Found`.
#[test]
fn rollback_without_begin_unknowns_the_file_ddl() {
    let cat = pg_catalog();
    let r = big(|| {
        last_read(
            "CREATE TABLE t (a int); ROLLBACK; SELECT * FROM t",
            &pg(),
            &cat,
            ResolveMode::Script,
        )
        .0
    });
    assert!(matches!(r, Lookup::Unknown(_)), "{r:?}");
    // SQLite has no session path to lose: the DDL undo alone makes it unknown.
    let cat = t22::sqlite_catalog();
    let r = big(|| {
        last_read(
            "CREATE TABLE n (a int); ROLLBACK; SELECT * FROM n",
            &sqlite(),
            &cat,
            ResolveMode::Script,
        )
    });
    assert!(matches!(r.0, Lookup::Unknown(_)), "{:?}", r.0);
    assert!(matches!(r.1.session.search_path, Lookup::Found(_)));
}

/// A rename tombstones the old name and defines the new one. Unqualified, the overlay cannot
/// place it past the fixture's unloaded `pg_catalog`: both names are `Unknown`, never the old
/// `Found`.
#[test]
fn rename_moves_the_name() {
    let cat = pg_catalog();
    let read = |t: &str, q: &str| {
        last_read(
            &format!("{t}; SELECT * FROM {q}"),
            &pg(),
            &cat,
            ResolveMode::Script,
        )
        .0
    };
    let (old, new, u_old, u_new) = big(|| {
        let t = "ALTER TABLE public.actor RENAME TO actress";
        let u = "ALTER TABLE actor RENAME TO actress";
        (
            read(t, "actor"),
            read(t, "actress"),
            read(u, "actor"),
            read(u, "actress"),
        )
    });
    assert_eq!(old, Lookup::Missing(MissingReason::NotFound));
    assert_eq!(new, Lookup::Found(rel("public", "actress")));
    assert!(matches!(u_old, Lookup::Unknown(_)), "{u_old:?}");
    assert!(matches!(u_new, Lookup::Unknown(_)), "{u_new:?}");
}

/// `CREATE TABLE IF NOT EXISTS` over a table the fold cannot see: `Unknown`, never the
/// written columns over the real ones (T5 carry).
#[test]
fn create_if_not_exists_is_unknown_not_replaced() {
    let cat = pg_catalog();
    let r = big(|| {
        last_read(
            "CREATE TABLE IF NOT EXISTS actor (x int); SELECT * FROM actor",
            &pg(),
            &cat,
            ResolveMode::Script,
        )
        .0
    });
    assert!(matches!(r, Lookup::Unknown(_)), "{r:?}");
}

/// The delta a `CREATE TABLE` writes: stored (folded) column names, types as written, primary
/// key and nullability; `CREATE TABLE … AS` and `SELECT … INTO` take the query's output names.
#[test]
fn creates_carry_their_columns() {
    let cols = |text: &str| {
        let e = big(|| stmt_effects(&stmt(text, &pg()), &pg()));
        assert!(!e.unknown, "{text}");
        match e.delta.ops() {
            [CatOp::Create(def)] => def.columns.as_ref().map(|c| {
                c.iter()
                    .map(|c| format!("{}:{}:{}", c.name, c.type_name, c.nullable))
                    .collect::<Vec<_>>()
            }),
            ops => panic!("{text}: {ops:?}"),
        }
    };
    assert_eq!(
        cols("CREATE TABLE t (Id int PRIMARY KEY, \"Name\" varchar(20) NOT NULL, note text)"),
        Some(vec![
            "id:int:false".to_string(),
            "Name:varchar(20):false".to_string(),
            "note:text:true".to_string()
        ])
    );
    assert_eq!(
        cols("CREATE TABLE t AS SELECT id AS K, secret FROM actor"),
        Some(vec!["k::true".to_string(), "secret::true".to_string()])
    );
    assert_eq!(cols("CREATE TABLE t AS SELECT * FROM actor"), None);
    assert_eq!(cols("CREATE TABLE t AS SELECT id + 1 FROM actor"), None);
    assert_eq!(cols("CREATE TABLE t AS SELECT id, id FROM actor"), None);
    assert_eq!(cols("CREATE TABLE t (LIKE actor)"), None);
    assert_eq!(
        cols("SELECT id AS x, secret INTO TEMP t2 FROM actor"),
        Some(vec!["x::true".to_string(), "secret::true".to_string()])
    );
    let into = big(|| stmt_effects(&stmt("SELECT id INTO TEMP t2 FROM actor", &pg()), &pg()));
    assert!(
        matches!(into.delta.ops(), [CatOp::Create(d)] if d.temporary && d.obj.name.as_str() == "t2")
    );
    let outfile = big(|| {
        stmt_effects(
            &stmt("SELECT id FROM actor INTO OUTFILE '/tmp/x'", &mysql()),
            &mysql(),
        )
    });
    assert!(outfile.leaves_context_unchanged(), "{outfile:?}");
}

/// EXPLAIN runs its statement only with ANALYZE (a flag, or an option, its name quoted or not);
/// an unreadable option value is unknown.
#[test]
fn explain_analyze_has_its_statement_s_effects() {
    let read = |text: &str| big(|| stmt_effects(&stmt(text, &pg()), &pg()));
    let plain = read("EXPLAIN CREATE TABLE t AS SELECT 1 AS a");
    assert!(plain.delta.is_empty() && !plain.unknown, "{plain:?}");
    for text in [
        "EXPLAIN ANALYZE CREATE TABLE t AS SELECT 1 AS a",
        "EXPLAIN (ANALYZE) CREATE TABLE t AS SELECT 1 AS a",
        "EXPLAIN (\"analyze\" true) CREATE TABLE t AS SELECT 1 AS a",
        "EXPLAIN (\"ANALYZE\") CREATE TABLE t AS SELECT 1 AS a",
    ] {
        let e = read(text);
        assert!(
            matches!(e.delta.ops(), [CatOp::Create(d)] if d.obj.kind == ObjKind::Table),
            "{text}: {e:?}"
        );
    }
    let off = read("EXPLAIN (ANALYZE off) CREATE TABLE t AS SELECT 1 AS a");
    assert!(off.delta.is_empty() && !off.unknown, "{off:?}");
    let odd = read("EXPLAIN (ANALYZE maybe) CREATE TABLE t AS SELECT 1 AS a");
    assert!(odd.unknown, "{odd:?}");
}

/// Statements nobody models are unknown, never "no effect".
#[test]
fn unmodelled_statements_are_unknown() {
    for (text, d) in [
        ("CALL p()", pg()),
        ("EXECUTE s", pg()),
        ("CREATE EXTENSION hstore", pg()),
        ("DROP EXTENSION hstore", pg()),
        ("DISCARD ALL", pg()),
        ("RESET ALL", pg()),
        ("SET standard_conforming_strings = off", pg()),
        ("CALL p()", mysql()),
        ("SET SESSION sql_mode = 'ANSI_QUOTES'", mysql()),
        ("KILL 7", mysql()),
        ("BEGIN NOT ATOMIC CREATE TABLE x (a int); END", mariadb()),
        (
            "CREATE EVENT e ON SCHEDULE AT CURRENT_TIMESTAMP DO DROP TABLE t",
            mysql(),
        ),
        ("SELEC 1", pg()),
        ("CREATE TABLE t (a int,", pg()),
    ] {
        let e = big(|| stmt_effects(&stmt(text, &d), &d));
        assert!(e.unknown, "{text}: {e:?}");
        assert!(
            e.delta
                .ops()
                .contains(&CatOp::UnknownScope { schema: None }),
            "{text}"
        );
    }
}

/// Reads and data changes rename nothing (SEM-02 step 5), and transaction control is read.
#[test]
fn queries_and_transactions_are_read() {
    let read = |text: &str| big(|| stmt_effects(&stmt(text, &pg()), &pg()));
    for text in [
        "SELECT * FROM actor",
        "WITH d AS (DELETE FROM actor RETURNING *) SELECT * FROM d",
        "INSERT INTO actor SELECT * FROM actor",
        "COPY actor TO STDOUT",
        "TRUNCATE actor",
    ] {
        let e = read(text);
        assert!(e.leaves_context_unchanged(), "{text}: {e:?}");
    }
    assert_eq!(read("BEGIN").txn, [TxnOp::Begin]);
    assert_eq!(
        read("COMMIT AND CHAIN").txn,
        [
            TxnOp::Commit {
                ends_local_settings: true
            },
            TxnOp::Begin
        ]
    );
    assert_eq!(
        read("ROLLBACK TO SAVEPOINT \"Sp\"").txn,
        [TxnOp::RollbackTo {
            savepoint: Arc::from("Sp"),
            undoes_ddl: true,
            undoes_settings: true
        }]
    );
    let my = big(|| stmt_effects(&stmt("ROLLBACK", &mysql()), &mysql()));
    assert_eq!(
        my.txn,
        [TxnOp::Rollback {
            undoes_ddl: false,
            undoes_settings: false
        }]
    );
    let lite = big(|| stmt_effects(&stmt("ROLLBACK", &sqlite()), &sqlite()));
    assert_eq!(
        lite.txn,
        [TxnOp::Rollback {
            undoes_ddl: true,
            undoes_settings: false
        }]
    );
}

/// Without the connection's identifier context, a MySQL table name has no pinned key
/// (`lower_case_table_names` unknown): the op is an `UnknownScope`, never a wrong key.
#[test]
fn mysql_keys_need_the_connection_s_context() {
    let cat = mysql_catalog();
    let (unpinned, pinned) = big(|| {
        let s = stmt("CREATE TABLE T (a int)", &mysql());
        (
            stmt_effects(&s, &mysql()),
            stmt_effects_in(&s, &mysql(), sql_catalog::CatalogView::ident_ctx(&*cat)),
        )
    });
    assert_eq!(
        unpinned.delta.ops(),
        &[CatOp::UnknownScope { schema: None }]
    );
    assert!(matches!(pinned.delta.ops(), [CatOp::Create(d)] if d.obj.name.as_str() == "T"));
}

/// psql `\c` and the other client commands that leave the script's session are unknown; the
/// formatting ones change nothing.
#[test]
fn client_commands() {
    assert!(client_command_effects("\\c other", ClientFlavor::Psql).unknown);
    assert!(client_command_effects("\\i other.sql", ClientFlavor::Psql).unknown);
    assert!(client_command_effects("\\gexec", ClientFlavor::Psql).unknown);
    assert!(client_command_effects("source x.sql", ClientFlavor::MySqlCli).unknown);
    assert!(client_command_effects(".open x.db", ClientFlavor::Sqlite3).unknown);
    for (text, f) in [
        ("\\echo hi", ClientFlavor::Psql),
        ("\\set x 1", ClientFlavor::Psql),
        ("DELIMITER //", ClientFlavor::MySqlCli),
        (".mode csv", ClientFlavor::Sqlite3),
    ] {
        let e = client_command_effects(text, f);
        assert!(e.leaves_context_unchanged(), "{text}");
    }
    assert!(StmtEffects::unknown().unknown);
}

/// Session ops as read: `SET search_path` (listed, local), `USE`, `ATTACH`, temporary creates.
#[test]
fn session_ops_are_read() {
    let read =
        |text: &str, d: sql_dialect::DialectCtx| big(move || stmt_effects(&stmt(text, &d), &d));
    let e = read("SET LOCAL search_path TO a, \"B\"", pg());
    assert!(matches!(
        e.session.as_slice(),
        [SessionOp::SetSearchPath { listed: Some(l), local: true }]
            if l.iter().map(|k| k.as_str()).collect::<Vec<_>>() == ["a", "B"]
    ));
    // MySQL database names need `lower_case_table_names`: unpinned, the database is unknown.
    let e = read("USE other", mysql());
    assert_eq!(e.session, [SessionOp::DatabaseUnknown]);
    let e = big(|| {
        let ctx = sql_ident::key::IdentCtx::new(sql_dialect::DialectId::MySql);
        stmt_effects_in(&stmt("USE other", &mysql()), &mysql(), &ctx)
    });
    assert!(
        matches!(e.session.as_slice(), [SessionOp::Use { database, .. }] if &**database == "other")
    );
    let e = read("CREATE TEMP TABLE x (a int)", pg());
    assert!(e.session.contains(&SessionOp::TempSchemaUsed));
    let e = read("ATTACH 'f.db' AS aux", sqlite());
    assert!(
        matches!(e.session.as_slice(), [SessionOp::Attach { schema: Some(s) }] if s.as_str() == "aux")
    );
}
