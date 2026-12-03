//! M5 Task 16b (R-M5-75): the MySQL/MariaDB grammar gaps that would be false denials of reads
//! once our parser is the classifier's backend (Task 26): `JSON_TABLE(doc, 'path' COLUMNS (…))
//! [AS] alias` as a table factor, `SHOW COUNT(*) WARNINGS | ERRORS`, and MariaDB's `SHOW AUTHORS
//! | CONTRIBUTORS | LOCALES`. The probes (`tests/golden/mysql/t16b_probes.txt`) carry each
//! server's documented verdict per version and the kind Strict must answer; the goldens are
//! `tests/golden/mysql/{query,utility}/{json_table*,show_count_*,show_*_mariadb}.txt` (checked by
//! `mysql_query.rs` and `mysql_utility.rs`). Every verdict is Inferred from the vendor manuals
//! until Task 20's server differential.

#[path = "support/core.rs"]
mod core;
#[path = "support/mysql_stmt.rs"]
mod mysql_stmt;

use core::*;
use mysql_stmt::*;
use sql_dialect::DialectCtx;
use sql_parser::limits::{STACK_BUDGET, last_parse_stack};
use sql_parser::mysql_readers::{ShowKind, show_kind};
use sql_parser::pool::{PARSER_STACK_BYTES, ParsePool};
use sql_parser::validate_strict;
use sql_parser::{LimitKind, Limits, ParseErrorCode as E, ParseMode, parse_statement};
use sql_syntax::ast::{AstNode, FromItem, JsonTable};
use sql_syntax::{StmtKind as S, SyntaxKind as K, SyntaxNode};

// ---------------------------------------------------------------- probes

/// The servers a probe's second column names.
fn servers(list: &str) -> Vec<(String, DialectCtx)> {
    let mut out: Vec<(String, DialectCtx)> = Vec::new();
    for name in list.split(',') {
        let names: Vec<&str> = match name {
            "my" => vec!["mysql", "mysql8.0", "mysql8.4"],
            "maria" => vec!["mariadb", "mariadb10.6", "mariadb10.11", "mariadb11.4"],
            "all" => vec![
                "mysql",
                "mysql8.0",
                "mysql8.4",
                "mariadb",
                "mariadb10.6",
                "mariadb10.11",
                "mariadb11.4",
            ],
            other => vec![other],
        };
        for n in names {
            let ctx = match n {
                "mysql" => mysql(),
                "mysql5.7" => my_at(5, 7, 44),
                "mysql8.0.3" => my_at(8, 0, 3),
                "mysql8.0" => my_at(8, 0, 40),
                "mysql8.4" => my_at(8, 4, 0),
                "mariadb" => mariadb(),
                "mariadb10.5" => maria_at(10, 5, 0),
                "mariadb10.6" => maria_at(10, 6, 0),
                "mariadb10.11" => maria_at(10, 11, 0),
                "mariadb11.4" => maria_at(11, 4, 0),
                other => panic!("unknown server {other}"),
            };
            out.push((n.to_string(), ctx));
        }
    }
    out
}

