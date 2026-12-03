//! M5 Task 37 (R-M5-17): conformance tests for the dialect facts M5 inferred, against the
//! servers themselves. A failing row changes the table (the data) or the resolver's matrix,
//! never the test.
//!
//! - **C-P1 precedence** (`precedence_rows_match_servers`; SQLite in process:
//!   `sqlite_precedence_rows_match_the_bundled_server`): one row per precedence-table row
//!   (`sql-dialect/data/prec/*.toml`, ADR 0010 `## m5-t04b*`). A row is an expression `e`, the
//!   grouping our table gives it written with parentheses (`ours`) and, where one exists as SQL,
//!   another grouping (`other`). Our parse of `e` must equal our parse of `ours` once
//!   parentheses are dropped and flat chains folded left (the canonical tree, below); on the
//!   server, `e` and `ours` must give the same answer and `other` a different one (so the row
//!   tells the groupings apart). A set-operation row compares our tree's shape with the row's
//!   and counts the rows of each grouping on the server.
//! - **C-R1 select-alias visibility** (`select_alias_visibility_matrix`; SQLite in process:
//!   `sqlite_select_alias_visibility_matrix`): one row per entry of the C-R1 tables of ADR 0010
//!   `## m5-t21-fr1` and `## m5-t21-fr2`. The resolver reads the row's statement over a catalog
//!   of the tables `t(a, b)`, `u(k)`, `b(x, y)`; the server runs the same statement over
//!   derived tables of the same names (the fixture database holds none of them, and the
//!   read-only account creates nothing). Each reading the server could take is written as a
//!   companion statement (the name replaced by the alias's expression, or qualified with its
//!   table); the server's reading is the one whose answer (rows, or error code) equals the
//!   statement's, and "error" is an undefined-column error. The server's reading must be the
//!   resolver's; a row the resolver leaves `Unknown` (not pinned) only checks that the server's
//!   answer picks exactly one reading.
//! - **C-R2** `pg_search_path_pg_temp_and_catalog`, **C-R4** `mariadb_identifier_comparison`,
//!   **C-P2** `pg_transactional_ddl_rollback`, the **PG error position** `P`
//!   (`pg_error_position_is_in_characters`, for Task 39) and **C-P3**
//!   `pg_utility_statements_reject_protocol_parameters` (M3 pinned no such test: the M3 ledger
//!   and the M3 test files hold none).
//!
//! Accounts: C-P1, C-R1, C-R4 and the error position run as the read-only fixture account
//! `hv_ro` (read-only profile: no `CLIENT_MULTI_STATEMENTS`, `SET SESSION TRANSACTION READ
//! ONLY`) and send only `SELECT`s, one statement per round trip, plus `SET SESSION sql_mode`
//! around the two mode rows `my-03n`/`my-04c` (controller ruling: session only, nothing
//! created; the session's mode is restored after each). C-R2, C-P2 and C-P3's DDL rows
//! run as `hv_test` inside one transaction that is always rolled back (PostgreSQL DDL is
//! transactional, which C-P2 itself checks): nothing they create survives the test, even a
//! failing one (closing the connection aborts the transaction). Facts are printed as
//! `HV-FACT m5-t37 …` lines. Run with `cargo xtask docker test --set pr|full -p hacivat-exec
//! --test docker_m5_conformance` (CI's `docker-full`).

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;

use common::matrix::{Line, code_of, deps, docker_enabled, profile_of, server_lines};
use hacivat_driver::{ExecOpts, Protocol, QueryEvent, QuerySpec, ServerMessage};
use hacivat_proto::{DbmsKind, Department};
use hacivat_secrets::SecretString;
use hacivat_session::pipeline::{
    ConnectRequest, Interaction, LiveConnection, Progress, Purpose, connect,
};
use hacivat_values::{BindValue, LogicalType};
use sql_catalog::MemCatalog;
use sql_catalog::lookup::Lookup;
use sql_dialect::prec::prec_table;
use sql_dialect::{DialectCtx, DialectId, ServerVersion};
use sql_ident::key::{IdentCtx, NameClass, match_key, pinned_column_eq};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_resolve::{
    CatalogLookup, NameKind, PinnedSession, RelationLookup, Resolved, StmtContext, build_scopes,
    resolve_name,
};
use sql_split::{ParamDiag, ParamSettings, StmtHead, scan_params};
use sql_syntax::ast::{AstNode, Stmt};
use sql_syntax::{NodeOrToken, SyntaxKind as K, SyntaxNode, SyntaxNodePtr, TextRange, TextSize};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Prints one `HV-FACT m5-t37 …` line to the process's stdout (libtest captures only `print!`).
macro_rules! fact {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let line = format!("HV-FACT m5-t37 {}", format!($($arg)*)).replace('\n', " ");
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }};
}

// =============================================================================================
// Parsing on a big stack (R-M5-25) and the canonical tree

/// Runs `f` on a big-stack thread (every parse and resolution belongs on one, R-M5-25).
fn big<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    sql_text::stack::spawn_big_stack("t37".into(), f)
        .expect("a thread")
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

/// A syntax tree with parentheses dropped and flat chains folded left: two texts that differ
/// only in parentheses that restate the parser's own grouping have equal trees.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Canon {
    Tok(String),
    Node(K, Vec<Canon>),
    /// One binary step of a folded chain (`BIN_EXPR`, `SET_OPERATION`): left, operator, right.
    Bin(Box<Canon>, String, Box<Canon>),
}

fn significant(n: &SyntaxNode) -> Vec<NodeOrToken<SyntaxNode, sql_syntax::SyntaxToken>> {
    n.children_with_tokens()
        .filter(|e| !e.kind().is_trivia())
        .collect()
}

fn token_text(t: &sql_syntax::SyntaxToken) -> String {
    if t.kind() == K::WORD {
        t.text().to_ascii_uppercase()
    } else {
        t.text().to_string()
    }
}

fn canon(n: &SyntaxNode) -> Canon {
    let kids = significant(n);
    let only_node = match kids.as_slice() {
        [NodeOrToken::Node(c)] => Some(c.clone()),
        _ => None,
    };
    match n.kind() {
        // `( e )` and `( query )` are their content; a statement that is only its body too.
        K::PAREN_EXPR | K::PAREN_QUERY => {
            let inner: Vec<SyntaxNode> = n.children().collect();
            if let [c] = inner.as_slice() {
                return canon(c);
            }
        }
        K::SELECT_STMT if only_node.is_some() => {
            return canon(&only_node.expect("checked"));
        }
        K::BIN_EXPR | K::SET_OPERATION => {
            let mut operands = Vec::new();
            let mut ops: Vec<String> = Vec::new();
            let mut op = String::new();
            for e in kids {
                match e {
                    NodeOrToken::Node(c) if c.kind() != K::BIN_OP => {
                        if !operands.is_empty() {
                            ops.push(std::mem::take(&mut op).trim().to_string());
                        }
                        operands.push(canon(&c));
                    }
                    NodeOrToken::Node(c) => {
                        for t in c
                            .descendants_with_tokens()
                            .filter_map(|e| e.into_token())
                            .filter(|t| !t.kind().is_trivia())
                        {
                            op.push_str(&token_text(&t));
                            op.push(' ');
                        }
                    }
                    NodeOrToken::Token(t) => {
                        op.push_str(&token_text(&t));
                        op.push(' ');
                    }
                }
            }
            let mut it = operands.into_iter();
            let mut acc = it.next().expect("a chain has an operand");
            for (rhs, o) in it.zip(ops) {
                acc = Canon::Bin(Box::new(acc), o, Box::new(rhs));
            }
            return acc;
        }
        _ => {}
    }
    Canon::Node(
        n.kind(),
        kids.into_iter()
            .map(|e| match e {
                NodeOrToken::Node(c) => canon(&c),
                NodeOrToken::Token(t) => Canon::Tok(token_text(&t)),
            })
            .collect(),
    )
}

/// `text` parsed in `d` (Tolerant, editor limits): the first statement's canonical tree, or
/// the parse errors.
fn canonical(text: &str, d: DialectCtx) -> Result<Canon, String> {
    let text = text.to_string();
    big(move || {
        let p = parse_statement(&text, &d, ParseMode::Tolerant, Limits::EDITOR);
        if !p.errors.is_empty() {
            return Err(format!("{:?}", p.errors));
        }
        let root = SyntaxNode::new_root(p.green);
        let stmt = root.first_child().ok_or("no statement")?;
        Ok(canon(&stmt))
    })
}

/// The set operations of a query as `UNION(1,INTERSECT(2,3))` (a flat run of one level with
/// mixed operators: `UNION|EXCEPT(1,2,3)`), as Task 4b's `expr_prec.rs` prints them.
fn set_shape(text: &str, d: DialectCtx) -> Result<String, String> {
    fn go(n: &SyntaxNode) -> String {
        match n.kind() {
            K::SET_OPERATION => {
                let ops: Vec<String> = n
                    .children_with_tokens()
                    .filter_map(|e| e.into_token())
                    .filter(|t| t.kind() == K::WORD)
                    .map(|t| t.text().to_ascii_uppercase())
                    .collect();
                let mut uniq = ops.clone();
                uniq.dedup();
                let label = if uniq.len() == 1 {
                    uniq[0].clone()
                } else {
                    ops.join("|")
                };
                let args: Vec<String> = n.children().map(|c| go(&c)).collect();
                format!("{label}({})", args.join(","))
            }
            K::SELECT_CORE => n
                .text()
                .to_string()
                .trim()
                .trim_start_matches("SELECT")
                .trim()
                .to_string(),
            K::PAREN_QUERY | K::SELECT_STMT => match n.children().collect::<Vec<_>>().as_slice() {
                [c] => go(c),
                _ => n.text().to_string(),
            },
            _ => n.text().to_string(),
        }
    }
    let text = text.to_string();
    big(move || {
        let p = parse_statement(&text, &d, ParseMode::Tolerant, Limits::EDITOR);
        if !p.errors.is_empty() {
            return Err(format!("{:?}", p.errors));
        }
        let root = SyntaxNode::new_root(p.green);
        let stmt = root.first_child().ok_or("no statement")?;
        let body = stmt.first_child().ok_or("no body")?;
        Ok(go(&body))
    })
}

// =============================================================================================
// Server answers

/// A statement's answer: its rows (each value as text, `NULL` for NULL), or its error code
/// (MySQL's vendor code, PostgreSQL's SQLSTATE; SQLite's message).
type Answer = Result<Vec<Vec<String>>, String>;

fn sorted(mut a: Answer, sort: bool) -> Answer {
    if sort && let Ok(rows) = &mut a {
        rows.sort();
    }
    a
}

/// A direct connection that is not a console: the read-only fixture account `hv_ro` (T20's
/// oracle method), or the test account `hv_test`.
struct Conn {
    id: String,
    live: Option<LiveConnection>,
}

