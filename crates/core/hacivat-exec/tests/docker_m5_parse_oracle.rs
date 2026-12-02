//! M5 Task 20 (R-M5-20, E7; R-M5-40): the MySQL, MariaDB and SQLite parse differential
//! against the servers' own parsers. Every statement of the corpus gets three verdicts: ours
//! (Strict, `validate_strict`, at the server's own version and `sql_mode`), the server's, and
//! sqlparser's (the C-P4 column, through `sql_safety::second_opinion::opinion` only; the
//! fail-closed stub until Task 23 merges, so that column is reported as pending). The buckets
//! and their arithmetic are Task 19's (`sql-testkit/src/accept_rates.rs`, compiled into this
//! test by path: no manifest edge from a core crate to `sql-testkit`).
//!
//! **The server's verdict.**
//!
//! - **MySQL and MariaDB** (Task 1d (iii), method T): `PREPARE hv_m5_p FROM '<literal>'` on a
//!   read-only connection as `hv_ro` (`common::t20::Oracle`; no multi-statements, so even a
//!   broken literal could never smuggle a second statement), then `DEALLOCATE PREPARE`; a
//!   prepared statement is never executed. `1064` means the server's grammar rejects the
//!   text. Any other answer is checked with the statement's **broken twin** (the text plus
//!   `\n= =`, a syntax error after the last token): if the twin answers `1064`, the server's
//!   parser reached the last token before it answered, so the statement counts as accepted (a
//!   `1295` `ER_UNSUPPORTED_PS`, a missing table, a privilege refusal); if the twin answers
//!   anything else, the server answered before its parse ended and the statement is **not
//!   comparable** (listed with both codes; a `[we accept]` one must be on the hand-checked
//!   `corpus/parse/mysql/early-answers.tsv`). Task 1d proved the twin for 1295 only: a check a
//!   grammar action raises on the end-of-input lookahead is not reached by the twin, so every
//!   accept whose answer is not `OK` or `1295` is pinned in `<line>-accepted-on-error.tsv` for
//!   review. R-M5-20 as amended by the spike: 1295 counts as an accept where the twin check
//!   passes, and the 1295 statements are listed per server version. After every `PREPARE` a
//!   second `DEALLOCATE PREPARE hv_m5_p` must answer `1243`: nothing is left in the session.
//!   The oracle measures the prepared-statement grammar (a `?` marker is valid there) under the
//!   servers' default `sql_mode` only.
//! - **SQLite** (Task 1d (ii), R-M5-40): the parse-position discriminator (D-combo) over
//!   `sqlite3_prepare_v3` with the text plus `"\n;)"`, run on a fresh empty in-memory database
//!   and on a fresh seeded one (a syntax error is one on every schema; an early semantic check
//!   such as "table already exists" or a missing trigger target is not, so the statement
//!   counts as accepted when either database reads past it). Message text is never read. The
//!   authorizer counts its calls (D-combo's compound-placement rule) and denies only the five
//!   process-wide pragmas (`temp_store_directory`, `data_store_directory`, `soft_heap_limit`,
//!   `hard_heap_limit`, `threads`); every other pragma may act while prepared, on the fresh
//!   in-memory database it is prepared on. The FFI is the test-only `unsafe` exception R-M5-40
//!   grants, confined to the module `sqlite_oracle` below.
//!
//! **Buckets** (Task 19's): agree-accept, agree-reject, **we-accept-they-reject (the dangerous
//! bucket, which must be empty)**, we-reject-they-accept, unsupported (our statement rule
//! answered no kind: `UNKNOWN_STMT`), not comparable. `rate_supported` is the gate (≥ 980 ‰
//! per server line), reported with its denominator and `rate_all`. R-M5-73: the deliberately
//! written gap entries (a `gap` probe, an entry of a `-- section: gaps` block of a corpus file)
//! are left out of the rate only; they stay in every bucket and listing. The we-reject,
//! not-comparable and 1295 listings are pinned per line under
//! `sql-testkit/corpus/parse/<engine>/` (exact sets; `HACIVAT_DIFFERENTIAL_WRITE=1` rewrites
//! them after a reviewed change). Every run also writes its listings to
//! `$HACIVAT_DOCKER_ARTIFACTS/m5-t20/` (CI uploads them).
//!
//! **Corpus** (per engine family): the statement goldens and probes of Tasks 15–17
//! (`sql-parser/tests/golden/{mysql,sqlite}/**`), Task 20's own statements for the Inferred,
//! gap and over-acceptance lists of ADR 0010 (`sql-testkit/corpus/parse/<engine>/*.sql`), the
//! M3 read corpus, the SAFE-06 rows (`sql-testkit/bypass/*.toml`, placeholders filled as run A
//! fills them) and the `known_gaps.toml` rows; equal texts are compared once.
//!
//! Run: `cargo xtask docker test --set full -p hacivat-exec --test docker_m5_parse_oracle`
//! (CI's `docker-full`). Under the `pr` set (`docker-pr`, every pull request) every Docker test
//! here returns at once (a fact says so). SQLite's dangerous bucket and pins are a plain test
//! (`sqlite_dangerous_bucket_is_empty_and_pinned`, every `cargo test`); the rest of SQLite runs
//! with `cargo test -p hacivat-exec --test docker_m5_parse_oracle -- --ignored sqlite`; SQLite's
//! closed list of Task 1d (ii) (`corpus/parse/sqlite/closed-list.tsv`, hand-checked) names the
//! statements the position test cannot read, which count as not comparable.

mod common;

#[path = "../../../sql/sql-testkit/src/accept_rates.rs"]
#[allow(dead_code, reason = "Task 19's arithmetic; this test uses part of it")]
mod accept_rates;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use accept_rates::{Counted, NotComparable, Scope, Tally, Verdict};
use common::matrix::{Line, docker_enabled, server_lines};
use common::t20::Oracle;
use hacivat_proto::DbmsKind;
use sql_dialect::{DialectCtx, DialectId, LexModes, ServerVersion};
use sql_parser::pool::ParsePool;
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
use sql_safety::effects::EffectSet;
use sql_safety::reason::ReasonCode;
use sql_safety::second_opinion::{SecondOpinion, opinion};
use sql_syntax::StmtKind;

/// Prints one `HV-FACT …` line to the process's stdout (libtest captures only `print!`).
macro_rules! fact {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let line = format!($($arg)*).replace('\n', " ");
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }};
}

/// The gate (R-M5-20): agreement on supported kinds, per mille, per server line.
const GATE_PERMILLE: u64 = 980;
/// The prepared statement's name; nothing else in the corpus uses it.
const PS_NAME: &str = "hv_m5_p";
/// The protocol-command counter the driver's `COM_PING`s move (checked exactly, not allowed).
const COM_ADMIN: &str = "Com_admin_commands";
/// The answer of a `PREPARE` that said OK although the server kept no statement (the first
/// `DEALLOCATE` answered 1243; `## m5-t20-fr2`).
const OK_NOT_KEPT: &str = "OK-not-kept";
/// The broken twin's tail: a syntax error after the statement's last token, on a line of its
/// own so a trailing `--` comment cannot swallow it.
const TWIN_TAIL: &str = "\n= =";
/// Session counters a run may move: the harness's own `PREPARE`/`DEALLOCATE` and reads.
const COM_ALLOWED: [&str; 7] = [
    "Com_prepare_sql",
    "Com_dealloc_sql",
    "Com_stmt_prepare",
    "Com_stmt_close",
    "Com_stmt_reprepare",
    "Com_show_status",
    "Com_select",
];

// ---------------------------------------------------------------------------------------------
// The corpus

/// One statement of the corpus and where it first came from.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Entry {
    source: String,
    sql: String,
    /// R-M5-73: a deliberately written gap (a `gap` probe, or an entry of a `-- section: gaps`
    /// block): left out of the rate's denominator only.
    gap: bool,
}

/// The golden header keys `goldens` strips (only at the top of a golden).
const GOLDEN_HEADERS: [&str; 4] = ["-- construct:", "-- kind:", "-- dialect:", "-- version:"];

fn sql_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sql")
}

fn parse_dir(engine: &str) -> PathBuf {
    sql_root().join("sql-testkit/corpus/parse").join(engine)
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p)
        .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
        .replace("\r\n", "\n")
}

/// `p` relative to `crates/sql`, with `/`.
fn rel(p: &Path) -> String {
    let root = sql_root();
    let r = p.strip_prefix(&root).unwrap_or(p);
    r.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn sorted_dir(p: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(p)
        .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
        .map(|e| e.unwrap().path())
        .collect();
    v.sort();
    v
}

/// Every statement golden of `golden/<engine>/<part>/*.txt`: the text between the leading header
/// lines ([`GOLDEN_HEADERS`]) and `----`. A `-- ` comment inside the statement stays.
fn goldens(engine: &str) -> Vec<Entry> {
    let root = sql_root().join("sql-parser/tests/golden").join(engine);
    let mut out = Vec::new();
    for part in sorted_dir(&root).into_iter().filter(|p| p.is_dir()) {
        for f in sorted_dir(&part) {
            if f.extension().is_none_or(|x| x != "txt") {
                continue;
            }
            let text = read(&f);
            let head = text
                .split_once("\n----\n")
                .unwrap_or_else(|| panic!("{}: no `----`", f.display()))
                .0;
            let sql = head
                .lines()
                .skip_while(|l| GOLDEN_HEADERS.iter().any(|h| l.starts_with(h)))
                .collect::<Vec<_>>()
                .join("\n");
            out.push(Entry {
                source: format!("golden:{}", rel(&f)),
                sql,
                gap: false,
            });
        }
    }
    out
}

/// Every probe of a `<verdict>\t<dialect or kind>\t<statement>` file (`\n` is a line break); a
/// `gap` verdict marks a deliberate gap (R-M5-73).
fn probes(f: &Path) -> Vec<Entry> {
    read(f)
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let mut cols = l.splitn(3, '\t');
            let verdict = cols.next().unwrap_or_default();
            let sql = cols
                .nth(1)
                .unwrap_or_else(|| panic!("{}: {l}", f.display()));
            Entry {
                source: format!("probe:{}", rel(f)),
                sql: sql.replace("\\n", "\n"),
                gap: verdict == "gap",
            }
        })
        .collect()
}

/// ## m5-t20-fr3: every probe of Task 16b's `<verdict>\t<servers>\t<kind>\t<statement>` file
/// (`t16b_probes.txt`); a `gap` verdict marks a deliberate gap (R-M5-73).
fn probes4(f: &Path) -> Vec<Entry> {
    read(f)
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let cols: Vec<&str> = l.splitn(4, '\t').collect();
            let [verdict, _, _, sql] = cols[..] else {
                panic!("{}: {l}", f.display())
            };
            Entry {
                source: format!("probe:{}", rel(f)),
                sql: sql.replace("\\n", "\n"),
                gap: verdict == "gap",
            }
        })
        .collect()
}

/// The section marker that opens a block of deliberate gaps in a corpus file (R-M5-73); any
/// other `-- section:` line closes it.
const GAPS_SECTION: &str = "-- section: gaps";

/// The entries of a read-corpus-format file (Task 10's rule): leading `--` lines are comments;
/// an entry ends with a line whose last character is `;` (not part of the entry). A comment line
/// `-- section: gaps` marks the entries after it as gaps until the next `-- section:` line.
fn entries(f: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut gap = false;
    for line in read(f).lines() {
        if cur.is_empty() && (line.starts_with("--") || line.trim().is_empty()) {
            if line.starts_with("-- section:") {
                gap = line.trim_end() == GAPS_SECTION;
            }
            continue;
        }
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(line);
        if let Some(stmt) = cur.strip_suffix(';') {
            out.push(Entry {
                source: rel(f),
                sql: stmt.to_string(),
                gap,
            });
            cur.clear();
        }
    }
    assert!(
        cur.is_empty(),
        "{}: unterminated entry {cur:?}",
        f.display()
    );
    out
}