/// `t16b_probes.txt`: every row keeps its verdict on every server it names, and whatever Strict
/// accepts is the row's kind ((Strict accepts) ⇒ kind, on every row).
#[test]
fn t16b_probes_keep_their_verdicts() {
    let text = std::fs::read_to_string(golden_root().join("t16b_probes.txt")).unwrap();
    let mut n = 0;
    let mut wrong: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(4, '\t');
        let (Some(verdict), Some(list), Some(kind), Some(sql)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            panic!("{line}");
        };
        let kind = kind_named(kind);
        let expected = match verdict {
            "ok" => true,
            "err" | "gap" => false,
            other => panic!("{other}"),
        };
        for (name, ctx) in servers(list) {
            let p = tolerant(sql, ctx);
            assert_lossless(&p, sql);
            let s = strict(sql, ctx);
            let got = validate_strict(&s, &ctx);
            if let Ok(k) = got
                && k != kind
            {
                wrong.push(format!(
                    "{verdict} {name} {sql}: Strict accepted it as {k:?}"
                ));
            }
            if got.is_ok() != expected {
                wrong.push(format!(
                    "{verdict} {name} {sql}: Strict {} {:?} {:?}",
                    if got.is_ok() { "accepted" } else { "rejected" },
                    got.err(),
                    p.errors
                        .iter()
                        .map(|e| (e.code, e.range))
                        .collect::<Vec<_>>()
                ));
            }
            if expected && (!p.errors.is_empty() || !p.classifier_unsupported.is_empty()) {
                wrong.push(format!("{verdict} {name} {sql}: Tolerant {:?}", p.errors));
            }
            n += 1;
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    assert!(n >= 500, "{n} probes");
}

/// R-M5-75's eight rows (T23's `OWN_READ_GAPS` but the two SQLite errata): each is a statement
/// of the M3 read corpus, and Strict accepts it as its kind now.
#[test]
fn r_m5_75_read_corpus_rows_are_accepted() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-testkit/corpus/read");
    let corpus = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap();
    let (my, maria) = (corpus("mysql.sql"), corpus("mariadb.sql"));
    for (text, ctx, kind) in [
        (
            "SELECT * FROM JSON_TABLE('[1, 2, 3]', '$[*]' COLUMNS (v INT PATH '$')) AS jt",
            mysql(),
            S::Select,
        ),
        ("SHOW COUNT(*) WARNINGS", mysql(), S::Show),
        (
            "SELECT * FROM JSON_TABLE('[1, 2, 3]', '$[*]' COLUMNS (v INT PATH '$')) AS jt",
            mariadb(),
            S::Select,
        ),
        (
            r#"SELECT jt.v FROM JSON_TABLE('[{"v": 1}]', '$[*]' COLUMNS (v INT PATH '$.v')) AS jt"#,
            mariadb(),
            S::Select,
        ),
        ("SHOW COUNT(*) WARNINGS", mariadb(), S::Show),
        ("SHOW AUTHORS", mariadb(), S::Show),
        ("SHOW CONTRIBUTORS", mariadb(), S::Show),
        // ## m5-t20-fr4 (named exception; server evidence, Task 20's differential, CI run 46928437175): `SHOW LOCALES` answers 1064 on MariaDB
        // 10.6, 10.11 and 11.4 (no LOCALES plugin by default); Strict refuses it (below).
    ] {
        let file = if ctx.id == sql_dialect::DialectId::MySql {
            &my
        } else {
            &maria
        };
        assert!(
            file.lines().any(|l| l == format!("{text};")),
            "{text}: not a read corpus row"
        );
        accepts_in(text, ctx, kind);
    }
}

// ---------------------------------------------------------------- JSON_TABLE

/// The `JSON_TABLE` of a one-statement parse.
fn json_table(text: &str, ctx: DialectCtx) -> SyntaxNode {
    let n = stmt(text, ctx);
    find(&n, K::JSON_TABLE).unwrap_or_else(|| panic!("no JSON_TABLE\n{}", dump(&n)))
}

/// `JSON_TABLE { 'JSON_TABLE' '(' Expr ',' Expr 'COLUMNS' JSON_TABLE_COLUMNS ')' ALIAS }` (Task
/// 14c's PostgreSQL node, ## m5-t16b): the document and the context path are expression nodes,
/// every column a `JSON_TABLE_COLUMN` (its path a `'string'` token), every `ON EMPTY|ERROR` a
/// `JSON_BEHAVIOR`; the typed AST reads it as a `FromItem`.
#[test]
fn json_table_is_a_table_factor_with_its_parts() {
    let text = "SELECT * FROM t, JSON_TABLE(t.doc, '$[*]' COLUMNS (id FOR ORDINALITY, \
                a INT PATH '$.a' DEFAULT '1' ON EMPTY ERROR ON ERROR, \
                NESTED PATH '$.n[*]' COLUMNS (w INT EXISTS PATH '$'))) AS jt";
    for ctx in [mysql(), mariadb(), my_at(8, 0, 4), maria_at(10, 6, 0)] {
        accepts_in(text, ctx, S::Select);
        let jt = json_table(text, ctx);
        assert_eq!(jt.parent().unwrap().kind(), K::FROM_CLAUSE, "{}", dump(&jt));
        let kinds: Vec<K> = jt.children().map(|c| c.kind()).collect();
        assert_eq!(
            kinds,
            [K::COLUMN_REF, K::LITERAL, K::JSON_TABLE_COLUMNS, K::ALIAS],
            "{}",
            dump(&jt)
        );
        let columns = find_all(&jt, K::JSON_TABLE_COLUMN);
        assert_eq!(columns.len(), 4, "{}", dump(&jt));
        assert_eq!(find_all(&jt, K::JSON_BEHAVIOR).len(), 2);
        assert_eq!(find_all(&jt, K::JSON_TABLE_COLUMNS).len(), 2);
        let item = FromItem::cast(jt.clone()).expect("a FromItem");
        assert!(matches!(item, FromItem::JsonTable(_)));
        let typed = JsonTable::cast(jt).unwrap();
        assert!(typed.alias().is_some());
        assert!(typed.json_table_columns().is_some());
    }
}