impl Conn {
    /// `hv_ro`, read-only, on the line's own database.
    async fn read_only(line: &Line) -> Conn {
        Conn::open(line, Some("hv_ro"), true).await
    }

    /// `hv_test` (the fixtures' owner), read-write.
    async fn admin(line: &Line) -> Conn {
        Conn::open(line, None, false).await
    }

    async fn open(line: &Line, user: Option<&str>, read_only: bool) -> Conn {
        let mut p = profile_of(line);
        p.read_only = read_only;
        p.allow_unsupported_server = true;
        if let Some(u) = user {
            p.user = Some(u.to_string());
        }
        let request = ConnectRequest {
            read_only,
            profile: Arc::new(p),
            draft_password: line
                .target
                .as_ref()
                .map(|t| SecretString::from(t.password.clone())),
            purpose: Purpose::Main,
            department: Department::Console,
            prior_rejections: 0,
            draft_ssh: Vec::new(),
            overlay_secrets: None,
            plaintext_consent: false,
        };
        let progress = watch::Sender::new(Progress {
            trail: Vec::new(),
            current: None,
            started: Instant::now(),
        });
        let live = connect(
            &deps(),
            request,
            Interaction::Headless,
            CancellationToken::new(),
            progress,
        )
        .await
        .unwrap_or_else(|e| panic!("{} ({user:?}): {:?}", line.id, e.class));
        Conn {
            id: line.id.clone(),
            live: Some(live),
        }
    }

    fn live(&mut self) -> &mut LiveConnection {
        self.live.as_mut().expect("open")
    }

    /// The answer of `sql` (simple protocol), its rows sorted when `sort`.
    async fn answer(&mut self, sql: &str, sort: bool, protocol: Protocol) -> Answer {
        let r = self
            .live()
            .raw()
            .execute(
                sql,
                ExecOpts {
                    max_rows: 1_000,
                    protocol,
                },
            )
            .await;
        let a = match r {
            Ok(s) => Ok(s
                .rows
                .into_iter()
                .map(|r| {
                    r.into_iter()
                        .map(|v| v.unwrap_or_else(|| "NULL".into()))
                        .collect()
                })
                .collect()),
            Err(e) => {
                Err(code_of(e.server.as_ref()).unwrap_or_else(|| format!("kind:{:?}", e.kind)))
            }
        };
        sorted(a, sort)
    }

    /// The first value of `sql`'s first row; panics with the line and code when it fails.
    async fn value(&mut self, sql: &str) -> String {
        match self.answer(sql, false, Protocol::Simple).await {
            Ok(rows) => rows
                .into_iter()
                .next()
                .and_then(|r| r.into_iter().next())
                .unwrap_or_default(),
            Err(code) => panic!("{}: `{sql}`: {code}", self.id),
        }
    }

    /// Runs control text (`BEGIN`, `SET LOCAL …`, fixture DDL); panics on failure.
    async fn run(&mut self, sql: &str) {
        let id = self.id.clone();
        if let Err(e) = self.live().raw().batch(sql).await {
            panic!(
                "{id}: `{sql}`: {:?} {:?}",
                e.kind,
                code_of(e.server.as_ref())
            );
        }
    }

    /// The server message of `sql`, which must fail (`protocol` as given).
    async fn error_of(&mut self, sql: &str, protocol: Protocol) -> ServerMessage {
        let id = self.id.clone();
        match self
            .live()
            .raw()
            .execute(
                sql,
                ExecOpts {
                    max_rows: 10,
                    protocol,
                },
            )
            .await
        {
            Ok(_) => panic!("{id}: `{sql}` ran; an error was expected"),
            Err(e) => e
                .server
                .unwrap_or_else(|| panic!("{id}: `{sql}`: {:?} without a message", e.kind)),
        }
    }

    /// Sends `sql` with `binds` as protocol-level parameters (extended protocol, one result,
    /// never suspended) and reads it to its end: `Ok` or the server's code.
    async fn with_binds(&mut self, sql: &str, binds: &[BindValue]) -> Result<(), String> {
        let spec = QuerySpec {
            sql,
            binds,
            protocol: Protocol::Extended,
            suspendable: false,
            first_rows: 10,
            chunk_rows: 100,
            chunk_bytes: 1 << 20,
            cell_cap: 1 << 16,
            max_result_sets: 1,
        };
        let code = |e: hacivat_driver::RawError| {
            code_of(e.server.as_ref()).unwrap_or_else(|| format!("kind:{:?}", e.kind))
        };
        let raw = self.live().raw();
        raw.query(spec).await.map_err(code)?;
        loop {
            match raw.next_event().await.map_err(code)? {
                QueryEvent::Done(_) => return Ok(()),
                _ => continue,
            }
        }
    }

    async fn close(mut self) {
        if let Some(live) = self.live.take() {
            live.close().await;
        }
    }
}

/// The answer of `sql` on an in-memory SQLite database (the bundled library), its rows sorted
/// when `sort`. Values are tagged with their storage class (`i:2`, `t:2`), since SQLite's
/// text `'12'` and integer `12` are different answers.
fn sqlite_answer(db: &rusqlite::Connection, sql: &str, sort: bool) -> Answer {
    use rusqlite::types::ValueRef;
    let run = || -> rusqlite::Result<Vec<Vec<String>>> {
        let mut st = db.prepare(sql)?;
        let width = st.column_count();
        let mut rows = st.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let mut row = Vec::new();
            for i in 0..width {
                row.push(match r.get_ref(i)? {
                    ValueRef::Null => "NULL".to_string(),
                    ValueRef::Integer(v) => format!("i:{v}"),
                    ValueRef::Real(v) => format!("r:{v}"),
                    ValueRef::Text(t) => format!("t:{}", String::from_utf8_lossy(t)),
                    ValueRef::Blob(b) => format!("b:{b:?}"),
                });
            }
            out.push(row);
        }
        Ok(out)
    };
    sorted(run().map_err(|e| e.to_string()), sort)
}

/// The dialect of a server line, at the line's major version.
/// The dialect of a server line at the version its server reported (the line's major when it
/// reported none).
fn dialect_of(line: &Line, conn: &mut Conn) -> DialectCtx {
    let id = match line.engine {
        DbmsKind::Postgres => DialectId::Postgres,
        DbmsKind::MySql => DialectId::MySql,
        DbmsKind::MariaDb => DialectId::MariaDb,
        other => panic!("{}: no server dialect for {other:?}", line.id),
    };
    let short = |n: u32| u16::try_from(n).unwrap_or(u16::MAX);
    let v = match &conn.live().server.version {
        Some(v) => ServerVersion::new(short(v.major), short(v.minor), short(v.patch)),
        None => {
            let mut parts = line
                .target()
                .major
                .split('.')
                .map(|p| p.parse::<u16>().unwrap_or(0));
            ServerVersion::new(parts.next().unwrap_or(0), parts.next().unwrap_or(0), 0)
        }
    };
    fact!("version line={} dialect={id:?} version={v:?}", line.id);
    DialectCtx::new(id, Some(v))
}

// =============================================================================================
// C-P1: precedence

/// One precedence row's conformance case.
struct PrecCase {
    /// The table row (`my-10i`).
    id: &'static str,
    /// An expression (`SELECT <e>`), or a whole query when `shape` is set.
    e: &'static str,
    /// `e` with our table's grouping in parentheses (a query's: a statement counting the rows
    /// of that grouping, when the dialect cannot parenthesise a compound member).
    ours: &'static str,
    /// Another grouping of the same tokens, where it is SQL; its answer must differ from
    /// `ours`'. `None`: the other grouping is no valid statement, so `e` running at all and
    /// answering as `ours` is the evidence.
    other: Option<&'static str>,
    /// A query row: our tree's set-operation shape (`set_shape`); `ours`/`other` are counted as
    /// `SELECT count(*) FROM (…) AS x`.
    shape: Option<&'static str>,
    /// Not on MariaDB (the operator is MySQL's alone).
    mysql_only: bool,
    /// A MySQL `sql_mode` flag the row needs (`PIPES_AS_CONCAT`, `HIGH_NOT_PRECEDENCE`): set on
    /// the oracle's own session around the row (controller ruling: session only, nothing
    /// created), and given to our parser as the matching `LexModes` flag.
    mode: Option<&'static str>,
}

/// `d` with the row's `sql_mode` flag in its lexical modes.
fn with_mode(mut d: DialectCtx, mode: Option<&str>) -> DialectCtx {
    match mode {
        None => {}
        Some("PIPES_AS_CONCAT") => d.modes.pipes_as_concat = true,
        Some("HIGH_NOT_PRECEDENCE") => d.modes.high_not_precedence = true,
        Some(other) => panic!("no lexical mode for sql_mode {other}"),
    }
    d
}

const fn ex(
    id: &'static str,
    e: &'static str,
    ours: &'static str,
    other: &'static str,
) -> PrecCase {
    PrecCase {
        id,
        e,
        ours,
        other: Some(other),
        shape: None,
        mysql_only: false,
        mode: None,
    }
}

const fn query(
    id: &'static str,
    e: &'static str,
    shape: &'static str,
    ours: &'static str,
    other: &'static str,
) -> PrecCase {
    PrecCase {
        id,
        e,
        ours,
        other: Some(other),
        shape: Some(shape),
        mysql_only: false,
        mode: None,
    }
}

