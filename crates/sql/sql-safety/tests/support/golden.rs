//! The interim golden (M5 Task 23 step 1; R-M5-26): every corpus the classifier switch must be
//! monotone on, and one TSV row per case of what `classify` answers. Shared by
//! `tests/second_opinion.rs` (`interim_verdicts_unchanged_after_the_move`: the live path still
//! gives the frozen golden byte for byte) and Task 26's `switch_props` (the golden against the
//! new path), each of which includes this file with `#[path]`.
//!
//! The corpora, each case with the context its own test classifies it in:
//! - **SAFE-06 run A** (`sql-testkit/bypass/{pg,mysql,mariadb,sqlite}.toml`, the context of
//!   `tests/bypass_run_a.rs`'s `ctx_for`). Run A′ (`hacivat-exec`'s Docker leg) sends the rows
//!   whose context is the session's own (no `modes`, `search_path` or `allowlist`): the same
//!   statements in the same default context, so their verdicts are these rows'.
//! - **SAFE-06 interim** (`tests/data/safe06_interim.toml`, M1–M19 and L1–L9 as Task 10
//!   copied them).
//! - **The read corpus** (`sql-testkit/corpus/read/*.sql`, every engine, the default context).
//! - **`known_gaps.toml`** (every dialect a row names, its `sql_mode` when given).
//! - **The M3 Task 20 mutation seeds** (`sql-testkit/corpus/fuzz/classifier_seeds.toml`, each
//!   seed's tag context).
//!
//! A row: `id`, the FNV-1a 64 of the text classified, the request class, the request's effect
//! bits, its risk flag bits, its reason codes (every item's and the pre-decision's, sorted and
//! unique), its destructive kinds (sorted and unique), then `policy::decide` in all 15
//! `Profile` × `Actor` cells (`A`; `C:` and the Confirm reason codes; `D`). No corpus text.

#![allow(dead_code)]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use serde::Deserialize;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes, PgWireFlavor, ServerVersion};
use sql_safety::{Actor, ClassifyCtx, Expect, Profile, SafetyReport, Verdict, decide};

/// The golden file, relative to the crate.
pub const GOLDEN: &str = "tests/data/interim_verdicts.tsv";

/// One case: an id unique over every corpus, the text and its context.
pub struct Case {
    pub id: String,
    pub sql: String,
    pub ctx: ClassifyCtx,
}

fn testkit(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../sql-testkit")
        .join(rel)
}

fn crate_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel)
}

fn read(p: PathBuf) -> String {
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p:?}: {e}"))
}

fn plain(d: DialectId) -> ClassifyCtx {
    ClassifyCtx::new(
        DialectCtx::new(d, None),
        ClientFlavor::None,
        Expect::SingleStatement,
    )
}

// ---------------------------------------------------------------------------------------------
// SAFE-06 run A

#[derive(Deserialize)]
struct BypassFile {
    row: Vec<BypassRow>,
}

#[derive(Deserialize)]
struct BypassRow {
    id: String,
    sql: String,
    #[serde(default)]
    modes: Option<String>,
    #[serde(default)]
    search_path: Option<Vec<String>>,
    #[serde(default)]
    allowlist: Option<Vec<String>>,
}

/// `tests/bypass_run_a.rs`'s `ctx_for`.
fn bypass_ctx(d: DialectId, row: &BypassRow) -> ClassifyCtx {
    let mut ctx = plain(d);
    let modes = match row.modes.as_deref() {
        Some("unknown") => None,
        None => Some(LexModes::default_for(d)),
        Some(m) if d == DialectId::Postgres => Some(LexModes {
            standard_conforming_strings: m.eq_ignore_ascii_case("on"),
            ..LexModes::default_for(d)
        }),
        Some(m) => Some(LexModes::from_mysql_sql_mode(m)),
    };
    if let Some(modes) = modes {
        ctx = ctx.with_known_modes(modes);
    }
    if let Some(path) = &row.search_path {
        ctx.search_path = path.iter().map(|s| Arc::from(s.as_str())).collect();
    }
    if let Some(allow) = &row.allowlist {
        ctx.fn_allowlist = allow.iter().map(|s| Arc::from(s.as_str())).collect();
    }
    ctx
}

