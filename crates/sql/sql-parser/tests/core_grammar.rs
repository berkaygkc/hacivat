//! M5 Task 4b: the ANSI core grammar shared by PostgreSQL, MySQL/MariaDB and SQLite: the SELECT
//! core, expressions, INSERT/UPDATE/DELETE, as `core.ungram` shapes them; what Strict accepts
//! and what it must reject (a dialect clause the core does not read, a second statement, an
//! executable comment); and the M-e carry (events per significant token stay at most 8 over the
//! read corpus).

#[path = "support/core.rs"]
mod core;

use core::*;
use sql_dialect::{DialectCtx, DialectId};
use sql_parser::parser::last_parse_events;
use sql_parser::{
    Limits, ParseErrorCode as E, ParseMode, StrictParseError, parse_statement, validate_strict,
};
use sql_syntax::ast::{
    AstNode, BinExpr, QualifiedName, SelectStmt, SetOperation, SourceFile, Stmt,
};
use sql_syntax::{StmtKind, SyntaxKind as K, meets_requirements};

fn all() -> [DialectCtx; 4] {
    [pg(), mysql(), mariadb(), sqlite()]
}

/// Clean in Tolerant mode and accepted by Strict as `kind`, in every dialect of `ctxs`.
fn accepts(text: &str, kind: StmtKind, ctxs: &[DialectCtx]) {
    for ctx in ctxs {
        let p = tolerant(text, *ctx);
        assert_lossless(&p, text);
        assert!(
            p.errors.is_empty(),
            "{:?} {text}: {:?}\n{}",
            ctx.id,
            p.errors,
            dump(&root(&p))
        );
        let s = strict(text, *ctx);
        assert_eq!(
            validate_strict(&s, ctx),
            Ok(kind),
            "{:?} {text}\n{}",
            ctx.id,
            dump(&root(&s))
        );
        for n in root(&s).descendants() {
            assert!(
                meets_requirements(&n),
                "{:?} {text}: {:?}",
                ctx.id,
                n.kind()
            );
        }
    }
}

/// Tolerant reports an error and Strict rejects.
fn rejects(text: &str, ctxs: &[DialectCtx]) {
    for ctx in ctxs {
        let p = tolerant(text, *ctx);
        assert_lossless(&p, text);
        assert!(!p.errors.is_empty(), "{:?} {text}: no error", ctx.id);
        let s = strict(text, *ctx);
        assert!(
            validate_strict(&s, ctx).is_err(),
            "{:?} {text}: Strict accepted\n{}",
            ctx.id,
            dump(&root(&s))
        );
    }
}

#[test]
fn select_core_clauses_parse_in_every_dialect() {
    for text in [
        "SELECT 1",
        "SELECT a, b AS c, d e FROM t",
        "SELECT DISTINCT a FROM s.t AS x WHERE x.a > 1 GROUP BY a HAVING count(*) > 1 ORDER BY a DESC",
        "SELECT ALL a FROM t ORDER BY a ASC, b LIMIT 10",
        "SELECT * FROM t WHERE a IN (SELECT b FROM u) AND EXISTS (SELECT 1 FROM v WHERE v.a = t.a)",
        "SELECT t.*, u.c FROM t JOIN u ON t.id = u.id LEFT OUTER JOIN w ON w.x = u.x",
        "SELECT a FROM t CROSS JOIN u NATURAL JOIN v INNER JOIN x USING (id)",
        "SELECT a FROM (t JOIN u ON t.a = u.a)",
        "SELECT CASE a WHEN 1 THEN 'one' WHEN 2 THEN 'two' ELSE 'many' END FROM t",
        // ## m5-t15 (named exception): `char`, not `varchar` (MySQL casts to CHAR only).
        "SELECT CAST(a AS char(20)), CAST(b AS decimal(10, 2)) FROM t",
        "SELECT a FROM t WHERE b BETWEEN 1 AND 10 AND c NOT LIKE 'x%' AND d IS NULL",
        "SELECT count(DISTINCT a), max(b), f() FROM t",
        "SELECT (a, b) FROM t WHERE (a + b) * 2 > 3",
        "SELECT NULL, TRUE, CURRENT_TIMESTAMP",
        "SELECT a FROM t LIMIT 10 OFFSET 5",
    ] {
        accepts(text, StmtKind::Select, &all());
    }
    // ## m5-t17 (named exception): SQLite has no derived-table column aliases (Task 17's grammar).
    // ## m5-t20-fr2 (named exception; server evidence, Task 20's differential): nor has MariaDB (1064 on 10.6, 10.11 and 11.4).
    accepts(
        "SELECT x.a FROM (SELECT a FROM t) AS x(a)",
        StmtKind::Select,
        &[pg(), mysql()],
    );
    rejects(
        "SELECT x.a FROM (SELECT a FROM t) AS x(a)",
        &[sqlite(), mariadb()],
    );
    // Parameters: `$n` on PostgreSQL (where `?` is an operator character), `?` elsewhere.
    accepts("SELECT a FROM t WHERE b = $1", StmtKind::Select, &[pg()]);
    accepts(
        "SELECT a FROM t WHERE b = ?",
        StmtKind::Select,
        &[mysql(), mariadb(), sqlite()],
    );
    // The `(` row: a parenthesised query and set operations of them.
    for ctx in [pg(), mysql()] {
        accepts(
            "(SELECT 1) UNION (SELECT 2 ORDER BY 1) ORDER BY 1",
            StmtKind::Select,
            &[ctx],
        );
    }
    accepts(
        "SELECT 1 UNION ALL SELECT 2 INTERSECT SELECT 3 EXCEPT SELECT 4",
        StmtKind::Select,
        &all(),
    );
}