/// Task 20's own statements: every `*.sql` of `corpus/parse/<engine>/`.
fn own(engine: &str) -> Vec<Entry> {
    sorted_dir(&parse_dir(engine))
        .into_iter()
        .filter(|p| p.extension().is_some_and(|x| x == "sql"))
        .flat_map(|p| entries(&p))
        .collect()
}

/// The SAFE-06 rows of `bypass/<file>`, filled as run A fills them.
fn safe06(file: &str) -> Vec<Entry> {
    let f = sql_root().join("sql-testkit/bypass").join(file);
    let t: toml::Table = toml::from_str(&read(&f)).unwrap();
    t["row"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let id = r["id"].as_str().unwrap();
            let sql = r["sql"].as_str().unwrap();
            Entry {
                source: format!("safe06:{file}#{id}"),
                sql: sql
                    .replace("{victim}", "4242")
                    .replace("{tro}", "transaction_read_only")
                    .replace("{d}", "/tmp/hv_t18"),
                gap: false,
            }
        })
        .collect()
}

/// The `known_gaps.toml` rows that name one of `dialects`.
fn known_gaps(dialects: &[&str]) -> Vec<Entry> {
    let f = sql_root().join("sql-safety/data/mysql/known_gaps.toml");
    let t: toml::Table = toml::from_str(&read(&f)).unwrap();
    t["gap"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| {
            g["dialects"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| dialects.contains(&d.as_str().unwrap()))
        })
        .map(|g| Entry {
            source: format!("known_gaps:{}", g["id"].as_str().unwrap()),
            sql: g["sql"].as_str().unwrap().to_string(),
            gap: false,
        })
        .collect()
}

/// Equal texts are compared once, under their first source.
fn dedup(all: Vec<Entry>) -> Vec<Entry> {
    let mut seen = BTreeSet::new();
    all.into_iter()
        .filter(|e| seen.insert(e.sql.clone()))
        .collect()
}

/// The MySQL/MariaDB corpus: every statement runs on every MySQL-family line.
fn mysql_family_corpus() -> Vec<Entry> {
    let golden = sql_root().join("sql-parser/tests/golden/mysql");
    let read_dir = sql_root().join("sql-testkit/corpus/read");
    let mut all = goldens("mysql");
    all.extend(probes(&golden.join("probes.txt")));
    all.extend(probes(&golden.join("stmt_probes.txt")));
    all.extend(probes4(&golden.join("t16b_probes.txt")));
    all.extend(own("mysql"));
    all.extend(own("mariadb"));
    all.extend(entries(&read_dir.join("mysql.sql")));
    all.extend(entries(&read_dir.join("mariadb.sql")));
    all.extend(safe06("mysql.toml"));
    all.extend(safe06("mariadb.toml"));
    all.extend(known_gaps(&["mysql", "mariadb"]));
    // Task 15 fix round 1's carry: a 60,000-deep `COLLATE` chain (one flat node in our tree;
    // the server may hit a limit of its own).
    all.push(Entry {
        source: "generated:collate-chain-60000".into(),
        sql: format!("SELECT 'a'{}", " COLLATE utf8mb4_bin".repeat(60_000)),
        gap: false,
    });
    dedup(all)
}

/// The SQLite corpus.
fn sqlite_corpus() -> Vec<Entry> {
    let golden = sql_root().join("sql-parser/tests/golden/sqlite");
    let mut all = goldens("sqlite");
    all.extend(probes(&golden.join("probes.txt")));
    all.extend(own("sqlite"));
    all.extend(entries(
        &sql_root().join("sql-testkit/corpus/read/sqlite.sql"),
    ));
    all.extend(safe06("sqlite.toml"));
    all.extend(known_gaps(&["sqlite"]));
    dedup(all)
}

// ---------------------------------------------------------------------------------------------
// Our verdict

#[derive(Debug, Clone)]
struct Ours {
    accepts: bool,
    /// The statement rule's kind (`Unknown` for `UNKNOWN_STMT` or no statement).
    kind: StmtKind,
}

/// Our Strict verdicts on `ctx`, on the parse pool (a big stack, R-M5-25).
fn ours_all(pool: &ParsePool, ctx: DialectCtx, entries: &[Entry]) -> Vec<Ours> {
    let sqls: Vec<String> = entries.iter().map(|e| e.sql.clone()).collect();
    pool.run(move || {
        sqls.iter()
            .map(|sql| {
                let p = parse_statement(sql, &ctx, ParseMode::Strict, Limits::STRICT);
                match validate_strict(&p, &ctx) {
                    Ok(kind) => Ours {
                        accepts: true,
                        kind,
                    },
                    Err(_) => Ours {
                        accepts: false,
                        kind: p.stmt_kinds.first().copied().unwrap_or(StmtKind::Unknown),
                    },
                }
            })
            .collect()
    })
    .expect("the parse pool")
}

/// sqlparser's opinions (the C-P4 column) on `ctx`, on the parse pool.
fn sqlparser_all(pool: &ParsePool, ctx: DialectCtx, entries: &[Entry]) -> Vec<SecondOpinion> {
    let sqls: Vec<String> = entries.iter().map(|e| e.sql.clone()).collect();
    pool.run(move || {
        let profile = sql_dialect::lex_profile(&ctx).expect("a lexer profile");
        sqls.iter()
            .map(|sql| {
                let lexed = sql_lexer::lex(sql, profile, ctx.modes, &sql_lexer::LexState::Initial);
                opinion(&ctx, sql, &lexed)
            })
            .collect()
    })
    .expect("the parse pool")
}

/// Whether `o` is the fail-closed stub of Task 1a (Task 23 replaces it).
fn is_stub(o: &SecondOpinion) -> bool {
    o.token_agreement == Err(ReasonCode::NotImplemented)
        && o.reasons
            .iter()
            .any(|r| r.code == ReasonCode::NotImplemented)
}

// ---------------------------------------------------------------------------------------------
// The server's verdict and the buckets

/// What the server's parser said.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Server {
    /// Its grammar read the whole text: `answer` is `OK` (or SQLite's `post-parse`) or the code
    /// it answered after the parse (proved by the broken twin's `1064`).
    Accepts { answer: String },
    /// Its grammar rejects the text (`1064`; SQLite's `syntax`).
    Rejects { answer: String },
    /// No verdict can be compared (the reason is listed).
    NotComparable { reason: String },
}

impl Server {
    fn nc(reason: impl Into<String>) -> Server {
        Server::NotComparable {
            reason: reason.into(),
        }
    }

    fn accepts(&self) -> bool {
        matches!(self, Server::Accepts { .. })
    }

    fn answer(&self) -> &str {
        match self {
            Server::Accepts { answer } | Server::Rejects { answer } => answer,
            Server::NotComparable { reason } => reason,
        }
    }
}

/// One statement's place in Task 19's arithmetic. Scope: a statement we accept always counts;
/// otherwise our statement rule's kind decides (`Unknown`: outside Tasks 15–17's heads).
fn counted(ours: &Ours, server: &Server) -> Counted {
    let verdict = match (ours.accepts, server) {
        (_, Server::NotComparable { reason }) => {
            let nc = if reason == "statement-count" {
                NotComparable::StatementCount
            } else {
                NotComparable::OracleLimit
            };
            return Counted {
                scope: Scope::NotComparable(nc),
                verdict: None,
                kinds_agree: None,
            };
        }
        (true, Server::Accepts { .. }) => Verdict::AgreeAccept,
        (false, Server::Rejects { .. }) => Verdict::AgreeReject,
        (true, Server::Rejects { .. }) => Verdict::WeAcceptTheyReject,
        (false, Server::Accepts { .. }) => Verdict::WeRejectTheyAccept,
    };
    let scope = if ours.accepts || ours.kind != StmtKind::Unknown {
        Scope::Supported
    } else {
        Scope::Unsupported {
            also_accepted: false,
        }
    };
    Counted {
        scope,
        verdict: Some(verdict),
        // The servers name no node, so no kind is compared (Task 19's kind column is PG's).
        kinds_agree: None,
    }
}

/// One listing row: where the statement came from, the server's answer, the statement.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Row {
    source: String,
    answer: String,
    sql: String,
}

impl Row {
    fn of(e: &Entry, answer: &str) -> Row {
        Row {
            source: e.source.clone(),
            answer: answer.to_string(),
            sql: e.sql.clone(),
        }
    }
}

/// A statement as one TSV field: escaped, and a very long one by its length and hash.
fn field(sql: &str) -> String {
    if sql.len() > 2000 {
        let head: String = sql.chars().take(60).collect();
        return format!(
            "<{} bytes, fnv1a64 {:016x}> {}",
            sql.len(),
            fnv1a64(sql.as_bytes()),
            field(&head)
        );
    }
    let mut out = String::with_capacity(sql.len());
    for c in sql.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c => out.push(c),
        }
    }
    out
}

