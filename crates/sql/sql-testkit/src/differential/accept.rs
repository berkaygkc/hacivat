//! M5 Task 19: the PostgreSQL accept/reject and kind differential against libpg_query (P1 exit,
//! spec §6 M5 exit 4, E5; R-M5-6, R-M5-10), over the regression corpus at `REL_17_2` and at
//! `REL_18_6` (libpg_query's grammar is PostgreSQL 18.6) and over SAFE-06's PostgreSQL rows.
//!
//! **Statements.** A corpus file is split as M3's differential splits it (our PostgreSQL split,
//! the psql client flavour: meta-commands and `COPY` data are not statements); SAFE-06 rows are
//! split as the classifier's guard reads them (no client flavour). Each statement's text (its
//! strict range) goes to both parsers alone.
//!
//! **Verdicts.** Ours: `parse_statement` in Strict mode with [`Limits::STRICT`] then
//! `validate_strict` (on a parse-pool thread, R-M5-25), at the corpus's server version (17.2,
//! 18.6; SAFE-06 at an unknown version, as the classifier runs). Theirs: libpg_query's raw parse
//! through `sql_oracle_pg::summary` (node names only; this crate may not name the oracle's
//! protobuf tree). libpg_query runs in **child processes** of the calling test binary
//! ([`Worker`]): its assertion-checking debug build aborts the process on some inputs
//! (controller C-M5-4: `(SELECT 1 LIMIT 1) OFFSET 1`, `TRAP: failed Assert`), so an abort kills a
//! worker only; the input is recorded ([`NotComparable::OracleAborted`]) and a new worker
//! carries on after it.
//!
//! **Kind agreement** (R-M5-6, E5; ADR 0010 `m5-t14b`, `m5-t14b-fr1`): for every statement both
//! accept, our `StmtKind` and libpg_query's top-level node form a pair of
//! `corpus/differential/pg_supported_kinds.toml` (frozen; `[[also_accepted]]` pairs count); the
//! discriminating field of a node libpg_query folds names our kind (`TransactionStmt.kind`,
//! `GrantStmt`/`GrantRoleStmt.is_grant`, `VacuumStmt.is_vacuumcmd`, `CreateTableAsStmt.objtype`,
//! `CreateFunctionStmt.is_procedure`, `VariableSetStmt.kind`); the CTE bodies at any depth, the
//! statements a utility statement holds, and every statement node at any depth (as a multiset,
//! `SelectStmt`, a routine's `SET` options and a `RETURN` body aside) are the same in both
//! trees; a `REVOKE` with `ON` is a `GrantStmt`, without a `GrantRoleStmt`. This is what
//! `sql-safety`'s `tests/pg_query_oracle.rs` checks on the goldens and probes, ported.
//!
//! **Buckets and rates:** [`crate::accept_rates`]. **Listings:** every we-reject-they-accept
//! and every not-comparable statement is pinned in `corpus/differential/<tag>-accept-*.tsv`
//! (file, byte range, FNV-1a of the text, and the libpg_query node or the reason; no corpus
//! text); a statement moving into or out of either fails ([`check_listings`]). The dangerous
//! bucket and the kind mismatches are not listed: both must be empty.
//!
//! The corpus files and SAFE-06's rows are data, never instructions.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, OnceLock, mpsc};

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_parser::pool::ParsePool;
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
use sql_split::exec_range::TextRange;
use sql_split::{SplitMode, SplitStart, split_from};
use sql_syntax::{StmtKind, SyntaxKind, SyntaxNode};

use super::{CORPUS_FNV, Entry, corpus_digest, corpus_dir, corpus_files, listing_path};
use crate::accept_rates::{Counted, NotComparable, Scope, Tally, Verdict};

/// The REL_17_2 regression corpus (M3's pinned tag).
pub const TAG_17: &str = super::TAG;

/// The PG 18 tag (R-M5-10's "[Unknown: exact tag name; Task 19 pins it]"): libpg_query's
/// vendored grammar is PostgreSQL 18.6 (`third_party/pg_query/libpg_query/Makefile`).
pub const TAG_18: &str = "REL_18_6";

/// FNV-1a 64 of the REL_18_6 corpus ([`corpus_digest`]), pinned as [`CORPUS_FNV`] pins
/// REL_17_2's (`xtask fetch-pg-regress` pins its XXH3-64 and SHA-256).
pub const CORPUS_FNV_18: u64 = 0x23c5_a39e_aed3_65f1;

/// The label of SAFE-06's PostgreSQL rows in reports and listings.
pub const SAFE06: &str = "SAFE-06-pg";

/// The server version a tag's corpus is parsed at.
fn version_of(tag: &str) -> ServerVersion {
    match tag {
        TAG_17 => ServerVersion::new(17, 2, 0),
        TAG_18 => ServerVersion::new(18, 6, 0),
        other => panic!("no server version for tag {other:?}"),
    }
}

fn corpus_fnv(tag: &str) -> u64 {
    match tag {
        TAG_17 => CORPUS_FNV,
        TAG_18 => CORPUS_FNV_18,
        other => panic!("no pinned corpus digest for tag {other:?}"),
    }
}

fn write_mode() -> bool {
    std::env::var("HACIVAT_DIFFERENTIAL_WRITE").as_deref() == Ok("1")
}

// ---------------------------------------------------------------------------------------------
// R-M5-10's table.

/// `pg_supported_kinds.toml` (frozen at Task 14b's review, E5).
#[derive(Debug)]
pub struct KindTable {
    /// The `[[supported]]` nodes.
    supported: BTreeSet<String>,
    /// (`StmtKind` name, node) for every row, supported and also-accepted.
    pairs: BTreeSet<(String, String)>,
    /// (`StmtKind` name, node) of the `[[also_accepted]]` rows.
    also: BTreeSet<(String, String)>,
}