/// MySQL and MariaDB (`sql-dialect/data/prec/mysql.toml`). Values are MySQL's: booleans are
/// 0/1, `-1` in a bit operation is a 64-bit unsigned value.
const MYSQL_PREC: &[PrecCase] = &[
    // INTERVAL's operand is a whole expression up to its unit (`INTERVAL expr unit`): the other
    // reading (`INTERVAL 1` and a stray `+ 1 DAY`) is not SQL.
    PrecCase {
        id: "my-01",
        e: "'2020-01-01' + INTERVAL 1 + 1 DAY",
        ours: "'2020-01-01' + INTERVAL (1 + 1) DAY",
        other: None,
        shape: None,
        mysql_only: false,
        mode: None,
    },
    ex(
        "my-02b",
        "BINARY 'a' = 'A'",
        "(BINARY 'a') = 'A'",
        "BINARY ('a' = 'A')",
    ),
    ex(
        "my-02c",
        "_utf8mb4'a' = _utf8mb4'A' COLLATE utf8mb4_bin",
        "_utf8mb4'a' = (_utf8mb4'A' COLLATE utf8mb4_bin)",
        "(_utf8mb4'a' = _utf8mb4'A') COLLATE utf8mb4_bin",
    ),
    ex("my-03", "!1 = 2", "(!1) = 2", "!(1 = 2)"),
    // HIGH_NOT_PRECEDENCE: NOT binds as `!` does, tighter than BETWEEN.
    PrecCase {
        id: "my-03n",
        e: "NOT 1 BETWEEN -5 AND 5",
        ours: "(NOT 1) BETWEEN -5 AND 5",
        other: Some("NOT (1 BETWEEN -5 AND 5)"),
        shape: None,
        mysql_only: false,
        mode: Some("HIGH_NOT_PRECEDENCE"),
    },
    ex("my-04", "-1 ^ 1", "(-1) ^ 1", "-(1 ^ 1)"),
    // PIPES_AS_CONCAT: `||` concatenates, between `^` and the unary operators.
    PrecCase {
        id: "my-04c",
        e: "1 || 2 ^ 3",
        ours: "(1 || 2) ^ 3",
        other: Some("1 || (2 ^ 3)"),
        shape: None,
        mysql_only: false,
        mode: Some("PIPES_AS_CONCAT"),
    },
    ex("my-05", "2 * 3 ^ 1", "2 * (3 ^ 1)", "(2 * 3) ^ 1"),
    ex(
        "my-06",
        "1 + 7 DIV 2 MOD 2",
        "1 + ((7 DIV 2) MOD 2)",
        "(1 + 7) DIV 2 MOD 2",
    ),
    ex(
        "my-07",
        "1 << 3 - 2 + 1",
        "1 << ((3 - 2) + 1)",
        "(1 << 3) - 2 + 1",
    ),
    ex("my-08", "6 & 1 << 2", "6 & (1 << 2)", "(6 & 1) << 2"),
    ex("my-09", "4 | 2 & 1", "4 | (2 & 1)", "(4 | 2) & 1"),
    ex("my-10", "3 = 1 | 2", "3 = (1 | 2)", "(3 = 1) | 2"),
    ex(
        "my-10i",
        "2 = 2 IN (1, 2)",
        "2 = (2 IN (1, 2))",
        "(2 = 2) IN (1, 2)",
    ),
    ex(
        "my-10b",
        "2 = 2 BETWEEN 1 AND 3",
        "2 = (2 BETWEEN 1 AND 3)",
        "(2 = 2) BETWEEN 1 AND 3",
    ),
    ex(
        "my-10l",
        "'1' = 'a' LIKE 'a'",
        "'1' = ('a' LIKE 'a')",
        "('1' = 'a') LIKE 'a'",
    ),
    ex(
        "my-10r",
        "'1' = 'a' REGEXP 'a'",
        "'1' = ('a' REGEXP 'a')",
        "('1' = 'a') REGEXP 'a'",
    ),
    ex(
        "my-10m",
        "'1' = 'a' SOUNDS LIKE 'a'",
        "'1' = ('a' SOUNDS LIKE 'a')",
        "('1' = 'a') SOUNDS LIKE 'a'",
    ),
    // A comparison's result is a JSON boolean to MEMBER OF, never the number 0 or 1 (CI run
    // 46878545646: `(1 = 2) MEMBER OF ('[0]')` is 0 on MySQL 8.0), so the other grouping is
    // chosen false either way: `(0 = 2) MEMBER OF ('[1]')` is 0 whether `0 = 2` is false or
    // 0, while ours is `0 = (2 MEMBER OF ('[1]'))` = `0 = 0` = 1.
    PrecCase {
        id: "my-10m",
        e: "0 = 2 MEMBER OF ('[1]')",
        ours: "0 = (2 MEMBER OF ('[1]'))",
        other: Some("(0 = 2) MEMBER OF ('[1]')"),
        shape: None,
        mysql_only: true,
        mode: None,
    },
    ex("my-11", "3 = 3 = 1", "(3 = 3) = 1", "3 = (3 = 1)"),
    ex(
        "my-11s",
        "2 = 0 IS FALSE",
        "(2 = 0) IS FALSE",
        "2 = (0 IS FALSE)",
    ),
    ex(
        "my-13",
        "NOT 1 BETWEEN 2 AND 3",
        "NOT (1 BETWEEN 2 AND 3)",
        "(NOT 1) BETWEEN 2 AND 3",
    ),
    ex(
        "my-14",
        "1 XOR 1 AND 0",
        "1 XOR (1 AND 0)",
        "(1 XOR 1) AND 0",
    ),
    ex("my-15", "1 OR 1 XOR 1", "1 OR (1 XOR 1)", "(1 OR 1) XOR 1"),
    ex("my-16", "1 OR 1 AND 0", "1 OR (1 AND 0)", "(1 OR 1) AND 0"),
    ex("my-16p", "1 || 1 AND 0", "1 || (1 AND 0)", "(1 || 1) AND 0"),
    query(
        "my-set-1",
        "SELECT 1 UNION SELECT 2 INTERSECT SELECT 3",
        "UNION(1,INTERSECT(2,3))",
        "SELECT 1 UNION (SELECT 2 INTERSECT SELECT 3)",
        "(SELECT 1 UNION SELECT 2) INTERSECT SELECT 3",
    ),
    query(
        "my-set-2",
        "SELECT 1 UNION SELECT 2 EXCEPT SELECT 1",
        "UNION|EXCEPT(1,2,1)",
        "(SELECT 1 UNION SELECT 2) EXCEPT SELECT 1",
        "SELECT 1 UNION (SELECT 2 EXCEPT SELECT 1)",
    ),
];

/// MySQL rows with no case, and why (no answer that depends on the grouping).
const MYSQL_PREC_NOT_CHECKED: &[(&str, &str)] = &[(
    "my-17",
    "an assignment's value is its right-hand side under every grouping; only reading the \
         variable back (a second statement) would tell",
)];

/// PostgreSQL (`pg.toml`): the rows whose grouping a typed answer can show. Task 19's
/// libpg_query differential checks the PostgreSQL grammar as a whole.
const PG_PREC: &[PrecCase] = &[
    // `::` binds tighter than unary minus: `-(32768::int2)` overflows; `(-32768)::int2` fits.
    ex("pg-02", "-32768::int2", "-(32768::int2)", "(-32768)::int2"),
    ex("pg-04", "-2 ^ 2", "(-2) ^ 2", "-(2 ^ 2)"),
    ex("pg-07", "2 * 3 ^ 2", "2 * (3 ^ 2)", "(2 * 3) ^ 2"),
    ex("pg-08", "1 + 2 * 3", "1 + (2 * 3)", "(1 + 2) * 3"),
    ex("pg-09", "2 << 1 + 1", "2 << (1 + 1)", "(2 << 1) + 1"),
    ex("pg-10", "8 >> 1 >> 1", "(8 >> 1) >> 1", "8 >> (1 >> 1)"),
    ex("pg-10p", "@ -2 + 1", "@ ((-2) + 1)", "(@ -2) + 1"),
    ex(
        "pg-11b",
        "false = 3 BETWEEN 1 AND 2",
        "false = (3 BETWEEN 1 AND 2)",
        "(false = 3) BETWEEN 1 AND 2",
    ),
    ex(
        "pg-11i",
        "false = 2 IN (1)",
        "false = (2 IN (1))",
        "(false = 2) IN (1)",
    ),
    ex(
        "pg-11l",
        "false = 'a' LIKE 'b'",
        "false = ('a' LIKE 'b')",
        "(false = 'a') LIKE 'b'",
    ),
    ex(
        "pg-12",
        "1 = 2 IS FALSE",
        "(1 = 2) IS FALSE",
        "1 = (2 IS FALSE)",
    ),
    ex("pg-13n", "1 = 2 ISNULL", "(1 = 2) ISNULL", "1 = (2 ISNULL)"),
    ex("pg-14", "NOT 1 = 2", "NOT (1 = 2)", "(NOT 1) = 2"),
    ex(
        "pg-15",
        "true OR true AND false",
        "true OR (true AND false)",
        "(true OR true) AND false",
    ),
    ex(
        "pg-16",
        "false AND false OR true",
        "(false AND false) OR true",
        "false AND (false OR true)",
    ),
    query(
        "pg-set-1",
        "SELECT 1 UNION SELECT 2 INTERSECT SELECT 3",
        "UNION(1,INTERSECT(2,3))",
        "SELECT 1 UNION (SELECT 2 INTERSECT SELECT 3)",
        "(SELECT 1 UNION SELECT 2) INTERSECT SELECT 3",
    ),
    query(
        "pg-set-2",
        "SELECT 1 UNION SELECT 2 EXCEPT SELECT 1",
        "UNION|EXCEPT(1,2,1)",
        "(SELECT 1 UNION SELECT 2) EXCEPT SELECT 1",
        "SELECT 1 UNION (SELECT 2 EXCEPT SELECT 1)",
    ),
];

/// SQLite (`sqlite.toml`), on the bundled library. SQLite cannot parenthesise a compound
/// member, so the set-operation row's groupings are spelled with derived tables.
const SQLITE_PREC: &[PrecCase] = &[
    ex("sq-01", "-1 || 2", "(-1) || 2", "-(1 || 2)"),
    ex(
        "sq-02",
        "'a' = 'A' COLLATE nocase",
        "'a' = ('A' COLLATE nocase)",
        "('a' = 'A') COLLATE nocase",
    ),
    ex("sq-03", "2 || 3 * 2", "(2 || 3) * 2", "2 || (3 * 2)"),
    ex("sq-04", "1 + 2 * 3", "1 + (2 * 3)", "(1 + 2) * 3"),
    ex("sq-05", "1 << 1 + 1", "1 << (1 + 1)", "(1 << 1) + 1"),
    ex("sq-06", "4 | 2 & 1", "(4 | 2) & 1", "4 | (2 & 1)"),
    ex(
        "sq-07",
        "'%' LIKE 'x%' ESCAPE 'x' = 1",
        "('%' LIKE 'x%' ESCAPE 'x') = 1",
        "'%' LIKE 'x%' ESCAPE ('x' = 1)",
    ),
    ex("sq-08", "2 = 2 < 3", "2 = (2 < 3)", "(2 = 2) < 3"),
    ex("sq-09", "2 = 2 = 1", "(2 = 2) = 1", "2 = (2 = 1)"),
    ex("sq-09s", "2 IS 2 = 1", "(2 IS 2) = 1", "2 IS (2 = 1)"),
    ex("sq-09i", "2 IN (2) = 1", "(2 IN (2)) = 1", "2 IN (2 = 1)"),
    ex(
        "sq-09l",
        "'a' GLOB 'a' = 1",
        "('a' GLOB 'a') = 1",
        "'a' GLOB ('a' = 1)",
    ),
    ex(
        "sq-09b",
        "2 BETWEEN 1 AND 3 = 1",
        "(2 BETWEEN 1 AND 3) = 1",
        "2 BETWEEN 1 AND (3 = 1)",
    ),
    ex(
        "sq-09n",
        "0 = NULL NOTNULL",
        "(0 = NULL) NOTNULL",
        "0 = (NULL NOTNULL)",
    ),
    ex("sq-10", "NOT 2 = 3", "NOT (2 = 3)", "(NOT 2) = 3"),
    ex("sq-11", "1 OR 1 AND 0", "1 OR (1 AND 0)", "(1 OR 1) AND 0"),
    ex("sq-12", "0 AND 0 OR 1", "(0 AND 0) OR 1", "0 AND (0 OR 1)"),
    query(
        "sq-set-1",
        "SELECT 1 UNION SELECT 2 INTERSECT SELECT 2",
        "UNION|INTERSECT(1,2,2)",
        "SELECT * FROM (SELECT 1 UNION SELECT 2) INTERSECT SELECT 2",
        "SELECT 1 UNION SELECT * FROM (SELECT 2 INTERSECT SELECT 2)",
    ),
];