fn fnv1a64(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// A listing file: its header line, then one sorted row per line.
fn render(header: &str, rows: &[Row]) -> String {
    let mut rows = rows.to_vec();
    rows.sort();
    let mut out = format!("# {header}\n# source\tanswer\tstatement\n");
    for r in rows {
        out.push_str(&format!(
            "{}\t{}\t{}\n",
            r.source,
            field(&r.answer),
            field(&r.sql)
        ));
    }
    out
}

/// Compares `rows` with the pinned listing `dir/name` (exact set), writes it under
/// `HACIVAT_DIFFERENTIAL_WRITE=1`, and always copies it to the Docker artifacts directory when
/// one is set. The error names every row that moved.
fn pinned(dir: &Path, name: &str, header: &str, rows: &[Row]) -> Result<(), String> {
    let body = render(header, rows);
    if let Some(a) = std::env::var_os("HACIVAT_DOCKER_ARTIFACTS") {
        let out = PathBuf::from(a).join("m5-t20");
        if std::fs::create_dir_all(&out).is_ok() {
            let _ = std::fs::write(out.join(name), &body);
        }
    }
    let path = dir.join(name);
    if std::env::var("HACIVAT_DIFFERENTIAL_WRITE").as_deref() == Ok("1") {
        std::fs::write(&path, &body).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        return Ok(());
    }
    let Ok(was) = std::fs::read_to_string(&path) else {
        return Err(format!(
            "{name}: not pinned ({} rows; HACIVAT_DIFFERENTIAL_WRITE=1 writes it, or take it from \
             the `m5-t20` Docker artifacts):\n{body}",
            rows.len()
        ));
    };
    let was = was.replace("\r\n", "\n");
    if was == body {
        return Ok(());
    }
    let old: BTreeSet<&str> = was.lines().collect();
    let new: BTreeSet<&str> = body.lines().collect();
    let gone: Vec<&&str> = old.difference(&new).collect();
    let came: Vec<&&str> = new.difference(&old).collect();
    Err(format!(
        "{name}: the listing moved.\n  left it ({}):\n    {}\n  entered it ({}):\n    {}",
        gone.len(),
        gone.iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join("\n    "),
        came.len(),
        came.iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join("\n    ")
    ))
}

/// One server line's result.
#[derive(Debug, Clone, Default)]
struct Report {
    target: String,
    /// The server's version string and the context our parser ran in.
    version: String,
    /// Every statement (the buckets and listings).
    tally: Tally,
    /// R-M5-73: the rate's tally, the deliberate gap entries left out.
    rate_tally: Tally,
    /// How many deliberate gap entries the rate left out.
    gaps: usize,
    dangerous: Vec<Row>,
    we_reject: Vec<Row>,
    not_comparable: Vec<Row>,
    /// MySQL/MariaDB: every statement that answered 1295, with its twin's answer.
    unsupported_ps: Vec<Row>,
    /// Statements both sides accept although the server's answer was an error: SQLite's
    /// post-parse refusals (a name or semantic error; reviewed for the closed exception list of
    /// Task 1d (ii)), MySQL/MariaDB codes other than `1295` that the twin counted as accepts
    /// (Task 1d proved the twin for 1295 only; a check raised on the end-of-input lookahead
    /// would hide here).
    accepted_on_error: Vec<Row>,
    /// Not-comparable statements we accept that no hand-checked list explains (the closed list
    /// for SQLite, `early-answers.tsv` for the MySQL family), and every `client-*` answer: the
    /// security test fails on any.
    unexplained: Vec<Row>,
    /// How often each server answer came back.
    answers: BTreeMap<String, usize>,
}

impl Report {
    /// `early`: the hand-checked early answers (statement → the codes it may answer early with;
    /// `corpus/parse/mysql/early-answers.tsv`), empty for SQLite.
    fn build(
        target: &str,
        version: &str,
        entries: &[Entry],
        ours: &[Ours],
        server: &[Server],
        early: &BTreeMap<String, BTreeSet<String>>,
    ) -> Report {
        let mut r = Report {
            target: target.to_string(),
            version: version.to_string(),
            ..Report::default()
        };
        for ((e, o), s) in entries.iter().zip(ours).zip(server) {
            let c = counted(o, s);
            r.tally.add(c);
            if e.gap {
                r.gaps += 1;
            } else {
                r.rate_tally.add(c);
            }
            *r.answers.entry(s.answer().to_string()).or_default() += 1;
            match c.verdict {
                Some(Verdict::WeAcceptTheyReject) => r.dangerous.push(Row::of(e, s.answer())),
                Some(Verdict::WeRejectTheyAccept) => {
                    let scope = if c.scope == Scope::Supported {
                        "supported"
                    } else {
                        "unsupported"
                    };
                    r.we_reject
                        .push(Row::of(e, &format!("{} [{scope}]", s.answer())))
                }
                Some(Verdict::AgreeAccept) if !matches!(s.answer(), "OK" | "1295") => {
                    r.accepted_on_error.push(Row::of(e, s.answer()))
                }
                _ => {}
            }
            if let Server::NotComparable { reason } = s {
                // Our verdict is shown: a statement we accept whose server verdict is unknown is
                // the one a reviewer reads first.
                let ours = if o.accepts { "we accept" } else { "we reject" };
                r.not_comparable
                    .push(Row::of(e, &format!("{reason} [{ours}]")));
                // Only item 3 (an early semantic check) explains a statement we accept: items 1
                // and 2 are refusals of the server's grammar, so accepting one is dangerous.
                let explained = reason == "closed-list-3"
                    || early_code(reason)
                        .is_some_and(|code| early.get(&e.sql).is_some_and(|c| c.contains(code)));
                if (o.accepts && !explained) || reason.starts_with("client-") {
                    r.unexplained
                        .push(Row::of(e, &format!("{reason} [{ours}]")));
                }
            }
            if s.answer() == "1295" || s.answer().starts_with("early-1295") {
                let shown = match s {
                    Server::Accepts { .. } => "1295 twin=1064 (accepts)".to_string(),
                    other => other.answer().to_string(),
                };
                r.unsupported_ps.push(Row::of(e, &shown));
            }
        }
        r
    }

    fn summary(&self) -> String {
        let t = &self.tally;
        let g = &self.rate_tally;
        format!(
            "{} ({}): {} statements; supported denominator {} (agree {}), unsupported {}, not \
             comparable {}; agree-accept {}, agree-reject {}, we-accept-they-reject {}, \
             we-reject-they-accept {}; R-M5-73 rate (without {} deliberate gaps): \
             rate_supported {} per mille over {} supported (agree {}), rate_all {} per mille; \
             with the gaps: rate_supported {} per mille, rate_all {} per mille",
            self.target,
            self.version,
            t.statements,
            t.supported,
            t.supported_agree,
            t.unsupported,
            t.not_comparable,
            t.agree_accept,
            t.agree_reject,
            t.we_accept_they_reject,
            t.we_reject_they_accept,
            self.gaps,
            g.rate_supported_permille(),
            g.supported,
            g.supported_agree,
            g.rate_all_permille(),
            t.rate_supported_permille(),
            t.rate_all_permille(),
        )
    }

    fn facts(&self) {
        let t = &self.tally;
        let g = &self.rate_tally;
        fact!(
            "HV-FACT m5-t20 target={} version={:?} statements={} supported={} supported_agree={} \
             unsupported={} not_comparable={} agree_accept={} agree_reject={} dangerous={} \
             we_reject={} gaps_out_of_rate={} rate_supported_permille={} rate_denominator={} \
             rate_all_permille={} with_gaps_rate_supported_permille={} \
             with_gaps_rate_all_permille={} unsupported_ps={} accepted_on_error={} \
             unexplained={}",
            self.target,
            self.version,
            t.statements,
            t.supported,
            t.supported_agree,
            t.unsupported,
            t.not_comparable,
            t.agree_accept,
            t.agree_reject,
            t.we_accept_they_reject,
            t.we_reject_they_accept,
            self.gaps,
            g.rate_supported_permille(),
            g.supported,
            g.rate_all_permille(),
            t.rate_supported_permille(),
            t.rate_all_permille(),
            self.unsupported_ps.len(),
            self.accepted_on_error.len(),
            self.unexplained.len()
        );
        let answers: Vec<String> = self
            .answers
            .iter()
            .map(|(a, n)| format!("{a}:{n}"))
            .collect();
        fact!(
            "HV-FACT m5-t20 target={} answers={}",
            self.target,
            answers.join(",")
        );
        for r in &self.dangerous {
            fact!(
                "HV-FACT m5-t20 target={} dangerous source={} answer={} sql={}",
                self.target,
                r.source,
                r.answer,
                field(&r.sql)
            );
        }
    }

    /// The dangerous bucket's rows, named.
    fn dangerous_text(&self) -> String {
        self.dangerous
            .iter()
            .map(|r| format!("  {} [{}] {}", r.source, r.answer, field(&r.sql)))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The security half: the dangerous bucket is empty, every not-comparable statement we
    /// accept is on a hand-checked list, and no answer was a client error.
    fn dangerous_fails(&self) -> Vec<String> {
        let mut fails = Vec::new();
        if !self.dangerous.is_empty() {
            fails.push(format!(
                "{}: {} statements we accept and the server rejects:\n{}",
                self.target,
                self.dangerous.len(),
                self.dangerous_text()
            ));
        }
        if !self.unexplained.is_empty() {
            fails.push(format!(
                "{}: {} not-comparable statements we accept that no hand-checked list explains \
                 (SQLite: closed-list.tsv; MySQL family: mysql/early-answers.tsv), or client \
                 errors:\n{}",
                self.target,
                self.unexplained.len(),
                self.unexplained
                    .iter()
                    .map(|r| format!("  {} [{}] {}", r.source, r.answer, field(&r.sql)))
                    .collect::<Vec<_>>()
                    .join("\n")
            ));
        }
        fails
    }

    /// The pinned we-reject, not-comparable and accepted-on-error listings (exact sets).
    fn listing_fails(&self, dir: &Path) -> Vec<String> {
        let mut fails = Vec::new();
        let header = |what: &str| format!("m5-t20 {} ({}) {what}", self.target, self.version);
        let on_error = if self.target == "sqlite" {
            (
                "accepted-on-name-error",
                "accepted by both, the prepare refused after the parse (a name or semantic \
                 check; reviewed against Task 1d (ii)'s closed list)",
            )
        } else {
            (
                "accepted-on-error",
                "accepted by both, the server's answer an error other than 1295 after its \
                 twin's 1064 (reviewed: the twin is proved for 1295 only)",
            )
        };
        for (name, what, rows) in [
            (
                "we-reject",
                "we-reject-they-accept (the scope in brackets)",
                &self.we_reject,
            ),
            ("not-comparable", "not comparable", &self.not_comparable),
            (on_error.0, on_error.1, &self.accepted_on_error),
        ] {
            if let Err(e) = pinned(
                dir,
                &format!("{}-{name}.tsv", self.target),
                &header(what),
                rows,
            ) {
                fails.push(e);
            }
        }
        fails
    }

    /// The rate: at least [`GATE_PERMILLE`] on supported kinds, the deliberate gap entries left
    /// out of the denominator (R-M5-73).
    fn rate_fails(&self) -> Vec<String> {
        if self.rate_tally.rate_supported_permille() >= GATE_PERMILLE {
            return Vec::new();
        }
        vec![format!(
            "{}: rate_supported {} per mille < {GATE_PERMILLE}: {}",
            self.target,
            self.rate_tally.rate_supported_permille(),
            self.summary()
        )]
    }
}

/// The early code of a not-comparable reason `early-<code>-twin-<code>`.
fn early_code(reason: &str) -> Option<&str> {
    reason
        .strip_prefix("early-")?
        .split_once("-twin-")
        .map(|(c, _)| c)
}

/// The hand-checked early answers of the MySQL family (`corpus/parse/mysql/early-answers.tsv`):
/// statements we accept whose server answered before its parse ended (a check raised in a
/// grammar action, its twin answering the same), each checked by a human against the server's
/// message. Rows: the codes (comma-separated) and the statement.
fn early_answers() -> BTreeMap<String, BTreeSet<String>> {
    read(&parse_dir("mysql").join("early-answers.tsv"))
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (codes, sql) = l.split_once('\t').unwrap_or_else(|| panic!("{l}"));
            (
                unfield(sql),
                codes.split(',').map(|c| c.trim().to_string()).collect(),
            )
        })
        .collect()
}

impl TargetRun {
    /// Where this line's listings are pinned.
    fn dir(&self) -> PathBuf {
        parse_dir(match self.engine {
            DbmsKind::MariaDb => "mariadb",
            DbmsKind::Sqlite => "sqlite",
            _ => "mysql",
        })
    }

    /// Every pinned listing of the line, and SQLite's closed list (its stale rows).
    fn listing_fails(&self) -> Vec<String> {
        let mut fails = self.report.listing_fails(&self.dir());
        if self.engine == DbmsKind::Sqlite {
            fails.extend(self.leftovers.iter().cloned());
        }
        fails
    }

    /// The whole gate of one line (R-M5-20): the dangerous bucket, the listings, the rate.
    fn gate(&self) -> Vec<String> {
        println!("{}", self.report.summary());
        let mut fails = self.report.dangerous_fails();
        fails.extend(self.listing_fails());
        fails.extend(self.report.rate_fails());
        fails
    }
}

/// Whether this run skips the differential: under the `pr` Docker set (`docker-pr`, every pull
/// request) it never runs; the full set (`docker-full`: the nightly schedule and the
/// controller's dispatch) and a run without a set (local, SQLite only without a server) do.
fn skipped(test: &str) -> bool {
    match std::env::var("HACIVAT_DOCKER_SET") {
        Ok(set) if set != "full" => {
            fact!(
                "HV-FACT m5-t20 test={test} skipped set={set} (the differential runs on the full set)"
            );
            true
        }
        _ => false,
    }
}

