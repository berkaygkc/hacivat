//! M5 Task 46: `alg/10` SQL-SPLIT-03's test cases (and the refinement's merge cases) as goldens
//! over the real oracles of every dialect: libpg_query for PostgreSQL, the own Strict parser
//! for MySQL, MariaDB and SQLite (R-M5-30). Each row is the editor split refined at one
//! version: the statements' strict texts, the cuts the oracle confirmed and the cuts it merged.
//! The execution split of every row is checked unchanged and still uncertain wherever the editor
//! split had a cut (SPLIT-03 step 6).
//!
//! The oracles reach this crate only through the `differential` feature (T1a R1-M2: the plain
//! test loops never build libpg_query or the parser through it):
//!
//! ```text
//! cargo test -p sql-testkit --features differential --test split03_goldens
//! ```
//!
//! The same cases run without the feature in `sql-split`'s `tests/refine.rs` (PostgreSQL) and
//! `sql-parser`'s `tests/seams.rs` (MySQL). Without the feature this file compiles to nothing.

#[cfg(feature = "differential")]
mod goldens {
    use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
    use sql_oracle_pg::split_check::PgSplitOracle;
    use sql_parser::pool::ParsePool;
    use sql_parser::split_check::OwnStrictOracle;
    use sql_split::exec_range::{TextRange, TextSize};
    use sql_split::refine::{FragmentOracle, Refined, refine};
    use sql_split::{AmbiguityReason, Item, SqlDocument};

    use DialectId::{MariaDb, MySql, Postgres, Sqlite};