/// PostgreSQL rows left to Task 19's libpg_query differential: their answers do not depend on
/// the grouping in a way a single typed `SELECT` shows without a fixture.
const PG_PREC_NOT_CHECKED: &[(&str, &str)] = &[
    ("pg-01", "field selection: Task 19's differential"),
    ("pg-03", "subscripts: Task 19's differential"),
    ("pg-05", "COLLATE: Task 19's differential"),
    ("pg-06", "AT TIME ZONE: Task 19's differential"),
    (
        "pg-13",
        "IS NOT NULL: Task 19's differential (pg-12's case reads IS FALSE)",
    ),
];

/// Every row id of `d`'s table has a case or a reason (and no case names a missing row).
fn assert_cases_cover_the_table(d: DialectId, cases: &[PrecCase], not_checked: &[(&str, &str)]) {
    let t = prec_table(d).expect("the dialect's table");
    let ids: BTreeSet<String> = t
        .rows
        .iter()
        .map(|r| r.id.clone())
        .chain(t.set_ops.iter().map(|r| r.id.clone()))
        .collect();
    let covered: BTreeSet<String> = cases
        .iter()
        .map(|c| c.id.to_string())
        .chain(not_checked.iter().map(|(id, _)| id.to_string()))
        .collect();
    assert_eq!(
        ids, covered,
        "{d:?}: rows without a case or a reason, or names of no row"
    );
    for (id, _) in not_checked {
        assert!(
            cases.iter().all(|c| c.id != *id),
            "{d:?}: {id} has a case and a reason"
        );
    }
}

/// Our side of a row: the tree of `e` is the tree of `ours` (or a query's shape is the row's).
fn assert_our_grouping(c: &PrecCase, d: DialectCtx, line: &str) {
    let d = with_mode(d, c.mode);
    if let Some(shape) = c.shape {
        let got = set_shape(c.e, d).unwrap_or_else(|e| panic!("{line} {}: {}: {e}", c.id, c.e));
        assert_eq!(
            got, shape,
            "{line} {}: our set-operation grouping of `{}`",
            c.id, c.e
        );
        return;
    }
    let e = canonical(&format!("SELECT {}", c.e), d)
        .unwrap_or_else(|err| panic!("{line} {}: `{}`: {err}", c.id, c.e));
    let ours = canonical(&format!("SELECT {}", c.ours), d)
        .unwrap_or_else(|err| panic!("{line} {}: `{}`: {err}", c.id, c.ours));
    assert_eq!(
        e, ours,
        "{line} {}: our parse of `{}` is not the grouping `{}`",
        c.id, c.e, c.ours
    );
    if let Some(other) = c.other
        && let Ok(o) = canonical(&format!("SELECT {other}"), d)
    {
        assert_ne!(e, o, "{line} {}: `{other}` is no other grouping", c.id);
    }
}

/// The three statements a row sends.
fn prec_statements(c: &PrecCase) -> (String, String, Option<String>) {
    match c.shape {
        Some(_) => {
            let count = |q: &str| format!("SELECT count(*) FROM ({q}) AS x");
            (count(c.e), count(c.ours), c.other.map(count))
        }
        None => (
            format!("SELECT {}", c.e),
            format!("SELECT {}", c.ours),
            c.other.map(|o| format!("SELECT {o}")),
        ),
    }
}