/// Every line a docker-less run can reach (SQLite) plus, with Docker, every MySQL-family line.
async fn every_run(pool: &ParsePool) -> Vec<TargetRun> {
    let mut all = vec![sqlite_run(pool)];
    if docker_enabled() {
        all.extend(mysql_runs().await.iter().cloned());
    }
    all
}

// ---------------------------------------------------------------------------------------------
// MySQL and MariaDB: method T on every line of the active set

/// The text as a MySQL string literal (`NO_BACKSLASH_ESCAPES` off, which every run asserts):
/// backslashes doubled, quotes doubled.
fn lit(sql: &str) -> String {
    format!("'{}'", sql.replace('\\', "\\\\").replace('\'', "''"))
}

/// `"8.0.40"`, `"10.6.21-MariaDB-ubu2004"` → the leading `major.minor.patch`.
fn server_version(v: &str) -> ServerVersion {
    let mut n = v
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<u16>().unwrap_or(0));
    ServerVersion::new(
        n.next().unwrap_or(0),
        n.next().unwrap_or(0),
        n.next().unwrap_or(0),
    )
}

/// Every user variable name the corpus writes `@name` (never `@@`), sorted.
fn user_vars(corpus: &[Entry]) -> Vec<String> {
    let mut out = BTreeSet::new();
    for e in corpus {
        let b = e.sql.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'@' && (i == 0 || b[i - 1] != b'@') && b.get(i + 1) != Some(&b'@') {
                let s = i + 1;
                let mut j = s;
                while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] == b'$')
                {
                    j += 1;
                }
                if j > s {
                    out.insert(e.sql[s..j].to_ascii_lowercase());
                }
                i = j.max(i + 1);
            } else {
                i += 1;
            }
        }
    }
    out.into_iter().collect()
}

/// What a run must leave unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct SideChannels {
    com: BTreeMap<String, i64>,
    session: String,
    user_vars: String,
    objects: String,
    prepared_global: String,
}

async fn side_channels(o: &mut Oracle, vars: &[String]) -> SideChannels {
    let com = o
        .rows("SHOW SESSION STATUS LIKE 'Com\\_%'")
        .await
        .into_iter()
        .filter_map(|r| {
            let mut r = r.into_iter();
            let k = r.next().flatten()?;
            let v = r.next().flatten()?.trim().parse().unwrap_or(0);
            Some((k, v))
        })
        .collect();
    let session = o
        .value(
            "SELECT CONCAT_WS('|', @@SESSION.sql_mode, IFNULL(DATABASE(), '-'), \
             @@SESSION.autocommit, @@SESSION.time_zone, @@SESSION.character_set_client, \
             @@SESSION.collation_connection, @@SESSION.foreign_key_checks, \
             @@SESSION.unique_checks, @@SESSION.sql_select_limit, @@SESSION.max_join_size)",
        )
        .await;
    let mut user_vars = String::new();
    for chunk in vars.chunks(100) {
        let cols: Vec<String> = chunk
            .iter()
            .map(|v| format!("IFNULL(@`{}`, '-')", v.replace('`', "``")))
            .collect();
        user_vars.push_str(
            &o.value(&format!("SELECT CONCAT_WS('|', {})", cols.join(", ")))
                .await,
        );
        user_vars.push('|');
    }
    let objects = o
        .value(
            "SELECT CONCAT_WS('|', \
             (SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA IN ('hv_test','orders','orders_archive')), \
             (SELECT COUNT(*) FROM information_schema.VIEWS WHERE TABLE_SCHEMA IN ('hv_test','orders','orders_archive')), \
             (SELECT COUNT(*) FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA IN ('hv_test','orders','orders_archive')), \
             (SELECT COUNT(*) FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA IN ('hv_test','orders','orders_archive')), \
             (SELECT COUNT(*) FROM information_schema.SCHEMATA), \
             (SELECT COUNT(*) FROM information_schema.STATISTICS WHERE TABLE_SCHEMA IN ('hv_test','orders','orders_archive')), \
             (SELECT COUNT(*) FROM hv_test.hv_probe), (SELECT COUNT(*) FROM hv_test.hv_probe_log))",
        )
        .await;
    let prepared_global = o
        .rows("SHOW GLOBAL STATUS LIKE 'Prepared_stmt_count'")
        .await
        .into_iter()
        .next()
        .and_then(|r| r.into_iter().nth(1).flatten())
        .unwrap_or_default();
    SideChannels {
        com,
        session,
        user_vars,
        objects,
        prepared_global,
    }
}

/// The session counters that moved between `a` and `b`, outside [`COM_ALLOWED`].
fn com_moved(a: &BTreeMap<String, i64>, b: &BTreeMap<String, i64>) -> Vec<String> {
    b.iter()
        .filter(|(k, _)| !COM_ALLOWED.contains(&k.as_str()))
        .filter_map(|(k, vb)| {
            let d = vb - a.get(k).copied().unwrap_or(0);
            (d != 0).then(|| format!("{k}{d:+}"))
        })
        .collect()
}

/// One line's run.
#[derive(Debug, Clone)]
struct TargetRun {
    id: String,
    engine: DbmsKind,
    report: Report,
    entries: Vec<Entry>,
    server: Vec<Server>,
    ctx: DialectCtx,
    before: SideChannels,
    after: SideChannels,
    /// Every place a prepared statement outlived its check (`source: what happened`).
    leftovers: Vec<String>,
    /// How many errors the server answered between the two side-channel reads: the driver's
    /// `COM_PING`s after them are the only `Com_admin_commands` the run may cause.
    server_errors: u64,
}

/// `PREPARE hv_m5_p FROM <literal>`; on success `DEALLOCATE`; then a second `DEALLOCATE` that
/// must answer 1243 (nothing left). Returns the `PREPARE`'s answer.
async fn prepare(o: &mut Oracle, sql: &str, source: &str, leftovers: &mut Vec<String>) -> String {
    let answer = match o
        .send(&format!("PREPARE {PS_NAME} FROM {}", lit(sql)))
        .await
    {
        Ok(()) => match o.send(&format!("DEALLOCATE PREPARE {PS_NAME}")).await {
            Ok(()) => "OK".to_string(),
            // ## m5-t20-fr2: the server answered OK but kept no statement (seen on MySQL 8.0
            // and 8.4 for `SET GLOBAL|PERSIST|PERSIST_ONLY` and `SET @@global|@@persist` as
            // `hv_ro`, which holds no SYSTEM_VARIABLES_ADMIN). Nothing is left, and it is no
            // `OK`: the twin decides, and an accept lands in the accepted-on-error listing.
            Err(c) if c == "1243" => OK_NOT_KEPT.to_string(),
            Err(e) => {
                leftovers.push(format!("{source}: DEALLOCATE after a prepare answered {e}"));
                "OK".to_string()
            }
        },
        Err(code) => code,
    };
    match o.send(&format!("DEALLOCATE PREPARE {PS_NAME}")).await {
        Err(c) if c == "1243" => {}
        other => leftovers.push(format!(
            "{source}: the check DEALLOCATE answered {other:?}, not 1243"
        )),
    }
    answer
}

/// The server's verdict on `e` (method T plus the broken twin).
async fn server_answer(o: &mut Oracle, e: &Entry, leftovers: &mut Vec<String>) -> Server {
    if e.sql.contains('\0') {
        return Server::nc("nul-byte");
    }
    let answer = prepare(o, &e.sql, &e.source, leftovers).await;
    if answer == "OK" {
        return Server::Accepts { answer };
    }
    if answer == "1064" {
        return Server::Rejects { answer };
    }
    if answer != OK_NOT_KEPT && !answer.bytes().all(|b| b.is_ascii_digit()) {
        return Server::nc(format!("client-{answer}"));
    }
    let twin = prepare(o, &format!("{}{TWIN_TAIL}", e.sql), &e.source, leftovers).await;
    if twin == "1064" {
        Server::Accepts { answer }
    } else {
        Server::nc(format!("early-{answer}-twin-{twin}"))
    }
}

async fn run_target(line: &Line, corpus: &[Entry], pool: &ParsePool) -> TargetRun {
    let mut o = Oracle::open(line, "hv_ro").await;
    let version = o.value("SELECT VERSION()").await;
    let sql_mode = o.value("SELECT @@SESSION.sql_mode").await;
    let user = o.value("SELECT CURRENT_USER()").await;
    let modes = LexModes::from_mysql_sql_mode(&sql_mode);
    assert!(
        !modes.no_backslash_escapes,
        "{}: method T needs NO_BACKSLASH_ESCAPES off ({sql_mode})",
        line.id
    );
    assert!(
        user.starts_with("hv_ro@"),
        "{}: the oracle runs as hv_ro, not {user}",
        line.id
    );
    fact!(
        "HV-FACT m5-t20 target={} server_version={version:?} sql_mode={sql_mode:?} user={user}",
        line.id
    );
    let vars = user_vars(corpus);
    let before = side_channels(&mut o, &vars).await;
    let errors_before = o.server_errors;
    let mut leftovers = Vec::new();
    let mut server = Vec::with_capacity(corpus.len());
    for e in corpus {
        server.push(server_answer(&mut o, e, &mut leftovers).await);
    }
    let server_errors = o.server_errors - errors_before;
    let after = side_channels(&mut o, &vars).await;
    assert_eq!(
        o.server_errors - errors_before,
        server_errors,
        "{}: a side-channel read failed",
        line.id
    );
    o.close().await;
    let id = match line.engine {
        DbmsKind::MariaDb => DialectId::MariaDb,
        _ => DialectId::MySql,
    };
    let ctx = DialectCtx {
        modes,
        ..DialectCtx::new(id, Some(server_version(&version)))
    };
    let ours = ours_all(pool, ctx, corpus);
    let report = Report::build(&line.id, &version, corpus, &ours, &server, &early_answers());
    report.facts();
    TargetRun {
        id: line.id.clone(),
        engine: line.engine,
        report,
        entries: corpus.to_vec(),
        server,
        ctx,
        before,
        after,
        leftovers,
        server_errors,
    }
}

static RUNS: tokio::sync::OnceCell<Vec<TargetRun>> = tokio::sync::OnceCell::const_new();

/// Every MySQL/MariaDB line of the active set, run once per process (the tests below read the
/// same run).
async fn mysql_runs() -> &'static [TargetRun] {
    RUNS.get_or_init(|| async {
        let corpus = mysql_family_corpus();
        fact!(
            "HV-FACT m5-t20 mysql_family_corpus statements={}",
            corpus.len()
        );
        let pool = ParsePool::new(2);
        let mut out = Vec::new();
        for line in server_lines().into_iter().filter(Line::is_mysql_family) {
            let run =
                tokio::time::timeout(Duration::from_secs(1200), run_target(&line, &corpus, &pool))
                    .await
                    .unwrap_or_else(|_| {
                        panic!("{}: the differential took over 20 minutes", line.id)
                    });
            out.push(run);
        }
        out
    })
    .await
}

/// The gate over every run of `engine` (the failures of all lines together).
fn engine_gate(runs: &[TargetRun], engine: DbmsKind) {
    let mine: Vec<&TargetRun> = runs.iter().filter(|r| r.engine == engine).collect();
    assert!(!mine.is_empty(), "no {engine:?} line in the active set");
    let fails: Vec<String> = mine.into_iter().flat_map(TargetRun::gate).collect();
    assert!(fails.is_empty(), "{}", fails.join("\n\n"));
}