#[test]
fn dialect_details_of_the_core() {
    // PostgreSQL: no target list, LIMIT ALL, OFFSET before LIMIT, `::`, quantified, SYMMETRIC.
    for text in [
        "SELECT FROM t",
        "SELECT",
        "SELECT a FROM t LIMIT ALL",
        "SELECT a FROM t OFFSET 5 LIMIT 3",
        "SELECT a::int, $1 FROM t WHERE b = ANY (SELECT c FROM u)",
        "SELECT a FROM t WHERE b BETWEEN SYMMETRIC 1 AND 2 AND c ILIKE 'x'",
        "SELECT a FROM t ORDER BY a NULLS FIRST",
        "SELECT a FROM t WHERE b IS DISTINCT FROM c",
        "SELECT a COLLATE \"C\" FROM t",
    ] {
        accepts(text, StmtKind::Select, &[pg()]);
    }
    // MySQL/MariaDB: LIMIT m, n, `&&`, XOR, DIV, `@v`, REGEXP, INTERVAL, STRAIGHT_JOIN.
    for text in [
        "SELECT a FROM t LIMIT 5, 10",
        "SELECT a FROM t WHERE b && c XOR d",
        "SELECT a DIV 2, @v FROM t WHERE b REGEXP 'x' AND d > now() - INTERVAL 1 DAY",
        "SELECT a FROM t STRAIGHT_JOIN u ON t.a = u.a",
    ] {
        accepts(text, StmtKind::Select, &[mysql(), mariadb()]);
    }
    // SQLite: LIMIT m, n, GLOB, `==`, `IS x`, NULLS LAST.
    for text in [
        "SELECT a FROM t LIMIT 5, 10",
        "SELECT a FROM t WHERE b GLOB 'x*' AND c == d AND e IS f",
        "SELECT a FROM t ORDER BY a NULLS LAST",
    ] {
        accepts(text, StmtKind::Select, &[sqlite()]);
    }
    // Not in another dialect's core.
    rejects("SELECT FROM t", &[mysql(), sqlite()]);
    rejects("SELECT a FROM t LIMIT 5, 10", &[pg()]);
    rejects("SELECT a FROM t ORDER BY a NULLS FIRST", &[mysql()]);
    rejects("SELECT a FROM t OFFSET 5", &[mysql(), sqlite()]);
}