    struct Row {
        id: &'static str,
        dialect: DialectId,
        text: &'static str,
        stmts: &'static [&'static str],
        confirmed: &'static [(u32, u32)],
        merged: &'static [(u32, u32)],
    }

    const ROWS: &[Row] = &[
        Row {
            id: "DBEAVER-34731",
            dialect: Postgres,
            text: "select *\nfrom (values(random())\n   \n) as s(v)\nwhere s.v is not null\n",
            stmts: &["select *\nfrom (values(random())\n   \n) as s(v)\nwhere s.v is not null"],
            confirmed: &[],
            merged: &[],
        },
        Row {
            id: "DBEAVER-34815",
            dialect: Postgres,
            text: "select *\nfrom film_actor\n\nshow search_path;",
            stmts: &["select *\nfrom film_actor", "show search_path"],
            confirmed: &[(26, 30)],
            merged: &[],
        },
        Row {
            id: "DBEAVER-26843",
            dialect: Postgres,
            text: "SELECT *\nFROM foo\nWHERE 1=1;\n\nAND bar=1",
            stmts: &["SELECT *\nFROM foo\nWHERE 1=1", "AND bar=1"],
            confirmed: &[],
            merged: &[],
        },
        Row {
            id: "PG-MISSING-SEMICOLON",
            dialect: Postgres,
            text: "select * from t\n\nselect 1",
            stmts: &["select * from t", "select 1"],
            confirmed: &[(17, 23)],
            merged: &[],
        },
        Row {
            id: "PG-WHOLE-PARSES-1",
            dialect: Postgres,
            text: "select a,\n\n b from t",
            stmts: &["select a,\n\n b from t"],
            confirmed: &[],
            merged: &[],
        },
        Row {
            id: "PG-WHOLE-PARSES-2",
            dialect: Postgres,
            text: "WITH x AS (SELECT 1)\n\nSELECT * FROM x",
            stmts: &["WITH x AS (SELECT 1)\n\nSELECT * FROM x"],
            confirmed: &[],
            merged: &[],
        },
        Row {
            id: "PG-WHOLE-PARSES-CUT",
            dialect: Postgres,
            text: "INSERT INTO t\n\nWITH x AS (SELECT 1)\n\nSELECT * FROM x",
            stmts: &["INSERT INTO t\n\nWITH x AS (SELECT 1)\n\nSELECT * FROM x"],
            confirmed: &[],
            merged: &[(37, 43)],
        },
        Row {
            id: "PG-EXPLAIN-CUT",
            dialect: Postgres,
            text: "EXPLAIN\nINSERT INTO t\nSELECT 1",
            stmts: &["EXPLAIN\nINSERT INTO t\nSELECT 1"],
            confirmed: &[],
            merged: &[(22, 28)],
        },
        Row {
            id: "PG-RUN-OF-THREE",
            dialect: Postgres,
            text: "EXPLAIN\nWITH x AS (SELECT 1)\nSELECT * FROM x\nSELECT 2",
            stmts: &["EXPLAIN\nWITH x AS (SELECT 1)\nSELECT * FROM x", "SELECT 2"],
            confirmed: &[(45, 51)],
            merged: &[(29, 35)],
        },
        Row {
            id: "SPLIT-PG-10",
            dialect: Postgres,
            text: "SELECT 1\nSELECT 2",
            stmts: &["SELECT 1", "SELECT 2"],
            confirmed: &[(9, 15)],
            merged: &[],
        },
        Row {
            id: "PG-NAMED-PARAMS",
            dialect: Postgres,
            text: "select * from t where id = :id\n\nselect $name",
            stmts: &["select * from t where id = :id", "select $name"],
            confirmed: &[(32, 38)],
            merged: &[],
        },
        Row {
            id: "MYSQL-INSERT-BLANK-SELECT",
            dialect: MySql,
            text: "INSERT INTO t\n\nSELECT * FROM s",
            stmts: &["INSERT INTO t\n\nSELECT * FROM s"],
            confirmed: &[],
            merged: &[],
        },
        Row {
            id: "MYSQL-INSERT-WITH-SELECT-CUT",
            dialect: MySql,
            text: "INSERT INTO t\n\nWITH x AS (SELECT 1)\n\nSELECT * FROM x",
            stmts: &["INSERT INTO t\n\nWITH x AS (SELECT 1)\n\nSELECT * FROM x"],
            confirmed: &[],
            merged: &[(37, 43)],
        },
        Row {
            // MySQL has no `WITH … INSERT`: the whole fails and so does the first piece.
            id: "MYSQL-WITH-INSERT",
            dialect: MySql,
            text: "WITH a AS (SELECT 1)\nINSERT INTO t\nSELECT * FROM a",
            stmts: &["WITH a AS (SELECT 1)\nINSERT INTO t", "SELECT * FROM a"],
            confirmed: &[],
            merged: &[],
        },
        Row {
            id: "MYSQL-MISSING-SEMICOLON",
            dialect: MySql,
            text: "select * from t where a = :id\n\nselect 1",
            stmts: &["select * from t where a = :id", "select 1"],
            confirmed: &[(31, 37)],
            merged: &[],
        },
        Row {
            id: "MARIADB-MISSING-SEMICOLON",
            dialect: MariaDb,
            text: "SELECT 1\nSELECT 2\nSELECT 3",
            stmts: &["SELECT 1", "SELECT 2", "SELECT 3"],
            confirmed: &[(9, 15), (18, 24)],
            merged: &[],
        },
        Row {
            id: "SQLITE-WITH-INSERT-CUT",
            dialect: Sqlite,
            text: "WITH a AS (SELECT 1)\nINSERT INTO t\nSELECT * FROM a",
            stmts: &["WITH a AS (SELECT 1)\nINSERT INTO t\nSELECT * FROM a"],
            confirmed: &[],
            merged: &[(35, 41)],
        },
        Row {
            id: "SQLITE-INSERT-BLANK-SELECT",
            dialect: Sqlite,
            text: "INSERT INTO t\n\nSELECT * FROM s",
            stmts: &["INSERT INTO t\n\nSELECT * FROM s"],
            confirmed: &[],
            merged: &[],
        },
        Row {
            id: "SQLITE-TYPING",
            dialect: Sqlite,
            text: "select * from t\n\nselect 1 from",
            stmts: &["select * from t", "select 1 from"],
            confirmed: &[],
            merged: &[],
        },
    ];

    fn ranges(r: &[(u32, u32)]) -> Vec<TextRange> {
        r.iter()
            .map(|&(a, b)| TextRange::new(a.into(), b.into()))
            .collect()
    }

    fn refined(row: &Row, pool: &ParsePool) -> Refined {
        let ctx = DialectCtx::new(row.dialect, None);
        let doc = SqlDocument::new(row.text.to_string(), ctx, ClientFlavor::None);
        let snap = doc.snapshot();
        let before = snap.execution_split().clone();
        let pg = PgSplitOracle::default();
        let own = OwnStrictOracle::new(ctx, pool);
        let oracle: &dyn FragmentOracle = if row.dialect == Postgres { &pg } else { &own };
        let r = refine(&snap, 1, oracle);
        assert_eq!(snap.execution_split(), &before, "{}", row.id);
        for cut in snap
            .editor_split()
            .diagnostics
            .iter()
            .filter(|d| d.code == sql_split::DiagCode::MissingSemicolonSuspected)
        {
            assert!(
                before
                    .ambiguous
                    .iter()
                    .any(|a| a.at == cut.range && a.reason == AmbiguityReason::MissingSemicolon),
                "{}: execution keeps every cut uncertain",
                row.id
            );
        }
        r
    }

    #[test]
    fn split03_goldens() {
        let pool = ParsePool::new(1);
        for row in ROWS {
            let r = refined(row, &pool);
            let stmts: Vec<&str> = r
                .items
                .iter()
                .filter_map(Item::statement)
                .map(|s| &row.text[s.strict])
                .collect();
            assert_eq!(stmts, row.stmts, "{}", row.id);
            assert_eq!(r.confirmed, ranges(row.confirmed), "{}: confirmed", row.id);
            assert_eq!(r.merged, ranges(row.merged), "{}: merged", row.id);
        }
    }

    #[test]
    fn dbeaver_26843_caret_in_first_part() {
        let pool = ParsePool::new(1);
        let row = ROWS.iter().find(|r| r.id == "DBEAVER-26843").unwrap();
        let r = refined(row, &pool);
        let caret = TextSize::from(12);
        let s = r
            .items
            .iter()
            .filter_map(Item::statement)
            .find(|s| s.smart.contains_inclusive(caret))
            .unwrap();
        assert_eq!(&row.text[s.strict], "SELECT *\nFROM foo\nWHERE 1=1");
    }
}