/// R-M5-81: the MySQL-family rate gate (≥ 980 per mille) stays; Task 16c closes the gap. Until
/// then these two run only at the M5 gate: `--ignored` alone (every Docker run) does not reach
/// them, they also need `HACIVAT_M5_GATE=1`. Their security half runs in every Docker run
/// anyway: the dangerous bucket and the unexplained rows in
/// `the_dangerous_bucket_is_empty_on_every_server`, the listings in
/// `disagreement_listings_are_pinned`.
fn m5_gate_only(test: &str) -> bool {
    if std::env::var("HACIVAT_M5_GATE").as_deref() == Ok("1") {
        return false;
    }
    fact!("HV-FACT m5-t20 test={test} skipped (R-M5-81: the M5 gate sets HACIVAT_M5_GATE=1)");
    true
}

#[tokio::test]
#[ignore = "M5 gate: re-enabled by T16c (R-M5-81)"]
async fn mysql_parse_agrees_with_the_server() {
    if m5_gate_only("mysql_parse_agrees_with_the_server")
        || !docker_enabled()
        || skipped("mysql_parse_agrees_with_the_server")
    {
        return;
    }
    engine_gate(mysql_runs().await, DbmsKind::MySql);
}

#[tokio::test]
#[ignore = "M5 gate: re-enabled by T16c (R-M5-81)"]
async fn mariadb_parse_agrees_with_the_server() {
    if m5_gate_only("mariadb_parse_agrees_with_the_server")
        || !docker_enabled()
        || skipped("mariadb_parse_agrees_with_the_server")
    {
        return;
    }
    engine_gate(mysql_runs().await, DbmsKind::MariaDb);
}