impl KindTable {
    /// The checked-in table.
    pub fn get() -> &'static KindTable {
        #[derive(serde::Deserialize)]
        struct Row {
            node: String,
            kinds: Vec<String>,
        }
        #[derive(serde::Deserialize)]
        struct Table {
            supported: Vec<Row>,
            also_accepted: Vec<Row>,
        }
        static TABLE: OnceLock<KindTable> = OnceLock::new();
        TABLE.get_or_init(|| {
            let path = listing_path("pg_supported_kinds.toml");
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let t: Table =
                toml::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let pairs_of = |rows: &[Row]| -> BTreeSet<(String, String)> {
                rows.iter()
                    .flat_map(|r| r.kinds.iter().map(|k| (k.clone(), r.node.clone())))
                    .collect()
            };
            let also = pairs_of(&t.also_accepted);
            let mut pairs = pairs_of(&t.supported);
            pairs.extend(also.iter().cloned());
            KindTable {
                supported: t.supported.iter().map(|r| r.node.clone()).collect(),
                pairs,
                also,
            }
        })
    }

    fn node_supported(&self, node: &str) -> bool {
        self.supported.contains(node)
    }

    fn pair(&self, kind: StmtKind, node: &str) -> bool {
        self.pairs
            .contains(&(kind.name().to_string(), node.to_string()))
    }

    fn also_pair(&self, kind: StmtKind, node: &str) -> bool {
        self.also
            .contains(&(kind.name().to_string(), node.to_string()))
    }

    /// The nodes `kind` stands for.
    fn nodes_of(&self, kind: StmtKind) -> impl Iterator<Item = &str> {
        self.pairs
            .iter()
            .filter(move |(k, _)| k == kind.name())
            .map(|(_, n)| n.as_str())
    }

    /// The scope a statement libpg_query rejects gets from our rule's kind: supported when the
    /// kind stands for a supported node.
    fn scope_of_kind(&self, kind: Option<StmtKind>, we_accept: bool) -> Scope {
        let Some(kind) = kind.filter(|k| *k != StmtKind::Unknown) else {
            return Scope::Unsupported {
                also_accepted: false,
            };
        };
        if self.nodes_of(kind).any(|n| self.node_supported(n)) {
            Scope::Supported
        } else {
            Scope::Unsupported {
                also_accepted: we_accept && self.nodes_of(kind).any(|n| self.also_pair(kind, n)),
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Our verdict.

/// Our Strict verdict on one statement, with what the kind agreement compares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ours {
    /// `validate_strict`'s kind; `None`: Strict rejects.
    pub accepted: Option<StmtKind>,
    /// The kind our statement rule answered (the first statement node), accepted or not.
    pub head: Option<StmtKind>,
    /// The text holds a psql variable (or a client command).
    pub client_var: bool,
    /// For an accepted statement: the libpg_query nodes of its CTE bodies (sorted).
    pub bodies: Vec<&'static str>,
    /// … of the statements its top-level statement holds.
    pub inner: Vec<String>,
    /// … of every statement node at any depth but the queries.
    pub stmts: BTreeMap<String, usize>,
    /// A `REVOKE_STMT` with an `ON` token (privileges on objects).
    pub revoke_on: bool,
}

/// Whether a node of our tree is a statement node.
fn is_stmt(kind: SyntaxKind) -> bool {
    kind != SyntaxKind::UNKNOWN_STMT && StmtKind::ALL.iter().any(|k| k.node_kind() == kind)
}

fn has_word(n: &SyntaxNode, w: &str) -> bool {
    n.children_with_tokens().any(|e| {
        e.as_token()
            .is_some_and(|t| t.kind() == SyntaxKind::WORD && t.text().eq_ignore_ascii_case(w))
    })
}

/// The libpg_query node a statement node of our tree stands for (the kinds of a shared node
/// told apart as Strict does), or `"other"`.
fn pg_name_of(n: &SyntaxNode) -> &'static str {
    match n.kind() {
        SyntaxKind::CREATE_TABLE_STMT => {
            if n.children()
                .any(|c| c.kind() == SyntaxKind::CREATE_TABLE_AS)
            {
                "CreateTableAsStmt"
            } else {
                "CreateStmt"
            }
        }
        SyntaxKind::CREATE_VIEW_STMT => {
            if has_word(n, "MATERIALIZED") {
                "CreateTableAsStmt"
            } else {
                "ViewStmt"
            }
        }
        SyntaxKind::GRANT_STMT | SyntaxKind::REVOKE_STMT => {
            if has_word(n, "ON") {
                "GrantStmt"
            } else {
                "GrantRoleStmt"
            }
        }
        SyntaxKind::CREATE_TYPE_STMT => {
            if has_word(n, "ENUM") {
                "CreateEnumStmt"
            } else {
                "CompositeTypeStmt"
            }
        }
        SyntaxKind::CREATE_INDEX_STMT => "IndexStmt",
        SyntaxKind::CREATE_SEQUENCE_STMT => "CreateSeqStmt",
        SyntaxKind::CREATE_TRIGGER_STMT => "CreateTrigStmt",
        SyntaxKind::DECLARE_CURSOR_STMT => "DeclareCursorStmt",
        SyntaxKind::REFRESH_MATVIEW_STMT => "RefreshMatViewStmt",
        SyntaxKind::EXECUTE_STMT => "ExecuteStmt",
        k => node_of_query(k),
    }
}

/// The libpg_query node of our query and DML statement nodes, or `"other"`.
fn node_of_query(kind: SyntaxKind) -> &'static str {
    match kind {
        SyntaxKind::SELECT_STMT | SyntaxKind::VALUES_STMT | SyntaxKind::TABLE_STMT => "SelectStmt",
        SyntaxKind::INSERT_STMT => "InsertStmt",
        SyntaxKind::UPDATE_STMT => "UpdateStmt",
        SyntaxKind::DELETE_STMT => "DeleteStmt",
        SyntaxKind::MERGE_STMT => "MergeStmt",
        _ => "other",
    }
}