/// The document is any expression: a subquery there is a `SUBQUERY_EXPR` node (a query the
/// classifier sees), a call a `CALL_EXPR`, an assignment a `BIN_EXPR` with `:=`.
#[test]
fn json_table_document_is_an_expression_node() {
    for (text, inner) in [
        (
            "SELECT * FROM JSON_TABLE((SELECT doc FROM u WHERE id = 1), '$' COLUMNS (v INT PATH '$')) AS jt",
            K::SUBQUERY_EXPR,
        ),
        (
            "SELECT * FROM JSON_TABLE(GET_LOCK('a', 1), '$' COLUMNS (v INT PATH '$')) AS jt",
            K::CALL_EXPR,
        ),
        (
            "SELECT * FROM JSON_TABLE(@d := '[1]', '$' COLUMNS (v INT PATH '$')) AS jt",
            K::BIN_EXPR,
        ),
    ] {
        accepts(text, S::Select);
        for ctx in [mysql(), mariadb()] {
            let jt = json_table(text, ctx);
            let doc = jt.children().next().unwrap();
            assert_eq!(doc.kind(), inner, "{}", dump(&jt));
        }
    }
    let jt = json_table(
        "SELECT * FROM JSON_TABLE((SELECT doc FROM u WHERE id = 1), '$' COLUMNS (v INT PATH '$')) AS jt",
        mysql(),
    );
    assert!(find(&jt, K::SELECT_STMT).is_some());
}

/// A path or a `DEFAULT` value that is not one string literal is an error (the servers take a
/// string there), and whatever stands there stays visible as its node: a subquery is a
/// `SUBQUERY_EXPR` with its `SELECT_STMT`, never hidden tokens.
#[test]
fn json_table_path_and_default_are_string_literals_and_stay_visible() {
    for (text, inner) in [
        (
            "SELECT * FROM JSON_TABLE('[1]', (SELECT '$' FROM u) COLUMNS (v INT PATH '$')) AS jt",
            K::SUBQUERY_EXPR,
        ),
        (
            "SELECT * FROM JSON_TABLE('[1]', '$' COLUMNS (v INT PATH (SELECT p FROM u))) AS jt",
            K::SUBQUERY_EXPR,
        ),
        (
            "SELECT * FROM JSON_TABLE('[1]', '$' COLUMNS (v INT PATH '$' DEFAULT (SELECT x FROM u) ON EMPTY)) AS jt",
            K::SUBQUERY_EXPR,
        ),
        (
            "SELECT * FROM JSON_TABLE('[1]', '$' COLUMNS (v INT PATH '$' DEFAULT SLEEP(1) ON ERROR)) AS jt",
            K::CALL_EXPR,
        ),
        (
            "SELECT * FROM JSON_TABLE('[1]', '$' COLUMNS (NESTED PATH CONCAT('$', '') COLUMNS (v INT PATH '$'))) AS jt",
            K::CALL_EXPR,
        ),
        (
            "SELECT * FROM JSON_TABLE('[1]', @p := '$' COLUMNS (v INT PATH '$')) AS jt",
            K::BIN_EXPR,
        ),
    ] {
        rejects(text);
        for ctx in [mysql(), mariadb()] {
            let p = tolerant(text, ctx);
            assert!(
                has_error(&p, E::UnsupportedFeature),
                "{text}: {:?}",
                p.errors
            );
            let jt = find(&root(&p), K::JSON_TABLE).unwrap();
            assert!(find(&jt, inner).is_some(), "{text}\n{}", dump(&jt));
            if inner == K::SUBQUERY_EXPR {
                assert!(find(&jt, K::SELECT_STMT).is_some(), "{text}");
            }
        }
    }
}