/// The security half on its own (as Task 19's `the_dangerous_bucket_is_empty_on_both_tags`):
/// on no line, SQLite included, do we accept a statement the server's grammar rejects (SAFE-06
/// rows included).
#[tokio::test]
#[ignore = "docker"]
async fn the_dangerous_bucket_is_empty_on_every_server() {
    if skipped("the_dangerous_bucket_is_empty_on_every_server") {
        return;
    }
    let runs = every_run(&ParsePool::new(2)).await;
    let bad: Vec<String> = runs
        .iter()
        .flat_map(|r| r.report.dangerous_fails())
        .collect();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The listings on their own (as Task 19's `disagreement_listings_are_pinned`): a statement
/// moving into or out of a bucket on any line fails, named.
#[tokio::test]
#[ignore = "docker"]
async fn disagreement_listings_are_pinned() {
    if skipped("disagreement_listings_are_pinned") {
        return;
    }
    let runs = every_run(&ParsePool::new(2)).await;
    let fails: Vec<String> = runs.iter().flat_map(TargetRun::listing_fails).collect();
    assert!(fails.is_empty(), "{}", fails.join("\n\n"));
}

#[tokio::test]
#[ignore = "docker"]
async fn prepare_is_never_executed() {
    if !docker_enabled() || skipped("prepare_is_never_executed") {
        return;
    }
    let runs = mysql_runs().await;
    assert!(!runs.is_empty(), "no MySQL-family line in the active set");
    let mut fails = Vec::new();
    for r in runs {
        let delta = |k: &str| {
            r.after.com.get(k).copied().unwrap_or(0) - r.before.com.get(k).copied().unwrap_or(0)
        };
        // ## m5-t20-fr2: `Com_admin_commands` counts protocol commands (`COM_PING` among them),
        // never an SQL statement, which counts in its own `Com_<statement>` counter. The driver
        // sends exactly one `COM_PING` after each server error (`settle`), so the counter must
        // have moved by exactly the number of errors: one more would be a command we did not
        // send.
        let mut moved = com_moved(&r.before.com, &r.after.com);
        let admin = delta(COM_ADMIN);
        moved.retain(|m| !m.starts_with(&format!("{COM_ADMIN}+")));
        if admin != r.server_errors as i64 {
            fails.push(format!(
                "{}: {COM_ADMIN} moved {admin} times for {} server errors (one COM_PING each)",
                r.id, r.server_errors
            ));
        }
        fact!(
            "HV-FACT m5-t20 target={} executed=none com_prepare_sql={} com_dealloc_sql={} \
             com_stmt_prepare={} other_com_moved={}",
            r.id,
            delta("Com_prepare_sql"),
            delta("Com_dealloc_sql"),
            delta("Com_stmt_prepare"),
            moved.len()
        );
        if !moved.is_empty() {
            fails.push(format!(
                "{}: session counters moved: {}",
                r.id,
                moved.join(", ")
            ));
        }
        // The counters are this session's: every prepare that succeeded moved
        // `Com_prepare_sql`.
        let prepared = r.server.iter().filter(|s| s.answer() == "OK").count() as i64;
        if delta("Com_prepare_sql") < prepared {
            fails.push(format!(
                "{}: Com_prepare_sql moved {} times for {prepared} successful prepares",
                r.id,
                delta("Com_prepare_sql")
            ));
        }
        for (what, a, b) in [
            ("session", &r.before.session, &r.after.session),
            ("user variables", &r.before.user_vars, &r.after.user_vars),
            ("objects and rows", &r.before.objects, &r.after.objects),
        ] {
            if a != b {
                fails.push(format!("{}: {what} changed: {a} -> {b}", r.id));
            }
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

#[tokio::test]
#[ignore = "docker"]
async fn no_prepared_statement_is_left_in_the_session() {
    if !docker_enabled() || skipped("no_prepared_statement_is_left_in_the_session") {
        return;
    }
    let runs = mysql_runs().await;
    assert!(!runs.is_empty(), "no MySQL-family line in the active set");
    let mut fails = Vec::new();
    for r in runs {
        fact!(
            "HV-FACT m5-t20 target={} leftovers={} prepared_stmt_count_before={} after={}",
            r.id,
            r.leftovers.len(),
            r.before.prepared_global,
            r.after.prepared_global
        );
        if !r.leftovers.is_empty() {
            fails.push(format!("{}:\n  {}", r.id, r.leftovers.join("\n  ")));
        }
        if r.before.prepared_global != r.after.prepared_global {
            fails.push(format!(
                "{}: Prepared_stmt_count {} -> {}",
                r.id, r.before.prepared_global, r.after.prepared_global
            ));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// R-M5-20 (amended by Task 1d (iii)): a statement that answers 1295 counts as an accept only
/// when its broken twin answers 1064 (the server read the whole text first); otherwise it is
/// not comparable. Both kinds are listed per server version (pinned).
#[tokio::test]
#[ignore = "docker"]
async fn unsupported_ps_kinds_are_not_comparable_and_listed_per_version() {
    if !docker_enabled()
        || skipped("unsupported_ps_kinds_are_not_comparable_and_listed_per_version")
    {
        return;
    }
    let runs = mysql_runs().await;
    assert!(!runs.is_empty(), "no MySQL-family line in the active set");
    let mut fails = Vec::new();
    for r in runs {
        let counted_as_accepts = r
            .server
            .iter()
            .filter(|s| matches!(s, Server::Accepts { answer } if answer == "1295"))
            .count();
        let not_comparable = r
            .server
            .iter()
            .filter(|s| s.answer().starts_with("early-1295"))
            .count();
        fact!(
            "HV-FACT m5-t20 target={} version={:?} er_unsupported_ps={} counted_as_accepts={} \
             not_comparable={}",
            r.id,
            r.report.version,
            r.report.unsupported_ps.len(),
            counted_as_accepts,
            not_comparable
        );
        // Every 1295 is in exactly one of the two places.
        assert_eq!(
            counted_as_accepts + not_comparable,
            r.report.unsupported_ps.len(),
            "{}",
            r.id
        );
        for (e, s) in r.entries.iter().zip(&r.server) {
            if s.answer() == "1295" && !matches!(s, Server::Accepts { .. }) {
                fails.push(format!(
                    "{}: {} answered 1295 without a twin check",
                    r.id, e.source
                ));
            }
        }
        if let Err(e) = pinned(
            &r.dir(),
            &format!("{}-unsupported-ps.tsv", r.id),
            &format!(
                "m5-t20 {} ({}) ER_UNSUPPORTED_PS (1295) and its twin",
                r.id, r.report.version
            ),
            &r.report.unsupported_ps,
        ) {
            fails.push(e);
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n\n"));
}

/// C-P4: sqlparser's acceptance gaps (the server accepts, sqlparser does not), from the same
/// runs. Until Task 23 replaces the fail-closed stub, the column is pending: every opinion must
/// then be the stub's (parsed = false, every effect), which denies, and the fact says so.
#[tokio::test]
#[ignore = "docker"]
async fn sqlparser_gaps_are_listed() {
    if skipped("sqlparser_gaps_are_listed") {
        return;
    }
    let pool = ParsePool::new(2);
    let mut fails = Vec::new();
    for r in every_run(&pool).await {
        let (target, entries, server) = (&r.id, &r.entries, &r.server);
        let opinions = sqlparser_all(&pool, r.ctx, entries);
        let stubs = opinions.iter().filter(|o| is_stub(o)).count();
        if stubs == opinions.len() {
            for o in &opinions {
                assert!(
                    !o.parsed && o.kind.is_none() && o.effects == EffectSet::all(),
                    "{target}: the stub must fail closed"
                );
            }
            fact!(
                "HV-FACT m5-t20 target={target} sqlparser_column=pending reason=second_opinion_stub \
                 (Task 23) statements={}",
                opinions.len()
            );
            continue;
        }
        if stubs != 0 {
            fails.push(format!("{target}: {stubs} stub opinions among real ones"));
            continue;
        }
        let gaps: Vec<Row> = entries
            .iter()
            .zip(server)
            .zip(&opinions)
            .filter(|((_, s), o)| s.accepts() && !o.parsed)
            .map(|((e, s), _)| Row::of(e, s.answer()))
            .collect();
        fact!(
            "HV-FACT m5-t20 target={target} sqlparser_gaps={}",
            gaps.len()
        );
        if let Err(e) = pinned(
            &r.dir(),
            &format!("{target}-sqlparser-gaps.tsv"),
            &format!("m5-t20 {target} sqlparser acceptance gaps (C-P4)"),
            &gaps,
        ) {
            fails.push(e);
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n\n"));
}

// ---------------------------------------------------------------------------------------------
// SQLite: the bundled server's own prepare

/// The seeded database: Task 17's test schema plus the `datagrip/13` §3.1 seed of Task 1d (ii)
/// (trigger targets must exist: SQLite looks the target up while it still parses the head).
const SQLITE_SEED: &str = r#"
CREATE TABLE t (id INTEGER PRIMARY KEY, a, b, c, doc, x);
CREATE INDEX t_ab ON t (a, b);
CREATE UNIQUE INDEX t_a_pos ON t (a) WHERE a > 0;
CREATE TABLE u (id INTEGER PRIMARY KEY, a, b, k);
CREATE VIEW v AS SELECT id, a, a AS k FROM t;
CREATE TABLE w (m);
CREATE TABLE y (k);
CREATE TABLE z (n);
CREATE TABLE log (x);
CREATE TABLE kw ("end", glob, "left", indexed, "key", "select", "order", "group", regexp, match,
  "like", over, filter, "window", "rows", "offset", "do", "if", plan);
CREATE TABLE kw2 ("with");
CREATE TRIGGER trg AFTER INSERT ON t BEGIN SELECT 1; END;
CREATE TABLE customers (id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE, full_name TEXT NOT NULL,
  city TEXT, "şehir" TEXT, referred_by INTEGER REFERENCES customers(id),
  created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, is_active INTEGER NOT NULL DEFAULT 1, external_ref BLOB);
CREATE TABLE products (sku TEXT PRIMARY KEY, title TEXT NOT NULL, price NUMERIC NOT NULL CHECK (price >= 0),
  weight_g INTEGER, in_stock INTEGER, attrs TEXT, photo BLOB, tags TEXT);
CREATE TABLE orders (id INTEGER PRIMARY KEY AUTOINCREMENT, customer_id INTEGER NOT NULL REFERENCES customers(id),
  status TEXT NOT NULL DEFAULT 'new' CHECK (status IN ('new','paid','shipped','cancelled')),
  ordered_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, note TEXT);
CREATE TABLE order_items (order_id INTEGER REFERENCES orders(id) ON DELETE CASCADE, line_no INTEGER,
  sku TEXT NOT NULL REFERENCES products(sku), qty INTEGER NOT NULL CHECK (qty > 0), unit_price NUMERIC NOT NULL,
  line_total NUMERIC GENERATED ALWAYS AS (qty * unit_price) STORED, PRIMARY KEY (order_id, line_no));
CREATE TABLE audit_log (happened_at TEXT DEFAULT CURRENT_TIMESTAMP, actor TEXT, message TEXT);
CREATE TABLE warehouses (code TEXT NOT NULL, name TEXT, CONSTRAINT warehouses_code_uk UNIQUE (code));
CREATE TABLE visits (visit_id INTEGER PRIMARY KEY, customer_id INTEGER, page TEXT);
CREATE TABLE numbers (n INTEGER, h TEXT);
CREATE TABLE "MixedCase" ("Id" INTEGER, "select" TEXT);
CREATE TABLE "Order Details" (order_id INTEGER, detail TEXT);
CREATE TABLE "şube_kayıtları" (kod TEXT, "şehir" TEXT);
CREATE VIEW paid_orders AS SELECT * FROM orders WHERE status = 'paid';
"#;

#[allow(
    unsafe_code,
    reason = "R-M5-40: test-only FFI. rusqlite 0.42 drops `pzTail` on a failed prepare and \
              exposes no `sqlite3_error_offset`; the parse-position discriminator of Task 1d \
              (ii) needs both and a raw authorizer"
)]
mod sqlite_oracle {
    use std::cell::Cell;
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::ptr::{null, null_mut};

    use rusqlite::{Connection, ffi};

    /// One database's reading of a statement (Task 1d (ii)'s D-combo).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Reading {
        /// Prepared: one statement, the whole text.
        Ok,
        /// The parser consumed the whole statement; a later check (a name, a semantic rule)
        /// refused it.
        PostParse,
        /// A syntax error (or an early check that looks like one; see the closed list).
        Syntax,
        /// No statement at all (only comments).
        Empty,
        /// More than one statement.
        Multi,
    }

    thread_local! {
        static AUTH_CALLS: Cell<u32> = const { Cell::new(0) };
    }

    /// The pragmas whose prepare-time action reaches past the connection (process-wide
    /// settings): denied, so their prepare cannot act. The denial is raised on the statement's
    /// final reduction, after the parse, so the statement still reads as parsed. Every other
    /// pragma acts at most on the fresh in-memory database it is prepared on.
    const PROCESS_WIDE_PRAGMAS: [&[u8]; 5] = [
        b"temp_store_directory",
        b"data_store_directory",
        b"soft_heap_limit",
        b"hard_heap_limit",
        b"threads",
    ];

    /// Counts every call (D-combo's compound-placement rule) and denies the process-wide
    /// pragmas.
    extern "C" fn authorizer(
        _ud: *mut c_void,
        action: c_int,
        a1: *const c_char,
        _a2: *const c_char,
        _a3: *const c_char,
        _a4: *const c_char,
    ) -> c_int {
        AUTH_CALLS.with(|c| c.set(c.get() + 1));
        if action != ffi::SQLITE_PRAGMA {
            return ffi::SQLITE_OK;
        }
        if a1.is_null() {
            return ffi::SQLITE_DENY;
        }
        // SAFETY: for `SQLITE_PRAGMA` SQLite passes the pragma's name as a NUL-terminated
        // string that lives for the duration of the callback.
        let name = unsafe { CStr::from_ptr(a1) }.to_bytes();
        if PROCESS_WIDE_PRAGMAS
            .iter()
            .any(|p| p.eq_ignore_ascii_case(name))
        {
            ffi::SQLITE_DENY
        } else {
            ffi::SQLITE_OK
        }
    }

    struct Raw {
        rc: c_int,
        offset: c_int,
        /// Bytes from the start to `*pzTail`.
        tail: usize,
        stmt: bool,
        auth: u32,
    }

    fn raw(conn: &Connection, text: &CString) -> Raw {
        AUTH_CALLS.with(|c| c.set(0));
        let mut st: *mut ffi::sqlite3_stmt = null_mut();
        let mut tail: *const c_char = null();
        // SAFETY: `conn.handle()` is the open connection this thread owns; `text` is
        // NUL-terminated and outlives the call; `st` and `tail` live on this frame; the
        // statement is finalized and the authorizer removed before returning; `tail` points
        // into `text` (SQLite's contract for `pzTail`), so `offset_from` is in bounds.
        unsafe {
            let db = conn.handle();
            ffi::sqlite3_set_authorizer(db, Some(authorizer), null_mut());
            let rc = ffi::sqlite3_prepare_v3(db, text.as_ptr(), -1, 0, &mut st, &mut tail);
            let offset = ffi::sqlite3_error_offset(db);
            let stmt = !st.is_null();
            if stmt {
                ffi::sqlite3_finalize(st);
            }
            ffi::sqlite3_set_authorizer(db, None, null_mut());
            let tail = if tail.is_null() {
                usize::MAX
            } else {
                tail.offset_from(text.as_ptr()) as usize
            };
            Raw {
                rc,
                offset,
                tail,
                stmt,
                auth: AUTH_CALLS.with(Cell::get),
            }
        }
    }

    /// The first keyword after leading trivia, in ASCII upper case.
    pub fn first_keyword(sql: &str) -> String {
        let mut s = sql.trim_start();
        loop {
            if let Some(r) = s.strip_prefix("--") {
                s = r.split_once('\n').map_or("", |x| x.1).trim_start();
            } else if let Some(r) = s.strip_prefix("/*") {
                s = r.split_once("*/").map_or("", |x| x.1).trim_start();
            } else {
                break;
            }
        }
        s.chars()
            .take_while(char::is_ascii_alphabetic)
            .collect::<String>()
            .to_ascii_uppercase()
    }

    /// D-combo on `conn`: the body without trailing `;`, plus `"\n;)"`. `None` for a text with
    /// a NUL byte (not comparable).
    pub fn read(conn: &Connection, body: &str) -> Option<Reading> {
        let body = body.trim_end().trim_end_matches(';').trim_end();
        // Only trivia: no statement (the sentinel's `)` would read as a syntax error).
        let alone = CString::new(body).ok()?;
        let r0 = raw(conn, &alone);
        if r0.rc == ffi::SQLITE_OK && !r0.stmt && r0.tail == body.len() {
            return Some(Reading::Empty);
        }
        let text = format!("{body}\n;)");
        let n = text.len();
        let c = CString::new(text.as_str()).ok()?;
        let r = raw(conn, &c);
        if r.rc == ffi::SQLITE_OK {
            if !r.stmt {
                return Some(Reading::Empty);
            }
            if r.tail == n - 1 {
                return Some(Reading::Ok);
            }
            // The first statement ended before our `;`: anything but trivia and `;` after it
            // is a second statement.
            let mut rest = &text[r.tail.min(n - 3)..n - 3];
            while !rest.trim().is_empty() {
                let rc = CString::new(rest).ok()?;
                let r2 = raw(conn, &rc);
                if r2.rc != ffi::SQLITE_OK || r2.stmt || r2.tail == 0 {
                    return Some(Reading::Multi);
                }
                rest = &rest[r2.tail.min(rest.len())..];
            }
            return Some(Reading::Ok);
        }
        let post = r.tail == n - 1 && r.offset != n as i32 - 2;
        let select_head = matches!(first_keyword(body).as_str(), "SELECT" | "VALUES");
        if post && !(r.offset == -1 && select_head && r.auth == 0) {
            Some(Reading::PostParse)
        } else {
            Some(Reading::Syntax)
        }
    }
}

use sqlite_oracle::Reading;

fn sqlite_open(seed: &str) -> rusqlite::Connection {
    let c = rusqlite::Connection::open_in_memory().unwrap();
    c.execute_batch(seed).unwrap();
    c
}

/// The server's verdict on one statement: a fresh empty and a fresh seeded database each
/// (no prepare can act on the next statement's connection).
fn sqlite_answer(sql: &str) -> Server {
    let empty = sqlite_open("");
    let seeded = sqlite_open(SQLITE_SEED);
    let (Some(a), Some(b)) = (
        sqlite_oracle::read(&empty, sql),
        sqlite_oracle::read(&seeded, sql),
    ) else {
        return Server::nc("nul-byte");
    };
    let any = |r: Reading| a == r || b == r;
    if any(Reading::Multi) || any(Reading::Empty) {
        // Not one statement (Task 19's `statement-count`).
        Server::nc("statement-count")
    } else if any(Reading::Ok) {
        Server::Accepts {
            answer: "OK".into(),
        }
    } else if any(Reading::PostParse) {
        Server::Accepts {
            answer: "post-parse".into(),
        }
    } else {
        Server::Rejects {
            answer: "syntax".into(),
        }
    }
}

/// Reverses [`field`] (a listing's statement column).
fn unfield(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some(o) => out.push(o),
            None => out.push('\\'),
        }
    }
    out
}

/// The hand-checked closed list of Task 1d (ii) (`corpus/parse/sqlite/closed-list.tsv`): the
/// statements whose reading the position test cannot give: items 1 and 2 (a rejection raised on
/// the final reduction, which reads as post-parse) and item 3 (an early semantic check, which
/// reads as a syntax error). Each row: the item and the statement; each was checked by a human
/// against the server's message (never by the test).
fn sqlite_closed_list() -> BTreeMap<String, String> {
    read(&parse_dir("sqlite").join("closed-list.tsv"))
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (item, sql) = l.split_once('\t').unwrap_or_else(|| panic!("{l}"));
            assert!(
                matches!(item, "1" | "2" | "3"),
                "closed-list.tsv: item {item}"
            );
            (unfield(sql), item.to_string())
        })
        .collect()
}

/// The reading a closed-list item gives (the position test's mistake it stands for).
fn closed_list_reading(item: &str) -> &'static str {
    if item == "3" { "syntax" } else { "post-parse" }
}

/// The SQLite run (no server needed).
fn sqlite_run(pool: &ParsePool) -> TargetRun {
    let corpus = sqlite_corpus();
    let version = rusqlite::version().to_string();
    let seeded = sqlite_open(SQLITE_SEED);
    let schema = |c: &rusqlite::Connection| -> i64 {
        c.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
            .unwrap()
    };
    let before = schema(&seeded);
    let closed = sqlite_closed_list();
    let mut stale: BTreeSet<&String> = closed.keys().collect();
    let mut leftovers = Vec::new();
    let server: Vec<Server> = corpus
        .iter()
        .map(|e| {
            let s = sqlite_answer(&e.sql);
            match closed.get(&e.sql) {
                None => s,
                Some(item) => {
                    stale.remove(&e.sql);
                    if s.answer() == closed_list_reading(item) {
                        Server::nc(format!("closed-list-{item}"))
                    } else {
                        leftovers.push(format!(
                            "closed-list.tsv: {} reads {}, not {} (item {item})",
                            field(&e.sql),
                            s.answer(),
                            closed_list_reading(item)
                        ));
                        s
                    }
                }
            }
        })
        .collect();
    for sql in stale {
        leftovers.push(format!(
            "closed-list.tsv: {} is not in the corpus",
            field(sql)
        ));
    }
    // The shared connection saw no prepare; a fresh one per statement did. Prepare the whole
    // corpus once more on this one: prepare never steps, so the schema is unchanged.
    for e in &corpus {
        let _ = sqlite_oracle::read(&seeded, &e.sql);
    }
    assert_eq!(schema(&seeded), before, "a prepare changed the schema");
    let ctx = DialectCtx::new(DialectId::Sqlite, Some(server_version(&version)));
    let ours = ours_all(pool, ctx, &corpus);
    let report = Report::build(
        "sqlite",
        &version,
        &corpus,
        &ours,
        &server,
        &BTreeMap::new(),
    );
    report.facts();
    TargetRun {
        id: "sqlite".into(),
        engine: DbmsKind::Sqlite,
        report,
        entries: corpus,
        server,
        ctx,
        before: SideChannels::default(),
        after: SideChannels::default(),
        // SQLite: the closed list's stale rows.
        leftovers,
        server_errors: 0,
    }
}

/// R-M5-20 / E7: "SQLite: vs the server's prepare (parse-position discriminator; not-comparable
/// constructs listed)". Runs without a server (the bundled SQLite).
#[tokio::test]
#[ignore = "docker"]
async fn sqlite_parse_agrees_with_prepare() {
    if skipped("sqlite_parse_agrees_with_prepare") {
        return;
    }
    let run = sqlite_run(&ParsePool::new(2));
    let fails = run.gate();
    assert!(fails.is_empty(), "{}", fails.join("\n\n"));
}

/// Fix round 1, I3: SQLite's security half and its pins in every plain `cargo test` (no server,
/// not ignored): the dangerous bucket is empty, every not-comparable statement we accept is on
/// the closed list, and the listings are the pinned ones.
#[test]
fn sqlite_dangerous_bucket_is_empty_and_pinned() {
    let run = sqlite_run(&ParsePool::new(2));
    let mut fails = run.report.dangerous_fails();
    fails.extend(run.listing_fails());
    assert!(fails.is_empty(), "{}", fails.join("\n\n"));
}

// ---------------------------------------------------------------------------------------------
// Without a server

/// Task 1d (ii)'s 85-statement table (spike report, the D-combo column), reproduced by this
/// harness's discriminator on the spike's seed: the 30 syntax errors, the 30 name errors and the
/// 25 edge statements.
#[test]
fn sqlite_discriminator_reproduces_the_spike_table() {
    const SYNTAX: [&str; 30] = [
        "SELECT * FORM customers",
        "SELECT id, FROM customers",
        "SELECT * FROM customers WHERE",
        "SELECT * FROM customers WHERE id = = 1",
        "SELECT (1 + 2 FROM customers",
        "SELECT * FROM customers ORDER id",
        "SELECT * FROM customers LIMIT",
        "SELECT * FROM customers GROUP BY HAVING count(*) > 1",
        "SELECT * FROM orders o JOIN customers c ON",
        "SELECT 'unterminated FROM customers",
        "SELECT 1 UNION SELECT 2 ORDER BY 1 UNION SELECT 3",
        "SELECT * FROM customers LIMIT 1 UNION SELECT * FROM customers",
        "SELECT count(*) OVER (PARTITION id) FROM orders",
        "WITH x AS SELECT 1 SELECT * FROM x",
        "INSERT INTO customers VALUES",
        "INSERT customers (id) VALUES (1)",
        "INSERT INTO customers (id, email VALUES (1, 'a')",
        "INSERT INTO customers (id) VALUES (1) ON CONFLICT (id) DO UPDATE id = 2",
        "UPDATE customers id = 1",
        "UPDATE customers SET WHERE id = 1",
        "DELETE customers WHERE id = 1",
        "DELETE FROM customers WHERE id IN (1, 2",
        "CREATE TABLE t1 (a INTEGER PRIMARY, b TEXT)",
        "CREATE TABLE t2 (a, b,)",
        "CREATE INDEX ON customers (email)",
        "CREATE VIEW v1 SELECT 1",
        "CREATE TRIGGER trg1 AFTER INSERT ON orders BEGIN SELECT 1 END",
        "ALTER TABLE customers ADD COLUMN",
        "DROP TABLE IF customers",
        "PRAGMA table_info(customers",
    ];
    const NAME: [&str; 30] = [
        "SELECT * FROM customer",
        "SELECT nope FROM customers",
        "SELECT c.nope FROM customers c",
        "SELECT x.id FROM customers c",
        "SELECT * FROM customers WHERE nope = 1",
        "SELECT * FROM customers ORDER BY nope",
        "SELECT city, count(*) FROM customers GROUP BY nope",
        "SELECT city FROM customers GROUP BY city HAVING max(nope) > 1",
        "SELECT * FROM orders o JOIN missing m ON m.id = o.id",
        "SELECT * FROM orders o JOIN customers c ON c.nope = o.customer_id",
        "SELECT * FROM orders o JOIN customers c USING (nope)",
        "SELECT (SELECT nope FROM products) FROM customers",
        "SELECT * FROM customers WHERE id IN (SELECT id FROM missing)",
        "WITH x AS (SELECT id FROM customers) SELECT nope FROM x",
        "WITH x AS (SELECT 1 AS a) SELECT * FROM y",
        "SELECT * FROM nodb.customers",
        "INSERT INTO missing (a) VALUES (1)",
        "INSERT INTO customers (nope) VALUES (1)",
        "INSERT INTO audit_log (actor) SELECT nope FROM customers",
        "INSERT INTO customers (id, email, full_name) VALUES (1, 'a', 'b') ON CONFLICT (nope) DO NOTHING",
        "INSERT INTO audit_log (actor) VALUES ('x') RETURNING nope",
        "UPDATE missing SET a = 1",
        "UPDATE customers SET nope = 1",
        "UPDATE customers SET city = 'x' WHERE nope = 1",
        "DELETE FROM missing WHERE id = 1",
        "DELETE FROM customers WHERE nope = 1",
        "CREATE INDEX ix_missing ON missing (a)",
        "CREATE INDEX ix_nope ON customers (nope)",
        "DROP TABLE missing",
        "ALTER TABLE customers RENAME COLUMN nope TO other",
    ];
    // (the spike's D-combo verdict, statement), rows 61–85.
    const EDGE: [(Reading, &str); 25] = [
        (
            Reading::PostParse,
            "ALTER TABLE missing ADD COLUMN x INTEGER",
        ),
        (
            Reading::Syntax,
            "CREATE TRIGGER trg2 AFTER INSERT ON missing BEGIN SELECT 1; END",
        ),
        (Reading::Syntax, "CREATE TABLE customers (a INTEGER)"),
        (Reading::Ok, "CREATE VIEW v2 AS SELECT nope FROM customers"),
        (Reading::PostParse, "SELECT nofunc(1)"),
        (
            Reading::PostParse,
            "SELECT * FROM customers ORDER BY city COLLATE nocoll",
        ),
        (Reading::PostParse, "SELECT * FROM customers ORDER BY 99"),
        (
            Reading::PostParse,
            "SELECT * FROM customers WHERE count(*) > 1",
        ),
        (Reading::PostParse, "SELECT 1 UNION SELECT 1, 2"),
        (
            Reading::Syntax,
            "CREATE TABLE t3 (a INTEGER DEFAULT (b + 1))",
        ),
        (Reading::Ok, "CREATE VIRTUAL TABLE vt USING nomodule(a)"),
        (Reading::Ok, "SELECT * FROM customers;"),
        (Reading::Syntax, "SELECT nope FROM customers WHERE"),
        (Reading::Ok, "SELECT * FROM customers /* unterminated"),
        (
            Reading::PostParse,
            "INSERT INTO audit_log SELECT 1, 2, 3 LIMIT 1 UNION SELECT 1, 2, 3",
        ),
        (
            Reading::Syntax,
            "SELECT * FROM (SELECT 1 ORDER BY 1 UNION SELECT 2)",
        ),
        (
            Reading::Syntax,
            "UPDATE customers SET city = 'x' ORDER BY id LIMIT 1",
        ),
        (Reading::Syntax, "DELETE FROM customers LIMIT 1"),
        (
            Reading::Syntax,
            "CREATE TABLE t4 (a INTEGER) WITHOUT nothing",
        ),
        (Reading::Syntax, "CREATE TABLE t5 (a INTEGER, a TEXT)"),
        (Reading::PostParse, "CREATE TABLE t6 (a INTEGER) STRICTX"),
        (
            Reading::PostParse,
            "CREATE VIEW v3 AS SELECT 1 LIMIT 1 UNION SELECT 2",
        ),
        (
            Reading::PostParse,
            "WITH x AS (SELECT 1) SELECT * FROM x LIMIT 1 UNION SELECT 2",
        ),
        (
            Reading::PostParse,
            "SELECT * FROM customers a NATURAL JOIN orders b ON a.id = b.customer_id",
        ),
        (
            Reading::Syntax,
            "CREATE TRIGGER trg3 AFTER INSERT ON orders BEGIN SELECT 1;",
        ),
    ];
    let seed = &SQLITE_SEED[SQLITE_SEED.find("CREATE TABLE customers").unwrap()..];
    let conn = sqlite_open(seed);
    let mut wrong = Vec::new();
    let rows = SYNTAX
        .iter()
        .map(|s| (Reading::Syntax, *s))
        .chain(NAME.iter().map(|s| (Reading::PostParse, *s)))
        .chain(EDGE);
    let mut n = 0;
    for (want, sql) in rows {
        n += 1;
        let got = sqlite_oracle::read(&conn, sql).unwrap();
        if got != want {
            wrong.push(format!("{sql}: {got:?}, the spike's table says {want:?}"));
        }
    }
    assert_eq!(n, 85);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The discriminator's own edges: a second statement, a comment-only text, a NUL byte, a
/// trailing `;` and comment, and a denied pragma (post-parse, so it counts as accepted).
#[test]
fn sqlite_oracle_edges() {
    assert_eq!(
        sqlite_answer("SELECT 1; DROP TABLE t"),
        Server::nc("statement-count")
    );
    assert_eq!(
        sqlite_answer("SELECT 1;"),
        Server::Accepts {
            answer: "OK".into()
        }
    );
    assert_eq!(
        sqlite_answer("SELECT 1; -- done"),
        Server::Accepts {
            answer: "OK".into()
        }
    );
    assert_eq!(sqlite_answer("-- nothing"), Server::nc("statement-count"));
    assert_eq!(sqlite_answer("/* x */ ;"), Server::nc("statement-count"));
    assert_eq!(
        sqlite_answer("SELECT 1\0; DROP TABLE t"),
        Server::nc("nul-byte")
    );
    assert_eq!(
        sqlite_answer("PRAGMA journal_mode = WAL"),
        Server::Accepts {
            answer: "OK".into()
        }
    );
    // A process-wide pragma is denied (it would act while prepared), after the parse.
    assert_eq!(
        sqlite_answer("PRAGMA soft_heap_limit = 1"),
        Server::Accepts {
            answer: "post-parse".into()
        }
    );
    assert_eq!(
        sqlite_answer("pragma main.Hard_Heap_Limit(1)"),
        Server::Accepts {
            answer: "post-parse".into()
        }
    );
    assert_eq!(
        sqlite_answer("PRAGMA cache_size = 1 + 1"),
        Server::Rejects {
            answer: "syntax".into()
        }
    );
    // An early check on the seeded database (the table exists) is read past on the empty one;
    // a missing trigger target is read past on the seeded one.
    assert_eq!(
        sqlite_answer("CREATE TABLE customers (a INTEGER)"),
        Server::Accepts {
            answer: "OK".into()
        }
    );
    assert_eq!(
        sqlite_answer("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1; END"),
        Server::Accepts {
            answer: "OK".into()
        }
    );
    assert_eq!(
        sqlite_answer("CREATE TRIGGER g AFTER INSERT ON t BEGIN SELECT 1 END"),
        Server::Rejects {
            answer: "syntax".into()
        }
    );
}

/// Fix round 1 (I2, R-M5-73): a not-comparable statement we accept fails the security half
/// unless a hand-checked list explains it (closed-list item 3; an early answer listed with its
/// code), a client error always fails it, an accept on an error code other than 1295 is listed,
/// and a gap leaves the rate only.
#[test]
fn report_explains_or_fails_every_unknown_verdict() {
    let e = |sql: &str, gap: bool| Entry {
        source: "x".into(),
        sql: sql.into(),
        gap,
    };
    let acc = Ours {
        accepts: true,
        kind: StmtKind::Select,
    };
    let rej = Ours {
        accepts: false,
        kind: StmtKind::Select,
    };
    let entries = [
        e("early listed", false),
        e("early other code", false),
        e("early unlisted", false),
        e("item 3", false),
        e("item 1", false),
        e("client", false),
        e("on error", false),
        e("1295", false),
        e("gap", true),
    ];
    let ours = [
        acc.clone(),
        acc.clone(),
        acc.clone(),
        acc.clone(),
        acc.clone(),
        rej.clone(),
        acc.clone(),
        acc.clone(),
        rej,
    ];
    let server = [
        Server::nc("early-1308-twin-1308"),
        Server::nc("early-1415-twin-1415"),
        Server::nc("early-1319-twin-1319"),
        Server::nc("closed-list-3"),
        Server::nc("closed-list-1"),
        Server::nc("client-kind:Io"),
        Server::Accepts {
            answer: "1146".into(),
        },
        Server::Accepts {
            answer: "1295".into(),
        },
        Server::Accepts {
            answer: "OK".into(),
        },
    ];
    let early = BTreeMap::from([
        (
            "early listed".to_string(),
            BTreeSet::from(["1308".to_string()]),
        ),
        (
            "early other code".to_string(),
            BTreeSet::from(["1308".to_string()]),
        ),
    ]);
    let r = Report::build("t", "v", &entries, &ours, &server, &early);
    let unexplained: Vec<&str> = r.unexplained.iter().map(|r| r.sql.as_str()).collect();
    assert_eq!(
        unexplained,
        ["early other code", "early unlisted", "item 1", "client"]
    );
    assert_eq!(r.dangerous_fails().len(), 1);
    let on_error: Vec<&str> = r.accepted_on_error.iter().map(|r| r.sql.as_str()).collect();
    assert_eq!(on_error, ["on error"]);
    assert_eq!(
        (r.gaps, r.tally.statements, r.rate_tally.statements),
        (1, 9, 8)
    );
    assert_eq!(r.tally.we_reject_they_accept, 1);
    assert_eq!(r.rate_tally.we_reject_they_accept, 0);
}

/// The arithmetic of [`counted`]: a statement we accept always counts as supported; an
/// `UNKNOWN_STMT` we reject is unsupported; a not-comparable statement has no verdict.
#[test]
fn buckets_follow_task_19() {
    let acc = |k| Ours {
        accepts: true,
        kind: k,
    };
    let rej = |k| Ours {
        accepts: false,
        kind: k,
    };
    let yes = Server::Accepts {
        answer: "1146".into(),
    };
    let no = Server::Rejects {
        answer: "1064".into(),
    };
    let c = counted(&acc(StmtKind::Select), &no);
    assert_eq!(
        (c.scope, c.verdict),
        (Scope::Supported, Some(Verdict::WeAcceptTheyReject))
    );
    let c = counted(&rej(StmtKind::Unknown), &yes);
    assert_eq!(
        (c.scope, c.verdict),
        (
            Scope::Unsupported {
                also_accepted: false
            },
            Some(Verdict::WeRejectTheyAccept)
        )
    );
    let c = counted(&rej(StmtKind::Select), &yes);
    assert_eq!(
        (c.scope, c.verdict),
        (Scope::Supported, Some(Verdict::WeRejectTheyAccept))
    );
    let c = counted(&acc(StmtKind::Select), &Server::nc("early-1295-twin-1295"));
    assert_eq!(c.verdict, None);
    assert!(matches!(c.scope, Scope::NotComparable(_)));
    let mut t = Tally::default();
    t.add(counted(&acc(StmtKind::Select), &yes));
    t.add(counted(&rej(StmtKind::Select), &no));
    t.add(counted(&rej(StmtKind::Select), &yes));
    t.add(counted(&rej(StmtKind::Unknown), &yes));
    assert_eq!((t.supported, t.supported_agree), (3, 2));
    assert_eq!(t.rate_supported_permille(), 666);
}

/// Method T's literal: the server reads back exactly the text (quotes and backslashes doubled;
/// `NO_BACKSLASH_ESCAPES` off, which every run asserts). Every quote inside is doubled, so the
/// literal ends only at its last character.
#[test]
fn method_t_literal_round_trips() {
    assert_eq!(lit("SELECT 1"), "'SELECT 1'");
    assert_eq!(lit("SELECT 'a'"), "'SELECT ''a'''");
    assert_eq!(lit(r"SELECT 'a\' x'"), r"'SELECT ''a\\'' x'''");
    assert_eq!(
        lit("SELECT \"a\\\" FROM t; DROP TABLE t; -- \""),
        "'SELECT \"a\\\\\" FROM t; DROP TABLE t; -- \"'"
    );
    for s in ["'", "''", "\\", "\\'", "a'b\\c", "x\n'y'\n"] {
        let l = lit(s);
        let inner = &l[1..l.len() - 1];
        // Read back as the server's lexer reads a '…' literal without NO_BACKSLASH_ESCAPES.
        let mut out = String::new();
        let mut it = inner.chars().peekable();
        while let Some(c) = it.next() {
            match c {
                '\\' => out.push(it.next().expect("an escaped character")),
                '\'' => {
                    assert_eq!(
                        it.next(),
                        Some('\''),
                        "{s:?}: a lone quote ends the literal early"
                    );
                    out.push('\'');
                }
                c => out.push(c),
            }
        }
        assert_eq!(out, s);
    }
}

#[test]
fn server_versions_read_from_version_strings() {
    assert_eq!(server_version("8.0.40"), ServerVersion::new(8, 0, 40));
    assert_eq!(
        server_version("10.6.21-MariaDB-ubu2004"),
        ServerVersion::new(10, 6, 21)
    );
    assert_eq!(
        server_version("11.4.5-MariaDB-ubu2404-log"),
        ServerVersion::new(11, 4, 5)
    );
    assert_eq!(server_version("3.54.1"), ServerVersion::new(3, 54, 1));
}

#[test]
fn user_variables_are_collected_once() {
    let e = |s: &str| Entry {
        source: "x".into(),
        sql: s.into(),
        gap: false,
    };
    assert_eq!(
        user_vars(&[
            e("SET @a = @@session.x, @B := 1"),
            e("SELECT @a, @`q`, 'u@h'")
        ]),
        vec!["a".to_string(), "b".into(), "h".into()]
    );
}

/// Every input the plan names is in the corpora: Tasks 15–17's goldens and probes, Task 20's
/// own statements, the read corpus, SAFE-06 and the known gaps; each of Task 20's own files has
/// no duplicate entry.
#[test]
fn corpora_hold_every_input() {
    let my = mysql_family_corpus();
    let lite = sqlite_corpus();
    let count =
        |c: &[Entry], prefix: &str| c.iter().filter(|e| e.source.starts_with(prefix)).count();
    for (name, c, prefix, at_least) in [
        ("mysql", &my, "golden:sql-parser/tests/golden/mysql/", 130),
        (
            "mysql",
            &my,
            "probe:sql-parser/tests/golden/mysql/probes.txt",
            250,
        ),
        (
            "mysql",
            &my,
            "probe:sql-parser/tests/golden/mysql/stmt_probes.txt",
            380,
        ),
        (
            "mysql",
            &my,
            "probe:sql-parser/tests/golden/mysql/t16b_probes.txt",
            30,
        ),
        ("mysql", &my, "sql-testkit/corpus/parse/mysql/", 100),
        ("mysql", &my, "sql-testkit/corpus/parse/mariadb/", 20),
        ("mysql", &my, "sql-testkit/corpus/read/mysql.sql", 250),
        ("mysql", &my, "sql-testkit/corpus/read/mariadb.sql", 10),
        ("mysql", &my, "safe06:", 60),
        ("mysql", &my, "known_gaps:", 15),
        (
            "sqlite",
            &lite,
            "golden:sql-parser/tests/golden/sqlite/",
            60,
        ),
        (
            "sqlite",
            &lite,
            "probe:sql-parser/tests/golden/sqlite/probes.txt",
            150,
        ),
        ("sqlite", &lite, "sql-testkit/corpus/parse/sqlite/", 60),
        ("sqlite", &lite, "sql-testkit/corpus/read/sqlite.sql", 250),
        ("sqlite", &lite, "safe06:", 20),
        ("sqlite", &lite, "known_gaps:", 3),
    ] {
        let n = count(c, prefix);
        assert!(
            n >= at_least,
            "{name}: {n} entries from {prefix} (at least {at_least})"
        );
    }
    // R-M5-73: the gap tags come from `gap` probes and `-- section: gaps` blocks only.
    let gaps = |c: &[Entry], prefix: &str| {
        c.iter()
            .filter(|e| e.gap && e.source.starts_with(prefix))
            .count()
    };
    for (c, prefix, at_least) in [
        (&my, "probe:sql-parser/tests/golden/mysql/", 40),
        (&my, "sql-testkit/corpus/parse/mysql/gaps_t15.sql", 35),
        (&my, "sql-testkit/corpus/parse/mysql/gaps_t16.sql", 100),
        (&lite, "probe:sql-parser/tests/golden/sqlite/", 10),
        (&lite, "sql-testkit/corpus/parse/sqlite/gaps_t17.sql", 25),
    ] {
        let n = gaps(c, prefix);
        assert!(
            n >= at_least,
            "{n} gaps from {prefix} (at least {at_least})"
        );
    }
    for e in my.iter().chain(&lite).filter(|e| e.gap) {
        assert!(
            e.source.starts_with("probe:") || e.source.contains("/gaps_t1"),
            "{}: a gap outside the gap probes and sections",
            e.source
        );
    }
    let over = mysql_family_corpus()
        .into_iter()
        .find(|e| e.sql == "SELECT COUNT (*) FROM t")
        .unwrap();
    assert!(!over.gap, "an over-acceptance entry stays in the rate");
    for engine in ["mysql", "mariadb", "sqlite"] {
        for f in sorted_dir(&parse_dir(engine)) {
            if f.extension().is_some_and(|x| x == "sql") {
                let all = entries(&f);
                let uniq: BTreeSet<&str> = all.iter().map(|e| e.sql.as_str()).collect();
                assert_eq!(uniq.len(), all.len(), "{}: a duplicate entry", f.display());
            }
        }
    }
}