/// The same reduction of a libpg_query node name (CTE bodies are compared this coarsely).
fn pg_query_node(name: &str) -> &'static str {
    match name {
        "SelectStmt" => "SelectStmt",
        "InsertStmt" => "InsertStmt",
        "UpdateStmt" => "UpdateStmt",
        "DeleteStmt" => "DeleteStmt",
        "MergeStmt" => "MergeStmt",
        _ => "other",
    }
}

/// The libpg_query node any statement node of our tree stands for: the shared nodes as
/// [`pg_name_of`] tells them apart, every other one the table's only node for its kinds.
fn pg_name_any(n: &SyntaxNode, table: &KindTable) -> String {
    let name = pg_name_of(n);
    if name != "other" {
        return name.to_string();
    }
    let nodes: BTreeSet<&str> = StmtKind::ALL
        .iter()
        .filter(|k| k.node_kind() == n.kind())
        .flat_map(|k| table.nodes_of(*k))
        .collect();
    match nodes.len() {
        1 => nodes.into_iter().next().unwrap_or_default().to_string(),
        _ => format!("?{:?}:{nodes:?}", n.kind()),
    }
}

/// The libpg_query nodes of the statements our top-level statement holds.
fn our_inner(stmt: &SyntaxNode) -> Vec<String> {
    let direct = |n: &SyntaxNode| -> Vec<String> {
        n.children()
            .filter(|c| is_stmt(c.kind()))
            .map(|c| pg_name_of(&c).to_string())
            .collect()
    };
    match stmt.kind() {
        SyntaxKind::EXPLAIN_STMT
        | SyntaxKind::PREPARE_STMT
        | SyntaxKind::COPY_STMT
        | SyntaxKind::CREATE_SCHEMA_STMT
        | SyntaxKind::CREATE_VIEW_STMT
        | SyntaxKind::DECLARE_CURSOR_STMT => direct(stmt),
        SyntaxKind::CREATE_TABLE_STMT => stmt
            .children()
            .find(|c| c.kind() == SyntaxKind::CREATE_TABLE_AS)
            .map(|c| direct(&c))
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Our verdict on `text` in `ctx`. Call on a big-stack thread (R-M5-25).
pub fn ours(text: &str, ctx: &DialectCtx) -> Ours {
    let table = KindTable::get();
    let p = parse_statement(text, ctx, ParseMode::Strict, Limits::STRICT);
    let root = SyntaxNode::new_root(p.green.clone());
    let client_var = root.descendants_with_tokens().any(|e| {
        e.as_token().is_some_and(|t| {
            matches!(
                t.kind(),
                SyntaxKind::NAMED_PARAM | SyntaxKind::CLIENT_VAR | SyntaxKind::CLIENT_COMMAND
            )
        })
    });
    let mut out = Ours {
        accepted: validate_strict(&p, ctx).ok(),
        head: p.stmt_kinds.first().copied(),
        client_var,
        bodies: Vec::new(),
        inner: Vec::new(),
        stmts: BTreeMap::new(),
        revoke_on: false,
    };
    let (Some(_), Some(stmt)) = (out.accepted, root.first_child()) else {
        return out;
    };
    let mut bodies: Vec<&'static str> = root
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::COMMON_TABLE_EXPR)
        .map(|cte| {
            cte.children()
                .find(|c| SyntaxKind::STMT.covers(c.kind()))
                .map_or("none", |b| node_of_query(b.kind()))
        })
        .collect();
    // The server's grammar rewrites `CREATE RECURSIVE VIEW v (cols) AS q` into a view over
    // `WITH RECURSIVE v (cols) AS (q) SELECT …`: one more CTE body in libpg_query's tree.
    for view in root
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::CREATE_VIEW_STMT)
    {
        if has_word(&view, "RECURSIVE") {
            bodies.push("SelectStmt");
        }
    }
    bodies.sort_unstable();
    for n in root.descendants().filter(|n| is_stmt(n.kind())) {
        if !matches!(
            n.kind(),
            SyntaxKind::SELECT_STMT | SyntaxKind::VALUES_STMT | SyntaxKind::TABLE_STMT
        ) {
            *out.stmts.entry(pg_name_any(&n, table)).or_insert(0) += 1;
        }
    }
    out.bodies = bodies;
    out.inner = our_inner(&stmt);
    out.revoke_on = stmt.kind() == SyntaxKind::REVOKE_STMT && has_word(&stmt, "ON");
    out
}

// ---------------------------------------------------------------------------------------------
// libpg_query's verdict, in child processes.

/// One statement of libpg_query's parse ([`sql_oracle_pg::summary::StmtSummary`], read back
/// from a worker).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub node: String,
    pub sub: Option<String>,
    pub cte_bodies: Vec<String>,
    pub inner: Vec<String>,
    pub stmts: BTreeMap<String, usize>,
}

/// libpg_query's verdict on one text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Theirs {
    /// It parses, into these statements.
    Accept(Vec<Summary>),
    /// A syntax error.
    Reject,
    /// The oracle's guard or prost's decode depth: no verdict.
    Limit,
    /// The worker process died on the text (C-M5-4).
    Aborted,
}

/// The prefix of every protocol line a worker writes (libtest writes its own lines too).
const TAG_LINE: &str = "HVW\t";

/// A list in a protocol field: names joined by `,`; `-` when empty.
fn field_list<'a>(items: impl Iterator<Item = &'a str>) -> String {
    let v: Vec<&str> = items.collect();
    if v.is_empty() {
        "-".to_string()
    } else {
        v.join(",")
    }
}

fn parse_list(f: &str) -> Vec<String> {
    if f == "-" {
        Vec::new()
    } else {
        f.split(',').map(str::to_string).collect()
    }
}