/// A `"…"` path is a string without `ANSI_QUOTES` and an identifier with it (the lexer's, as the
/// server's): an error there, never read as a path.
#[test]
fn json_table_double_quoted_path_follows_ansi_quotes() {
    let text = r#"SELECT * FROM JSON_TABLE('[1]', "$[*]" COLUMNS (v INT PATH "$")) AS jt"#;
    accepts(text, S::Select);
    for ctx in [mysql(), mariadb()] {
        let ansi = with_modes(ctx, |m| m.ansi_quotes = true);
        rejects_in(text, ansi);
        assert!(has_error(&tolerant(text, ansi), E::UnsupportedFeature));
    }
}

/// `JSON_TABLE` needs MySQL 8.0.4 or MariaDB 10.6: a known older server is an error at it; an
/// unknown version reads it (a read either way, no flag).
#[test]
fn json_table_version_gate() {
    let text = "SELECT * FROM JSON_TABLE('[1]', '$[*]' COLUMNS (v INT PATH '$')) AS jt";
    for ctx in [
        my_at(8, 0, 4),
        my_at(8, 4, 0),
        maria_at(10, 6, 0),
        mysql(),
        mariadb(),
    ] {
        accepts_in(text, ctx, S::Select);
    }
    for ctx in [my_at(8, 0, 3), my_at(5, 7, 44), maria_at(10, 5, 99)] {
        rejects_in(text, ctx);
        assert!(has_error(&tolerant(text, ctx), E::VersionGate));
    }
}

/// The alias is required on both servers ("The alias is required"; MariaDB's
/// ER_JSON_TABLE_ALIAS_REQUIRED), and takes no column list.
#[test]
fn json_table_alias_is_required() {
    // ## m5-t16c (named exception; server evidence, Task 20's differential, CI run 46968950308):
    // the required alias is a check after the parse (MySQL 3667, MariaDB 4177 after reading the
    // whole statement), so the grammar reads a table function without one; a column list on the
    // alias stays an error.
    for text in [
        "SELECT * FROM JSON_TABLE('[1]', '$' COLUMNS (v INT PATH '$'))",
        "SELECT * FROM JSON_TABLE('[1]', '$' COLUMNS (v INT PATH '$')) WHERE v = 1",
        "SELECT * FROM JSON_TABLE('[1]', '$' COLUMNS (v INT PATH '$')) JOIN t ON TRUE",
    ] {
        accepts(text, S::Select);
    }
    rejects("SELECT * FROM JSON_TABLE('[1]', '$' COLUMNS (v INT PATH '$')) AS jt (x)");
}