#[test]
fn dml_core_parses_in_every_dialect() {
    for (text, kind) in [
        ("INSERT INTO t VALUES (1, 'a')", StmtKind::Insert),
        (
            "INSERT INTO t (a) SELECT b FROM u WHERE c",
            StmtKind::Insert,
        ),
        ("UPDATE t AS x SET a = x.a + 1", StmtKind::Update),
        (
            "DELETE FROM t WHERE a IN (SELECT a FROM u)",
            StmtKind::Delete,
        ),
        ("DELETE FROM t", StmtKind::Delete),
    ] {
        accepts(text, kind, &all());
    }
    // ## m5-t17 (named exception): SQLite has no `DEFAULT` in `VALUES` or `SET` and no
    // parenthesised `INSERT` query (Task 17's grammar, as the server's).
    for (text, kind) in [
        (
            "INSERT INTO s.t (a, b) VALUES (1, DEFAULT), (2, 3)",
            StmtKind::Insert,
        ),
        ("INSERT INTO t (SELECT b FROM u)", StmtKind::Insert),
        // ## m5-t04b-fr1 (review M5): a column list never starts with `(`.
        ("INSERT INTO t ((SELECT b FROM u))", StmtKind::Insert),
        (
            "UPDATE t SET a = 1, b = DEFAULT WHERE c = 2",
            StmtKind::Update,
        ),
    ] {
        accepts(text, kind, &[pg(), mysql(), mariadb()]);
        rejects(text, &[sqlite()]);
    }
    accepts(
        "INSERT INTO t DEFAULT VALUES",
        StmtKind::Insert,
        &[pg(), sqlite()],
    );
    rejects("INSERT INTO t DEFAULT VALUES", &[mysql()]);
}

/// ## m5-t14a: the dialect clauses below that PostgreSQL's DML grammar reads.
const PG_DML_READS: [&str; 4] = [
    "INSERT INTO t VALUES (1) RETURNING *",
    "UPDATE t SET a = 1 FROM u",
    "DELETE FROM t USING u WHERE t.a = u.a",
    "DELETE FROM t RETURNING *",
];

/// ## m5-t15: the dialect clauses below that MySQL's/MariaDB's DML grammar reads.
const MYSQL_DML_READS: [&str; 5] = [
    "INSERT INTO t VALUES (1) ON DUPLICATE KEY UPDATE a = 1",
    "DELETE FROM t USING u WHERE t.a = u.a",
    "UPDATE t SET a = 1 WHERE b ORDER BY c LIMIT 1",
    "DELETE t FROM t JOIN u ON t.a = u.a",
    "UPDATE t JOIN u ON t.a = u.a SET t.b = 1",
];

/// ## m5-t16d: the SQLite DML clauses its grammar reads whatever the version (R-M5-88: an
/// unknown version reads a version-gated clause).
const SQLITE_DML_READS: [&str; 3] = [
    "INSERT INTO t VALUES (1) RETURNING *",
    "UPDATE t SET a = 1 FROM u",
    "DELETE FROM t RETURNING *",
];