/// The server's side of a row: `e` answers as `ours`, and `other` differently.
fn assert_server_grouping(
    c: &PrecCase,
    line: &str,
    e: &Answer,
    ours: &Answer,
    other: Option<&Answer>,
) {
    fact!(
        "prec line={line} row={} e={e:?} ours={ours:?} other={other:?}",
        c.id
    );
    assert_eq!(
        e, ours,
        "{line} {}: the server groups `{}` otherwise than our table (`{}`)",
        c.id, c.e, c.ours
    );
    if let Some(o) = other {
        assert_ne!(
            ours, o,
            "{line} {}: the row does not tell the groupings apart (`{}` and `{:?}`)",
            c.id, c.ours, c.other
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "docker"]
async fn precedence_rows_match_servers() {
    if !docker_enabled() {
        return;
    }
    assert_cases_cover_the_table(DialectId::MySql, MYSQL_PREC, MYSQL_PREC_NOT_CHECKED);
    assert_cases_cover_the_table(DialectId::Postgres, PG_PREC, PG_PREC_NOT_CHECKED);
    for line in server_lines() {
        let cases = if line.is_pg() { PG_PREC } else { MYSQL_PREC };
        let mut conn = Conn::read_only(&line).await;
        let d = dialect_of(&line, &mut conn);
        let mut ran = 0;
        for c in cases {
            if c.mysql_only && line.engine != DbmsKind::MySql {
                continue;
            }
            assert_our_grouping(c, d, &line.id);
            // A mode row: the flag on this session only, the session's own mode restored after.
            let saved = match c.mode {
                Some(flag) => {
                    let saved = conn.value("SELECT @@SESSION.sql_mode").await;
                    conn.run(&format!(
                        "SET SESSION sql_mode = CONCAT(@@SESSION.sql_mode, ',{flag}')"
                    ))
                    .await;
                    let now = conn.value("SELECT @@SESSION.sql_mode").await;
                    assert!(now.contains(flag), "{}: sql_mode {now:?}", line.id);
                    Some(saved)
                }
                None => None,
            };
            let (e, ours, other) = prec_statements(c);
            let e = conn.answer(&e, false, Protocol::Simple).await;
            let ours = conn.answer(&ours, false, Protocol::Simple).await;
            let other = match other {
                Some(o) => Some(conn.answer(&o, false, Protocol::Simple).await),
                None => None,
            };
            if let Some(saved) = saved {
                assert!(
                    !saved.contains('\''),
                    "{}: sql_mode {saved:?} is a list of flags",
                    line.id
                );
                conn.run(&format!("SET SESSION sql_mode = '{saved}'")).await;
            }
            assert_server_grouping(c, &line.id, &e, &ours, other.as_ref());
            ran += 1;
        }
        fact!("prec line={} rows_checked={ran}", line.id);
        conn.close().await;
    }
}

/// Our side of every server row, with no server: the Docker test then fails only on the
/// servers' answers.
#[test]
fn our_groupings_of_every_server_precedence_case() {
    assert_cases_cover_the_table(DialectId::MySql, MYSQL_PREC, MYSQL_PREC_NOT_CHECKED);
    assert_cases_cover_the_table(DialectId::Postgres, PG_PREC, PG_PREC_NOT_CHECKED);
    for d in server_dialects() {
        let cases = if d.id == DialectId::Postgres {
            PG_PREC
        } else {
            MYSQL_PREC
        };
        for c in cases {
            if c.mysql_only && d.id != DialectId::MySql {
                continue;
            }
            assert_our_grouping(c, d, &format!("{:?} {:?}", d.id, d.version));
        }
    }
}

/// The server dialects of the full Docker set (`docker/m2a/README.md`), at an early version of
/// each major, and with no version.
fn server_dialects() -> Vec<DialectCtx> {
    let mut out = Vec::new();
    for (id, versions) in [
        (
            DialectId::Postgres,
            &[(14, 0), (15, 0), (16, 0), (17, 0), (18, 0)][..],
        ),
        (DialectId::MySql, &[(8, 0), (8, 4)][..]),
        (DialectId::MariaDb, &[(10, 6), (10, 11), (11, 4)][..]),
    ] {
        out.push(DialectCtx::new(id, None));
        for &(major, minor) in versions {
            out.push(DialectCtx::new(
                id,
                Some(ServerVersion::new(major, minor, 0)),
            ));
        }
    }
    out
}

#[test]
fn sqlite_precedence_rows_match_the_bundled_server() {
    assert_cases_cover_the_table(DialectId::Sqlite, SQLITE_PREC, &[]);
    let db = rusqlite::Connection::open_in_memory().expect("an in-memory database");
    let d = DialectCtx::new(DialectId::Sqlite, None);
    let line = format!("sqlite-{}", rusqlite::version());
    for c in SQLITE_PREC {
        assert_our_grouping(c, d, &line);
        let (e, ours, other) = prec_statements(c);
        let e = sqlite_answer(&db, &e, false);
        let ours = sqlite_answer(&db, &ours, false);
        let other = other.map(|o| sqlite_answer(&db, &o, false));
        assert_server_grouping(c, &line, &e, &ours, other.as_ref());
    }
}

// =============================================================================================
// C-R1: select-alias visibility

/// What a name reads as: the select list's output name, a column (`t.a`), or nothing (the
/// server's undefined-column error); `Unknown` is the resolver's "not pinned".
#[derive(Debug, Clone, PartialEq, Eq)]
enum Reading {
    Output,
    Col(String),
    Error,
    Unknown,
}

/// The ADR's expectation for one dialect family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Want {
    Output,
    Col(&'static str),
    Error,
    /// Not pinned (the resolver answers `Unknown`).
    Unknown,
    /// The output name and the input column are the same column: either reading.
    Same,
}

/// One C-R1 entry. `sql` and the companions name the tables `{t}`, `{u}`, `{b}`: the resolver
/// reads them as the catalog's tables, the server as derived tables over `data`.
struct AliasCase {
    id: &'static str,
    sql: &'static str,
    /// The name resolved is the end of the first occurrence of `at` in the resolver's text.
    name: &'static str,
    at: &'static str,
    data: &'static [(&'static str, &'static str)],
    /// `sql` with the name read as the output (the alias's expression in its place).
    output: Option<&'static str>,
    /// `sql` with the name read as this column (`t.a`), qualified.
    input: Option<(&'static str, &'static str)>,
    /// Compare rows as a multiset (no ORDER BY decides their order).
    sort: bool,
    /// PostgreSQL, MySQL/MariaDB, SQLite (ADR 0010 `## m5-t21-fr1`/`-fr2`).
    want: [Want; 3],
}

const T_ROWS: &str = "SELECT 1 AS a, 2 AS b UNION ALL SELECT 2, 1";
const U_ROWS: &str = "SELECT 1 AS k";

/// The C-R1 rows: the eleven of `## m5-t21-fr1` (tables `t(a, b)`, `u(k)`) and the six of
/// `## m5-t21-fr2` (tables `b(x, y)`, `u(k)`). Three statements are adapted, the name and its
/// clause kept: fr1-6 and fr2-6 aggregate their select lists (`max(b)`, `max(x)`; a bare
/// non-grouped column fails under either reading on PostgreSQL and MySQL, which would tell
/// nothing), and fr1-9 selects `k` (noted there). The data make each reading's rows differ.
const ALIAS_CASES: &[AliasCase] = &[
    AliasCase {
        id: "fr1-1 ORDER BY alias",
        sql: "SELECT b AS a FROM {t} ORDER BY a",
        name: "a",
        at: "ORDER BY a",
        data: &[("t", T_ROWS)],
        output: Some("SELECT b AS a FROM {t} ORDER BY b"),
        input: Some(("t.a", "SELECT b AS a FROM {t} ORDER BY t.a")),
        sort: false,
        want: [Want::Output, Want::Output, Want::Output],
    },
    AliasCase {
        id: "fr1-2 ORDER BY alias in an expression",
        sql: "SELECT b AS a FROM {t} ORDER BY a + 0",
        name: "a",
        at: "ORDER BY a",
        data: &[("t", T_ROWS)],
        output: Some("SELECT b AS a FROM {t} ORDER BY b + 0"),
        input: Some(("t.a", "SELECT b AS a FROM {t} ORDER BY t.a + 0")),
        sort: false,
        want: [Want::Col("t.a"), Want::Col("t.a"), Want::Col("t.a")],
    },
    AliasCase {
        id: "fr1-3 ORDER BY alias-only name in an expression",
        sql: "SELECT b AS x FROM {t} ORDER BY x + 0",
        name: "x",
        at: "ORDER BY x",
        data: &[("t", T_ROWS)],
        output: Some("SELECT b AS x FROM {t} ORDER BY b + 0"),
        input: None,
        sort: false,
        want: [Want::Error, Want::Output, Want::Output],
    },
    AliasCase {
        id: "fr1-4 GROUP BY alias",
        sql: "SELECT b AS a FROM {t} GROUP BY a",
        name: "a",
        at: "GROUP BY a",
        data: &[("t", "SELECT 1 AS a, 1 AS b UNION ALL SELECT 1, 2")],
        output: Some("SELECT b AS a FROM {t} GROUP BY b"),
        input: Some(("t.a", "SELECT b AS a FROM {t} GROUP BY t.a")),
        sort: true,
        want: [Want::Col("t.a"), Want::Col("t.a"), Want::Col("t.a")],
    },
    AliasCase {
        id: "fr1-5 HAVING alias of an aggregate",
        sql: "SELECT count(*) AS a FROM {t} GROUP BY b HAVING a > 1",
        name: "a",
        at: "HAVING a",
        data: &[(
            "t",
            "SELECT 1 AS a, 1 AS b UNION ALL SELECT 1, 1 UNION ALL SELECT 5, 2",
        )],
        output: Some("SELECT count(*) AS a FROM {t} GROUP BY b HAVING count(*) > 1"),
        input: Some((
            "t.a",
            "SELECT count(*) AS a FROM {t} GROUP BY b HAVING t.a > 1",
        )),
        sort: true,
        want: [Want::Col("t.a"), Want::Output, Want::Col("t.a")],
    },
    AliasCase {
        id: "fr1-6 HAVING alias that is a GROUP BY column",
        sql: "SELECT max(b) AS a FROM {t} GROUP BY a HAVING a > 1",
        name: "a",
        at: "HAVING a",
        data: &[("t", "SELECT 1 AS a, 5 AS b UNION ALL SELECT 2, 0")],
        output: Some("SELECT max(b) AS a FROM {t} GROUP BY a HAVING max(b) > 1"),
        input: Some((
            "t.a",
            "SELECT max(b) AS a FROM {t} GROUP BY a HAVING t.a > 1",
        )),
        sort: true,
        want: [Want::Col("t.a"), Want::Col("t.a"), Want::Col("t.a")],
    },
    AliasCase {
        id: "fr1-7 WHERE alias",
        sql: "SELECT b AS x FROM {t} WHERE x > 0",
        name: "x",
        at: "WHERE x",
        data: &[("t", T_ROWS)],
        output: Some("SELECT b AS x FROM {t} WHERE b > 0"),
        input: None,
        sort: true,
        want: [Want::Error, Want::Error, Want::Output],
    },
    AliasCase {
        id: "fr1-8 ORDER BY a plain column",
        sql: "SELECT b FROM {t} ORDER BY b",
        name: "b",
        at: "ORDER BY b",
        data: &[("t", T_ROWS)],
        output: Some("SELECT b FROM {t} ORDER BY 1"),
        input: Some(("t.b", "SELECT b FROM {t} ORDER BY t.b")),
        sort: false,
        want: [Want::Same, Want::Same, Want::Col("t.b")],
    },
    AliasCase {
        id: "fr1-9 subquery ORDER BY an outer column",
        // The ADR writes `SELECT 1`; the subquery selects `k` here so that its own output
        // names are certain (the resolver keeps PostgreSQL's `?column?` of a literal unknown,
        // which leaves a bare ORDER BY name `Unknown` there).
        sql: "SELECT (SELECT k FROM {u} ORDER BY a) FROM {t}",
        name: "a",
        at: "ORDER BY a",
        data: &[("t", T_ROWS), ("u", U_ROWS)],
        output: None,
        input: Some(("t.a", "SELECT (SELECT k FROM {u} ORDER BY t.a) FROM {t}")),
        sort: true,
        // SQLite: `m5-t21-fr1` had "error" (SQLite 3.51 answers so); the bundled 3.54.1 reads
        // the outer column, and the resolver follows it (## m5-t37, `resolve.rs`).
        want: [Want::Col("t.a"), Want::Col("t.a"), Want::Col("t.a")],
    },
    AliasCase {
        id: "fr1-10 select-list subquery reading an earlier alias",
        sql: "SELECT b AS x, (SELECT x) FROM {t}",
        name: "x",
        at: "(SELECT x",
        data: &[("t", T_ROWS)],
        output: Some("SELECT b AS x, (SELECT b) FROM {t}"),
        input: None,
        sort: true,
        want: [Want::Error, Want::Output, Want::Error],
    },
    AliasCase {
        id: "fr1-11 select-list subquery reading a later alias",
        sql: "SELECT (SELECT x), b AS x FROM {t}",
        name: "x",
        at: "(SELECT x",
        data: &[("t", T_ROWS)],
        output: Some("SELECT (SELECT b), b AS x FROM {t}"),
        input: None,
        sort: true,
        want: [Want::Error, Want::Error, Want::Error],
    },
    AliasCase {
        id: "fr2-1 WHERE subquery reading an alias",
        sql: "SELECT x AS q FROM {b} WHERE EXISTS (SELECT 1 FROM {u} WHERE k = q)",
        name: "q",
        at: "k = q",
        data: &[
            ("b", "SELECT 1 AS x, 10 AS y UNION ALL SELECT 2, 20"),
            ("u", U_ROWS),
        ],
        output: Some("SELECT x AS q FROM {b} WHERE EXISTS (SELECT 1 FROM {u} WHERE k = b.x)"),
        input: None,
        sort: true,
        want: [Want::Error, Want::Error, Want::Output],
    },
    AliasCase {
        id: "fr2-2 WHERE subquery reading an alias that is a column",
        sql: "SELECT x AS y FROM {b} WHERE EXISTS (SELECT 1 FROM {u} WHERE k = y)",
        name: "y",
        at: "k = y",
        data: &[
            ("b", "SELECT 1 AS x, 2 AS y UNION ALL SELECT 2, 3"),
            ("u", "SELECT 2 AS k"),
        ],
        output: Some("SELECT x AS y FROM {b} WHERE EXISTS (SELECT 1 FROM {u} WHERE k = b.x)"),
        input: Some((
            "b.y",
            "SELECT x AS y FROM {b} WHERE EXISTS (SELECT 1 FROM {u} WHERE k = b.y)",
        )),
        sort: true,
        want: [Want::Col("b.y"), Want::Col("b.y"), Want::Col("b.y")],
    },
    AliasCase {
        id: "fr2-3 HAVING subquery reading an alias",
        sql: "SELECT x AS q FROM {b} GROUP BY x HAVING (SELECT q) > 1",
        name: "q",
        at: "(SELECT q",
        data: &[("b", "SELECT 1 AS x, 0 AS y UNION ALL SELECT 2, 0")],
        output: Some("SELECT x AS q FROM {b} GROUP BY x HAVING (SELECT b.x) > 1"),
        input: None,
        sort: true,
        want: [Want::Error, Want::Output, Want::Output],
    },
    AliasCase {
        id: "fr2-4 ORDER BY subquery reading an alias",
        sql: "SELECT x AS q FROM {b} ORDER BY (SELECT q)",
        name: "q",
        at: "(SELECT q",
        data: &[("b", "SELECT 1 AS x, 0 AS y UNION ALL SELECT 2, 0")],
        output: Some("SELECT x AS q FROM {b} ORDER BY (SELECT b.x)"),
        input: None,
        sort: false,
        want: [Want::Error, Want::Output, Want::Output],
    },
    AliasCase {
        id: "fr2-5 ORDER BY subquery reading an alias that is a column",
        sql: "SELECT x AS y FROM {b} ORDER BY (SELECT y)",
        name: "y",
        at: "(SELECT y",
        data: &[("b", "SELECT 1 AS x, 20 AS y UNION ALL SELECT 2, 10")],
        output: Some("SELECT x AS y FROM {b} ORDER BY (SELECT b.x)"),
        input: Some(("b.y", "SELECT x AS y FROM {b} ORDER BY (SELECT b.y)")),
        sort: false,
        want: [Want::Col("b.y"), Want::Unknown, Want::Col("b.y")],
    },
    AliasCase {
        id: "fr2-6 HAVING alias that is a qualified GROUP BY column",
        sql: "SELECT max(x) AS y FROM {b} GROUP BY b.y HAVING y < 15",
        name: "y",
        at: "HAVING y",
        data: &[("b", "SELECT 20 AS x, 10 AS y UNION ALL SELECT 5, 30")],
        output: Some("SELECT max(x) AS y FROM {b} GROUP BY b.y HAVING max(x) < 15"),
        input: Some((
            "b.y",
            "SELECT max(x) AS y FROM {b} GROUP BY b.y HAVING b.y < 15",
        )),
        sort: true,
        want: [Want::Col("b.y"), Want::Col("b.y"), Want::Col("b.y")],
    },
];

/// ## m5-t37-fr1: rows checked on the bundled SQLite only (their `want` columns for the other
/// dialects are not checked; `sql-resolve`'s `set_operation_order_by_never_reads_an_outer_query`
/// pins PostgreSQL and MySQL at `Unknown` for the first). A set operation's ORDER BY never
/// reads the outer query (I1), while a plain subquery's GROUP BY does (the GROUP BY twin of
/// fr1-9).
const SQLITE_ONLY_CASES: &[AliasCase] = &[
    AliasCase {
        id: "fr1-i1 set-operation ORDER BY naming an outer column",
        sql: "SELECT (SELECT k FROM {u} UNION SELECT 2 ORDER BY t.a) FROM {t}",
        name: "t.a",
        at: "ORDER BY t.a",
        data: &[("t", T_ROWS), ("u", U_ROWS)],
        output: None,
        input: None,
        sort: true,
        want: [Want::Unknown, Want::Unknown, Want::Error],
    },
    AliasCase {
        id: "fr1-9g subquery GROUP BY an outer column",
        sql: "SELECT (SELECT count(*) FROM {u} GROUP BY a) FROM {t}",
        name: "a",
        at: "GROUP BY a",
        data: &[("t", T_ROWS), ("u", U_ROWS)],
        output: None,
        input: Some((
            "t.a",
            "SELECT (SELECT count(*) FROM {u} GROUP BY t.a) FROM {t}",
        )),
        sort: true,
        want: [Want::Col("t.a"), Want::Col("t.a"), Want::Col("t.a")],
    },
];

/// The resolver's text: the placeholders are the catalog's tables.
fn catalog_text(sql: &str) -> String {
    sql.replace("{t}", "t")
        .replace("{u}", "u")
        .replace("{b}", "b")
}

/// The server's text: each placeholder a derived table of the row's data, under its name.
fn server_text(sql: &str, data: &[(&str, &str)]) -> String {
    let mut out = sql.to_string();
    for (name, rows) in data {
        out = out.replace(&format!("{{{name}}}"), &format!("({rows}) AS {name}"));
    }
    assert!(!out.contains('{'), "a table without data: {out}");
    out
}

/// The tables of the C-R1 rows as each dialect's catalog (`sql_catalog::fixture`'s JSON).
fn alias_catalog(d: DialectId) -> MemCatalog {
    let rels = r#"[
        { "name": "t", "columns": [ { "name": "a", "type": "int" }, { "name": "b", "type": "int" } ] },
        { "name": "u", "columns": [ { "name": "k", "type": "int" } ] },
        { "name": "b", "columns": [ { "name": "x", "type": "int" }, { "name": "y", "type": "int" } ] } ]"#;
    let json = match d {
        DialectId::Postgres => format!(
            r#"{{ "dialect": "postgres", "encoding": "UTF8",
                 "search_path": [ {{ "schema": "pg_catalog", "must_exist": true }}, "public" ],
                 "schemas": [ {{ "name": "pg_catalog", "system": true, "relations": [],
                                 "functions": [ {{ "name": "count", "kind": "aggregate" }},
                                                {{ "name": "max", "kind": "aggregate" }} ] }},
                              {{ "name": "public", "relations": {rels} }} ] }}"#
        ),
        DialectId::MySql | DialectId::MariaDb => format!(
            r#"{{ "dialect": "{}", "search_path": ["hv_test"],
                 "schemas": [ {{ "name": "hv_test", "relations": {rels} }} ] }}"#,
            if d == DialectId::MySql {
                "mysql"
            } else {
                "mariadb"
            }
        ),
        DialectId::Sqlite => format!(
            r#"{{ "dialect": "sqlite", "search_path": ["temp", "main"],
                 "schemas": [ {{ "name": "main", "relations": {rels} }},
                              {{ "name": "temp", "relations": [] }} ] }}"#
        ),
        other => panic!("no C-R1 catalog for {other:?}"),
    };
    MemCatalog::from_json(&json).expect("a valid catalog")
}