/// A deterministic grammar-aware fuzz over JSON_TABLE's pieces (a fixed-seed xorshift;
/// `T16B_SEED`/`T16B_ITERS` override it). Every piece is tagged with the manuals' verdict, so
/// the fuzz is a model check: Strict accepts a text exactly when every piece is valid (never an
/// invalid one: no over-acceptance, and no valid one refused), every text parses losslessly, and
/// whatever Strict accepts is one `SELECT` statement holding no executable comment, whose every
/// `SELECT` word starts a `SELECT_CORE` node and every `JSON_TABLE` word a `JSON_TABLE` node
/// (no query or table function hides in a column list, a path or a default).
#[test]
fn fuzzed_json_tables_keep_strict_honest() {
    // (piece, valid); the valid ones first.
    const DOCS: &[(&str, bool)] = &[
        ("'[1]'", true),
        ("t.doc", true),
        ("(SELECT doc FROM u)", true),
        ("JSON_EXTRACT(t.doc, '$.a')", true),
        ("?", true),
        ("@d := '[]'", true),
        ("", false),
        ("'[1]' '[2]', '$'", false),
    ];
    const PATHS: &[(&str, bool)] = &[
        ("'$[*]'", true),
        ("\"$\"", true),
        // ## m5-t16d: MySQL's table path is a `text_literal` (Task 20's differential; MariaDB
        // answers 1064): valid as the table's path on MySQL only (`mysql_only`).
        ("'$' '[*]'", false),
        ("(SELECT '$')", false),
        ("N'$'", false),
        ("_utf8mb4'$'", false),
        ("@p", false),
        ("1", false),
        ("", false),
        ("'$' COLLATE utf8mb4_bin", false),
        // ## m5-t16b-fr1 (C1): the words after a value are never the value.
        ("COLUMNS", false),
        ("ON", false),
        ("COLUMNS(GET_LOCK('a', 1))", false),
    ];
    const TYPES: &[(&str, bool)] = &[
        ("INT", true),
        ("VARCHAR(10)", true),
        ("JSON", true),
        ("DECIMAL(5, 2)", true),
        ("INT UNSIGNED", true),
        ("CHAR(3) CHARACTER SET latin1", true),
        // ## m5-t16d: MySQL reads an `ENUM` column (Task 20's differential; MariaDB answers 1064):
        // valid on MySQL only (`mysql_only`).
        ("ENUM('a')", false),
        ("POINT", false),
        ("FOO", false),
        ("", false),
        ("VARCHAR", false),
    ];
    const RESPONSES: &[(&str, bool)] = &[
        ("", true),
        (" NULL ON EMPTY", true),
        (" ERROR ON ERROR", true),
        (" DEFAULT 'x' ON EMPTY", true),
        (" NULL ON EMPTY DEFAULT 'y' ON ERROR", true),
        // ## m5-t16c: either order reads on both servers, and so does a whole-number default
        // (Task 20's differential).
        (" NULL ON ERROR NULL ON EMPTY", true),
        (" DEFAULT 1 ON ERROR", true),
        (" DEFAULT -1 ON ERROR", false),
        (" DEFAULT (SELECT 1) ON EMPTY", false),
        (" ON EMPTY", false),
        (" NULL ON EMPTY;", false),
        (" /*!, b INT PATH '$' */", false),
        (" NULL ON EMPTY NULL ON EMPTY", false),
        (" DEFAULT COLUMNS ON EMPTY", false),
        (" DEFAULT ON ON ERROR", false),
    ];
    const TAILS: &[(&str, bool)] = &[
        (" AS jt", true),
        (" jt", true),
        (" AS jt WHERE v IN (SELECT 1)", true),
        (" AS jt JOIN u ON TRUE", true),
        // ## m5-t16c: the alias is checked after the parse (see `json_table_alias_is_required`).
        ("", true),
        (" AS jt (a)", false),
        (" AS jt; DROP TABLE t", false),
        (" AS 'jt'", false),
    ];
    struct Rng(u64);
    impl Rng {
        fn next(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
        /// A piece: three times in four a valid one.
        fn pick(&mut self, list: &[(&'static str, bool)], valid: &mut bool) -> &'static str {
            let n_valid = list.iter().take_while(|(_, v)| *v).count();
            let i = if self.next(4) != 0 {
                self.next(n_valid)
            } else {
                self.next(list.len())
            };
            *valid &= list[i].1;
            list[i].0
        }
    }
    let seed: u64 = std::env::var("T16B_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x16b0_5eed_0000_0001);
    let iters: usize = std::env::var("T16B_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3_000);
    // ## m5-t16d: the pieces valid on MySQL only, where the comment says (named exception;
    // server evidence, Task 20's differential, CI run 46968950308).
    let mysql_only =
        |piece: &str, mariadb: bool| !mariadb && (piece == "ENUM('a')" || piece == "'$' '[*]'");
    let mut rng = Rng(seed);
    let mut accepted = 0;
    for i in 0..iters {
        let mariadb_ctx = i % 2 == 1;
        let mut valid = true;
        let n_cols = 1 + rng.next(3);
        let mut cols: Vec<String> = Vec::new();
        for d in 0..n_cols {
            let col = match rng.next(6) {
                0 => "id FOR ORDINALITY".to_string(),
                1 => {
                    let mut ty_ok = true;
                    let ty = rng.pick(TYPES, &mut ty_ok);
                    valid &= ty_ok || mysql_only(ty, mariadb_ctx);
                    let path = rng.pick(PATHS, &mut valid);
                    // No response after EXISTS PATH on MariaDB; ## m5-t16c: MySQL reads one
                    // (Task 20's differential, CI run 46968950308).
                    let resp = rng.pick(&RESPONSES[..3], &mut valid);
                    valid &= resp.is_empty() || !mariadb_ctx;
                    format!("e {ty} EXISTS PATH {path}{resp}")
                }
                2 if d < 2 => {
                    let with_path = rng.next(2) == 0;
                    // `NESTED` without `PATH`: refused on both. ## m5-t20-fr4 (named exception;
                    // server evidence, Task 20's differential, CI run 46928437175: 1064 on MySQL
                    // 8.0.46 and 8.4.13; it was MySQL-only here).
                    valid &= with_path;
                    let path = rng.pick(PATHS, &mut valid);
                    format!(
                        "NESTED {}{path} COLUMNS (v INT PATH '$')",
                        if with_path { "PATH " } else { "" }
                    )
                }
                _ => {
                    let mut ty_ok = true;
                    let ty = rng.pick(TYPES, &mut ty_ok);
                    valid &= ty_ok || mysql_only(ty, mariadb_ctx);
                    let path = rng.pick(PATHS, &mut valid);
                    let resp = rng.pick(RESPONSES, &mut valid);
                    format!("c{} {ty} PATH {path}{resp}", rng.next(4))
                }
            };
            cols.push(col);
        }
        let doc = rng.pick(DOCS, &mut valid);
        let mut path_ok = true;
        let path = rng.pick(PATHS, &mut path_ok);
        valid &= path_ok || mysql_only(path, mariadb_ctx);
        let tail = rng.pick(TAILS, &mut valid);
        let text = format!(
            "SELECT * FROM JSON_TABLE({doc}, {path} COLUMNS ({})){tail}",
            cols.join(", ")
        );
        let ctx = if mariadb_ctx { mariadb() } else { mysql() };
        let p = tolerant(&text, ctx);
        assert_lossless(&p, &text);
        let s = strict(&text, ctx);
        let verdict = validate_strict(&s, &ctx);
        assert_eq!(
            verdict.is_ok(),
            valid,
            "{:?} {text}: {verdict:?} {:?}",
            ctx.id,
            p.errors
        );
        let Ok(kind) = verdict else {
            continue;
        };
        accepted += 1;
        assert_eq!(kind, S::Select, "{text}");
        let r = root(&s);
        assert_eq!(r.children().count(), 1, "{text}");
        for t in r.descendants_with_tokens().filter_map(|e| e.into_token()) {
            assert_ne!(t.kind(), K::EXECUTABLE_COMMENT, "{text}");
            if t.kind() == K::WORD && t.text().eq_ignore_ascii_case("SELECT") {
                assert_eq!(t.parent().unwrap().kind(), K::SELECT_CORE, "{text}");
            }
            if t.kind() == K::WORD && t.text().eq_ignore_ascii_case("JSON_TABLE") {
                assert_eq!(t.parent().unwrap().kind(), K::JSON_TABLE, "{text}");
            }
            assert!(
                !(t.kind() == K::WORD && t.text().eq_ignore_ascii_case("DROP")),
                "{text}: a DROP inside an accepted SELECT"
            );
        }
    }
    println!("HV-FACT m5-t16b fuzzed_json_tables={iters} strict_accepted={accepted}");
    assert!(accepted > iters / 20, "{accepted}/{iters}");
}

// ---------------------------------------------------------------- SHOW

/// `SHOW COUNT(*) WARNINGS | ERRORS` (both servers) and MariaDB's `SHOW AUTHORS | CONTRIBUTORS |
/// LOCALES` are `SHOW_STMT`s whose form `show_kind` answers.
#[test]
fn new_show_forms_have_kinds() {
    for (text, kind) in [
        ("SHOW COUNT(*) WARNINGS", ShowKind::WarningCount),
        ("SHOW COUNT(*) ERRORS", ShowKind::ErrorCount),
        ("show Count( * ) Warnings", ShowKind::WarningCount),
    ] {
        accepts(text, S::Show);
        for ctx in [mysql(), mariadb()] {
            let n = stmt(text, ctx);
            assert_eq!(n.kind(), K::SHOW_STMT, "{text}");
            assert!(find(&n, K::SHOW_COUNT).is_some(), "{}", dump(&n));
            assert_eq!(show_kind(&n), Some(kind), "{text}");
        }
    }
    for (text, kind) in [
        ("SHOW AUTHORS", ShowKind::Authors),
        ("SHOW CONTRIBUTORS", ShowKind::Contributors),
    ] {
        accepts_in(text, mariadb(), S::Show);
        accepts_in(text, maria_at(10, 6, 0), S::Show);
        assert_eq!(show_kind(&stmt(text, mariadb())), Some(kind), "{text}");
        rejects_in(text, mysql());
        rejects_in(text, my_at(8, 4, 0));
        assert!(has_error(&tolerant(text, mysql()), E::UnsupportedFeature));
    }
    // ## m5-t20-fr4 (named exception; server evidence, Task 20's differential, CI run 46928437175): `SHOW LOCALES` is refused on every server
    // (MariaDB answers 1064 without the LOCALES plugin); the form still answers its kind.
    for ctx in [mariadb(), maria_at(10, 6, 0), mysql(), my_at(8, 4, 0)] {
        rejects_in("SHOW LOCALES", ctx);
    }
    assert_eq!(
        show_kind(&stmt("SHOW LOCALES", mariadb())),
        Some(ShowKind::Locales)
    );
    // `COUNT` must touch its `(` (the server reads `COUNT` as a function word only then;
    // IGNORE_SPACE is not modelled: fail closed).
    for text in [
        "SHOW COUNT (*) WARNINGS",
        "SHOW COUNT/**/(*) ERRORS",
        "SHOW COUNT\n(*) WARNINGS",
    ] {
        rejects(text);
    }
}

/// MariaDB's `sql_mode=ORACLE` keeps answering `UNKNOWN_STMT` for these forms too.
#[test]
fn new_show_forms_under_oracle_mode_are_unsupported() {
    let ctx = with_modes(mariadb(), |m| m.mariadb_oracle_mode = true);
    for text in [
        "SHOW COUNT(*) WARNINGS",
        "SHOW AUTHORS",
        "SELECT * FROM JSON_TABLE('[1]', '$' COLUMNS (v INT PATH '$')) AS jt",
    ] {
        rejects_in(text, ctx);
    }
}

// ---------------------------------------------------------------- stack (R-M5-25, R-M5-65)

/// The address of a local in the caller's frame (the stack grows down on every target).
#[inline(always)]
fn stack_here() -> usize {
    let x = 0u8;
    std::hint::black_box(&raw const x).addr()
}

struct Shape {
    name: &'static str,
    head: &'static str,
    open: &'static str,
    middle: &'static str,
    close: &'static str,
    tail: &'static str,
    nests: usize,
}

fn shapes() -> Vec<Shape> {
    vec![
        Shape {
            name: "mysql-json-table-nested-columns",
            head: "SELECT * FROM JSON_TABLE('[]', '$' COLUMNS (",
            open: "NESTED PATH '$' COLUMNS (",
            middle: "v INT PATH '$' DEFAULT 'x' ON EMPTY",
            close: ")",
            tail: ")) AS jt",
            nests: 1,
        },
        Shape {
            name: "mysql-json-table-in-its-document",
            head: "SELECT * FROM JSON_TABLE(",
            open: "(SELECT j FROM JSON_TABLE(",
            middle: "'[]'",
            close: ", '$' COLUMNS (j INT PATH '$')) AS jt)",
            tail: ", '$' COLUMNS (j INT PATH '$')) AS jt",
            nests: 3,
        },
        Shape {
            name: "mysql-json-table-ladder-in-its-document",
            head: "SELECT * FROM JSON_TABLE(",
            // (MySQL's `LIKE` takes a `simple_expr`: `LIKE h | i` is a syntax error, so the
            // ladder leaves `LIKE` out to stay valid.)
            open: "(SELECT j FROM JSON_TABLE(a OR b XOR c AND d = e BETWEEN f AND g | i & j << k + l * m ^ ",
            middle: "1",
            close: ", '$' COLUMNS (j INT PATH '$')) AS jt)",
            tail: ", '$' COLUMNS (j INT PATH '$')) AS jt",
            nests: 3,
        },
    ]
}

fn shape_text(s: &Shape, units: usize) -> String {
    format!(
        "{}{}{}{}{}",
        s.head,
        s.open.repeat(units),
        s.middle,
        s.close.repeat(units),
        s.tail
    )
}

/// At exactly `Limits::EDITOR.max_depth` depth units a JSON_TABLE shape uses at most half the
/// parser stack from the pool job's entry, leaves at least 512 KiB under the stack guard's
/// budget, and two units more is `TooDeep` from the depth guard (never the stack guard).
#[test]
fn json_table_shapes_fit_half_the_parser_stack() {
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
                let p = parse_statement(&text, &mysql(), ParseMode::Tolerant, Limits::EDITOR);
                let used = last_parse_stack();
                assert!(used.entry <= entry);
                let aborted = root(&p).children().any(|c| c.kind() == K::ERROR);
                (
                    p.limits_hit,
                    p.errors.is_empty(),
                    aborted,
                    entry - used.deepest,
                    used.bytes(),
                )
            })
            .unwrap()
        };
        let small = tolerant(&shape_text(&s, 2), mysql());
        assert!(
            small.errors.is_empty(),
            "{}: the shape is valid: {:?}\n{}",
            s.name,
            small.errors,
            shape_text(&s, 2)
        );
        let (_, clean, _, _, _) = measure(100 / s.nests);
        assert!(clean, "{}: the shape is valid", s.name);
        let (_, _, aborted, from_job, at_max) = measure(units_at_max);
        assert!(!aborted, "{}: the stack guard stopped the parse", s.name);
        assert!(
            from_job <= PARSER_STACK_BYTES / 2,
            "{}: a max-depth parse used {from_job} bytes of the {PARSER_STACK_BYTES}-byte stack",
            s.name
        );
        assert!(
            at_max + (512 << 10) <= STACK_BUDGET,
            "{}: {at_max} bytes at max depth leave less than 512 KiB under {STACK_BUDGET}",
            s.name
        );
        let (hit, _, aborted, _, _) = measure(units_at_max + 2);
        assert_eq!(hit, Some(LimitKind::TooDeep), "{}", s.name);
        assert!(!aborted, "{}: the stack guard, not the depth guard", s.name);
        let (_, _, _, _, at_100) = measure(100 / s.nests);
        let per_unit = (at_max - at_100) / (units_at_max - 100 / s.nests);
        println!(
            "HV-FACT m5-t16b {profile} {} nests_per_unit={} bytes_per_unit={per_unit} \
             bytes_at_max_depth={at_max} from_job={from_job}",
            s.name, s.nests
        );
    }
}

/// 10,000 units of each shape: `TooDeep` from the depth guard (never a crash), lossless, and
/// Strict rejects.
#[test]
fn deep_json_table_shapes_are_too_deep_not_a_crash() {
    for s in shapes() {
        let text = shape_text(&s, 10_000);
        let p = tolerant(&text, mysql());
        assert_eq!(p.limits_hit, Some(LimitKind::TooDeep), "{}", s.name);
        assert_lossless(&p, &text);
        assert!(
            !root(&p).children().any(|c| c.kind() == K::ERROR),
            "{}: the stack guard stopped the parse",
            s.name
        );
        let st = strict(&text, mysql());
        assert!(validate_strict(&st, &mysql()).is_err(), "{}", s.name);
    }
}