/// The core reads only the core: a dialect clause, a second statement or an executable comment
/// is an error Tolerant repairs and Strict rejects (the classifier's input fails closed).
#[test]
fn strict_rejects_what_the_core_does_not_read() {
    let every = all();
    // ## m5-t17 (named exception): SQLite's grammar (Task 17) reads these; ## m5-t14a:
    // PostgreSQL's too (`PG_DML_READS`).
    for text in ["INSERT INTO t VALUES (1) ON CONFLICT DO NOTHING"] {
        for ctx in &[mysql(), mariadb()] {
            let s = strict(text, *ctx);
            assert!(
                validate_strict(&s, ctx).is_err(),
                "{:?} {text}: Strict accepted\n{}",
                ctx.id,
                dump(&root(&s))
            );
        }
    }
    for text in [
        // Dialect clauses (Tasks 13-17).
        "INSERT INTO t VALUES (1) RETURNING *",
        "INSERT INTO t VALUES (1) ON DUPLICATE KEY UPDATE a = 1",
        "UPDATE t SET a = 1 FROM u",
        "UPDATE t SET a = 1 WHERE b ORDER BY c LIMIT 1",
        "DELETE FROM t USING u WHERE t.a = u.a",
        "DELETE FROM t RETURNING *",
        "DELETE t FROM t JOIN u ON t.a = u.a",
        // `SELECT … INTO` creates a table: classifier-unsupported in PostgreSQL (## m5-t13).
        "SELECT * INTO new_t FROM t",
        "UPDATE t JOIN u ON t.a = u.a SET t.b = 1",
        // A second statement is a second node: never one statement.
        "SELECT 1; DROP TABLE t",
        // Junk after a complete statement.
        "SELECT 1 FROM t garbage garbage",
        "DELETE FROM t WHERE a = 1 OR",
    ] {
        for ctx in &every {
            // ## m5-t14a (named exception): PostgreSQL's DML grammar (Task 14a) reads its
            // `ON CONFLICT`, `RETURNING`, `UPDATE … FROM` and `DELETE … USING`
            // (`tests/pg_dml.rs`); the other dialects' cores still do not.
            if ctx.id == sql_dialect::DialectId::Postgres && PG_DML_READS.contains(&text) {
                continue;
            }
            // ## m5-t15 (named exception): MySQL's/MariaDB's grammar (Task 15) reads these
            // (`tests/mysql_query.rs`); the other dialects' grammars do not.
            if matches!(
                ctx.id,
                sql_dialect::DialectId::MySql | sql_dialect::DialectId::MariaDb
            ) && MYSQL_DML_READS.contains(&text)
            {
                continue;
            }
            // ## m5-t16d (named exception, R-M5-88): SQLite reads `RETURNING` and `UPDATE …
            // FROM` on an unknown version too (`tests/t16d.rs`).
            if ctx.id == sql_dialect::DialectId::Sqlite && SQLITE_DML_READS.contains(&text) {
                continue;
            }
            let s = strict(text, *ctx);
            assert!(
                validate_strict(&s, ctx).is_err(),
                "{:?} {text}: Strict accepted\n{}",
                ctx.id,
                dump(&root(&s))
            );
        }
    }
    // ## m5-t13 (named exception): PostgreSQL's query grammar reads these; the core still does
    // not, in the other dialects (Tasks 15 and 17; ## m5-t17: SQLite's grammar reads the CTE
    // subquery and `OVER`, never `FOR UPDATE`).
    // ## m5-t15 (named exception): MySQL's/MariaDB's query grammar reads all three
    // (`tests/mysql_query.rs`).
    for (text, sqlite_reads) in [
        ("SELECT * FROM t FOR UPDATE", false),
        (
            "SELECT * FROM (WITH x AS (SELECT 1) SELECT * FROM x) y",
            true,
        ),
        ("SELECT count(*) OVER () FROM t", true),
    ] {
        let ctxs = if sqlite_reads { vec![] } else { vec![sqlite()] };
        for ctx in ctxs {
            let s = strict(text, ctx);
            assert!(
                validate_strict(&s, &ctx).is_err(),
                "{:?} {text}: Strict accepted\n{}",
                ctx.id,
                dump(&root(&s))
            );
        }
    }
    assert_eq!(
        // ## m5-t14b (named exception): `DROP` is written; `CHECKPOINT` is still the stub.
        validate_strict(&strict("SELECT 1; CHECKPOINT", pg()), &pg()),
        Err(StrictParseError::NotImplemented),
        "the CHECKPOINT head is not written"
    );
    assert_eq!(
        validate_strict(&strict("SELECT 1; SELECT 2", pg()), &pg()),
        Err(StrictParseError::NotOneStatement)
    );
    // MySQL executes `/*! … */`: it is a token the grammar never reads.
    for ctx in [mysql(), mariadb()] {
        rejects("SELECT 1 /*! , (SELECT 1) */ FROM t", &[ctx]);
        rejects("SELECT 1 FROM t /*!50000 WHERE 0 */", &[ctx]);
    }
}

#[test]
fn chains_are_flat_and_read_by_operands() {
    let p = tolerant("SELECT a + b - c * d + e FROM s.t.u", pg());
    let e = BinExpr::cast(target_expr(&p)).unwrap();
    let ops: Vec<String> = e.operators().map(|o| compact(o.syntax())).collect();
    assert_eq!(ops, ["+", "-", "+"]);
    let operands: Vec<String> = e.operands().map(|o| compact(o.syntax())).collect();
    assert_eq!(operands, ["a", "b", "c * d", "e"]);
    let name = QualifiedName::cast(
        find(&find(&root(&p), K::TABLE_REF).unwrap(), K::QUALIFIED_NAME).unwrap(),
    )
    .unwrap();
    let parts: Vec<String> = name.parts().map(|n| compact(n.syntax())).collect();
    assert_eq!(parts, ["s", "t", "u"]);
    let p = tolerant("SELECT 1 UNION ALL SELECT 2 EXCEPT SELECT 3", pg());
    let file = SourceFile::cast(root(&p)).unwrap();
    let Some(Stmt::Select(s)) = file.statements().next() else {
        panic!()
    };
    let set = SetOperation::cast(s.body().unwrap().syntax().clone()).unwrap();
    assert_eq!(set.operands().count(), 3);
    let ops: Vec<(String, Option<String>)> = set
        .operators()
        .into_iter()
        .map(|o| {
            (
                o.op.text().to_string(),
                o.quantifier.map(|q| q.text().to_string()),
            )
        })
        .collect();
    assert_eq!(
        ops,
        [
            ("UNION".to_string(), Some("ALL".to_string())),
            ("EXCEPT".to_string(), None)
        ]
    );
    let _ = SelectStmt::cast(s.syntax().clone()).unwrap();
}