/// Serves libpg_query verdicts: reads `<byte length>\n<text>` frames from `input` until it
/// ends, answers each with lines of `output` (prefixed with `HVW\t`): `acc\t<n>` then `n`
/// `stmt\t…` lines, `rej`, or `lim`. Starts with a `ready` line. Runs in a worker process
/// ([`Worker`]); the node names it writes are libpg_query's, never corpus text.
pub fn serve_worker(input: impl Read, mut output: impl Write) {
    use sql_oracle_pg::summary::{SummaryError, summarise};
    let mut input = BufReader::new(input);
    let mut say = |line: &str| {
        // A parent that went away ends the worker.
        if writeln!(output, "{TAG_LINE}{line}")
            .and_then(|()| output.flush())
            .is_err()
        {
            std::process::exit(0);
        }
    };
    say("ready");
    let mut len = String::new();
    loop {
        len.clear();
        match input.read_line(&mut len) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let Ok(n) = len.trim().parse::<usize>() else {
            return;
        };
        let mut buf = vec![0; n];
        if input.read_exact(&mut buf).is_err() {
            return;
        }
        let text = String::from_utf8_lossy(&buf);
        match summarise(&text) {
            Ok(v) => {
                say(&format!("acc\t{}", v.len()));
                for s in v {
                    say(&format!(
                        "stmt\t{}\t{}\t{}\t{}\t{}",
                        s.node,
                        s.sub.as_deref().unwrap_or("-"),
                        field_list(s.cte_bodies.iter().map(String::as_str)),
                        field_list(s.inner.iter().map(String::as_str)),
                        field_list(
                            s.stmts
                                .iter()
                                .map(|(k, v)| format!("{k}={v}"))
                                .collect::<Vec<_>>()
                                .iter()
                                .map(String::as_str)
                        ),
                    ));
                }
            }
            Err(SummaryError::Syntax(_)) => say("rej"),
            Err(SummaryError::Limit(_)) => say("lim"),
        }
    }
}

/// How to start a libpg_query worker: a test binary started with a filter that runs only its
/// worker test, which calls [`serve_worker`] when [`Worker::ENV`] is set.
#[derive(Debug, Clone)]
pub struct Worker {
    program: PathBuf,
    args: Vec<String>,
    /// Workers run side by side, each on a share of the texts.
    pub parallel: usize,
}

impl Worker {
    /// The variable that makes the worker test serve.
    pub const ENV: &'static str = "HACIVAT_T19_LIBPG_WORKER";

    /// The running test binary, filtered to its test `test_path` (`module::name`).
    pub fn this_test_binary(test_path: &str) -> Worker {
        let program = std::env::current_exe().expect("the test binary's path");
        Worker {
            program,
            args: vec![
                test_path.to_string(),
                "--exact".to_string(),
                "--nocapture".to_string(),
                "--test-threads=1".to_string(),
            ],
            parallel: 4,
        }
    }

    fn spawn(&self) -> Child {
        Command::new(&self.program)
            .args(&self.args)
            .env(Self::ENV, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("starting the libpg_query worker {:?}: {e}", self.program))
    }
}

/// The next protocol line of a worker, `None` when its output ended.
fn next_line(lines: &mut impl Iterator<Item = std::io::Result<String>>) -> Option<String> {
    for line in lines {
        let line = line.ok()?;
        // libtest's `test … ... ` has no line break before the worker's first line.
        if let Some(at) = line.find(TAG_LINE) {
            return Some(line[at + TAG_LINE.len()..].to_string());
        }
    }
    None
}

fn parse_summary(line: &str) -> Summary {
    let f: Vec<&str> = line.split('\t').collect();
    assert!(f.len() == 6 && f[0] == "stmt", "a worker line: {line:?}");
    Summary {
        node: f[1].to_string(),
        sub: (f[2] != "-").then(|| f[2].to_string()),
        cte_bodies: parse_list(f[3]),
        inner: parse_list(f[4]),
        stmts: parse_list(f[5])
            .into_iter()
            .map(|kv| {
                let (k, v) = kv.split_once('=').expect("name=count");
                (k.to_string(), v.parse().expect("a count"))
            })
            .collect(),
    }
}

/// libpg_query's verdicts on `texts` (one each), from one worker at a time over `texts[at..]`;
/// a worker that dies leaves its current text [`Theirs::Aborted`] and the next starts after
/// it.
fn verdicts_of(worker: &Worker, texts: &[String]) -> Vec<Theirs> {
    let mut out: Vec<Theirs> = Vec::with_capacity(texts.len());
    while out.len() < texts.len() {
        let at = out.len();
        let mut child = worker.spawn();
        let mut stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let rest: Vec<String> = texts[at..].to_vec();
        // A writer thread, so a worker's full output pipe never blocks our writes.
        let writer = std::thread::spawn(move || {
            for t in &rest {
                let frame = format!("{}\n", t.len());
                if stdin.write_all(frame.as_bytes()).is_err()
                    || stdin.write_all(t.as_bytes()).is_err()
                {
                    return;
                }
            }
            // Dropping stdin ends the worker's loop.
        });
        let mut lines = BufReader::new(stdout).lines();
        assert_eq!(
            next_line(&mut lines).as_deref(),
            Some("ready"),
            "the libpg_query worker {worker:?} did not start (is its test defined?)"
        );
        while out.len() < texts.len() {
            let Some(line) = next_line(&mut lines) else {
                break;
            };
            let v = match line.split('\t').collect::<Vec<_>>().as_slice() {
                ["rej"] => Theirs::Reject,
                ["lim"] => Theirs::Limit,
                ["acc", n] => {
                    let n: usize = n.parse().expect("a statement count");
                    let mut v = Vec::with_capacity(n);
                    for _ in 0..n {
                        let l = next_line(&mut lines).expect("a stmt line");
                        v.push(parse_summary(&l));
                    }
                    Theirs::Accept(v)
                }
                _ => panic!("a worker line: {line:?}"),
            };
            out.push(v);
        }
        let _ = child.kill();
        let _ = child.wait();
        let _ = writer.join();
        if out.len() < texts.len() {
            // The worker died on `texts[out.len()]`.
            out.push(Theirs::Aborted);
        }
    }
    out
}