/// The node of the name that ends the first occurrence of `at` in `text`.
fn name_node(root: &SyntaxNode, text: &str, at: &str, name: &str) -> SyntaxNode {
    let start = text.find(at).expect("the needle") + at.len() - name.len();
    let range = TextRange::at(
        TextSize::from(u32::try_from(start).expect("a short text")),
        TextSize::from(u32::try_from(name.len()).expect("a short name")),
    );
    match root.covering_element(range) {
        NodeOrToken::Node(n) => n,
        NodeOrToken::Token(t) => t.parent().expect("a token's node"),
    }
}

/// The resolver's reading of each row's name in dialect `d`, in row order.
fn resolver_readings(d: DialectCtx) -> Vec<Reading> {
    resolver_readings_of(d, ALIAS_CASES)
}

/// The resolver's reading of each of `cases`' names in dialect `d`, in row order.
fn resolver_readings_of(d: DialectCtx, cases: &'static [AliasCase]) -> Vec<Reading> {
    big(move || {
        let cat = alias_catalog(d.id);
        let ctx = StmtContext::from_session(PinnedSession::unknown());
        let look = CatalogLookup::new(&cat, &ctx);
        cases
            .iter()
            .map(|c| {
                let text = catalog_text(c.sql);
                let p = parse_statement(&text, &d, ParseMode::Tolerant, Limits::EDITOR);
                assert!(
                    p.errors.is_empty(),
                    "{:?} {}: `{text}`: {:?}",
                    d.id,
                    c.id,
                    p.errors
                );
                let root = SyntaxNode::new_root(p.green);
                let stmt = root
                    .first_child()
                    .and_then(Stmt::cast)
                    .expect("a statement");
                let scopes = build_scopes(&stmt, &d, &look);
                let node = name_node(&root, &text, c.at, c.name);
                let path = sql_ident::parse_qualified(d.id, c.name)
                    .expect("a name")
                    .parts
                    .to_vec();
                let r = resolve_name(
                    &path,
                    NameKind::Column,
                    SyntaxNodePtr::new(&node),
                    &scopes,
                    &ctx,
                );
                match r {
                    Lookup::Found(res) => {
                        assert!(
                            res.ambiguous.is_empty(),
                            "{:?} {}: ambiguous {:?}",
                            d.id,
                            c.id,
                            res.ambiguous
                        );
                        match res.target {
                            Resolved::OutputColumn { .. } => Reading::Output,
                            Resolved::Column { rel, column } => {
                                Reading::Col(format!("{}.{}", rel.name, column))
                            }
                            other => panic!("{:?} {}: resolved to {other:?}", d.id, c.id),
                        }
                    }
                    Lookup::Missing(_) => Reading::Error,
                    Lookup::Unknown(_) => Reading::Unknown,
                }
            })
            .collect()
    })
}

/// The C-R1 families: the index into [`AliasCase::want`].
const PG: usize = 0;
const MYSQL_FAMILY: usize = 1;
const SQLITE: usize = 2;

/// Whether `a` is the family's undefined-column error (MySQL also answers a forward reference
/// in the select list with 1247, "Reference … not supported"; SQLite a compound's ORDER BY term
/// that names no result column with "1st ORDER BY term does not match any column …").
fn undefined_column(family: usize, a: &Answer) -> bool {
    match (family, a) {
        (PG, Err(code)) => code == "42703",
        (MYSQL_FAMILY, Err(code)) => code == "1054" || code == "1247",
        (SQLITE, Err(msg)) => {
            msg.starts_with("no such column")
                || msg.contains("ORDER BY term does not match any column")
        }
        _ => false,
    }
}

/// The readings whose answer equals the statement's.
fn server_readings(
    c: &AliasCase,
    family: usize,
    e: &Answer,
    output: Option<&Answer>,
    input: Option<&Answer>,
) -> Vec<Reading> {
    let mut found = Vec::new();
    if output.is_some_and(|o| o == e) {
        found.push(Reading::Output);
    }
    if let (Some((col, _)), Some(i)) = (c.input, input)
        && i == e
    {
        found.push(Reading::Col(col.to_string()));
    }
    if undefined_column(family, e) {
        found.push(Reading::Error);
    }
    found
}

fn want_matches(w: Want, r: &Reading) -> bool {
    match (w, r) {
        (Want::Output, Reading::Output)
        | (Want::Error, Reading::Error)
        | (Want::Unknown, Reading::Unknown)
        | (Want::Same, Reading::Output | Reading::Col(_)) => true,
        (Want::Col(a), Reading::Col(b)) => a == b,
        _ => false,
    }
}

/// One row's answers on one line.
struct AliasAnswers {
    e: Answer,
    output: Option<Answer>,
    input: Option<Answer>,
}