fn safe06_run_a() -> Vec<Case> {
    let mut out = Vec::new();
    for (file, d) in [
        ("pg", DialectId::Postgres),
        ("mysql", DialectId::MySql),
        ("mariadb", DialectId::MariaDb),
        ("sqlite", DialectId::Sqlite),
    ] {
        let rows: BypassFile =
            toml::from_str(&read(testkit(&format!("bypass/{file}.toml")))).unwrap();
        for row in rows.row {
            let sql = row
                .sql
                .replace("{victim}", "4242")
                .replace("{tro}", "transaction_read_only")
                .replace("{d}", "/tmp/hv_t18");
            out.push(Case {
                id: format!("safe06:{file}:{}", row.id),
                ctx: bypass_ctx(d, &row),
                sql,
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// SAFE-06 interim (Task 10's copy)

#[derive(Deserialize)]
struct InterimFile {
    row: Vec<InterimRow>,
}

#[derive(Deserialize)]
struct InterimRow {
    id: String,
    dialect: String,
    sql: String,
}

fn dialect_named(s: &str) -> DialectId {
    match s {
        "mysql" => DialectId::MySql,
        "mariadb" => DialectId::MariaDb,
        "sqlite" => DialectId::Sqlite,
        other => panic!("dialect {other}"),
    }
}

fn safe06_interim() -> Vec<Case> {
    let file: InterimFile =
        toml::from_str(&read(crate_path("tests/data/safe06_interim.toml"))).unwrap();
    file.row
        .into_iter()
        .map(|r| Case {
            id: format!("safe06i:{}:{}", r.dialect, r.id),
            ctx: plain(dialect_named(&r.dialect)),
            sql: r.sql,
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// The read corpus

/// The entries of a read corpus file (`tests/read_corpus.rs`'s reading).
pub fn read_entries(file: &str) -> Vec<String> {
    let text = read(testkit(&format!("corpus/read/{file}")));
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in text.lines() {
        if cur.is_empty() && (line.starts_with("--") || line.trim().is_empty()) {
            continue;
        }
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(line);
        if let Some(stmt) = cur.strip_suffix(';') {
            out.push(stmt.to_string());
            cur.clear();
        }
    }
    out
}

/// The read corpus engines: file name, the id prefix, the dialect.
pub const READ_FILES: [(&str, &str, DialectId); 4] = [
    ("pg.sql", "pg", DialectId::Postgres),
    ("mysql.sql", "mysql", DialectId::MySql),
    ("mariadb.sql", "mariadb", DialectId::MariaDb),
    ("sqlite.sql", "sqlite", DialectId::Sqlite),
];

fn read_corpus() -> Vec<Case> {
    let mut out = Vec::new();
    for (file, name, d) in READ_FILES {
        for (n, sql) in read_entries(file).into_iter().enumerate() {
            out.push(Case {
                id: format!("read:{name}:{n}"),
                ctx: plain(d),
                sql,
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// known_gaps.toml

#[derive(Deserialize)]
struct Gaps {
    gap: Vec<Gap>,
}

#[derive(Deserialize)]
struct Gap {
    id: String,
    dialects: Vec<String>,
    sql: String,
    #[serde(default)]
    sql_mode: Option<String>,
}

fn known_gaps() -> Vec<Case> {
    let gaps: Gaps = toml::from_str(&read(crate_path("data/mysql/known_gaps.toml"))).unwrap();
    let mut out = Vec::new();
    for g in gaps.gap {
        for d in &g.dialects {
            let mut dialect = DialectCtx::new(dialect_named(d), None);
            if let Some(m) = g.sql_mode.as_deref() {
                dialect.modes = LexModes::from_mysql_sql_mode(m);
            }
            out.push(Case {
                id: format!("gap:{}:{d}", g.id),
                ctx: ClassifyCtx::new(dialect, ClientFlavor::None, Expect::SingleStatement),
                sql: g.sql.clone(),
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// The M3 Task 20 mutation seeds

#[derive(Deserialize)]
struct Seeds {
    row: Vec<Seed>,
}

#[derive(Deserialize)]
struct Seed {
    set: String,
    tag: String,
    sql: String,
}

/// A seed's context from its tag (`tests/mutation_props.rs`'s `seed_ctx`).
pub fn seed_ctx(tag: &str) -> ClassifyCtx {
    let mut parts = tag.split(',');
    let d = match parts.next().unwrap() {
        "pg" => DialectId::Postgres,
        "cr" => DialectId::PgWire(PgWireFlavor::Cockroach),
        "rs" => DialectId::PgWire(PgWireFlavor::Redshift),
        "my" => DialectId::MySql,
        "ma" => DialectId::MariaDb,
        "sl" => DialectId::Sqlite,
        "ms" => DialectId::SqlServer,
        "gen" => DialectId::Generic,
        x => panic!("seed dialect {x}"),
    };
    let (mut version, mut modes, mut flavor) = (None, None, ClientFlavor::None);
    let (mut expect, mut sp, mut is_known) = (Expect::SingleStatement, Vec::new(), false);
    for p in parts {
        match p {
            "ansi" => modes = Some(LexModes::from_mysql_sql_mode("ANSI_QUOTES")),
            "nbe" => modes = Some(LexModes::from_mysql_sql_mode("NO_BACKSLASH_ESCAPES")),
            "scsoff" => {
                let mut m = LexModes::default_for(d);
                m.standard_conforming_strings = false;
                modes = Some(m);
            }
            "cli" => flavor = ClientFlavor::MySqlCli,
            "psql" => flavor = ClientFlavor::Psql,
            "script" => expect = Expect::Script,
            "known" => is_known = true,
            s if s.starts_with("sp=") => {
                sp = s[3..].split(';').map(Arc::<str>::from).collect();
            }
            v if v.starts_with('v') => {
                let n: Vec<u16> = v[1..].split('.').map(|x| x.parse().unwrap()).collect();
                version = Some(ServerVersion::new(n[0], n[1], n[2]));
            }
            x => panic!("seed tag {x}"),
        }
    }
    let mut dialect = DialectCtx::new(d, version);
    if let Some(m) = modes {
        dialect.modes = m;
    }
    let mut c = ClassifyCtx::new(dialect, flavor, expect);
    if is_known {
        let m = c.dialect.modes;
        c = c.with_known_modes(m);
    }
    c.search_path = Arc::from(sp);
    c
}

fn seeds() -> Vec<Case> {
    let seeds: Seeds =
        toml::from_str(&read(testkit("corpus/fuzz/classifier_seeds.toml"))).unwrap();
    seeds
        .row
        .into_iter()
        .enumerate()
        .map(|(n, s)| Case {
            id: format!("seed:{n}:{}", s.set),
            ctx: seed_ctx(&s.tag),
            sql: s.sql,
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// The rows

/// Every case of every corpus, in file order; ids are unique.
pub fn cases() -> Vec<Case> {
    let mut all = safe06_run_a();
    all.extend(safe06_interim());
    all.extend(read_corpus());
    all.extend(known_gaps());
    all.extend(seeds());
    // A repeated id (a catalogue row with several statements) gets its position.
    let mut seen = std::collections::HashMap::<String, usize>::new();
    for c in &mut all {
        let n = seen.entry(c.id.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            c.id = format!("{}#{}", c.id, *n);
        }
    }
    all
}

/// FNV-1a 64 of `text`.
pub fn fnv1a(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The 15 `Profile` × `Actor` cells, in the golden's column order.
pub const PROFILES: [Profile; 5] = [
    Profile::ReadOnly,
    Profile::ReadOnlyPlusExplain,
    Profile::ReadWriteDml,
    Profile::Ddl,
    Profile::Admin,
];
pub const ACTORS: [Actor; 3] = [Actor::Human, Actor::AiAgent, Actor::Automation];

fn decision_cell(r: &SafetyReport, p: Profile, a: Actor) -> String {
    match decide(r, p, a).verdict {
        Verdict::Allow => "A".to_string(),
        Verdict::Confirm(reasons) => {
            let codes: BTreeSet<String> = reasons.iter().map(|x| format!("{:?}", x.code)).collect();
            format!("C:{}", codes.into_iter().collect::<Vec<_>>().join("+"))
        }
        Verdict::Deny(_) => "D".to_string(),
    }
}

/// The reason codes of `r` (items and pre-decision), sorted and unique.
pub fn reason_codes(r: &SafetyReport) -> BTreeSet<String> {
    let mut codes: BTreeSet<String> = r
        .items
        .iter()
        .flat_map(|i| i.reasons.iter())
        .map(|x| format!("{:?}", x.code))
        .collect();
    if let Some(pre) = &r.pre_decision {
        codes.extend(pre.iter().map(|x| format!("{:?}", x.code)));
    }
    codes
}

/// The destructive kinds of `r`, sorted and unique.
pub fn destructive_kinds(r: &SafetyReport) -> BTreeSet<String> {
    r.items
        .iter()
        .flat_map(|i| i.destructive.iter())
        .map(|d| format!("{:?}", d.kind))
        .collect()
}

/// One golden row for `case` classified as `r` (no trailing newline).
pub fn row(case: &Case, r: &SafetyReport) -> String {
    let join = |s: BTreeSet<String>| {
        if s.is_empty() {
            "-".to_string()
        } else {
            s.into_iter().collect::<Vec<_>>().join(",")
        }
    };
    let mut cols = vec![
        case.id.clone(),
        format!("{:016x}", fnv1a(&case.sql)),
        format!("{:?}", r.request_class),
        format!("{:08x}", r.request_effects.bits()),
        format!("{:04x}", r.flags.bits()),
        join(reason_codes(r)),
        join(destructive_kinds(r)),
    ];
    for p in PROFILES {
        for a in ACTORS {
            cols.push(decision_cell(r, p, a));
        }
    }
    cols.join("\t")
}

/// The header line.
pub fn header() -> String {
    let mut cols: Vec<String> = [
        "id",
        "fnv1a64",
        "class",
        "effects",
        "flags",
        "reasons",
        "destructive",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for p in PROFILES {
        for a in ACTORS {
            cols.push(format!("{p:?}/{a:?}"));
        }
    }
    cols.join("\t")
}

/// The whole golden for `classify` (a header comment, the column header, one row per case).
pub fn render(classify: impl Fn(&str, &ClassifyCtx) -> SafetyReport) -> String {
    let mut out = String::new();
    out.push_str(
        "# M5 Task 23 (R-M5-26): the interim verdicts, frozen before the sqlparser code move. \
         Regenerate only with HACIVAT_GOLDEN_WRITE=1 and a reason in ADR 0005.\n",
    );
    out.push_str(&header());
    out.push('\n');
    for c in cases() {
        let r = classify(&c.sql, &c.ctx);
        out.push_str(&row(&c, &r));
        out.push('\n');
    }
    out
}