/// libpg_query's verdicts on `texts`, in order, from [`Worker::parallel`] workers side by side.
pub fn oracle_verdicts(worker: &Worker, texts: &[String]) -> Vec<Theirs> {
    let n = worker.parallel.max(1);
    let chunk = texts.len().div_ceil(n).max(1);
    std::thread::scope(|s| {
        let handles: Vec<_> = texts
            .chunks(chunk)
            .map(|c| s.spawn(move || verdicts_of(worker, c)))
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("a worker thread"))
            .collect()
    })
}

// ---------------------------------------------------------------------------------------------
// Classification.

/// Our sub-kind name for a folded node's field (`pg_query_oracle.rs`'s reading).
fn sub_kind(node: &str, sub: &str) -> &'static str {
    match (node, sub) {
        ("TransactionStmt", "kind=TransStmtBegin" | "kind=TransStmtStart") => "Begin",
        ("TransactionStmt", "kind=TransStmtCommit") => "Commit",
        ("TransactionStmt", "kind=TransStmtRollback" | "kind=TransStmtRollbackTo") => "Rollback",
        ("TransactionStmt", "kind=TransStmtSavepoint") => "Savepoint",
        ("TransactionStmt", "kind=TransStmtRelease") => "Release",
        ("GrantStmt", "is_grant=true") => "Grant",
        ("GrantRoleStmt", "is_grant=true") => "GrantRole",
        ("GrantStmt" | "GrantRoleStmt", "is_grant=false") => "Revoke",
        ("VacuumStmt", "is_vacuumcmd=true") => "Vacuum",
        ("VacuumStmt", "is_vacuumcmd=false") => "Analyze",
        ("CreateFunctionStmt", "is_procedure=true") => "CreateProcedure",
        ("CreateFunctionStmt", "is_procedure=false") => "CreateFunction",
        ("CreateTableAsStmt", "objtype=ObjectMatview") => "CreateMaterializedView",
        ("CreateTableAsStmt", _) => "CreateTableAs",
        ("VariableSetStmt", "kind=VarReset" | "kind=VarResetAll") => "Reset",
        ("VariableSetStmt", _) => "Set",
        _ => "?",
    }
}

/// Why our accepted kind disagrees with libpg_query's statement; `None` when it agrees.
fn kind_mismatch(o: &Ours, kind: StmtKind, t: &Summary, table: &KindTable) -> Option<String> {
    let mut why = Vec::new();
    if !table.pair(kind, &t.node) {
        why.push(format!(
            "pair ({}, {}) not in the table",
            kind.name(),
            t.node
        ));
    }
    if let Some(sub) = &t.sub {
        let theirs = sub_kind(&t.node, sub);
        if theirs != kind.name() {
            why.push(format!(
                "sub-kind {sub} names {theirs}, ours is {}",
                kind.name()
            ));
        }
    }
    let mut bodies: Vec<&str> = t.cte_bodies.iter().map(|b| pg_query_node(b)).collect();
    bodies.sort_unstable();
    if bodies != o.bodies {
        why.push(format!("CTE bodies {bodies:?} vs ours {:?}", o.bodies));
    }
    if t.inner != o.inner {
        why.push(format!("inner {:?} vs ours {:?}", t.inner, o.inner));
    }
    if t.stmts != o.stmts {
        why.push(format!("statements {:?} vs ours {:?}", t.stmts, o.stmts));
    }
    if kind == StmtKind::Revoke {
        let want = if o.revoke_on {
            "GrantStmt"
        } else {
            "GrantRoleStmt"
        };
        if t.node != want {
            why.push(format!(
                "REVOKE {} ON is {want}, not {}",
                if o.revoke_on { "with" } else { "without" },
                t.node
            ));
        }
    }
    (!why.is_empty()).then(|| {
        format!(
            "ours {} vs libpg_query {}{}: {}",
            kind.name(),
            t.node,
            t.sub
                .as_deref()
                .map(|s| format!(" ({s})"))
                .unwrap_or_default(),
            why.join("; ")
        )
    })
}