/// One row on one line: the resolver's reading is the ADR's, and the server's is the
/// resolver's.
fn check_alias_row(c: &AliasCase, line: &str, family: usize, ours: &Reading, a: &AliasAnswers) {
    let want = c.want[family];
    let (e, output, input) = (&a.e, a.output.as_ref(), a.input.as_ref());
    let server = server_readings(c, family, e, output, input);
    fact!(
        "alias line={line} row=\"{}\" resolver={ours:?} server={server:?} e={e:?}",
        c.id
    );
    assert!(
        want_matches(want, ours),
        "{line} {}: the resolver reads {ours:?}, the ADR's matrix {want:?}",
        c.id
    );
    if c.want.contains(&Want::Same) {
        // The two readings are one column (the select list names a plain column): the server
        // answers as both, so it cannot tell them apart; only the resolver's side is checked.
        assert!(
            server.contains(&Reading::Output)
                && server.iter().any(|r| matches!(r, Reading::Col(_))),
            "{line} {}: the server's answer {e:?} is not both readings' ({output:?}, {input:?})",
            c.id
        );
        return;
    }
    assert_eq!(
        server.len(),
        1,
        "{line} {}: the server's answer {e:?} picks {server:?} among the output {output:?}, \
         the input {input:?} and the undefined-column error",
        c.id
    );
    if *ours != Reading::Unknown {
        assert_eq!(
            &server[0], ours,
            "{line} {}: the server reads `{}` as {:?}, the resolver as {ours:?}",
            c.id, c.name, server[0]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "docker"]
async fn select_alias_visibility_matrix() {
    if !docker_enabled() {
        return;
    }
    for line in server_lines() {
        let family = if line.is_pg() { PG } else { MYSQL_FAMILY };
        let mut conn = Conn::read_only(&line).await;
        let ours = resolver_readings(dialect_of(&line, &mut conn));
        for (c, r) in ALIAS_CASES.iter().zip(&ours) {
            let run = |sql: &str| server_text(sql, c.data);
            let e = conn.answer(&run(c.sql), c.sort, Protocol::Simple).await;
            let output = match c.output {
                Some(o) => Some(conn.answer(&run(o), c.sort, Protocol::Simple).await),
                None => None,
            };
            let input = match c.input {
                Some((_, i)) => Some(conn.answer(&run(i), c.sort, Protocol::Simple).await),
                None => None,
            };
            check_alias_row(c, &line.id, family, r, &AliasAnswers { e, output, input });
        }
        conn.close().await;
    }
}

/// The resolver's side of every C-R1 row, with no server: each dialect reads each name as the
/// ADR's matrix says (the Docker test then fails only on the servers' answers).
#[test]
fn resolver_readings_are_the_adr_matrix() {
    let mut dialects = server_dialects();
    dialects.push(DialectCtx::new(DialectId::Sqlite, None));
    for d in dialects {
        let family = match d.id {
            DialectId::Postgres => PG,
            DialectId::Sqlite => SQLITE,
            _ => MYSQL_FAMILY,
        };
        let ours = resolver_readings(d);
        for (c, r) in ALIAS_CASES.iter().zip(&ours) {
            let want = c.want[family];
            assert!(
                want_matches(want, r),
                "{:?} {:?} {}: the resolver reads {r:?}, the ADR's matrix {want:?}",
                d.id,
                d.version,
                c.id
            );
        }
    }
}

#[test]
fn sqlite_select_alias_visibility_matrix() {
    let db = rusqlite::Connection::open_in_memory().expect("an in-memory database");
    let line = format!("sqlite-{}", rusqlite::version());
    let d = DialectCtx::new(DialectId::Sqlite, None);
    let mut ours = resolver_readings(d);
    ours.extend(resolver_readings_of(d, SQLITE_ONLY_CASES));
    for (c, r) in ALIAS_CASES.iter().chain(SQLITE_ONLY_CASES).zip(&ours) {
        let run = |sql: &str| server_text(sql, c.data);
        let answers = AliasAnswers {
            e: sqlite_answer(&db, &run(c.sql), c.sort),
            output: c.output.map(|o| sqlite_answer(&db, &run(o), c.sort)),
            input: c.input.map(|(_, i)| sqlite_answer(&db, &run(i), c.sort)),
        };
        check_alias_row(c, &line, SQLITE, r, &answers);
    }
}

// =============================================================================================
// C-R2: PostgreSQL search_path with pg_temp and pg_catalog

/// The effective search path of `setting` under M4's rule (`hacivat_meta::SearchPath::for_pg`,
/// `hacivat-meta/src/search_path.rs`; this crate cannot reach `hacivat-meta`, so the rule is
/// restated here): the session's temporary schema first unless the setting names `pg_temp`
/// (then at that place); `pg_catalog` first (after an implicit temporary schema) unless the
/// setting names it; then the setting's entries, `$user` as the session user; a schema named
/// twice keeps its first place; entries naming no existing schema are skipped (the view, once
/// the schema list is loaded).
fn m4_pg_path(setting: &[&str], user: &str, temp: &str, exists: &[&str]) -> Vec<String> {
    let names = |token: &str| setting.contains(&token);
    let mut path: Vec<String> = Vec::new();
    let mut push = |s: &str| {
        if !path.iter().any(|p| p == s) {
            path.push(s.to_string());
        }
    };
    if !names("pg_temp") {
        push(temp);
    }
    if !names("pg_catalog") {
        push("pg_catalog");
    }
    for e in setting {
        match *e {
            "$user" => push(user),
            "pg_temp" => push(temp),
            other => push(other),
        }
    }
    path.retain(|s| exists.contains(&s.as_str()));
    path
}

/// Where the resolver finds the relation `hv_probe` and the functions `lower` and `hv_t37_f`
/// over `path` (a temporary schema is searched for relations only).
fn resolver_search(path: Vec<String>, temp: String) -> (String, String, String) {
    big(move || {
        let entries: Vec<String> = path
            .iter()
            .map(|s| {
                if *s == temp {
                    format!(r#"{{ "schema": "{s}", "relations_only": true, "must_exist": true }}"#)
                } else if s == "pg_catalog" {
                    r#"{ "schema": "pg_catalog", "must_exist": true }"#.to_string()
                } else {
                    format!(r#""{s}""#)
                }
            })
            .collect();
        let lower = r#"{ "name": "lower", "kind": "function", "args": [ { "type": "text" } ],
                          "returns": "text" }"#;
        let json = format!(
            r#"{{ "dialect": "postgres", "encoding": "UTF8", "search_path": [ {} ],
                 "schemas": [
                   {{ "name": "pg_catalog", "system": true, "relations": [], "functions": [ {lower} ] }},
                   {{ "name": "public",
                      "relations": [ {{ "name": "hv_probe", "columns": [ {{ "name": "a", "type": "int" }} ] }} ],
                      "functions": [ {lower} ] }},
                   {{ "name": "{temp}",
                      "relations": [ {{ "name": "hv_probe", "temp": true,
                                        "columns": [ {{ "name": "t37", "type": "int" }} ] }} ],
                      "functions": [ {{ "name": "hv_t37_f", "kind": "function", "args": [],
                                        "returns": "int" }} ] }} ] }}"#,
            entries.join(", ")
        );
        let cat = MemCatalog::from_json(&json).expect("a valid catalog");
        let ctx = StmtContext::from_session(PinnedSession::unknown());
        let look = CatalogLookup::new(&cat, &ctx);
        let name = |n: &str| {
            sql_ident::parse_qualified(DialectId::Postgres, n)
                .expect("a name")
                .parts
                .to_vec()
        };
        let rel = match look.relation(&name("hv_probe")) {
            Lookup::Found(hit) => hit.info.name.schema.to_string(),
            other => format!("{other:?}"),
        };
        let func = |n: &str| match look.functions(&name(n)) {
            Lookup::Found(hit) => hit
                .overloads
                .first()
                .map_or_else(|| "none".to_string(), |f| f.schema.to_string()),
            Lookup::Missing(_) => "missing".to_string(),
            Lookup::Unknown(r) => format!("unknown {r:?}"),
        };
        (rel, func("lower"), func("hv_t37_f"))
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "docker"]
async fn pg_search_path_pg_temp_and_catalog() {
    if !docker_enabled() {
        return;
    }
    let settings: [&[&str]; 5] = [
        &["public"],
        &["public", "pg_temp"],
        &["public", "pg_catalog"],
        &["pg_temp", "public"],
        &["$user", "public"],
    ];
    for line in server_lines().into_iter().filter(Line::is_pg) {
        let id = line.id.clone();
        let mut c = Conn::admin(&line).await;
        let user = c.value("SELECT current_user").await;
        // Everything below is one transaction, rolled back at the end.
        c.run("BEGIN").await;
        c.run("SET LOCAL search_path = public").await;
        let before = c
            .value("SELECT array_to_string(current_schemas(true), ',')")
            .await;
        assert_eq!(before, "pg_catalog,public", "{id}: no temporary schema yet");
        // Shadows: a temporary `hv_probe` over the fixture's, a temporary function, and a
        // `public.lower(text)` over `pg_catalog.lower(text)`.
        c.run("CREATE TEMP TABLE hv_probe (t37 int)").await;
        c.run("CREATE FUNCTION pg_temp.hv_t37_f() RETURNS int LANGUAGE sql AS 'SELECT 37'")
            .await;
        c.run("CREATE FUNCTION public.lower(text) RETURNS text LANGUAGE sql AS 'SELECT ''t37'''")
            .await;
        let temp = c
            .value("SELECT nspname FROM pg_namespace WHERE oid = pg_my_temp_schema()")
            .await;
        assert!(
            temp.starts_with("pg_temp_"),
            "{id}: temporary schema {temp:?}"
        );
        let exists = ["pg_catalog", "public", temp.as_str()];
        for setting in settings {
            let shown = setting
                .iter()
                .map(|s| if *s == "$user" { "\"$user\"" } else { s })
                .collect::<Vec<_>>()
                .join(", ");
            c.run(&format!("SET LOCAL search_path = {shown}")).await;
            let server_path = c
                .value("SELECT array_to_string(current_schemas(true), ',')")
                .await;
            let ours = m4_pg_path(setting, &user, &temp, &exists);
            assert_eq!(
                server_path,
                ours.join(","),
                "{id}: search_path = {shown}: the effective path"
            );
            let rel = c
                .value(
                    "SELECT n.nspname FROM pg_class c JOIN pg_namespace n ON n.oid = \
                     c.relnamespace WHERE c.oid = to_regclass('hv_probe')",
                )
                .await;
            let lower = c
                .value(
                    "SELECT n.nspname FROM pg_proc p JOIN pg_namespace n ON n.oid = \
                     p.pronamespace WHERE p.oid = to_regprocedure('lower(text)')",
                )
                .await;
            let called = c.value("SELECT lower('A')").await;
            let temp_fn = c.value("SELECT to_regproc('hv_t37_f') IS NULL").await;
            fact!(
                "search_path line={id} setting=\"{shown}\" path={server_path} hv_probe={rel} \
                 lower={lower} lower('A')={called} temp_function_unqualified_missing={temp_fn}"
            );
            // The call runs the function the lookup names.
            assert_eq!(
                called,
                if lower == "public" { "t37" } else { "a" },
                "{id}: {shown}"
            );
            assert_eq!(
                temp_fn, "t",
                "{id}: {shown}: pg_temp is never searched for functions"
            );
            let (our_rel, our_lower, our_temp_fn) = resolver_search(ours, temp.clone());
            assert_eq!(our_rel, rel, "{id}: {shown}: the relation hv_probe");
            assert_eq!(our_lower, lower, "{id}: {shown}: the function lower(text)");
            assert_eq!(our_temp_fn, "missing", "{id}: {shown}: hv_t37_f()");
        }
        c.run("ROLLBACK").await;
        let left = c
            .value("SELECT to_regprocedure('public.lower(text)') IS NULL")
            .await;
        assert_eq!(left, "t", "{id}: the rollback removed public.lower(text)");
        c.close().await;
    }
}

// =============================================================================================
// C-R4: MariaDB identifier comparison (verification/01 #mysql-turkish, repeated on MariaDB)

/// Column names compared on the server: (written, stored, whether M4's pinned table
/// (`sql_ident::key::pinned_column_eq`, ADR 0008 `m4-t17b`) covers every letter).
const MARIADB_COLUMNS: &[(&str, &str, bool)] = &[
    ("ID", "id", true),
    ("iD", "Id", true),
    ("Äb", "äb", true),
    ("äB", "ÄB", true),
    ("İd", "id", true),
    ("İd", "ID", true),
    ("ıd", "id", true),
    ("ıd", "ID", true),
    ("MÜŞTERİ", "Müşteri", false),
    ("Éa", "éa", false),
];

/// Table names compared with the fixture table `hv_probe`.
const MARIADB_TABLES: &[&str] = &["hv_probe", "HV_PROBE", "Hv_Probe"];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "docker"]
async fn mariadb_identifier_comparison() {
    if !docker_enabled() {
        return;
    }
    let lines: Vec<Line> = server_lines()
        .into_iter()
        .filter(|l| l.engine == DbmsKind::MariaDb)
        .collect();
    if lines.is_empty() {
        fact!("mariadb_identifiers no MariaDB line in this set");
        return;
    }
    for line in lines {
        let id = line.id.clone();
        let mut c = Conn::read_only(&line).await;
        let lctn: u8 = c
            .value("SELECT @@lower_case_table_names")
            .await
            .parse()
            .expect("a number");
        let ctx = IdentCtx {
            lower_case_table_names: lctn,
            ..IdentCtx::new(DialectId::MariaDb)
        };
        for &(written, stored, pinned) in MARIADB_COLUMNS {
            let sql = format!("SELECT `{written}` FROM (SELECT 1 AS `{stored}`) AS x");
            let server = match c.answer(&sql, false, Protocol::Simple).await {
                Ok(_) => true,
                Err(code) if code == "1054" => false,
                Err(code) => panic!("{id}: `{sql}`: {code}"),
            };
            fact!(
                "mariadb_column line={id} lctn={lctn} written={written} stored={stored} equal={server}"
            );
            if pinned {
                assert_eq!(
                    pinned_column_eq(DialectId::MariaDb, &ctx, written, stored),
                    server,
                    "{id}: column `{written}` against `{stored}`"
                );
            } else {
                // Not pinned: the keys must say so (a lookup answers Unknown, never Missing).
                let key =
                    |t: &str| match_key(DialectId::MariaDb, &ctx, t, false, NameClass::Column);
                assert!(
                    key(written).is_err() || key(stored).is_err(),
                    "{id}: `{written}`/`{stored}` have certain keys but no pinned rule"
                );
            }
        }
        for &written in MARIADB_TABLES {
            let sql = format!("SELECT count(*) FROM {written}");
            let server = match c.answer(&sql, false, Protocol::Simple).await {
                Ok(_) => true,
                Err(code) if code == "1146" => false,
                Err(code) => panic!("{id}: `{sql}`: {code}"),
            };
            let key = |t: &str| match_key(DialectId::MariaDb, &ctx, t, false, NameClass::Table);
            let ours =
                key(written).expect("an ASCII table name") == key("hv_probe").expect("a key");
            fact!("mariadb_table line={id} lctn={lctn} written={written} equal={server}");
            assert_eq!(
                ours, server,
                "{id}: table `{written}` against `hv_probe` (lctn {lctn})"
            );
        }
        c.close().await;
    }
}

// =============================================================================================
// C-P2: PostgreSQL DDL is transactional

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "docker"]
async fn pg_transactional_ddl_rollback() {
    if !docker_enabled() {
        return;
    }
    let name = format!("hv_t37_ddl_{}", std::process::id());
    let count = format!("SELECT count(*) FROM pg_class WHERE relname = '{name}'");
    let columns = format!(
        "SELECT count(*) FROM information_schema.columns WHERE table_schema = 'public' AND \
         table_name = '{name}'"
    );
    for line in server_lines().into_iter().filter(Line::is_pg) {
        let id = line.id.clone();
        let mut c = Conn::admin(&line).await;
        assert_eq!(c.value(&count).await, "0", "{id}: {name} before");
        c.run("BEGIN").await;
        c.run(&format!("CREATE TABLE public.{name} (a int)")).await;
        // Later statements of the transaction see the DDL.
        assert_eq!(c.value(&count).await, "1", "{id}: inside the transaction");
        c.run(&format!("ALTER TABLE public.{name} ADD COLUMN b int"))
            .await;
        c.run(&format!("CREATE INDEX {name}_i ON public.{name} (a)"))
            .await;
        assert_eq!(c.value(&columns).await, "2", "{id}: the added column");
        c.run("ROLLBACK").await;
        // After the rollback every one of them is gone.
        let after = c.value(&count).await;
        let index = c
            .value(&format!("SELECT to_regclass('public.{name}_i') IS NULL"))
            .await;
        fact!("ddl_rollback line={id} table_after={after} index_gone={index}");
        assert_eq!(after, "0", "{id}: the table after ROLLBACK");
        assert_eq!(index, "t", "{id}: the index after ROLLBACK");
        assert_eq!(
            c.value(&columns).await,
            "0",
            "{id}: the columns after ROLLBACK"
        );
        c.close().await;
    }
}

// =============================================================================================
// PostgreSQL's ErrorResponse `P` counts characters (`alg/25` §7.2; Task 39)

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "docker"]
async fn pg_error_position_is_in_characters() {
    if !docker_enabled() {
        return;
    }
    let text = "SELECT 'çğüşı' AS t37, hv_t37_no_such_column";
    let at = text.find("hv_t37_no_such_column").expect("the needle");
    let chars = u32::try_from(text[..at].chars().count() + 1).expect("short");
    let bytes = u32::try_from(at + 1).expect("short");
    assert_ne!(chars, bytes, "the text must tell characters from bytes");
    for line in server_lines().into_iter().filter(Line::is_pg) {
        let mut c = Conn::read_only(&line).await;
        // `P` counts characters of the server encoding (## m5-t37-fr1 I3): on a UTF8 database
        // they are Unicode characters; under SQL_ASCII every byte is one. The fixture
        // databases are UTF8, which this fact pins.
        let encoding = c.value("SHOW server_encoding").await;
        assert_eq!(encoding, "UTF8", "{}: server_encoding", line.id);
        for protocol in [Protocol::Simple, Protocol::Extended] {
            let m = c.error_of(text, protocol).await;
            fact!(
                "pg_position line={} server_encoding={encoding} protocol={protocol:?} P={:?} \
                 chars={chars} bytes={bytes}",
                line.id,
                m.position
            );
            assert_eq!(m.sqlstate.as_deref(), Some("42703"), "{}: {m:?}", line.id);
            assert_eq!(
                m.position,
                Some(chars),
                "{} {protocol:?}: P counts characters (bytes would be {bytes})",
                line.id
            );
        }
        c.close().await;
    }
}

