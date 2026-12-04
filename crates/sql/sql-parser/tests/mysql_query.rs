//! M5 Task 15: the MySQL/MariaDB query and DML grammar (SQL-PARSE-02 MySQL, P3; alg/11's
//! per-dialect matrix: "SELECT incl. `STRAIGHT_JOIN`, `INTO @v/OUTFILE`, `LOCK IN SHARE MODE`,
//! hints" and "INSERT/REPLACE/UPDATE/DELETE multi-table, ON DUPLICATE KEY"), as goldens
//! (`tests/golden/mysql/{query,dml}/*.txt`: the construct, the kind, an optional dialect and
//! server version, the statement and its tree's text dump with hint comments shown;
//! `HACIVAT_BLESS=1` rewrites the trees, which a reviewer then reads), as the plan's cases, and
//! as the review probes (`tests/golden/mysql/probes.txt`: what Strict accepts and rejects,
//! each verdict Inferred from the vendor manuals until Task 20's server differential).
//!
//! No MySQL or MariaDB parser runs here (Docker is not used locally): every verdict is the
//! manuals' grammar as ADR 0010 `## m5-t15` lists it.

#[path = "support/core.rs"]
mod core;

use std::path::{Path, PathBuf};

use core::*;
use rowan::WalkEvent;
use sql_dialect::{DialectCtx, DialectId, LexModes, ServerVersion};
use sql_parser::limits::{STACK_BUDGET, last_parse_stack};
use sql_parser::mysql_hints::{HintError, SetVar, optimizer_hints};
use sql_parser::pool::{PARSER_STACK_BYTES, ParsePool};
use sql_parser::{
    Fragment, LimitKind, Limits, ParseErrorCode as E, ParseMode, StrictParseError, parse_statement,
    validate_fragment, validate_strict,
};
use sql_syntax::ast::{AstNode, DeleteStmt, SourceFile, Stmt, UpdateStmt};
use sql_syntax::{NodeOrToken, StmtKind, SyntaxKind as K, SyntaxNode, meets_requirements};

/// The address of a local in the caller's frame (the stack grows down on every target).
#[inline(always)]
fn stack_here() -> usize {
    let x = 0u8;
    std::hint::black_box(&raw const x).addr()
}

// ---------------------------------------------------------------- helpers

fn my_at(major: u16, minor: u16, patch: u16) -> DialectCtx {
    DialectCtx::new(
        DialectId::MySql,
        Some(ServerVersion::new(major, minor, patch)),
    )
}

fn maria_at(major: u16, minor: u16, patch: u16) -> DialectCtx {
    DialectCtx::new(
        DialectId::MariaDb,
        Some(ServerVersion::new(major, minor, patch)),
    )
}

fn with_modes(ctx: DialectCtx, f: impl FnOnce(&mut LexModes)) -> DialectCtx {
    let mut modes = ctx.modes;
    f(&mut modes);
    DialectCtx { modes, ..ctx }
}

/// The statement node of a one-statement parse.
fn stmt(text: &str, ctx: DialectCtx) -> SyntaxNode {
    root(&tolerant(text, ctx)).first_child().unwrap()
}

/// Clean in Tolerant mode, accepted by Strict as `kind`, every node meeting its rule.
fn accepts_in(text: &str, ctx: DialectCtx, kind: StmtKind) {
    let p = tolerant(text, ctx);
    assert_lossless(&p, text);
    assert!(
        p.errors.is_empty() && p.classifier_unsupported.is_empty(),
        "{:?} {text}: {:?} {:?}\n{}",
        ctx.id,
        p.errors,
        p.classifier_unsupported,
        dump(&root(&p))
    );
    let s = strict(text, ctx);
    assert_eq!(
        validate_strict(&s, &ctx),
        Ok(kind),
        "{:?} {text}\n{}",
        ctx.id,
        dump(&root(&s))
    );
    for n in root(&s).descendants() {
        assert!(meets_requirements(&n), "{text}: {:?}", n.kind());
    }
}

/// Accepted on MySQL and MariaDB (unknown versions).
fn accepts(text: &str, kind: StmtKind) {
    accepts_in(text, mysql(), kind);
    accepts_in(text, mariadb(), kind);
}

/// Tolerant reports an error or a classifier-unsupported range (lossless), and Strict rejects.
fn rejects_in(text: &str, ctx: DialectCtx) {
    let p = tolerant(text, ctx);
    assert_lossless(&p, text);
    assert!(
        !p.errors.is_empty() || !p.classifier_unsupported.is_empty(),
        "{:?} {text}: no error\n{}",
        ctx.id,
        dump(&root(&p))
    );
    let s = strict(text, ctx);
    assert!(
        validate_strict(&s, &ctx).is_err(),
        "{:?} {text}: Strict accepted\n{}",
        ctx.id,
        dump(&root(&s))
    );
}

fn rejects(text: &str) {
    rejects_in(text, mysql());
    rejects_in(text, mariadb());
}

/// The tree dump of the goldens: `dump`'s, plus the hint comments (trivia `dump` leaves out).
fn hint_dump(n: &SyntaxNode) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for e in n.preorder_with_tokens() {
        match e {
            WalkEvent::Enter(NodeOrToken::Node(n)) => {
                out.push_str(&format!("{}{:?}\n", "  ".repeat(depth), n.kind()));
                depth += 1;
            }
            WalkEvent::Enter(NodeOrToken::Token(t)) => {
                if !t.kind().is_trivia() || t.kind() == K::HINT_COMMENT {
                    out.push_str(&format!(
                        "{}{:?} {:?}\n",
                        "  ".repeat(depth),
                        t.kind(),
                        t.text()
                    ));
                }
            }
            WalkEvent::Leave(NodeOrToken::Node(_)) => depth -= 1,
            WalkEvent::Leave(NodeOrToken::Token(_)) => {}
        }
    }
    out
}

fn kind_named(name: &str) -> StmtKind {
    *StmtKind::ALL
        .iter()
        .find(|k| format!("{k:?}") == name)
        .unwrap_or_else(|| panic!("no StmtKind {name}"))
}

// ---------------------------------------------------------------- goldens

/// One golden: `-- construct: …`, `-- kind: …`, an optional `-- dialect: mariadb`, an optional
/// `-- version: M.m.p`, the statement, `----`, the tree dump.
struct Golden {
    path: PathBuf,
    construct: String,
    kind: String,
    mariadb: bool,
    version: Option<ServerVersion>,
    sql: String,
    tree: String,
}

impl Golden {
    fn ctx(&self) -> DialectCtx {
        let id = if self.mariadb {
            DialectId::MariaDb
        } else {
            DialectId::MySql
        };
        DialectCtx::new(id, self.version)
    }
}

fn golden_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/mysql")
}

fn goldens() -> Vec<Golden> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for dir in ["query", "dml"] {
        for e in std::fs::read_dir(golden_root().join(dir)).unwrap() {
            let path = e.unwrap().path();
            if path.extension().is_some_and(|x| x == "txt") {
                paths.push(path);
            }
        }
    }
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
            let mariadb = lines.peek().is_some_and(|l| *l == "-- dialect: mariadb");
            if mariadb {
                lines.next();
            }
            let version = lines
                .peek()
                .and_then(|l| l.strip_prefix("-- version: "))
                .map(|v| {
                    let n: Vec<u16> = v.split('.').map(|x| x.parse().unwrap()).collect();
                    ServerVersion::new(n[0], n[1], n[2])
                });
            if version.is_some() {
                lines.next();
            }
            let sql = lines.collect::<Vec<_>>().join("\n");
            Golden {
                path,
                construct,
                kind,
                mariadb,
                version,
                sql,
                tree: tree.to_string(),
            }
        })
        .collect()
}