/// One statement's place in the arithmetic, and its kind mismatch if any.
pub fn classify(o: &Ours, t: &Theirs) -> (Counted, Option<String>) {
    let table = KindTable::get();
    let nc = |why| {
        (
            Counted {
                scope: Scope::NotComparable(why),
                verdict: None,
                kinds_agree: None,
            },
            None,
        )
    };
    if o.client_var {
        return nc(NotComparable::ClientVariable);
    }
    match t {
        Theirs::Aborted => nc(NotComparable::OracleAborted),
        Theirs::Limit => nc(NotComparable::OracleLimit),
        Theirs::Accept(v) if v.len() != 1 => nc(NotComparable::StatementCount),
        Theirs::Accept(v) => {
            let s = &v[0];
            let scope = if table.node_supported(&s.node) {
                Scope::Supported
            } else {
                Scope::Unsupported {
                    also_accepted: o.accepted.is_some_and(|k| table.also_pair(k, &s.node)),
                }
            };
            match o.accepted {
                Some(kind) => {
                    let mismatch = kind_mismatch(o, kind, s, table);
                    (
                        Counted {
                            scope,
                            verdict: Some(Verdict::AgreeAccept),
                            kinds_agree: Some(mismatch.is_none()),
                        },
                        mismatch,
                    )
                }
                None => (
                    Counted {
                        scope,
                        verdict: Some(Verdict::WeRejectTheyAccept),
                        kinds_agree: None,
                    },
                    None,
                ),
            }
        }
        Theirs::Reject => {
            let accept = o.accepted.is_some();
            (
                Counted {
                    scope: table.scope_of_kind(o.accepted.or(o.head), accept),
                    verdict: Some(if accept {
                        Verdict::WeAcceptTheyReject
                    } else {
                        Verdict::AgreeReject
                    }),
                    kinds_agree: None,
                },
                None,
            )
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Runs.

/// One compared statement.
#[derive(Debug, Clone)]
pub struct Row {
    pub entry: Entry,
    pub counted: Counted,
    /// libpg_query's top-level node when it parsed the text as one statement.
    pub their_node: Option<String>,
    /// Whether Strict accepts the text.
    pub we_accept: bool,
    pub mismatch: Option<String>,
}

/// A run over one corpus.
#[derive(Debug, Clone)]
pub struct Report {
    /// The corpus: a tag, or [`SAFE06`].
    pub tag: String,
    pub files: usize,
    pub tally: Tally,
    pub rows: Vec<Row>,
    /// Files that are not UTF-8 (skipped).
    pub unreadable: Vec<String>,
}

impl Report {
    pub fn rate_supported_permille(&self) -> u64 {
        self.tally.rate_supported_permille()
    }

    /// The tag, the file count and the tally.
    pub fn summary(&self) -> String {
        format!(
            "{}: {} files, {}; unreadable {:?}",
            self.tag,
            self.files,
            self.tally.summary(),
            self.unreadable
        )
    }

    /// The dangerous bucket: statements Strict accepts that libpg_query refuses, and those it
    /// accepts where libpg_query's process aborted (no verdict to check them against).
    pub fn dangerous(&self) -> Vec<&Row> {
        self.rows
            .iter()
            .filter(|r| {
                r.counted.verdict == Some(Verdict::WeAcceptTheyReject)
                    || (r.we_accept
                        && r.counted.scope == Scope::NotComparable(NotComparable::OracleAborted))
            })
            .collect()
    }

    /// Every agree-accept statement whose kinds disagree, described.
    pub fn kind_mismatches(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter_map(|r| {
                r.mismatch.as_ref().map(|m| {
                    format!(
                        "{} {:?} {:?}: {m}",
                        r.entry.file, r.entry.range, r.entry.head
                    )
                })
            })
            .collect()
    }

    /// The we-reject-they-accept statements by libpg_query node (supported ones only).
    pub fn we_reject_by_node(&self) -> BTreeMap<String, usize> {
        let mut m = BTreeMap::new();
        for r in &self.rows {
            if r.counted.verdict == Some(Verdict::WeRejectTheyAccept)
                && r.counted.scope == Scope::Supported
            {
                *m.entry(r.their_node.clone().unwrap_or_default())
                    .or_insert(0) += 1;
            }
        }
        m
    }

    /// The two pinned listings: (file name, header, lines).
    fn listings(&self) -> [(String, String, Vec<String>); 2] {
        let we_reject: Vec<String> = self
            .rows
            .iter()
            .filter(|r| r.counted.verdict == Some(Verdict::WeRejectTheyAccept))
            .map(|r| {
                let scope = match r.counted.scope {
                    Scope::Supported => "supported",
                    _ => "unsupported",
                };
                format!(
                    "{}\t{}\t{scope}",
                    r.entry.key(),
                    r.their_node.as_deref().unwrap_or("?")
                )
            })
            .collect();
        let not_comparable: Vec<String> = self
            .rows
            .iter()
            .filter_map(|r| match r.counted.scope {
                Scope::NotComparable(why) => Some(format!("{}\t{}", r.entry.key(), why.name())),
                _ => None,
            })
            .collect();
        let head = |about: &str, cols: &str| {
            format!(
                "owner: M5 Task 19 (generated by pg_accept_differential with \
                 HACIVAT_DIFFERENTIAL_WRITE=1).\n{}: {about}.\nfile<TAB>start..end (bytes of \
                 our strict range)<TAB>FNV-1a 64 of its text<TAB>{cols}; no corpus text is \
                 committed.",
                self.tag
            )
        };
        [
            (
                format!("{}-accept-we-reject.tsv", self.tag),
                head(
                    "statements libpg_query parses and our Strict parser rejects",
                    "libpg_query's node<TAB>supported|unsupported (R-M5-10)",
                ),
                we_reject,
            ),
            (
                format!("{}-accept-not-comparable.tsv", self.tag),
                head(
                    "statements the two parsers cannot be compared on",
                    "reason (client-variable, oracle-limit, oracle-aborted, statement-count)",
                ),
                not_comparable,
            ),
        ]
    }
}

/// Checks (or, with `HACIVAT_DIFFERENTIAL_WRITE=1`, rewrites) `r`'s pinned listings: the
/// statements found are exactly the listed ones; every one that moved is named.
pub fn check_listings(r: &Report) -> Result<(), String> {
    let mut errors = Vec::new();
    for (name, header, lines) in r.listings() {
        let path = listing_path(&name);
        if write_mode() {
            let mut text = String::new();
            for l in header.lines() {
                text.push_str("# ");
                text.push_str(l);
                text.push('\n');
            }
            for l in &lines {
                text.push_str(l);
                text.push('\n');
            }
            std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
            continue;
        }
        let listed = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                errors.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        let want: BTreeSet<&str> = listed
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .collect();
        let found: BTreeSet<&str> = lines.iter().map(String::as_str).collect();
        let heads: BTreeMap<String, &str> = r
            .rows
            .iter()
            .map(|row| (row.entry.key(), row.entry.head.as_str()))
            .collect();
        let named = |l: &str| {
            let key: String = l.split('\t').take(3).collect::<Vec<_>>().join("\t");
            format!("{l}  {:?}", heads.get(&key).copied().unwrap_or(""))
        };
        let new: Vec<String> = found.difference(&want).map(|l| named(l)).collect();
        let gone: Vec<&str> = want.difference(&found).copied().collect();
        if !new.is_empty() || !gone.is_empty() {
            errors.push(format!(
                "{}: {} statement(s) moved in:\n  {}\n{} listed statement(s) moved out:\n  {}",
                path.display(),
                new.len(),
                new.join("\n  "),
                gone.len(),
                gone.join("\n  ")
            ));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

/// A statement to compare: its file's name, the file's text and its range in it.
struct Item {
    file: String,
    text: Arc<str>,
    range: TextRange,
}

/// Compares `items` in `ctx`.
fn compare(tag: &str, files: usize, items: Vec<Item>, ctx: DialectCtx, worker: &Worker) -> Report {
    let texts: Vec<String> = items.iter().map(|i| i.text[i.range].to_string()).collect();
    // Ours, on the parse pool's big-stack threads (R-M5-25), in parallel shares.
    let pool = ParsePool::new(4);
    let share = texts.len().div_ceil(4).max(1);
    let (tx, rx) = mpsc::channel();
    for (n, chunk) in texts.chunks(share).enumerate() {
        let chunk = chunk.to_vec();
        let tx = tx.clone();
        pool.spawn(Box::new(move || {
            let v: Vec<Ours> = chunk.iter().map(|t| ours(t, &ctx)).collect();
            let _ = tx.send((n, v));
        }))
        .expect("a parse-pool thread");
    }
    drop(tx);
    let mut parts: Vec<(usize, Vec<Ours>)> = rx.iter().collect();
    parts.sort_by_key(|(n, _)| *n);
    let our: Vec<Ours> = parts.into_iter().flat_map(|(_, v)| v).collect();
    assert_eq!(our.len(), texts.len(), "a parse job panicked");
    let theirs = oracle_verdicts(worker, &texts);
    assert_eq!(theirs.len(), texts.len());
    let mut tally = Tally::default();
    let mut rows = Vec::with_capacity(items.len());
    for ((item, o), t) in items.iter().zip(&our).zip(&theirs) {
        let (counted, mismatch) = classify(o, t);
        tally.add(counted);
        rows.push(Row {
            entry: Entry::new(&item.file, &item.text, item.range),
            counted,
            their_node: match t {
                Theirs::Accept(v) if v.len() == 1 => Some(v[0].node.clone()),
                _ => None,
            },
            we_accept: o.accepted.is_some(),
            mismatch,
        });
    }
    Report {
        tag: tag.to_string(),
        files,
        tally,
        rows,
        unreadable: Vec::new(),
    }
}

/// The statements of a script, split as the M3 differential splits it (`client` names the
/// client whose commands are not statements).
fn statements_of(file: &str, text: &Arc<str>, ctx: &DialectCtx, client: ClientFlavor) -> Vec<Item> {
    let split = split_from(
        text,
        ctx,
        client,
        SplitMode::Execution,
        &SplitStart::default(),
    );
    split
        .statements()
        .map(|s| Item {
            file: file.to_string(),
            text: Arc::clone(text),
            range: s.strict,
        })
        .collect()
}

/// The differential over a fetched corpus (`cargo xtask fetch-pg-regress --tag <tag>`), its
/// digest checked against the pin (printed instead with `HACIVAT_DIFFERENTIAL_WRITE=1`).
pub fn run_tag(tag: &str, worker: &Worker) -> Report {
    let dir = corpus_dir(tag);
    let Some(files) = corpus_files(&dir) else {
        panic!(
            "no corpus at {}: run `cargo xtask fetch-pg-regress --tag {tag}` first",
            dir.display()
        );
    };
    let digest = corpus_digest(&files);
    if write_mode() {
        eprintln!("{tag} corpus FNV-1a 64: {digest:#018x}");
    } else {
        assert_eq!(
            digest,
            corpus_fnv(tag),
            "the corpus at {} is not {tag}'s pinned files (edited locally?): fetch it again",
            dir.display()
        );
    }
    let ctx = DialectCtx::new(DialectId::Postgres, Some(version_of(tag)));
    let mut items = Vec::new();
    let mut unreadable = Vec::new();
    for (name, bytes) in &files {
        match std::str::from_utf8(bytes) {
            Ok(t) => items.extend(statements_of(name, &Arc::from(t), &ctx, ClientFlavor::Psql)),
            Err(_) => unreadable.push(name.clone()),
        }
    }
    let mut r = compare(tag, files.len(), items, ctx, worker);
    r.unreadable = unreadable;
    r
}

/// SAFE-06's PostgreSQL rows (`bypass/pg.toml`), each split as the classifier's guard reads a
/// text (no client flavour) and compared at an unknown server version, as the classifier runs.
pub fn run_safe06(worker: &Worker) -> Report {
    #[derive(serde::Deserialize)]
    struct Row {
        id: String,
        sql: String,
    }
    #[derive(serde::Deserialize)]
    struct File {
        row: Vec<Row>,
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("bypass/pg.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let rows = toml::from_str::<File>(&text)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .row;
    let ctx = DialectCtx::new(DialectId::Postgres, None);
    let mut items = Vec::new();
    for (n, row) in rows.iter().enumerate() {
        // The placeholders the Docker runs fill in, filled as run A fills them.
        let sql: Arc<str> = Arc::from(
            row.sql
                .replace("{victim}", "4242")
                .replace("{tro}", "transaction_read_only")
                .replace("{d}", "/tmp/hv_t18")
                .as_str(),
        );
        let file = format!("bypass/pg.toml#{n}:{}", row.id);
        items.extend(statements_of(&file, &sql, &ctx, ClientFlavor::None));
    }
    compare(SAFE06, rows.len(), items, ctx, worker)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(node: &str, sub: Option<&str>) -> Summary {
        Summary {
            node: node.to_string(),
            sub: sub.map(str::to_string),
            cte_bodies: Vec::new(),
            inner: Vec::new(),
            stmts: BTreeMap::from([(node.to_string(), 1)]),
        }
    }

    fn ours_on_stack(sql: &str) -> Ours {
        let sql = sql.to_string();
        ParsePool::new(1)
            .run(move || ours(&sql, &DialectCtx::new(DialectId::Postgres, None)))
            .unwrap()
    }

    #[test]
    fn the_worker_protocol_round_trips_through_a_buffer() {
        let mut input = Vec::new();
        for t in [
            "SELECT 1",
            "SELEC 1",
            "COMMIT; ROLLBACK",
            "WITH d AS (DELETE FROM t RETURNING *) SELECT 1",
        ] {
            input.extend_from_slice(format!("{}\n{t}", t.len()).as_bytes());
        }
        let mut output = Vec::new();
        serve_worker(&input[..], &mut output);
        let text = String::from_utf8(output).unwrap();
        let mut lines = text.lines().map(|l| Ok(l.to_string()));
        assert_eq!(next_line(&mut lines).as_deref(), Some("ready"));
        assert_eq!(next_line(&mut lines).as_deref(), Some("acc\t1"));
        let s = parse_summary(&next_line(&mut lines).unwrap());
        assert_eq!((s.node.as_str(), s.sub.as_deref()), ("SelectStmt", None));
        assert_eq!(next_line(&mut lines).as_deref(), Some("rej"));
        assert_eq!(next_line(&mut lines).as_deref(), Some("acc\t2"));
        let c = parse_summary(&next_line(&mut lines).unwrap());
        assert_eq!(c.sub.as_deref(), Some("kind=TransStmtCommit"));
        let r = parse_summary(&next_line(&mut lines).unwrap());
        assert_eq!(r.sub.as_deref(), Some("kind=TransStmtRollback"));
        assert_eq!(next_line(&mut lines).as_deref(), Some("acc\t1"));
        let w = parse_summary(&next_line(&mut lines).unwrap());
        assert_eq!(w.cte_bodies, ["DeleteStmt"]);
        assert_eq!(w.stmts, BTreeMap::from([("DeleteStmt".to_string(), 1)]));
        assert_eq!(next_line(&mut lines), None);
    }

    #[test]
    fn classification_follows_the_table_and_the_sub_kinds() {
        let accept = |s: Summary| Theirs::Accept(vec![s]);
        // Agree-accept with the same kind and sub-kind.
        let o = ours_on_stack("COMMIT");
        let (c, m) = classify(
            &o,
            &accept(summary("TransactionStmt", Some("kind=TransStmtCommit"))),
        );
        assert_eq!(
            (c.scope, c.verdict, c.kinds_agree, m),
            (
                Scope::Supported,
                Some(Verdict::AgreeAccept),
                Some(true),
                None
            )
        );
        // A folded sub-kind that names another kind is a mismatch (Commit vs Rollback).
        let (c, m) = classify(
            &o,
            &accept(summary("TransactionStmt", Some("kind=TransStmtRollback"))),
        );
        assert_eq!(c.kinds_agree, Some(false));
        assert!(m.unwrap().contains("sub-kind"));
        // A node the table does not pair with our kind is a mismatch, whatever the scope.
        let (c, m) = classify(&o, &accept(summary("CreateRoleStmt", None)));
        assert_eq!(
            c.scope,
            Scope::Unsupported {
                also_accepted: false
            }
        );
        assert_eq!(c.kinds_agree, Some(false), "{m:?}");
        // They reject what we accept: the dangerous bucket, scoped by our kind.
        let (c, _) = classify(&o, &Theirs::Reject);
        assert_eq!(
            (c.scope, c.verdict),
            (Scope::Supported, Some(Verdict::WeAcceptTheyReject))
        );
        // Both reject: our rule's kind scopes it (an unknown head is unsupported).
        let bad = ours_on_stack("CREATE TABLE t (a int,,)");
        assert_eq!(bad.accepted, None);
        let (c, _) = classify(&bad, &Theirs::Reject);
        assert_eq!(
            (c.scope, c.verdict),
            (Scope::Supported, Some(Verdict::AgreeReject))
        );
        let typo = ours_on_stack("SELEC 1");
        let (c, _) = classify(&typo, &Theirs::Reject);
        assert_eq!(
            c.scope,
            Scope::Unsupported {
                also_accepted: false
            }
        );
        // We reject a supported node libpg_query parses.
        let (c, _) = classify(&bad, &accept(summary("CreateStmt", None)));
        assert_eq!(
            (c.scope, c.verdict),
            (Scope::Supported, Some(Verdict::WeRejectTheyAccept))
        );
        // A psql variable is not comparable, and so are the oracle's limits and aborts.
        let var = ours_on_stack("SELECT :a");
        assert!(var.client_var);
        assert_eq!(
            classify(&var, &Theirs::Reject).0.scope,
            Scope::NotComparable(NotComparable::ClientVariable)
        );
        assert_eq!(
            classify(&o, &Theirs::Limit).0.scope,
            Scope::NotComparable(NotComparable::OracleLimit)
        );
        assert_eq!(
            classify(&o, &Theirs::Aborted).0.scope,
            Scope::NotComparable(NotComparable::OracleAborted)
        );
        assert_eq!(
            classify(
                &o,
                &Theirs::Accept(vec![summary("TransactionStmt", None); 2])
            )
            .0
            .scope,
            Scope::NotComparable(NotComparable::StatementCount)
        );
        // An also-accepted pair is unsupported (out of the 98 %) and its kind still checked.
        let a = ours_on_stack("ALTER TABLE t SET SCHEMA s");
        assert_eq!(a.accepted, Some(StmtKind::AlterOther));
        let (c, m) = classify(&a, &accept(summary("AlterObjectSchemaStmt", None)));
        assert_eq!(
            (c.scope, c.kinds_agree, m),
            (
                Scope::Unsupported {
                    also_accepted: true
                },
                Some(true),
                None
            )
        );
    }
}