// =============================================================================================
// C-P3: PostgreSQL utility statements take no protocol-level parameters (`alg/11` §3, spec
// §8 item 15). M3 pinned no Docker test of it. Hacivat refuses placeholders in DDL
// (`ParamDiag::ParamInDdl`, M3 Task 6) and binds them elsewhere. The answers are pinned (CI
// 46878545646, ## m5-t37-fr1 I2): `SET`/`SHOW`/`COMMENT … $1` are syntax errors at the
// server's Parse (42601); for the DDL rows the server's Parse succeeds but describes no
// parameter, so the driver refuses the bind before anything executes (`kind:Unsupported`), and
// the DDL had no effect.

/// A utility statement with `$1`, its value, the pinned answer, and whether it needs the test
/// account inside a rolled-back transaction (DDL; `hv_ro` may not create anything).
struct UtilityCase {
    sql: &'static str,
    bind: &'static str,
    int: bool,
    ddl: bool,
    /// The pinned answer: the server's SQLSTATE, or `kind:<the driver's error kind>`.
    answer: &'static str,
    /// After the attempt, inside the transaction: a query and its answer showing the statement
    /// had no effect.
    effect: Option<(&'static str, &'static str)>,
}

const UTILITY_CASES: &[UtilityCase] = &[
    UtilityCase {
        sql: "SET search_path = $1",
        bind: "public",
        int: false,
        ddl: false,
        answer: "42601",
        effect: None,
    },
    UtilityCase {
        sql: "SET statement_timeout = $1",
        bind: "1000",
        int: true,
        ddl: false,
        answer: "42601",
        effect: None,
    },
    UtilityCase {
        sql: "SHOW $1",
        bind: "search_path",
        int: false,
        ddl: false,
        answer: "42601",
        effect: None,
    },
    UtilityCase {
        sql: "COMMENT ON TABLE hv_probe IS $1",
        bind: "t37",
        int: false,
        ddl: false,
        answer: "42601",
        effect: None,
    },
    UtilityCase {
        sql: "CREATE TEMP TABLE hv_t37_p (a int DEFAULT $1)",
        bind: "1",
        int: true,
        ddl: true,
        answer: "kind:Unsupported",
        // The table was not created.
        effect: Some(("SELECT to_regclass('pg_temp.hv_t37_p') IS NULL", "t")),
    },
    UtilityCase {
        sql: "ALTER TABLE hv_t37_q ALTER COLUMN a SET DEFAULT $1",
        bind: "1",
        int: true,
        ddl: true,
        answer: "kind:Unsupported",
        // The column still has no default.
        effect: Some((
            "SELECT count(*) FROM pg_attrdef WHERE adrelid = to_regclass('pg_temp.hv_t37_q')",
            "0",
        )),
    },
];

fn bind_of(c: &UtilityCase) -> BindValue {
    let hint = if c.int {
        LogicalType::Int {
            bits: 32,
            signed: true,
        }
    } else {
        LogicalType::Text {
            max_chars: None,
            fixed: false,
        }
    };
    BindValue::Typed {
        hint,
        text: Arc::from(c.bind),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "docker"]
async fn pg_utility_statements_reject_protocol_parameters() {
    if !docker_enabled() {
        return;
    }
    let pg = DialectCtx::new(DialectId::Postgres, None);
    for line in server_lines().into_iter().filter(Line::is_pg) {
        let id = line.id.clone();
        let mut ro = Conn::read_only(&line).await;
        let mut admin = Conn::admin(&line).await;
        for u in UTILITY_CASES {
            // What Hacivat itself does with the placeholder.
            let scan = scan_params(u.sql, &pg, &StmtHead::default(), &ParamSettings::default());
            let refused = scan.diags.iter().any(|(_, d)| *d == ParamDiag::ParamInDdl);
            let binds = [bind_of(u)];
            let (result, effect) = if u.ddl {
                admin.run("BEGIN").await;
                admin.run("CREATE TEMP TABLE hv_t37_q (a int)").await;
                let r = admin.with_binds(u.sql, &binds).await;
                let effect = match u.effect {
                    Some((sql, _)) => Some(admin.answer(sql, false, Protocol::Simple).await),
                    None => None,
                };
                admin.run("ROLLBACK").await;
                (r, effect)
            } else {
                (ro.with_binds(u.sql, &binds).await, None)
            };
            fact!(
                "utility_param line={id} sql=\"{}\" server={result:?} effect={effect:?} \
                 hacivat_refuses={refused}",
                u.sql
            );
            assert_eq!(
                result,
                Err(u.answer.to_string()),
                "{id}: `{}` with a protocol parameter",
                u.sql
            );
            if let (Some((sql, want)), Some(got)) = (u.effect, effect) {
                assert_eq!(
                    got,
                    Ok(vec![vec![want.to_string()]]),
                    "{id}: `{}` had an effect (`{sql}`)",
                    u.sql
                );
            }
            assert_eq!(
                refused, u.ddl,
                "{id}: Hacivat's own scan of `{}` (refuses placeholders in DDL only)",
                u.sql
            );
        }
        ro.close().await;
        admin.close().await;
    }
}