/// Positional labels (T3 carry): a missing operand is a `MISSING_EXPR` slot, never omitted,
/// so the next operand is never read in its place; a missing join operand is reported.
#[test]
fn missing_operands_keep_their_slots() {
    let p = tolerant("SELECT a + FROM t", pg());
    let e = target_expr(&p);
    assert_eq!(sexpr(&e), "+(a,<missing>)");
    // The slot is the `+`'s right operand; the `*` then applies to the repaired run.
    let p = tolerant("SELECT a + * b", pg());
    assert_eq!(sexpr(&target_expr(&p)), "*(+(a,<missing>),b)");
    let p = tolerant("SELECT a BETWEEN AND 2", pg());
    assert_eq!(sexpr(&target_expr(&p)), "BETWEEN(a,<missing>,2)");
    let p = tolerant("SELECT * FROM a JOIN ON x", pg());
    assert!(has_error(&p, E::ExpectedIdentifier));
    let p = tolerant("UPDATE t SET a = WHERE b", pg());
    let item = find(&root(&p), K::SET_ITEM).unwrap();
    assert_eq!(item.last_child().map(|c| c.kind()), Some(K::MISSING_EXPR));
}

/// Keywords stay `WORD` tokens (T3 carry); names are `IDENT` or quoted identifiers.
#[test]
fn keywords_stay_words_and_names_are_idents() {
    let text = "SELECT a AS \"B\", count(*) FROM t WHERE a IS NOT NULL ORDER BY a DESC";
    let p = tolerant(text, pg());
    for t in root(&p)
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
    {
        let up = t.text().to_ascii_uppercase();
        let keyword = matches!(
            up.as_str(),
            "SELECT" | "AS" | "FROM" | "WHERE" | "IS" | "NOT" | "NULL" | "ORDER" | "BY" | "DESC"
        );
        if keyword {
            assert_eq!(t.kind(), K::WORD, "{}", t.text());
        } else if t.kind() == K::WORD {
            panic!("a name left as a WORD: {}", t.text());
        }
    }
}

#[test]
fn core_rows_answer_their_kinds_and_mismatches_fail() {
    for (text, kind) in [
        ("SELECT 1", StmtKind::Select),
        ("(SELECT 1)", StmtKind::Select),
        ("INSERT INTO t VALUES (1)", StmtKind::Insert),
        ("UPDATE t SET a = 1", StmtKind::Update),
        ("DELETE FROM t", StmtKind::Delete),
    ] {
        let p = tolerant(text, pg());
        assert_eq!(p.stmt_kinds, [kind], "{text}");
        assert_eq!(root(&p).first_child().unwrap().kind(), kind.node_kind());
    }
    // SQLite has no `(` statement row.
    let p = tolerant("(SELECT 1)", sqlite());
    assert_eq!(p.stmt_kinds, [StmtKind::Unknown]);
}