#[test]
fn mysql_goldens_match_their_trees() {
    let bless = std::env::var("HACIVAT_BLESS").is_ok();
    let all = goldens();
    assert!(all.len() >= 40, "{} goldens", all.len());
    for g in all {
        accepts_in(&g.sql, g.ctx(), kind_named(&g.kind));
        let tree = hint_dump(&root(&tolerant(&g.sql, g.ctx())));
        if bless {
            let dialect = if g.mariadb {
                "-- dialect: mariadb\n"
            } else {
                ""
            };
            let version = g
                .version
                .map(|v| format!("-- version: {}.{}.{}\n", v.major, v.minor, v.patch))
                .unwrap_or_default();
            let text = format!(
                "-- construct: {}\n-- kind: {}\n{dialect}{version}{}\n----\n{tree}",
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

/// alg/11 PARSE-02's per-dialect matrix (MySQL/MariaDB DQL and DML) and the rest of Task 15's
/// scope: each construct has a golden.
#[test]
fn every_alg11_mysql_construct_has_a_golden() {
    let constructs: Vec<String> = goldens().into_iter().map(|g| g.construct).collect();
    for c in [
        // DQL
        "SELECT options",
        "STRAIGHT_JOIN",
        "index hints",
        "optimizer hint",
        "INTO @v",
        "INTO OUTFILE",
        "INTO DUMPFILE",
        "FOR UPDATE",
        "FOR SHARE",
        "LOCK IN SHARE MODE",
        "WITH ROLLUP",
        "LIMIT m, n",
        "comma join below JOIN",
        "outer and natural joins",
        "derived table",
        "LATERAL",
        "WITH RECURSIVE",
        "set operations",
        "VALUES ROW",
        "TABLE",
        "window",
        "FROM DUAL",
        "PARTITION",
        "string alias",
        // expressions
        "assignment :=",
        "MySQL operators",
        "SOUNDS LIKE and MEMBER OF",
        "REGEXP",
        "BINARY and INTERVAL",
        "introducer and COLLATE",
        "variables",
        "JSON path operators",
        "special forms",
        "GROUP_CONCAT",
        "MATCH AGAINST",
        "CAST types",
        // DML
        "INSERT VALUES",
        "INSERT without INTO",
        "INSERT SET",
        "INSERT SELECT",
        "INSERT IGNORE",
        "REPLACE",
        "ON DUPLICATE KEY UPDATE",
        "row alias",
        "UPDATE ORDER BY LIMIT",
        "multi-table UPDATE",
        "DELETE ORDER BY LIMIT",
        "multi-table DELETE",
        "DELETE USING",
        "WITH before UPDATE",
        // MariaDB
        "MariaDB RETURNING",
        "MariaDB DELETE RETURNING",
        "NEXT VALUE FOR",
        "MariaDB VALUES",
        "MariaDB OFFSET FETCH",
    ] {
        assert!(
            constructs.iter().any(|x| x == c),
            "no golden for {c}: {constructs:?}"
        );
    }
}

// ---------------------------------------------------------------- the plan's cases

/// alg/12 RES-01's matrix: a comma binds looser than `JOIN`. In `a, b JOIN c ON a.x` the join
/// holds `b` and `c` only, so its `ON` cannot see `a` (the resolver's error, Task 21; the
/// server's "Unknown column 'a.x' in 'on clause'"). The tree is the evidence: `a` is a FROM
/// item of its own, outside the `JOIN_EXPR` whose `ON_CONSTRAINT` names it.
#[test]
fn comma_join_binds_looser_than_join() {
    let text = "SELECT * FROM a, b JOIN c ON a.x = c.x";
    accepts(text, StmtKind::Select);
    let s = stmt(text, mysql());
    let from = find(&s, K::FROM_CLAUSE).unwrap();
    let items: Vec<SyntaxNode> = from.children().collect();
    assert_eq!(
        items.iter().map(|n| n.kind()).collect::<Vec<_>>(),
        [K::TABLE_REF, K::JOIN_EXPR]
    );
    assert_eq!(compact(&items[0]), "a");
    let join = &items[1];
    let operands: Vec<String> = join
        .children()
        .filter(|c| c.kind() == K::TABLE_REF)
        .map(|c| compact(&c))
        .collect();
    assert_eq!(operands, ["b", "c"]);
    let on = find(join, K::ON_CONSTRAINT).unwrap();
    assert_eq!(compact(&on), "ON a.x = c.x");
    // The ON's scope is the join's operands: `a` is not among them.
    assert!(!operands.contains(&"a".to_string()));
    // Parenthesised, the comma list is not read (MySQL's `(a, b) JOIN c`): fail closed.
    rejects("SELECT * FROM (a, b) JOIN c ON a.x = c.x");
    // Left-deep joins: `a JOIN b ON … JOIN c ON …` is `(a JOIN b) JOIN c`.
    let s = stmt(
        "SELECT * FROM a JOIN b ON a.x = b.x JOIN c ON b.y = c.y",
        mysql(),
    );
    let outer = find(&s, K::JOIN_EXPR).unwrap();
    assert_eq!(outer.first_child().unwrap().kind(), K::JOIN_EXPR);
}

/// `ANSI_QUOTES` (from `LexModes`, the session's `sql_mode`) decides `"…"`: a string without
/// it, an identifier with it.
#[test]
fn ansi_quotes_switches_double_quote_meaning() {
    let text = "SELECT \"a\" FROM t WHERE \"b\" = 'c'";
    let plain = stmt(text, mysql());
    let target = find(&plain, K::TARGET).unwrap();
    assert_eq!(target.first_child().unwrap().kind(), K::LITERAL);
    accepts(text, StmtKind::Select);
    for base in [mysql(), mariadb()] {
        let ansi = with_modes(base, |m| m.ansi_quotes = true);
        accepts_in(text, ansi, StmtKind::Select);
        let s = stmt(text, ansi);
        let target = find(&s, K::TARGET).unwrap();
        assert_eq!(target.first_child().unwrap().kind(), K::COLUMN_REF);
        let wh = find(&s, K::WHERE_CLAUSE).unwrap();
        assert_eq!(
            find(&wh, K::COLUMN_REF).map(|c| compact(&c)).as_deref(),
            Some("\"b\"")
        );
    }
    // A string alias without ANSI_QUOTES, an identifier alias with it.
    let alias = "SELECT a \"x\" FROM t";
    let s = stmt(alias, mysql());
    let a = find(&s, K::ALIAS).unwrap();
    assert!(a.children_with_tokens().any(|e| e.kind() == K::STRING));
    let ansi = with_modes(mysql(), |m| m.ansi_quotes = true);
    let s = stmt(alias, ansi);
    assert!(find(&find(&s, K::ALIAS).unwrap(), K::NAME).is_some());
    // INTO OUTFILE needs a string: under ANSI_QUOTES `"f"` is a name (an error).
    accepts_in(
        "SELECT a FROM t INTO OUTFILE \"/tmp/f\"",
        mysql(),
        StmtKind::Select,
    );
    rejects_in("SELECT a FROM t INTO OUTFILE \"/tmp/f\"", ansi);
}

/// The row alias `AS new [(…)]` of `INSERT … VALUES|SET … ON DUPLICATE KEY UPDATE` is MySQL
/// 8.0.19's: a known older server is `VersionGate` (R-M5-88) at `AS`; an unknown version reads it
/// and marks it classifier-unsupported (Strict rejects); MariaDB has none.
#[test]
fn on_duplicate_key_row_alias_from_8_0_19() {
    let text = "INSERT INTO t (a, b) VALUES (1, 2) AS new ON DUPLICATE KEY UPDATE b = new.b";
    accepts_in(text, my_at(8, 0, 19), StmtKind::Insert);
    accepts_in(text, my_at(8, 4, 0), StmtKind::Insert);
    let s = stmt(text, my_at(8, 0, 19));
    let alias = find(&s, K::ROW_ALIAS).unwrap();
    assert_eq!(compact(&alias), "AS new");
    assert!(find(&s, K::ON_DUPLICATE_KEY_CLAUSE).is_some());
    // 8.0.18: an error at AS.
    let p = tolerant(text, my_at(8, 0, 18));
    assert_eq!(error_text(&p, text, E::VersionGate).as_deref(), Some("AS"));
    assert!(validate_strict(&strict(text, my_at(8, 0, 18)), &my_at(8, 0, 18)).is_err());
    // Unknown version: read, marked, rejected by Strict.
    let p = tolerant(text, mysql());
    assert!(p.errors.is_empty(), "{:?}", p.errors);
    assert_eq!(p.classifier_unsupported.len(), 1);
    assert!(matches!(
        validate_strict(&strict(text, mysql()), &mysql()),
        Err(StrictParseError::ClassifierUnsupported { .. })
    ));
    // The column list form and the SET form.
    accepts_in(
        "INSERT INTO t SET a = 1, b = 2 AS n (x, y) ON DUPLICATE KEY UPDATE b = n.y + x",
        my_at(8, 0, 19),
        StmtKind::Insert,
    );
    // MariaDB: no row alias at any version.
    rejects_in(text, maria_at(11, 4, 0));
    // Never after a query source.
    rejects_in(
        "INSERT INTO t SELECT 1 FROM u AS new ON DUPLICATE KEY UPDATE b = 1 AS x",
        my_at(8, 4, 0),
    );
    // VALUES(col) is the older spelling; no version needed.
    accepts(
        "INSERT INTO t (a, b) VALUES (1, 2) ON DUPLICATE KEY UPDATE b = VALUES(b) + 1",
        StmtKind::Insert,
    );
    // REPLACE has no ON DUPLICATE KEY UPDATE.
    rejects("REPLACE INTO t VALUES (1) ON DUPLICATE KEY UPDATE a = 2");
}

/// `RETURNING` on `INSERT`/`REPLACE` (MariaDB 10.5+) and on one-table `DELETE` (10.0.5+); MySQL
/// has none; an unknown MariaDB version marks it classifier-unsupported.
#[test]
fn mariadb_returning_only_on_mariadb() {
    for (text, kind) in [
        (
            "INSERT INTO t (a) VALUES (1) RETURNING id, a AS x",
            StmtKind::Insert,
        ),
        ("REPLACE INTO t VALUES (1) RETURNING *", StmtKind::Replace),
        (
            "INSERT INTO t SELECT * FROM u RETURNING t.*",
            StmtKind::Insert,
        ),
        ("DELETE FROM t WHERE a = 1 RETURNING a, b", StmtKind::Delete),
    ] {
        accepts_in(text, maria_at(10, 6, 0), kind);
        accepts_in(text, maria_at(11, 4, 0), kind);
        let s = stmt(text, maria_at(11, 4, 0));
        assert!(find(&s, K::RETURNING_CLAUSE).is_some(), "{text}");
        // MySQL: an error at RETURNING.
        let p = tolerant(text, my_at(8, 4, 0));
        assert_eq!(
            error_text(&p, text, E::UnsupportedFeature).as_deref(),
            Some("RETURNING"),
            "{text}"
        );
        rejects_in(text, mysql());
        // MariaDB at an unknown version: marked.
        let p = tolerant(text, mariadb());
        assert!(
            p.errors.is_empty() && !p.classifier_unsupported.is_empty(),
            "{text}"
        );
        assert!(matches!(
            validate_strict(&strict(text, mariadb()), &mariadb()),
            Err(StrictParseError::ClassifierUnsupported { .. })
        ));
    }
    // INSERT RETURNING before 10.5.
    rejects_in("INSERT INTO t VALUES (1) RETURNING a", maria_at(10, 4, 0));
    accepts_in(
        "DELETE FROM t RETURNING a",
        maria_at(10, 4, 0),
        StmtKind::Delete,
    );
    // Not on UPDATE, not on a multi-table DELETE.
    rejects_in("UPDATE t SET a = 1 RETURNING a", maria_at(11, 4, 0));
    rejects_in(
        "DELETE t FROM t JOIN u ON t.a = u.a RETURNING t.a",
        maria_at(11, 4, 0),
    );
}

/// MariaDB's system-versioned tables: `FOR SYSTEM_TIME …` after a table name is read (the tree
/// shows it) and marked classifier-unsupported, so the classifier denies (P-M3b-8). MySQL has
/// no system versioning (an error).
#[test]
fn system_time_is_classifier_unsupported() {
    for text in [
        "SELECT * FROM t FOR SYSTEM_TIME AS OF TIMESTAMP '2024-01-01 00:00:00'",
        "SELECT * FROM t FOR SYSTEM_TIME ALL WHERE a = 1",
        "SELECT * FROM t FOR SYSTEM_TIME BETWEEN '2024-01-01' AND NOW() AS h",
        "SELECT * FROM t FOR SYSTEM_TIME FROM '2024-01-01' TO '2025-01-01' JOIN u ON t.a = u.a",
    ] {
        let p = tolerant(text, maria_at(11, 4, 0));
        assert_lossless(&p, text);
        assert!(p.errors.is_empty(), "{text}: {:?}", p.errors);
        assert_eq!(p.classifier_unsupported.len(), 1, "{text}");
        let s = root(&p);
        let st = find(&s, K::SYSTEM_TIME_CLAUSE).unwrap();
        assert!(compact(&st).starts_with("FOR SYSTEM_TIME"), "{text}");
        assert_eq!(
            find(&s, K::TABLE_REF).map(|t| t.children().any(|c| c == st)),
            Some(true)
        );
        let ctx = maria_at(11, 4, 0);
        assert!(matches!(
            validate_strict(&strict(text, ctx), &ctx),
            Err(StrictParseError::ClassifierUnsupported { .. })
        ));
        rejects_in(text, my_at(8, 4, 0));
    }
    // DELETE HISTORY (system-versioned history) is not read on MariaDB.
    rejects_in("DELETE HISTORY FROM t", maria_at(11, 4, 0));
}

/// Optimizer hints (`/*+ … */`) are trivia right after their keyword, in that keyword's node
/// (`SELECT_CORE`, `INSERT_STMT`, `UPDATE_STMT`, `DELETE_STMT`), and readable from the tree.
#[test]
fn hints_stay_attached_to_their_keyword() {
    for (text, node, keyword) in [
        (
            "SELECT /*+ MAX_EXECUTION_TIME(1000) */ a FROM t",
            K::SELECT_CORE,
            "SELECT",
        ),
        (
            "INSERT /*+ SET_VAR(foreign_key_checks = OFF) */ INTO t VALUES (1)",
            K::INSERT_STMT,
            "INSERT",
        ),
        (
            "REPLACE\n  /*+ SET_VAR(unique_checks=0) */ INTO t VALUES (1)",
            K::INSERT_STMT,
            "REPLACE",
        ),
        (
            "UPDATE /*+ NO_INDEX(t i) */ t SET a = 1",
            K::UPDATE_STMT,
            "UPDATE",
        ),
        (
            "DELETE /*+ SET_VAR(sql_mode = '') */ FROM t WHERE a = 1",
            K::DELETE_STMT,
            "DELETE",
        ),
        (
            "SELECT a FROM t WHERE a IN (SELECT /*+ NO_SEMIJOIN() */ b FROM u)",
            K::SELECT_CORE,
            "SELECT",
        ),
        (
            "WITH x AS (SELECT 1) UPDATE /*+ BKA(t) */ t SET a = 1",
            K::UPDATE_STMT,
            "UPDATE",
        ),
    ] {
        for ctx in [mysql(), mariadb()] {
            // MariaDB's WITH precedes a query only.
            if text.starts_with("WITH") && ctx.id == DialectId::MariaDb {
                continue;
            }
            accepts_in(
                text,
                ctx,
                match node {
                    K::INSERT_STMT if keyword == "REPLACE" => StmtKind::Replace,
                    K::INSERT_STMT => StmtKind::Insert,
                    K::UPDATE_STMT => StmtKind::Update,
                    K::DELETE_STMT => StmtKind::Delete,
                    _ => StmtKind::Select,
                },
            );
            let r = root(&tolerant(text, ctx));
            let hints = optimizer_hints(&r);
            assert_eq!(hints.len(), 1, "{text}");
            let h = &hints[0];
            let kw = h.keyword.as_ref().expect("attached");
            assert!(kw.text().eq_ignore_ascii_case(keyword), "{text}");
            // The same node, the hint right after its keyword (only whitespace between).
            assert_eq!(h.token.parent().map(|n| n.kind()), Some(node), "{text}");
            assert_eq!(kw.parent(), h.token.parent(), "{text}");
            let mut next = kw.next_sibling_or_token();
            while let Some(NodeOrToken::Token(t)) = &next
                && matches!(t.kind(), K::WHITESPACE | K::NEWLINE)
            {
                next = t.next_sibling_or_token();
            }
            assert_eq!(
                next.and_then(|e| e.into_token()),
                Some(h.token.clone()),
                "{text}"
            );
        }
    }
    // Elsewhere a hint comment is not attached (the server reads it as a comment).
    let r = root(&tolerant("SELECT a /*+ BKA(t) */ FROM t", mysql()));
    let hints = optimizer_hints(&r);
    assert_eq!(hints.len(), 1);
    assert!(hints[0].keyword.is_none());
    // A comment before the hint detaches it (the server skips whitespace only).
    let r = root(&tolerant("SELECT /* c */ /*+ BKA(t) */ a FROM t", mysql()));
    assert!(optimizer_hints(&r)[0].keyword.is_none());
}

/// ## m5-t15-fr1 (review I1): MySQL's hint scanner escapes only a doubled quote, never a
/// backslash; a reader that took `\` as an escape saw a quote end elsewhere and hid a SET_VAR
/// (`Ok([])`). A body with a backslash anywhere is now `Unreadable`, whatever the quotes.
#[test]
fn hint_reader_never_hides_a_set_var_behind_a_backslash() {
    for text in [
        "DELETE /*+ QB_NAME(\"\\\") SET_VAR(foreign_key_checks=OFF) QB_NAME(\\\"\") */ FROM parent",
        "DELETE /*+ QB_NAME('\\') SET_VAR(foreign_key_checks=OFF) QB_NAME(\\'') */ FROM parent",
        "INSERT /*+ BKA('\\') SET_VAR(unique_checks=0) BKA('\\'') */ INTO t VALUES (1)",
        "UPDATE /*+ SET_VAR(sql_mode='\\\\') */ t SET a = 1",
        "SELECT /*+ \\ */ 1",
    ] {
        for ctx in [mysql(), mariadb()] {
            let r = root(&tolerant(text, ctx));
            let hints = optimizer_hints(&r);
            assert_eq!(hints.len(), 1, "{text}");
            assert!(
                matches!(hints[0].set_vars(), Err(HintError::Unreadable { .. })),
                "{text}: {:?}",
                hints[0].set_vars()
            );
            assert!(matches!(
                hints[0].items(),
                Err(HintError::Unreadable { .. })
            ));
        }
    }
    // Doubled quotes are the scanner's only escape, and stay readable.
    let r = root(&tolerant(
        "INSERT /*+ QB_NAME(\"a\"\"b\") SET_VAR(sql_mode='A''B') */ INTO t VALUES (1)",
        mysql(),
    ));
    assert_eq!(
        optimizer_hints(&r)[0].set_vars().unwrap(),
        [SetVar {
            variable: "sql_mode".into(),
            value: "'A''B'".into()
        }]
    );
}

/// ## m5-t15-fr1 (review minors): the UPDATE single-table form is read from the parsed items, so
/// a partition list or an index hint never hides a second table or a join. ## m5-t16c (server
/// evidence, Task 20's differential, CI run 46968950308): a multi-table UPDATE takes `ORDER BY`
/// and `LIMIT` in the servers' grammar (refused after the parse), and on MySQL a statement that
/// starts with `VALUES` or `TABLE` takes the trailing `INTO`.
#[test]
fn update_order_limit_and_table_into_follow_the_parsed_shape() {
    for text in [
        "UPDATE t PARTITION (p0), u SET t.a = 1 LIMIT 1",
        "UPDATE t USE INDEX (i), u SET t.a = 1 ORDER BY t.a LIMIT 1",
        "UPDATE t x USE INDEX (i), u SET x.a = 1 LIMIT 1",
        "UPDATE t AS x FORCE INDEX (i) JOIN u ON x.a = u.a SET x.a = 1 LIMIT 1",
    ] {
        accepts(text, StmtKind::Update);
    }
    accepts("UPDATE (t) SET a = 1 LIMIT 1", StmtKind::Update);
    for text in [
        "UPDATE t PARTITION (p0) SET t.a = 1 ORDER BY a LIMIT 1",
        "UPDATE t AS x FORCE INDEX (i) SET x.a = 1 LIMIT 1",
        "UPDATE db.t USE INDEX FOR ORDER BY (i) SET a = 1 ORDER BY a LIMIT 1",
    ] {
        accepts(text, StmtKind::Update);
    }
    for text in [
        "TABLE t INTO @x",
        "TABLE t ORDER BY a INTO @x",
        "TABLE t LIMIT 1 INTO @x",
        "VALUES ROW(1) INTO @x",
        "VALUES ROW(1) ORDER BY 1 INTO @x",
    ] {
        accepts_in(text, mysql(), StmtKind::Select);
    }
    rejects_in("VALUES (1) INTO @x", mariadb());
    rejects_in("TABLE t INTO @x INTO @y", mysql());
    accepts_in("TABLE t ORDER BY a LIMIT 1", mysql(), StmtKind::Select);
}

/// T4b review M3 (carried to Task 26): `SET_VAR` hints change what DML does; the tree gives
/// them to the classifier, and an unreadable hint body is an error, never "no hint".
#[test]
fn set_var_hints_are_readable_for_the_classifier() {
    let text = "DELETE /*+ SET_VAR(foreign_key_checks=OFF) SET_VAR(sql_mode = 'NO_ENGINE_SUBSTITUTION,STRICT_ALL_TABLES') NO_ICP(p) */ FROM p WHERE id = 1";
    accepts(text, StmtKind::Delete);
    let r = root(&tolerant(text, mysql()));
    let hints = optimizer_hints(&r);
    assert_eq!(hints.len(), 1);
    assert_eq!(
        hints[0].set_vars().unwrap(),
        [
            SetVar {
                variable: "foreign_key_checks".into(),
                value: "OFF".into()
            },
            SetVar {
                variable: "sql_mode".into(),
                value: "'NO_ENGINE_SUBSTITUTION,STRICT_ALL_TABLES'".into()
            },
        ]
    );
    let names: Vec<String> = hints[0]
        .items()
        .unwrap()
        .into_iter()
        .map(|i| i.name)
        .collect();
    assert_eq!(names, ["SET_VAR", "SET_VAR", "NO_ICP"]);
    // Unreadable bodies fail closed.
    for body in [
        "SET_VAR(unique_checks=0",
        "SET_VAR(a=1, b=2)",
        "SET_VAR()",
        "SET_VAR",
        "1x",
        "SET_VAR(sql_mode = 'x)",
    ] {
        let text = format!("INSERT /*+ {body} */ INTO t VALUES (1)");
        let r = root(&tolerant(&text, mysql()));
        let h = &optimizer_hints(&r)[0];
        let got = h.set_vars();
        assert!(
            matches!(got, Err(HintError::Unreadable { .. })),
            "{body}: {got:?}"
        );
    }
    // An unterminated hint is a lexer error (Strict rejects) and unreadable here.
    let text = "INSERT /*+ SET_VAR(unique_checks=0) INTO t VALUES (1)";
    rejects_in(text, mysql());
    let r = root(&tolerant(text, mysql()));
    assert_eq!(
        optimizer_hints(&r)[0].set_vars(),
        Err(HintError::Unterminated)
    );
    // Every hint in a statement is listed, a subquery's and an INSERT … SELECT's included.
    let r = root(&tolerant(
        "INSERT /*+ SET_VAR(unique_checks=0) */ INTO t SELECT /*+ SET_VAR(foreign_key_checks=0) */ * FROM u",
        mysql(),
    ));
    let vars: Vec<String> = optimizer_hints(&r)
        .iter()
        .flat_map(|h| h.set_vars().unwrap())
        .map(|v| v.variable)
        .collect();
    assert_eq!(vars, ["unique_checks", "foreign_key_checks"]);
}

/// P-2: `parse_fragment` with ANSI_QUOTES on and off.
#[test]
fn fragment_golden_mysql() {
    let text = "\"a\" = 'x' AND b <=> NULL OR c REGEXP '^z' XOR @v := 1";
    let p = fragment(text, Fragment::Expr, mysql(), ParseMode::Strict);
    // `@v := 1` is an assignment of the whole right side; `"a"` a string.
    assert_eq!(validate_fragment(&p, Fragment::Expr, &mysql()), Ok(()));
    assert_eq!(
        sexpr(&root(&p).first_child().unwrap().first_child().unwrap()),
        "OR(AND(=('a','x'),<=>(b,NULL)),XOR(REGEXP(c,'^z'),:=(@v,1)))".replace("'a'", "\"a\"")
    );
    let ansi = with_modes(mysql(), |m| m.ansi_quotes = true);
    let p = fragment(text, Fragment::Expr, ansi, ParseMode::Strict);
    assert_eq!(validate_fragment(&p, Fragment::Expr, &ansi), Ok(()));
    let first = find(&root(&p), K::BIN_EXPR).unwrap();
    assert!(find(&first, K::COLUMN_REF).is_some_and(|c| compact(&c) == "\"a\""));
    // ORDER BY lists: ASC/DESC, no NULLS.
    for ctx in [mysql(), ansi] {
        let p = fragment("\"a\" DESC, b", Fragment::SortList, ctx, ParseMode::Strict);
        assert_eq!(validate_fragment(&p, Fragment::SortList, &ctx), Ok(()));
    }
    let p = fragment(
        "a NULLS FIRST",
        Fragment::SortList,
        mysql(),
        ParseMode::Strict,
    );
    assert!(validate_fragment(&p, Fragment::SortList, &mysql()).is_err());
    // MySQL forms in a fragment stay one expression.
    for text in [
        "a->>'$.x' = 'y' AND d > NOW() - INTERVAL 1 DAY",
        "MATCH (title) AGAINST ('k' IN BOOLEAN MODE)",
        "_utf8mb4'x' COLLATE utf8mb4_bin = b",
        "CAST(a AS UNSIGNED) DIV 2 MOD 3 > 0",
    ] {
        let p = fragment(text, Fragment::Expr, mysql(), ParseMode::Strict);
        assert_eq!(
            validate_fragment(&p, Fragment::Expr, &mysql()),
            Ok(()),
            "{text}"
        );
    }
    // A fragment that would close the WHERE it is spliced into.
    let p = fragment(
        "a = 1) OR (1 = 1",
        Fragment::Expr,
        mysql(),
        ParseMode::Strict,
    );
    assert!(validate_fragment(&p, Fragment::Expr, &mysql()).is_err());
}

// ---------------------------------------------------------------- carries and details

/// Task 17's carry: MySQL/MariaDB Strict accepted `SELECT 1 COLLATE FROM t` (a collation named
/// `FROM`), `count(DISTINCT *)` and `f(*, 1)`; each is a server syntax error.
#[test]
fn t17_carries_are_errors() {
    for text in [
        "SELECT 1 COLLATE FROM t",
        "SELECT count(DISTINCT *) FROM t",
        "SELECT f(*, 1) FROM t",
        "SELECT f(1, *) FROM t",
        "SELECT sum(*) FROM t",
        "SELECT count(t.*) FROM t",
        "SELECT a COLLATE x.y FROM t",
    ] {
        rejects(text);
    }
    // ## m5-t16d (named exception; server evidence, Task 20's differential): a plain string names
    // the collation on both products (`tests/t16d.rs`).
    accepts("SELECT a COLLATE 'utf8mb4_bin' FROM t", StmtKind::Select);
    for text in [
        "SELECT count(*), count(ALL *), count(DISTINCT a, b) FROM t",
        // ## m5-t20-fr2 (named exception; server evidence, Task 20's differential): the bare word `binary` after `COLLATE` is the
        // reserved word (1064 on every line); a quoted one reads.
        "SELECT a COLLATE utf8mb4_bin, b COLLATE `utf8mb4_0900_ai_ci`, c COLLATE `binary` FROM t",
    ] {
        accepts(text, StmtKind::Select);
    }
}

/// Task 4b's carries: `FROM DUAL`, `INSERT` without `INTO`, `->`/`->>`, MariaDB's own reserved
/// words.
#[test]
fn t4b_carries_are_read() {
    // FROM DUAL: the dummy table, never a relation.
    accepts("SELECT 1 FROM DUAL", StmtKind::Select);
    accepts("SELECT 1 FROM dual WHERE 1 = 1 LIMIT 1", StmtKind::Select);
    let s = stmt("SELECT 1 FROM DUAL", mysql());
    let from = find(&s, K::FROM_CLAUSE).unwrap();
    assert!(find(&from, K::TABLE_REF).is_none());
    assert_eq!(compact(&from), "FROM DUAL");
    rejects("SELECT 1 FROM DUAL, t");
    rejects("SELECT 1 FROM DUAL JOIN t");
    // INSERT and REPLACE without INTO.
    accepts("INSERT t VALUES (1)", StmtKind::Insert);
    accepts("INSERT t (a) SELECT 1", StmtKind::Insert);
    accepts("REPLACE t SET a = 1", StmtKind::Replace);
    // JSON path operators after a column (MySQL 5.7+; MariaDB has none).
    accepts_in(
        "SELECT attrs->>'$.color', t.attrs->'$.roast' FROM t WHERE c->'$.a' = 1",
        mysql(),
        StmtKind::Select,
    );
    rejects_in("SELECT attrs->>'$.color' FROM t", mariadb());
    rejects_in("SELECT f(a)->'$.x' FROM t", mysql());
    rejects_in("SELECT a->'$.x'->'$.y' FROM t", mysql());
    rejects_in("SELECT a->b FROM t", mysql());
    // MariaDB does not reserve MySQL 8's window and other words.
    for text in [
        "SELECT rank, lag, system, cume_dist, `groups` FROM t",
        "SELECT a AS rank FROM t AS lag",
        "SELECT * FROM system",
        "SELECT lead FROM groups",
    ] {
        accepts_in(text, mariadb(), StmtKind::Select);
        accepts_in(text, maria_at(10, 6, 0), StmtKind::Select);
    }
    rejects_in("SELECT rank FROM t", mysql());
    rejects_in("SELECT system FROM t", my_at(8, 4, 0));
    // ... and is version-aware: ROW_NUMBER from 10.7, VECTOR from 11.7, ACCESSIBLE before 12.0.
    // (A clause word such as OFFSET, reserved from 10.6, is never read as a name: fail closed.)
    accepts_in("SELECT vector FROM t", maria_at(11, 4, 0), StmtKind::Select);
    rejects_in("SELECT vector FROM t", maria_at(11, 7, 0));
    rejects_in("SELECT accessible FROM t", maria_at(11, 4, 0));
    accepts_in(
        "SELECT accessible FROM t",
        maria_at(12, 0, 0),
        StmtKind::Select,
    );
    accepts_in(
        "SELECT row_number FROM t",
        maria_at(10, 6, 0),
        StmtKind::Select,
    );
    rejects_in("SELECT row_number FROM t", maria_at(10, 11, 0));
    // MariaDB's reserved words are errors as names.
    for text in [
        "SELECT dual FROM t",
        "SELECT a FROM t AS over",
        "SELECT returning FROM t",
    ] {
        rejects_in(text, mariadb());
    }
    // A word after `.` is always a name (the manual).
    accepts("SELECT t.select, t.from FROM db.t", StmtKind::Select);
}

/// The session modes from `LexModes`: `PIPES_AS_CONCAT`, `HIGH_NOT_PRECEDENCE`,
/// `NO_BACKSLASH_ESCAPES` (and `ANSI_QUOTES`, above).
#[test]
fn session_modes_change_the_tree() {
    let text = "SELECT a || b AND c FROM t";
    let or = target_expr(&tolerant(text, mysql()));
    assert_eq!(sexpr(&or), "||(a,AND(b,c))");
    let pipes = with_modes(mysql(), |m| m.pipes_as_concat = true);
    accepts_in(text, pipes, StmtKind::Select);
    assert_eq!(
        sexpr(&target_expr(&tolerant(text, pipes))),
        "AND(||(a,b),c)"
    );
    let text = "SELECT NOT a BETWEEN b AND c FROM t";
    let high = with_modes(mysql(), |m| m.high_not_precedence = true);
    accepts_in(text, high, StmtKind::Select);
    assert_eq!(
        sexpr(&target_expr(&tolerant(text, high))),
        "BETWEEN(NOT(a),b,c)"
    );
    // NO_BACKSLASH_ESCAPES: `'a\'` is a whole string, so `; DELETE …` is a second statement.
    let text = "SELECT 'a\\' FROM t";
    let nbe = with_modes(mysql(), |m| m.no_backslash_escapes = true);
    accepts_in(text, nbe, StmtKind::Select);
    rejects_in(text, mysql());
    let text = "SELECT 'a\\'; DELETE FROM t; -- '";
    let s = strict(text, nbe);
    assert_eq!(
        validate_strict(&s, &nbe),
        Err(StrictParseError::NotOneStatement)
    );
    let s = strict(text, mysql());
    assert_eq!(validate_strict(&s, &mysql()), Ok(StmtKind::Select));
}

/// `/*!…*/` and `/*M!…*/` are one token each, as the M3 lexer reads them: the grammar never
/// reads one, so a statement holding one is an error Strict rejects (a classifier never vouches
/// for what a server may run inside it), and nothing in it becomes a second statement.
#[test]
fn executable_comments_never_hide_a_statement() {
    for (text, ctx) in [
        ("SELECT /*!40001 SQL_NO_CACHE */ * FROM t", mysql()),
        ("SELECT 1 /*! , (SELECT 1) */ FROM t", mysql()),
        ("SELECT 1 FROM t /*!50000 WHERE 0 */", mysql()),
        ("SELECT 1 /*!50000 , '*/' */ ; DROP TABLE t; -- '", mysql()),
        ("DELETE FROM t /*!; DROP TABLE u */ WHERE a = 1", mysql()),
        ("INSERT INTO t VALUES (1) /*M! ; DROP TABLE u */", mariadb()),
        ("UPDATE t SET a = 1 /*M!100500 , b = 2 */", mariadb()),
        ("/*!40101 SET NAMES utf8 */", mysql()),
    ] {
        let p = tolerant(text, ctx);
        assert_lossless(&p, text);
        let s = strict(text, ctx);
        assert!(
            validate_strict(&s, &ctx).is_err(),
            "{text}: Strict accepted\n{}",
            dump(&root(&s))
        );
        // The comment is one token of the tree.
        assert!(
            root(&p)
                .descendants_with_tokens()
                .filter(|e| e.kind() == K::EXECUTABLE_COMMENT)
                .count()
                == 1,
            "{text}"
        );
    }
    // On MySQL `/*M!` is an ordinary comment: trivia, so the statement is clean.
    accepts_in(
        "UPDATE t SET a = 1 /*M!100500 , b = 2 */",
        mysql(),
        StmtKind::Update,
    );
}

/// `INTO @v`, `INTO OUTFILE`, `INTO DUMPFILE` are `INTO_CLAUSE` nodes (they set variables or
/// write a file); only the statement's own query may hold one.
#[test]
fn into_is_visible_and_only_at_the_top() {
    for (text, target) in [
        ("SELECT a, b INTO @x, @y FROM t WHERE id = 1", K::INTO_VARS),
        ("SELECT a FROM t WHERE id = 1 INTO @x", K::INTO_VARS),
        ("SELECT a FROM t LIMIT 1 INTO @x FOR UPDATE", K::INTO_VARS),
        ("SELECT a FROM t FOR UPDATE INTO @x", K::INTO_VARS),
        (
            "SELECT * FROM t INTO OUTFILE '/tmp/t.csv' CHARACTER SET utf8mb4 FIELDS TERMINATED BY ',' OPTIONALLY ENCLOSED BY '\"' ESCAPED BY '\\\\' LINES STARTING BY '' TERMINATED BY '\\n'",
            K::INTO_OUTFILE,
        ),
        (
            "SELECT a INTO DUMPFILE '/tmp/blob' FROM t LIMIT 1",
            K::INTO_DUMPFILE,
        ),
        ("SELECT 1 UNION SELECT 2 ORDER BY 1 INTO @x", K::INTO_VARS),
        (
            "WITH c AS (SELECT 1 AS a) SELECT a INTO @x FROM c",
            K::INTO_VARS,
        ),
    ] {
        accepts(text, StmtKind::Select);
        let s = stmt(text, mysql());
        let into = find(&s, K::INTO_CLAUSE).unwrap();
        assert_eq!(into.first_child().map(|c| c.kind()), Some(target), "{text}");
    }
    for text in [
        // In a subquery, a derived table, a CTE body, an INSERT's query, a set operation's
        // operand: "Misplaced INTO clause".
        "SELECT * FROM t WHERE a IN (SELECT b INTO @x FROM u)",
        "SELECT * FROM (SELECT 1 INTO @x) d",
        "WITH c AS (SELECT 1 INTO @x) SELECT * FROM c",
        "INSERT INTO t SELECT 1 INTO @x",
        "SELECT 1 INTO @x UNION SELECT 2",
        // Twice; a system variable; a name (a stored program's local variable: Task 16).
        "SELECT 1 INTO @x FROM t INTO @y",
        "SELECT 1 INTO @@x",
        "SELECT 1 INTO x",
        "SELECT * INTO new_t FROM t",
        "SELECT 1 INTO OUTFILE 1",
    ] {
        rejects(text);
    }
}

/// Multi-table UPDATE and DELETE: the targets are identifiable in the tree
/// (`UpdateStmt::target_items`, `DeleteStmt::deleted_tables`).
#[test]
fn multi_table_targets_are_identifiable() {
    let update = |text: &str| -> Vec<String> {
        let s = stmt(text, mysql());
        UpdateStmt::cast(s)
            .unwrap()
            .target_items()
            .iter()
            .map(|i| compact(i.syntax()))
            .collect()
    };
    for (text, targets) in [
        ("UPDATE t SET a = 1", vec!["t"]),
        (
            "UPDATE t AS x SET x.a = 1 ORDER BY id LIMIT 1",
            vec!["t AS x"],
        ),
        (
            "UPDATE t, u SET t.a = u.a WHERE t.id = u.id",
            vec!["t", "u"],
        ),
        (
            "UPDATE t JOIN u ON t.id = u.id SET t.a = u.a, u.b = 2",
            vec!["t JOIN u ON t.id = u.id"],
        ),
        (
            "UPDATE LOW_PRIORITY IGNORE db.t t1 INNER JOIN u USING (id), v SET t1.a = v.a",
            vec!["db.t t1 INNER JOIN u USING (id)", "v"],
        ),
    ] {
        accepts(text, StmtKind::Update);
        assert_eq!(update(text), targets, "{text}");
    }
    let delete = |text: &str| -> Vec<String> {
        let s = stmt(text, mysql());
        DeleteStmt::cast(s)
            .unwrap()
            .deleted_tables()
            .iter()
            .map(|q| compact(q.syntax()))
            .collect()
    };
    for (text, targets) in [
        ("DELETE FROM t WHERE a = 1", vec!["t"]),
        (
            "DELETE LOW_PRIORITY QUICK IGNORE FROM db.t ORDER BY a LIMIT 10",
            vec!["db.t"],
        ),
        ("DELETE t FROM t JOIN u ON t.a = u.a", vec!["t"]),
        (
            "DELETE t, u FROM t JOIN u ON t.a = u.a WHERE u.b = 1",
            vec!["t", "u"],
        ),
        (
            "DELETE FROM t, u USING t JOIN u ON t.a = u.a JOIN v ON v.b = u.b",
            vec!["t", "u"],
        ),
        (
            "DELETE QUICK FROM db.t USING db.t, v WHERE db.t.a = v.a",
            vec!["db.t"],
        ),
    ] {
        accepts(text, StmtKind::Delete);
        assert_eq!(delete(text), targets, "{text}");
    }
    accepts_in(
        "DELETE FROM t AS x WHERE x.a = 1",
        my_at(8, 0, 16),
        StmtKind::Delete,
    );
    rejects_in("DELETE FROM t AS x WHERE x.a = 1", my_at(8, 0, 15));
    rejects_in("DELETE FROM t AS x WHERE x.a = 1", mariadb());
    // ## m5-t16c: a multi-table UPDATE takes ORDER BY and LIMIT (refused after the parse);
    // a multi-table DELETE takes neither; `LIMIT m, n` is a query's.
    accepts("UPDATE t, u SET t.a = 1 ORDER BY t.a", StmtKind::Update);
    accepts(
        "UPDATE t JOIN u ON t.a = u.a SET t.a = 1 LIMIT 1",
        StmtKind::Update,
    );
    for text in [
        "DELETE t FROM t JOIN u ON t.a = u.a LIMIT 1",
        "DELETE FROM t, u USING t, u ORDER BY 1",
        "UPDATE t SET a = 1 LIMIT 1, 2",
        "DELETE FROM t LIMIT 1 OFFSET 2",
        // `t.*` targets are not read (fail closed).
        "DELETE t.* FROM t",
        "DELETE FROM t.* USING t",
        // No SET target; a DELETE without FROM.
        "UPDATE t SET WHERE a = 1",
        "DELETE t",
    ] {
        rejects(text);
    }
}

/// The dispatch: each T15 row's kinds, and Strict's kind check from the tree.
#[test]
fn statement_kinds_from_every_t15_row() {
    for (text, kind) in [
        ("SELECT 1", StmtKind::Select),
        (
            "(SELECT 1) UNION (SELECT 2) ORDER BY 1 LIMIT 1",
            StmtKind::Select,
        ),
        ("WITH x AS (SELECT 1) SELECT * FROM x", StmtKind::Select),
        ("WITH x AS (SELECT 1) (SELECT * FROM x)", StmtKind::Select),
        ("INSERT INTO t VALUES (1)", StmtKind::Insert),
        ("REPLACE INTO t VALUES (1)", StmtKind::Replace),
        ("UPDATE t SET a = 1", StmtKind::Update),
        ("DELETE FROM t", StmtKind::Delete),
    ] {
        accepts(text, kind);
    }
    for (text, kind) in [
        ("VALUES ROW(1, 'a'), ROW(2, 'b')", StmtKind::Values),
        ("VALUES ROW(1) UNION VALUES ROW(2)", StmtKind::Select),
        (
            "VALUES ROW(2), ROW(1) ORDER BY column_0 LIMIT 1",
            StmtKind::Select,
        ),
        ("TABLE t", StmtKind::Table),
        ("TABLE db.t ORDER BY a LIMIT 3", StmtKind::Select),
        ("TABLE t UNION TABLE u", StmtKind::Select),
        (
            "WITH x AS (SELECT 1) UPDATE t, x SET t.a = 1",
            StmtKind::Update,
        ),
        (
            "WITH x AS (SELECT 1) DELETE t FROM t JOIN x",
            StmtKind::Delete,
        ),
        ("INSERT INTO t TABLE u", StmtKind::Insert),
        (
            "INSERT INTO t VALUES ROW(1, 2), ROW(3, 4)",
            StmtKind::Insert,
        ),
    ] {
        accepts_in(text, mysql(), kind);
    }
    // MariaDB: VALUES rows without ROW, no TABLE statement, WITH before a query only.
    accepts_in("VALUES (1, 'a'), (2, 'b')", mariadb(), StmtKind::Values);
    accepts_in("VALUES (1) UNION VALUES (2)", mariadb(), StmtKind::Select);
    for text in [
        "VALUES ROW(1)",
        "TABLE t",
        "WITH x AS (SELECT 1) UPDATE t SET a = 1",
        "WITH x AS (SELECT 1) DELETE FROM t",
        "INSERT INTO t VALUES ROW(1)",
    ] {
        rejects_in(text, mariadb());
    }
    // MySQL's VALUES statement needs ROW.
    rejects_in("VALUES (1)", mysql());
    // ## m5-t16d (named exception; server evidence, Task 20's differential): MySQL reads `VALUES
    // ROW()` (3942 after the parse; `tests/t16d.rs`).
    accepts_in("VALUES ROW()", mysql(), StmtKind::Values);
    // WITH before INSERT or REPLACE: MySQL puts it inside (`INSERT … WITH … SELECT`).
    rejects("WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x");
    accepts(
        "INSERT INTO t WITH x AS (SELECT 1) SELECT * FROM x",
        StmtKind::Insert,
    );
    // MariaDB's sql_mode=ORACLE is another grammar: unsupported (Task 16 names it).
    let oracle = with_modes(mariadb(), |m| m.mariadb_oracle_mode = true);
    for text in [
        "SELECT 1",
        "INSERT INTO t VALUES (1)",
        "UPDATE t SET a = 1",
        "DELETE FROM t",
    ] {
        let p = tolerant(text, oracle);
        assert_eq!(p.stmt_kinds, [StmtKind::Unknown], "{text}");
        assert!(validate_strict(&strict(text, oracle), &oracle).is_err());
    }
}

/// The scope's expressions, each accepted where the manuals have it.
#[test]
fn mysql_expressions_parse() {
    for text in [
        "SELECT @a := 1, @b := @a + 1 OR 0, 1 + @c := 2",
        "SELECT a <=> b, a DIV 2, a MOD 3, a % 4, a XOR b, a && b, !a, ~a FROM t",
        "SELECT a SOUNDS LIKE b, a NOT REGEXP 'x', a RLIKE 'y', a NOT LIKE 'z%' ESCAPE '!' FROM t",
        "SELECT BINARY a = b, d + INTERVAL 1 DAY, d - INTERVAL '1:2' HOUR_MINUTE FROM t",
        "SELECT _utf8mb4'İstanbul' COLLATE utf8mb4_bin, _binary X'4869', N'şehir', x'4869', b'0101'",
        "SELECT @@session.time_zone, @@version_comment, @v, ?",
        "SELECT 'a' 'b' 'c', \"çift\" 'tırnak'",
        "SELECT DATE '2024-01-01', TIME '10:00:00', TIMESTAMP '2024-01-01 10:00:00'",
        "SELECT CAST(a AS UNSIGNED), CAST(a AS SIGNED INTEGER), CAST(a AS DECIMAL(10, 2)), CAST(a AS CHAR(10) CHARACTER SET utf8mb4), CAST(a AS DATETIME(6)), CAST(a AS DOUBLE) FROM t",
        "SELECT CONVERT(a USING utf8mb4), CONVERT(a, CHAR), CONVERT(a, UNSIGNED INTEGER), CHAR(77, 121 USING latin1) FROM t",
        "SELECT EXTRACT(YEAR_MONTH FROM d), SUBSTRING(s FROM 2 FOR 3), SUBSTRING(s, 2), TRIM(LEADING 'x' FROM s), TRIM(BOTH FROM s), TRIM(s), TRIM('x' FROM s), POSITION('a' IN s) FROM t",
        "SELECT IF(a, 1, 2), LEFT(s, 2), RIGHT(s, 2), INSERT(s, 1, 1, 'x'), REPLACE(s, 'a', 'b'), REPEAT('x', 3), DATABASE(), SCHEMA(), DEFAULT(a), CURRENT_USER(), CURRENT_USER, UTC_TIMESTAMP(), NOW(6) FROM t",
        "SELECT GROUP_CONCAT(DISTINCT a ORDER BY a DESC, b SEPARATOR ';'), COUNT(DISTINCT a), SUM(ALL a), AVG(DISTINCT a) FROM t",
        "SELECT ROW_NUMBER() OVER w, RANK() OVER (PARTITION BY a ORDER BY b), SUM(a) OVER (ORDER BY b ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW), LAG(a, 1) OVER (w ORDER BY d RANGE INTERVAL 1 DAY PRECEDING) FROM t WINDOW w AS (PARTITION BY c)",
        "SELECT MATCH (title, body) AGAINST ('kahve' IN NATURAL LANGUAGE MODE WITH QUERY EXPANSION), MATCH (t.title) AGAINST ('+a -b' IN BOOLEAN MODE), MATCH (title) AGAINST ('x' WITH QUERY EXPANSION) FROM t",
        "SELECT a MEMBER OF ('[1, 2]'), a IN (1, 2), a NOT BETWEEN 1 AND 2, a IS NOT UNKNOWN, a = ANY (SELECT b FROM u), EXISTS (SELECT 1) FROM t",
        "SELECT CASE a WHEN 1 THEN 'x' ELSE 'y' END, ROW(1, 2) = ROW(a, b), (a, b) IN ((1, 2)) FROM t",
        "SELECT db.f(1), `my func`(2), t.`col`, db.t.c FROM db.t",
    ] {
        if text.contains("MEMBER OF") || text.contains("->") {
            accepts_in(text, mysql(), StmtKind::Select);
        } else {
            accepts(text, StmtKind::Select);
        }
    }
    // MariaDB has no MEMBER OF.
    rejects_in("SELECT a MEMBER OF ('[1]') FROM t", mariadb());
    rejects_in("SELECT a MEMBER OF b FROM t", mysql());
    for text in [
        // `:=` assigns only to a user variable.
        "SELECT a := 1 FROM t",
        "SELECT (@a) := 1",
        // Neither server has IS DISTINCT FROM.
        "SELECT a IS DISTINCT FROM b FROM t",
        "SELECT a IS NOT DISTINCT FROM b FROM t",
        // DISTINCT/ALL only in aggregates; OVER only after an aggregate or a window function.
        "SELECT upper(DISTINCT a) FROM t",
        "SELECT upper(a) OVER () FROM t",
        // Unknown cast types; EXCLUDE.
        "SELECT CAST(a AS VARCHAR(10)) FROM t",
        "SELECT CAST(a AS INT) FROM t",
        "SELECT SUM(a) OVER (ROWS 1 PRECEDING EXCLUDE CURRENT ROW) FROM t",
        // Reserved words as names.
        "SELECT select FROM t",
        "SELECT a AS from FROM t",
        "SELECT a FROM t AS where",
    ] {
        rejects_in(text, mysql());
    }
    accepts_in("SELECT CAST(a AS INT) FROM t", mariadb(), StmtKind::Select);
    // ## m5-t16c (Task 20's differential, CI run 46968950308): MySQL reads a GROUPS frame
    // (refused after the parse), MariaDB has none; MariaDB casts to VARCHAR(n), MySQL does not.
    let groups = "SELECT SUM(a) OVER (GROUPS 1 PRECEDING) FROM t";
    accepts_in(groups, mysql(), StmtKind::Select);
    rejects_in(groups, mariadb());
    accepts_in(
        "SELECT CAST(a AS VARCHAR(10)) FROM t",
        mariadb(),
        StmtKind::Select,
    );
    // MariaDB sequences: NEXT VALUE FOR advances one (the tree shows it).
    accepts_in(
        "SELECT NEXT VALUE FOR db.s, PREVIOUS VALUE FOR s",
        mariadb(),
        StmtKind::Select,
    );
    let s = stmt("SELECT NEXT VALUE FOR s", mariadb());
    assert!(find(&s, K::NEXT_VALUE_EXPR).is_some());
    rejects_in("SELECT NEXT VALUE FOR s", mysql());
}

/// The scope's query clauses.
#[test]
fn mysql_queries_parse() {
    for text in [
        "SELECT SQL_NO_CACHE DISTINCT HIGH_PRIORITY STRAIGHT_JOIN SQL_SMALL_RESULT SQL_BIG_RESULT SQL_BUFFER_RESULT SQL_CALC_FOUND_ROWS a FROM t",
        "SELECT DISTINCTROW a FROM t",
        "SELECT * FROM t1 STRAIGHT_JOIN t2 ON t1.a = t2.a STRAIGHT_JOIN t3",
        "SELECT * FROM t USE INDEX () IGNORE INDEX FOR ORDER BY (i1, i2) FORCE KEY FOR JOIN (PRIMARY)",
        "SELECT * FROM t AS x USE INDEX FOR GROUP BY (i) WHERE x.a = 1",
        "SELECT * FROM t PARTITION (p0, p1) AS x WHERE a = 1",
        // ## m5-t20-fr3 (named exception; server evidence, Task 20's differential): MariaDB
        // refuses `WITH ROLLUP` with an `ORDER BY` of the query (1221), so the row on both
        // products has none; the `ORDER BY` form is MySQL's (below).
        "SELECT a FROM t WHERE b = 1 GROUP BY a WITH ROLLUP HAVING COUNT(*) > 1 LIMIT 5, 10",
        "SELECT a FROM t LIMIT ? OFFSET ?",
        "SELECT a FROM t FOR UPDATE NOWAIT",
        "SELECT a FROM t FOR UPDATE SKIP LOCKED",
        "SELECT a FROM t LOCK IN SHARE MODE",
        "SELECT * FROM a LEFT JOIN b ON a.x = b.x RIGHT OUTER JOIN c USING (y) NATURAL JOIN d NATURAL LEFT OUTER JOIN e CROSS JOIN f INNER JOIN g ON TRUE JOIN h",
        "SELECT * FROM (SELECT 1 AS a) AS d WHERE d.a = 1",
        // ## m5-t20-fr2 (named exception; server evidence, Task 20's differential): a derived table's column list is MySQL's (the
        // probes hold `AS d (a)` per product).
        "SELECT * FROM (SELECT 1, 2) AS d",
        "SELECT * FROM ((SELECT 1 AS a) UNION (SELECT 2)) d",
        "SELECT * FROM (t1 JOIN t2 ON t1.a = t2.a) LEFT JOIN t3 ON t3.a = t1.a",
        "WITH RECURSIVE r (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 10) SELECT * FROM r",
        "SELECT 1 UNION DISTINCT SELECT 2 INTERSECT ALL SELECT 3 EXCEPT SELECT 4",
        "SELECT a 'x', b AS 'y', c AS `z`, d e FROM t",
        "SELECT *, a FROM t",
        "SELECT t.*, db.u.* FROM t, db.u",
        "SELECT * FROM t WHERE (a, b) = (1, 2) AND c IN (SELECT c FROM u)",
    ] {
        accepts(text, StmtKind::Select);
    }
    for text in [
        "SELECT a FROM t FOR SHARE OF t NOWAIT",
        "SELECT a FROM t, u FOR UPDATE OF t FOR SHARE OF u SKIP LOCKED",
        "SELECT * FROM t1, LATERAL (SELECT * FROM t2 WHERE t2.a = t1.a) AS d",
    ] {
        accepts_in(text, mysql(), StmtKind::Select);
        rejects_in(text, maria_at(11, 4, 0));
    }
    // ## m5-t20-fr3: see above. ## m5-t16d (named exception; server evidence, Task 20's
    // differential): MariaDB's grammar reads it, the 1221 comes after its parse.
    let rollup = "SELECT a FROM t WHERE b = 1 GROUP BY a WITH ROLLUP HAVING COUNT(*) > 1 ORDER BY a DESC LIMIT 5, 10";
    accepts_in(rollup, mysql(), StmtKind::Select);
    accepts_in(rollup, mariadb(), StmtKind::Select);
    for text in [
        "SELECT id FROM t ORDER BY id OFFSET 1 ROWS FETCH NEXT 2 ROWS ONLY",
        "SELECT id FROM t ORDER BY id FETCH FIRST 2 ROWS WITH TIES",
        "SELECT a FROM t LOCK IN SHARE MODE NOWAIT",
    ] {
        accepts_in(text, mariadb(), StmtKind::Select);
        rejects_in(text, mysql());
    }
    // ## m5-t16c: MySQL 8.0 and 8.4 still read `SQL_CACHE` (Task 20's differential); MariaDB's
    // `WAIT n` is not MySQL's.
    accepts("SELECT SQL_CACHE a FROM t", StmtKind::Select);
    accepts_in(
        "SELECT a FROM t FOR UPDATE WAIT 5",
        mariadb(),
        StmtKind::Select,
    );
    rejects_in("SELECT a FROM t FOR UPDATE WAIT 5", mysql());
    rejects_in("SELECT id FROM t OFFSET 1 ROWS", maria_at(10, 5, 0));
    for text in [
        // MySQL has no target-less SELECT, no bare `*` after another item, no FULL JOIN
        // (## m5-t16c: `a FULL JOIN b ON …` is `a` aliased `full`; `FULL OUTER JOIN` is no join).
        "SELECT FROM t",
        "SELECT a, * FROM t",
        "SELECT * FROM a FULL OUTER JOIN b ON a.x = b.x",
        // Outer joins need a condition; natural joins take none.
        "SELECT * FROM a LEFT JOIN b",
        "SELECT * FROM a NATURAL JOIN b ON a.x = b.x",
        // A table has two parts at most; a column three.
        "SELECT * FROM a.b.c",
        "SELECT a.b.c.d FROM t",
        // Two of ALL/DISTINCT/DISTINCTROW.
        "SELECT ALL DISTINCT a FROM t",
        // LIMIT takes integers, `?` or a name.
        "SELECT a FROM t LIMIT 1 + 1",
        "SELECT a FROM t LIMIT -1",
        "SELECT a FROM t LIMIT @v",
        "SELECT a FROM t LIMIT 1.5",
        // FORCE INDEX names one; index hints follow the alias.
        "SELECT * FROM t FORCE INDEX ()",
        "SELECT * FROM t USE INDEX (i) AS x",
        // NULLS is not MySQL's.
        "SELECT a FROM t ORDER BY a NULLS FIRST",
        // ## m5-t16d (named exception; server evidence, Task 20's differential): the right-nested
        // joins are read now (`tests/t16d.rs`); a third condition still has no join.
        "SELECT * FROM a JOIN b JOIN c ON c.x = b.x ON b.y = a.y ON 1",
        // ASC/DESC in GROUP BY (MariaDB's, MySQL 5.7's) is not read (`GROUP BY ROLLUP(a)` is a call).
        "SELECT a FROM t GROUP BY a DESC",
    ] {
        rejects(text);
    }
}

/// The scope's DML.
#[test]
fn mysql_dml_parses() {
    for (text, kind) in [
        (
            "INSERT LOW_PRIORITY IGNORE INTO db.t PARTITION (p0) (a, b) VALUES (1, DEFAULT), (), (3, 4)",
            StmtKind::Insert,
        ),
        ("INSERT DELAYED t VALUE (1)", StmtKind::Insert),
        ("INSERT HIGH_PRIORITY INTO t () VALUES ()", StmtKind::Insert),
        ("INSERT INTO t SET a = 1, b := DEFAULT", StmtKind::Insert),
        (
            "INSERT INTO t (a) SELECT b FROM u ON DUPLICATE KEY UPDATE a = u.b",
            StmtKind::Insert,
        ),
        ("INSERT INTO t (SELECT b FROM u)", StmtKind::Insert),
        (
            "INSERT INTO t ((SELECT b FROM u) UNION (SELECT c FROM v))",
            StmtKind::Insert,
        ),
        (
            "INSERT IGNORE INTO t VALUES (1) ON DUPLICATE KEY UPDATE a = a + 1, b = DEFAULT",
            StmtKind::Insert,
        ),
        (
            "REPLACE LOW_PRIORITY INTO t (a) VALUES (1)",
            StmtKind::Replace,
        ),
        ("REPLACE INTO t SELECT * FROM u", StmtKind::Replace),
        (
            "UPDATE LOW_PRIORITY IGNORE t SET a = a + 1 WHERE b = 2 ORDER BY c DESC LIMIT 10",
            StmtKind::Update,
        ),
        ("UPDATE t SET t.a := 1, db.t.b = DEFAULT", StmtKind::Update),
        ("UPDATE t USE INDEX (i) SET a = 1", StmtKind::Update),
        (
            "DELETE FROM t PARTITION (p1) WHERE a = 1 ORDER BY b LIMIT ?",
            StmtKind::Delete,
        ),
    ] {
        accepts(text, kind);
    }
    for text in [
        // REPLACE takes no IGNORE, no HIGH_PRIORITY.
        "REPLACE IGNORE INTO t VALUES (1)",
        "REPLACE HIGH_PRIORITY INTO t VALUES (1)",
        // INSERT … SET with a column list; INSERT … DEFAULT VALUES is not MySQL's.
        "INSERT INTO t (a) SET a = 1",
        "INSERT INTO t DEFAULT VALUES",
        // A three-part table; a qualified INSERT column (not read).
        "INSERT INTO a.b.c VALUES (1)",
        "INSERT INTO t (t.a) VALUES (1)",
        // An empty row of a VALUES statement (ROW() is MySQL's in INSERT only).
        "INSERT INTO t VALUES (1",
    ] {
        rejects(text);
    }
}

/// What Tolerant still shows when the input is broken: lossless trees with errors, and the
/// statement never ends early.
#[test]
fn recovery_keeps_the_tree() {
    for text in [
        "SELECT a, FROM t",
        "SELECT * FROM",
        "SELECT a FROM t WHERE",
        "INSERT INTO t VALUES (1,",
        "UPDATE t SET a = WHERE b",
        "DELETE FROM t WHERE a = 1 OR",
        "SELECT a FROM t INTO",
        "SELECT a FROM t FOR",
        "SELECT CAST(a AS) FROM t",
        "SELECT MATCH (a) AGAINST FROM t",
        "SELECT a FROM t USE INDEX",
        "INSERT INTO t VALUES (1) ON DUPLICATE KEY",
        "SELECT a FROM t1 JOIN",
    ] {
        rejects(text);
        let p = tolerant(text, mysql());
        assert_eq!(p.stmt_kinds.len(), 1, "{text}");
    }
}

// ---------------------------------------------------------------- probes (review, Task 20)

/// `tests/golden/mysql/probes.txt`: `<verdict>\t<dialect>\t<statement>`, the verdict `ok`
/// (Strict accepts; the manuals' grammar has it), `err` (Strict rejects; a server syntax
/// error), `gap` (the server accepts, Strict does not read it yet: fail closed). Each verdict
/// is Inferred from the manuals; Task 20 confirms them against the servers.
#[test]
fn probes_keep_their_verdicts() {
    let path = golden_root().join("probes.txt");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut n = 0;
    let mut wrong: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let (Some(verdict), Some(dialect), Some(sql)) = (parts.next(), parts.next(), parts.next())
        else {
            panic!("{line}");
        };
        let ctxs: Vec<DialectCtx> = match dialect {
            "mysql" => vec![mysql()],
            "mariadb" => vec![mariadb()],
            "both" => vec![mysql(), mariadb()],
            "mysql8.4" => vec![my_at(8, 4, 0)],
            // ## m5-t20-fr2: MySQL 8.0 (the forms 8.4 removed).
            "mysql8.0" => vec![my_at(8, 0, 40)],
            "mariadb11.4" => vec![maria_at(11, 4, 0)],
            other => panic!("{other}"),
        };
        for ctx in ctxs {
            let s = strict(sql, ctx);
            let ok = validate_strict(&s, &ctx).is_ok();
            let p = tolerant(sql, ctx);
            assert_lossless(&p, sql);
            let expected = match verdict {
                "ok" => true,
                "err" | "gap" => false,
                other => panic!("{other}"),
            };
            if ok != expected {
                wrong.push(format!(
                    "{verdict} {:?} {sql}: Strict {} {:?}",
                    ctx.id,
                    if ok { "accepted" } else { "rejected" },
                    validate_strict(&s, &ctx).err()
                ));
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
    assert!(n >= 150, "{n} probes");
}

/// A deterministic grammar-aware fuzz over the scope's pieces (a fixed-seed xorshift; no fuzz
/// runner): every statement parses losslessly, Tolerant and Strict build the same tree, and
/// whatever Strict accepts is exactly one statement node of its head's kind, holding no
/// executable comment and no `;` but its last token, with every `INTO`, `RETURNING`, locking
/// clause and `:=` the text has visible as its node.
#[test]
fn fuzzed_statements_keep_strict_honest() {
    const HEADS: &[&str] = &[
        "SELECT ",
        "SELECT DISTINCT ",
        "SELECT /*+ SET_VAR(sql_mode='') */ ",
        "WITH c AS (SELECT 1 AS a) SELECT ",
        "INSERT INTO t SELECT ",
        "(SELECT ",
    ];
    const ITEMS: &[&str] = &[
        "a",
        "*",
        "t.*",
        "@v := 1",
        "a <=> b",
        "a->>'$.x'",
        "COUNT(*)",
        "count(DISTINCT *)",
        "MATCH (a) AGAINST ('x')",
        "CAST(a AS CHAR)",
        "_utf8mb4'x' COLLATE utf8mb4_bin",
        "(SELECT 1)",
        "(DELETE FROM t)",
        "1 /*! , 2 */",
        "a 'alias'",
        "NEXT VALUE FOR s",
        "a := 1",
        "@@session.x",
    ];
    const TAILS: &[&str] = &[
        "",
        " FROM t",
        " FROM t, u JOIN v ON u.a = v.a",
        " FROM DUAL",
        " FROM t FOR UPDATE",
        " FROM t LOCK IN SHARE MODE",
        " FROM t INTO @x",
        " INTO OUTFILE '/tmp/f' FROM t",
        " FROM t FOR SYSTEM_TIME ALL",
        " FROM t WHERE a = 1; DELETE FROM t",
        " FROM t UNION SELECT 2",
        " FROM t ORDER BY 1 LIMIT 1, 2",
        " FROM t LIMIT 1 INTO @x FOR SHARE",
        " FROM (SELECT 1 INTO @y) d",
        " FROM t /*!50000 WHERE 0 */",
        " FROM t RETURNING a",
        " FROM t)",
        ")",
        "; SELECT 2",
    ];
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let (mut accepted, mut total) = (0usize, 0usize);
    for _ in 0..3_000 {
        let h = HEADS[next(HEADS.len())];
        let rest = format!("{}{}", ITEMS[next(ITEMS.len())], TAILS[next(TAILS.len())]);
        let text = format!("{h}{rest}");
        for ctx in [mysql(), mariadb()] {
            total += 1;
            let t = tolerant(&text, ctx);
            assert_lossless(&t, &text);
            let s = strict(&text, ctx);
            assert_eq!(t.green, s.green, "{text}");
            let Ok(kind) = validate_strict(&s, &ctx) else {
                continue;
            };
            accepted += 1;
            let r = root(&s);
            let stmts: Vec<SyntaxNode> = r.children().collect();
            assert_eq!(stmts.len(), 1, "{text}");
            let head = if text.starts_with("INSERT") {
                StmtKind::Insert
            } else {
                StmtKind::Select
            };
            assert_eq!(kind, head, "{text}");
            let tokens: Vec<_> = r
                .descendants_with_tokens()
                .filter_map(|e| e.into_token())
                .filter(|t| !t.kind().is_trivia())
                .collect();
            assert!(
                !tokens.iter().any(|t| t.kind() == K::EXECUTABLE_COMMENT),
                "{text}"
            );
            let semis = tokens.iter().filter(|t| t.kind() == K::SEMICOLON).count();
            assert_eq!(semis, 0, "{text}");
            for (needle, node) in [
                (" INTO ", K::INTO_CLAUSE),
                (" FOR UPDATE", K::LOCKING_CLAUSE),
                (" LOCK IN ", K::LOCKING_CLAUSE),
                (" FOR SHARE", K::LOCKING_CLAUSE),
                (":=", K::BIN_EXPR),
                ("NEXT VALUE", K::NEXT_VALUE_EXPR),
            ] {
                if rest.contains(needle) {
                    assert!(find(&r, node).is_some(), "{text}: no {node:?}");
                }
            }
        }
    }
    println!("HV-FACT m5-t15 fuzzed_statements={total} strict_accepted={accepted}");
    assert!(accepted > 300, "{accepted}/{total}");
}

// ---------------------------------------------------------------- the read corpus

/// The M3 read corpus's MySQL and MariaDB queries (Task 10): every one whose head is a T15 row
/// parses losslessly and Strict accepts every one (## m5-t16b: the `JSON_TABLE` rows, Task 15's
/// only gap here, are read now).
#[test]
fn read_corpus_queries_are_accepted() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-testkit/corpus/read");
    for (file, ctx) in [("mysql.sql", mysql()), ("mariadb.sql", mariadb())] {
        let text = std::fs::read_to_string(dir.join(file)).unwrap();
        let mut statements: Vec<String> = Vec::new();
        let mut cur = String::new();
        for line in text.lines() {
            if cur.is_empty() && line.starts_with("--") {
                continue;
            }
            cur.push_str(line);
            cur.push('\n');
            if line.trim_end().ends_with(';') {
                statements.push(std::mem::take(&mut cur));
            }
        }
        let (mut total, mut accepted) = (0, 0);
        for st in &statements {
            let st = st.trim_end().trim_end_matches(';');
            let head = st
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_uppercase();
            if !["SELECT", "WITH", "VALUES", "TABLE", "("]
                .iter()
                .any(|h| head.starts_with(h))
            {
                continue;
            }
            total += 1;
            let s = strict(st, ctx);
            // ## m5-t16b: the JSON_TABLE rows (Task 15's gap) are read now; no rejection left.
            assert!(
                validate_strict(&s, &ctx).is_ok(),
                "{file}: Strict rejected {st:?}\n{}",
                dump(&root(&s))
            );
            accepted += 1;
        }
        println!(
            "HV-FACT m5-t15 read_corpus_{} strict_accepted={accepted}/{total}",
            &file[..file.len() - 4]
        );
        assert_eq!(accepted, total, "{file}");
    }
}

// ---------------------------------------------------------------- stack (R-M5-25, R-M5-65)

struct Shape {
    name: &'static str,
    head: &'static str,
    open: &'static str,
    close: &'static str,
    tail: &'static str,
    nests: usize,
}

fn shapes() -> Vec<Shape> {
    let ladder = "(SELECT 1 FROM t WHERE a OR b XOR c AND d = e BETWEEN f AND g LIKE h | i & j << k + l * m ^ ";
    vec![
        Shape {
            name: "mysql-heavy-ladder",
            head: "SELECT ",
            open: ladder,
            close: " LIMIT 1)",
            tail: "",
            nests: 3,
        },
        Shape {
            name: "mysql-assignment-chain",
            head: "SELECT ",
            open: "@a := ",
            close: "",
            tail: "",
            nests: 1,
        },
        Shape {
            name: "mysql-ladder-of-assignments",
            head: "SELECT ",
            open: "@a := a OR b XOR c AND d = e BETWEEN f AND g LIKE h | i & j << k + l * m ^ ",
            close: "",
            tail: "",
            nests: 1,
        },
        Shape {
            name: "mysql-match-against-in-subqueries",
            head: "SELECT ",
            open: "(SELECT MATCH (a) AGAINST (",
            close: " IN BOOLEAN MODE))",
            tail: "",
            nests: 3,
        },
        Shape {
            name: "mysql-window-calls-in-subqueries",
            head: "SELECT ",
            open: "(SELECT SUM(CASE WHEN ",
            close: " THEN 1 END) OVER (PARTITION BY a ORDER BY b ROWS 1 PRECEDING))",
            tail: "",
            nests: 4,
        },
        Shape {
            name: "mysql-derived-tables",
            head: "SELECT * FROM ",
            open: "(SELECT * FROM ",
            close: " AS d)",
            tail: "",
            nests: 2,
        },
        Shape {
            name: "mysql-ladder-in-on-duplicate-key",
            head: "INSERT INTO t VALUES (1) ON DUPLICATE KEY UPDATE a = ",
            open: ladder,
            close: " LIMIT 1)",
            tail: ", b = 2",
            nests: 3,
        },
        Shape {
            name: "mysql-ladder-in-multi-table-update",
            head: "UPDATE t JOIN u ON t.a = u.a SET t.b = ",
            open: ladder,
            close: " LIMIT 1)",
            tail: " WHERE c = 1",
            nests: 3,
        },
        Shape {
            name: "mysql-ladder-in-cte-bodies",
            head: "WITH x AS ",
            open: "(WITH y AS (SELECT 1) SELECT a OR b XOR c AND d = e BETWEEN f AND g LIKE h | i & j << k + l * m ^ ",
            close: " FROM y)",
            tail: " SELECT * FROM x",
            nests: 3,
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

/// R-M5-25, R-M5-64, R-M5-65 for Task 15's shapes: at exactly `Limits::EDITOR.max_depth` depth
/// units a MySQL parse uses at most half the parser stack from the pool job's entry, leaves at
/// least 512 KiB under the stack guard's budget, never trips the stack guard, and two units
/// more is `TooDeep` from the depth guard. Debug and release; `HV-FACT m5-t15` lines.
#[test]
fn mysql_shapes_fit_half_the_parser_stack() {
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
            "HV-FACT m5-t15 {profile} {} nests_per_unit={} bytes_per_unit={per_unit} \
             bytes_at_max_depth={at_max} from_job={from_job}",
            s.name, s.nests
        );
    }
}

/// 10,000 units of each shape: `TooDeep` from the depth guard (never the stack guard, never a
/// crash), lossless, and Strict rejects.
#[test]
fn deep_mysql_shapes_are_too_deep_not_a_crash() {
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

/// Every statement node of the goldens is a `Stmt` the typed AST reads.
#[test]
fn golden_statements_cast_to_stmt() {
    for g in goldens() {
        let file = SourceFile::cast(root(&tolerant(&g.sql, g.ctx()))).unwrap();
        let s: Vec<Stmt> = file.statements().collect();
        assert_eq!(s.len(), 1, "{}", g.path.display());
    }
}