/// The M-e carry: over the read corpus (every statement of `sql-testkit/corpus/read/*.sql` in
/// its dialect), a parse makes at most 8 events per significant token (the engine's bound is 16
/// plus 1,024; a grammar that nears it is broken).
#[test]
fn events_per_token_stay_at_most_eight() {
    let files: [(&str, DialectId); 4] = [
        ("pg", DialectId::Postgres),
        ("mysql", DialectId::MySql),
        ("mariadb", DialectId::MariaDb),
        ("sqlite", DialectId::Sqlite),
    ];
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-testkit/corpus/read");
    let mut statements: Vec<(String, DialectCtx)> = Vec::new();
    for (name, d) in files {
        let src = std::fs::read_to_string(dir.join(format!("{name}.sql"))).unwrap();
        // One entry per `;` at a line end; `--` lines at the start are comments.
        let mut current = String::new();
        for line in src.lines() {
            if current.is_empty() && (line.trim().is_empty() || line.starts_with("--")) {
                continue;
            }
            current.push_str(line);
            current.push('\n');
            if line.trim_end().ends_with(';') {
                statements.push((current.trim().to_string(), DialectCtx::new(d, None)));
                current.clear();
            }
        }
    }
    assert!(statements.len() > 1_000, "{}", statements.len());
    let (worst, clean, total) = big(move || {
        let mut worst = (0.0f64, String::new());
        let mut clean = 0usize;
        for (text, ctx) in &statements {
            let p = parse_statement(text, ctx, ParseMode::Tolerant, Limits::EDITOR);
            let (events, tokens) = last_parse_events();
            let ratio = events as f64 / tokens.max(1) as f64;
            if ratio > worst.0 {
                worst = (ratio, text.clone());
            }
            if p.errors.is_empty() {
                clean += 1;
            }
        }
        (worst, clean, statements.len())
    });
    println!(
        "HV-FACT m5-t04b read_corpus_core_clean={clean}/{total} worst_events_per_token={:.2}",
        worst.0
    );
    assert!(worst.0 <= 8.0, "{:.2} events a token: {}", worst.0, worst.1);
}

#[test]
fn a_reserved_word_after_as_is_a_label_but_a_clause_word_is_not() {
    accepts("SELECT 1 AS select", StmtKind::Select, &[pg()]);
    let p = tolerant("SELECT a AS FROM t", pg());
    assert!(has_error(&p, E::ExpectedIdentifier));
    assert!(find(&root(&p), K::FROM_CLAUSE).is_some());
}

/// Carry M-c: the closed set. A forged tree whose every node meets its rule's requirements but
/// holds a child its rule never mentions is rejected (`children_allowed`).
#[test]
fn strict_rejects_a_child_its_rule_does_not_allow() {
    use rowan::{GreenNodeBuilder, Language};
    use sql_syntax::{SqlLanguage, children_allowed};
    enum G {
        N(K, Vec<G>),
        T(K, &'static str),
    }
    fn green(g: &G) -> sql_syntax::GreenNode {
        fn go(b: &mut GreenNodeBuilder<'_>, g: &G) {
            match g {
                G::N(k, cs) => {
                    b.start_node(SqlLanguage::kind_to_raw(*k));
                    for c in cs {
                        go(b, c);
                    }
                    b.finish_node();
                }
                G::T(k, t) => b.token(SqlLanguage::kind_to_raw(*k), t),
            }
        }
        let mut b = GreenNodeBuilder::new();
        go(&mut b, g);
        b.finish()
    }
    use G::{N, T};
    let target = || {
        N(
            K::TARGET_LIST,
            vec![N(K::TARGET, vec![N(K::LITERAL, vec![T(K::NUMBER, "1")])])],
        )
    };
    let base = strict("SELECT 1", pg());
    assert_eq!(validate_strict(&base, &pg()), Ok(StmtKind::Select));
    let forge = |core: Vec<G>| sql_parser::Parse {
        green: green(&N(
            K::SOURCE_FILE,
            vec![N(K::SELECT_STMT, vec![N(K::SELECT_CORE, core)])],
        )),
        ..base.clone()
    };
    // The clean shape passes.
    let p = forge(vec![T(K::WORD, "SELECT"), target()]);
    assert_eq!(validate_strict(&p, &pg()), Ok(StmtKind::Select));
    // A keyword the rule never names, a node it never names, a stray token.
    for extra in [
        T(K::WORD, "DROP"),
        N(K::DELETE_STMT, vec![T(K::WORD, "DELETE")]),
        T(K::SEMICOLON, ";"),
        T(K::IDENT, "x"),
    ] {
        let p = forge(vec![T(K::WORD, "SELECT"), extra, target()]);
        let core = find(&root(&p), K::SELECT_CORE).unwrap();
        assert!(meets_requirements(&core));
        assert!(!children_allowed(&core));
        assert!(validate_strict(&p, &pg()).is_err());
    }
}
