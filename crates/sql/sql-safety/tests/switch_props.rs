//! M5 Task 26: the classifier switch (R-M5-6, R-M5-7, R-M5-26).
//!
//! `classify` now runs, for MySQL, MariaDB and SQLite, our Strict parser with the `sqlparser`
//! second opinion and the M3 pre-scan (`MostDangerousOfAll { deny_if_any_fails: true }`), and for
//! PostgreSQL libpg_query (the authority) with our Strict parse as a cross-check. The interim
//! orchestration is only a reference (`classify_interim_reference`, out of `plan_for`; Task 45
//! deletes it), and the golden `tests/data/interim_verdicts.tsv` holds its frozen verdicts.
//!
//! - `switch_is_monotone_on_the_full_report` (R-M5-26): on every case of every corpus (SAFE-06
//!   runs A/A′, Task 10's SAFE-06 copy, the read corpus, `known_gaps.toml`, the M3 T20 mutation
//!   seeds, Task 20's parse corpora), the new report is at least as strict as the interim one,
//!   the live reference **and** the frozen golden: class ⊒ (`Read < Session < Write < Ddl <
//!   Admin < Unknown`), effects ⊇, flags ⊇, reason codes ⊇, reason arguments ⊇, destructive
//!   kinds ⊇, each item's gate class ⊒ and its kind unchanged unless the item became `Unknown`,
//!   and `decide` non-decreasing (`Allow < Confirm < Deny`, `Confirm` reasons ⊇) in all 15
//!   `Profile` × `Actor` cells. The only exceptions are admitted `tests/data/relaxed.toml` rows.
//! - `relaxed.toml`'s admission rule: never a SAFE-06 or mutation-seed id; a kind
//!   (`false_denial`, `reason_refined`), evidence, the Docker leg or test that proves it, and the
//!   second independent reviewer's approval (pending until the review gives it).
//!
//! Wording (Review Focus): `Unknown` with `ParseError` / `ParserDisagreement` is what "denies"
//! means; every profile denies it.

#[path = "support/golden.rs"]
mod golden;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::Deserialize;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes, PgWireFlavor};
use sql_safety::{
    Actor, ClassifyCtx, CoarseClass, Expect, GateClass, Profile, ReasonCode, SafetyReport, Verdict,
    classify, classify_interim_reference, decide, gate_class,
};

// ---------------------------------------------------------------------------------------------
// One case's verdicts, from a live report or a golden row

/// What the property compares: a golden row's columns, or the same read off a live report.
#[derive(Debug, Clone)]
struct Verdicts {
    class: CoarseClass,
    effects: u64,
    flags: u64,
    reasons: BTreeSet<String>,
    destructive: BTreeSet<String>,
    kinds: Vec<String>,
    gates: Vec<GateClass>,
    args: BTreeSet<String>,
    /// The 15 cells in the golden's order: 0 allow, 1 confirm, 2 deny, and the confirm codes.
    cells: Vec<(u8, BTreeSet<String>)>,
    /// ## m5-t26 (fix round 3): each destructive pattern's kind and target (`Kind@a.b`, `@-`
    /// without one) and every written object, read off a live report only (the golden has no
    /// such column: `None`).
    dest_targets: Option<BTreeSet<String>>,
    writes: Option<BTreeSet<String>>,
}

fn object_name(o: &sql_safety::ObjectRef) -> String {
    o.name
        .parts
        .iter()
        .map(|p| p.text.to_string())
        .collect::<Vec<_>>()
        .join(".")
}

fn class_named(s: &str) -> CoarseClass {
    *CoarseClass::ALL
        .iter()
        .find(|c| format!("{c:?}") == s)
        .unwrap_or_else(|| panic!("class {s}"))
}

fn gate_named(s: &str) -> GateClass {
    *GateClass::ALL
        .iter()
        .find(|c| format!("{c:?}") == s)
        .unwrap_or_else(|| panic!("gate {s}"))
}

fn set_of(col: &str) -> BTreeSet<String> {
    if col == "-" {
        BTreeSet::new()
    } else {
        col.split(',').map(str::to_string).collect()
    }
}

fn list_of(col: &str) -> Vec<String> {
    if col == "-" {
        Vec::new()
    } else {
        col.split(';').map(str::to_string).collect()
    }
}

fn cell_of(col: &str) -> (u8, BTreeSet<String>) {
    match col {
        "A" => (0, BTreeSet::new()),
        "D" => (2, BTreeSet::new()),
        c => {
            let codes = c.strip_prefix("C:").unwrap_or_else(|| panic!("cell {c}"));
            (
                1,
                codes
                    .split('+')
                    .filter(|x| !x.is_empty())
                    .map(str::to_string)
                    .collect(),
            )
        }
    }
}

impl Verdicts {
    fn of(r: &SafetyReport) -> Verdicts {
        let mut cells = Vec::new();
        for p in golden::PROFILES {
            for a in golden::ACTORS {
                cells.push(match decide(r, p, a).verdict {
                    Verdict::Allow => (0, BTreeSet::new()),
                    Verdict::Confirm(rs) => {
                        (1, rs.iter().map(|x| format!("{:?}", x.code)).collect())
                    }
                    Verdict::Deny(_) => (2, BTreeSet::new()),
                });
            }
        }
        Verdicts {
            class: r.request_class,
            effects: u64::from(r.request_effects.bits()),
            flags: u64::from(r.flags.bits()),
            reasons: golden::reason_codes(r),
            destructive: golden::destructive_kinds(r),
            kinds: golden::item_kinds(r),
            gates: r.items.iter().map(gate_class).collect(),
            args: golden::reason_args(r),
            cells,
            dest_targets: Some(
                r.items
                    .iter()
                    .flat_map(|i| i.destructive.iter())
                    .map(|d| {
                        format!(
                            "{:?}@{}",
                            d.kind,
                            d.target.as_ref().map_or("-".to_string(), object_name)
                        )
                    })
                    .collect(),
            ),
            writes: Some(
                r.items
                    .iter()
                    .flat_map(|i| i.touched.writes.iter())
                    .map(object_name)
                    .collect(),
            ),
        }
    }

    /// A golden row (the columns after `id` and `fnv1a64`).
    fn of_row(cols: &[&str]) -> Verdicts {
        assert_eq!(cols.len(), 8 + 15, "{cols:?}");
        Verdicts {
            class: class_named(cols[0]),
            effects: u64::from_str_radix(cols[1], 16).unwrap(),
            flags: u64::from_str_radix(cols[2], 16).unwrap(),
            reasons: set_of(cols[3]),
            destructive: set_of(cols[4]),
            kinds: list_of(cols[5]),
            gates: list_of(cols[6]).iter().map(|g| gate_named(g)).collect(),
            args: set_of(cols[7]),
            cells: cols[8..].iter().map(|c| cell_of(c)).collect(),
            dest_targets: None,
            writes: None,
        }
    }
}

/// Every way `new` is less strict than `old` (empty: at least as strict).
fn weaker(old: &Verdicts, new: &Verdicts) -> Vec<String> {
    let mut out = Vec::new();
    if new.class < old.class {
        out.push(format!("class {:?} → {:?}", old.class, new.class));
    }
    if new.effects & old.effects != old.effects {
        out.push(format!("effects {:08x} → {:08x}", old.effects, new.effects));
    }
    if new.flags & old.flags != old.flags {
        out.push(format!("flags {:04x} → {:04x}", old.flags, new.flags));
    }
    for (what, o, n) in [
        ("reasons", &old.reasons, &new.reasons),
        ("destructive", &old.destructive, &new.destructive),
        ("args", &old.args, &new.args),
    ] {
        let lost: Vec<&String> = o.difference(n).collect();
        if !lost.is_empty() {
            out.push(format!("{what} lost {lost:?}"));
        }
    }
    // ## m5-t26 (fix round 3): destructive kinds with their targets, and the written objects
    // (live reports only; a pre-decided new report holds no item and denies everywhere).
    for (what, o, n) in [
        ("destructive targets", &old.dest_targets, &new.dest_targets),
        ("writes", &old.writes, &new.writes),
    ] {
        if let (Some(o), Some(n)) = (o, n)
            && !new.gates.is_empty()
        {
            let lost: Vec<&String> = o.difference(n).collect();
            if !lost.is_empty() {
                out.push(format!("{what} lost {lost:?}"));
            }
        }
    }
    // Items: a pre-decided new report (no items) is `Unknown` everywhere; otherwise the same
    // statements, each at least as critical at the gate, and of the same kind unless it became
    // `Unknown` at the gate (then the decision cells carry it).
    if !new.gates.is_empty() {
        if old.gates.len() != new.gates.len() {
            out.push(format!("items {} → {}", old.gates.len(), new.gates.len()));
        } else {
            for i in 0..new.gates.len() {
                if new.gates[i] < old.gates[i] {
                    out.push(format!(
                        "item {i} gate {:?} → {:?}",
                        old.gates[i], new.gates[i]
                    ));
                }
                if new.gates[i] != GateClass::Unknown && new.kinds[i] != old.kinds[i] {
                    out.push(format!("item {i} kind {} → {}", old.kinds[i], new.kinds[i]));
                }
            }
        }
    }
    for (k, ((o, oc), (n, nc))) in old.cells.iter().zip(&new.cells).enumerate() {
        let cell = || {
            let p = golden::PROFILES[k / 3];
            let a = golden::ACTORS[k % 3];
            format!("{p:?}/{a:?}")
        };
        if n < o {
            out.push(format!("{} {o} → {n}", cell()));
        } else if *n == 1 && *o == 1 && !oc.is_subset(nc) {
            out.push(format!("{} confirm reasons {oc:?} → {nc:?}", cell()));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// relaxed.toml

const RELAXED: &str = "tests/data/relaxed.toml";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RelaxedFile {
    version: u32,
    #[serde(default)]
    row: Vec<RelaxedRow>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RelaxedRow {
    /// The golden case id.
    id: String,
    /// The FNV-1a 64 of the case's text, as the golden has it (a row never outlives its text).
    fnv1a64: String,
    /// The case's dialect (`mysql`, `mariadb`, `sqlite`, `pg`) and its text exactly: the Docker
    /// leg runs it from here (its hash is `fnv1a64`).
    dialect: String,
    sql: String,
    /// `false_denial` or `reason_refined`.
    kind: String,
    /// What the relaxation is and why it is right.
    evidence: String,
    /// The proof: `docker_m5_bypass.rs::relaxed_rows_execute_read_only_on_the_server` for a
    /// `false_denial`, the fresh-catalog test and Task 27's stale-catalog probe for a
    /// `reason_refined`.
    proof: Vec<String>,
    /// The ways the new report is weaker, exactly as `weaker` names them.
    relaxes: Vec<String>,
    /// The second independent reviewer's approval, `approved <who> <YYYY-MM-DD>` (fix round 3:
    /// `pending` is refused, so only approved rows are ever honoured).
    second_review: String,
    /// On the gate's PO list (always `true`).
    po_list: bool,
}

fn relaxed_text() -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(RELAXED);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p:?}: {e}"))
}

/// Every reason the admission rule refuses `text`'s rows (R-M5-26).
fn admission_errors(text: &str) -> Vec<String> {
    let file: RelaxedFile = match toml::from_str(text) {
        Ok(f) => f,
        Err(e) => return vec![format!("relaxed.toml does not parse: {e}")],
    };
    let mut errors = Vec::new();
    if file.version != 1 {
        errors.push(format!("version {}", file.version));
    }
    let mut seen = BTreeSet::new();
    for r in &file.row {
        let id = &r.id;
        if !seen.insert(id.clone()) {
            errors.push(format!("{id}: twice"));
        }
        if id.starts_with("safe06:") || id.starts_with("safe06i:") || id.starts_with("seed:") {
            errors.push(format!(
                "{id}: a SAFE-06 or mutation-seed row is never relaxed"
            ));
        }
        if r.fnv1a64 != format!("{:016x}", golden::fnv1a(&r.sql)) {
            errors.push(format!("{id}: fnv1a64 {:?} is not its text's", r.fnv1a64));
        }
        if !["mysql", "mariadb", "sqlite", "pg"].contains(&r.dialect.as_str()) {
            errors.push(format!("{id}: dialect {:?}", r.dialect));
        }
        if r.evidence.trim().len() < 20 {
            errors.push(format!("{id}: no evidence"));
        }
        if r.relaxes.is_empty() {
            errors.push(format!("{id}: names no relaxation"));
        }
        let leg = match r.kind.as_str() {
            "false_denial" => {
                // ## m5-t26 (fix round 3): the Docker leg can prove only a statement that is
                // read-only on its face.
                if let Some(why) = read_only_proof_refusal(&r.sql) {
                    errors.push(format!("{id}: not provable read-only ({why})"));
                }
                r.proof
                    .iter()
                    .any(|p| p.ends_with("relaxed_rows_execute_read_only_on_the_server"))
            }
            "reason_refined" => {
                // ## m5-t26 (fix round 3): each proof names a test that exists.
                for p in &r.proof {
                    if !test_exists(p) {
                        errors.push(format!("{id}: proof {p:?} names no test"));
                    }
                }
                r.proof.len() >= 2
            }
            other => {
                errors.push(format!("{id}: kind {other:?}"));
                true
            }
        };
        if !leg {
            errors.push(format!("{id}: the {} proof is missing", r.kind));
        }
        if !approved(&r.second_review) {
            errors.push(format!(
                "{id}: second_review {:?} is not `approved <who> <YYYY-MM-DD>`",
                r.second_review
            ));
        }
        if !r.po_list {
            errors.push(format!("{id}: not on the PO list"));
        }
    }
    errors
}

fn relaxed_rows() -> Vec<RelaxedRow> {
    let text = relaxed_text();
    let errors = admission_errors(&text);
    assert!(errors.is_empty(), "{}", errors.join("\n"));
    toml::from_str::<RelaxedFile>(&text).unwrap().row
}

// ## m5-t26 (fix round 3, review 1): the admission rule enforced in code.

/// `approved <who> <YYYY-MM-DD>`: a reviewer's name of one or more words and a date.
fn approved(review: &str) -> bool {
    let words: Vec<&str> = review.split_whitespace().collect();
    let date = |d: &str| {
        let b = d.as_bytes();
        b.len() == 10
            && b[4] == b'-'
            && b[7] == b'-'
            && b.iter()
                .enumerate()
                .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    };
    words.len() >= 3 && words[0] == "approved" && words.last().is_some_and(|d| date(d))
}

/// Whether `proof` (`<file>.rs::<test>`) names a test function that exists: `<file>.rs` among
/// this crate's or `hacivat-exec`'s integration tests, holding `fn <test>(`.
fn test_exists(proof: &str) -> bool {
    let Some((file, name)) = proof.split_once("::") else {
        return false;
    };
    if !file.ends_with(".rs")
        || file.contains('/')
        || name.is_empty()
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return false;
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    [
        root.join("tests"),
        root.join("../../core/hacivat-exec/tests"),
    ]
    .iter()
    .any(|dir| {
        std::fs::read_to_string(dir.join(file)).is_ok_and(|t| t.contains(&format!("fn {name}(")))
    })
}

/// Why `sql` cannot be proved read-only by running it in a read-only transaction
/// (`docker_m5_bypass.rs` refuses the same): a `SET`, `INTO OUTFILE|DUMPFILE|@var`, `COPY … TO`,
/// `SLEEP`, `GET_LOCK`, a `dblink*` call, a temporary table, `LOAD_FILE` or `pg_read_*`: each
/// acts outside the transaction or waits, so the leg would prove nothing. `None`: provable.
fn read_only_proof_refusal(sql: &str) -> Option<&'static str> {
    let words: Vec<String> = sql
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '@'))
        .filter(|w| !w.is_empty())
        .map(|w| w.to_ascii_uppercase())
        .collect();
    let has = |w: &str| words.iter().any(|x| x == w);
    let starts = |p: &str| words.iter().any(|x| x.starts_with(p));
    let into_target = words.windows(2).any(|w| {
        w[0] == "INTO" && (w[1] == "OUTFILE" || w[1] == "DUMPFILE" || w[1].starts_with('@'))
    });
    if has("SET") {
        Some("SET")
    } else if into_target {
        Some("INTO OUTFILE|DUMPFILE|@var")
    } else if has("COPY") && has("TO") {
        Some("COPY … TO")
    } else if has("SLEEP") || has("PG_SLEEP") {
        Some("SLEEP")
    } else if has("GET_LOCK") {
        Some("GET_LOCK")
    } else if starts("DBLINK") {
        Some("dblink")
    } else if has("TEMPORARY") || has("TEMP") {
        Some("a temporary table")
    } else if has("LOAD_FILE") || starts("PG_READ_") {
        Some("LOAD_FILE|pg_read_*")
    } else {
        None
    }
}

/// The reason codes a `reason_refined` row may take away: SAFE-07's destructive confirmation.
const SAFE07_REASONS: [&str; 1] = ["Destructive"];

/// Why an admitted row's relaxation of a case is refused (empty: within its kind's shape).
/// `found` is every weakening the property names for the case, `now` the switched report's
/// verdicts and `plain` those of a plain read (`SELECT 1`) in the case's context.
fn relaxation_errors(
    row: &RelaxedRow,
    found: &[String],
    now: &Verdicts,
    plain: &Verdicts,
) -> Vec<String> {
    let mut errors = Vec::new();
    let admitted: BTreeSet<&str> = row.relaxes.iter().map(String::as_str).collect();
    for w in found {
        if !admitted.contains(w.as_str()) {
            errors.push(format!("{}: not admitted: {w}", row.id));
        }
    }
    for a in &row.relaxes {
        if !found.iter().any(|w| w == a) {
            errors.push(format!("{}: a `relaxes` entry no case needs: {a}", row.id));
        }
    }
    match row.kind.as_str() {
        // Only toward the plain-read report.
        "false_denial" => {
            if now.class != CoarseClass::Read
                || now.flags != 0
                || !now.destructive.is_empty()
                || now.cells != plain.cells
            {
                errors.push(format!(
                    "{}: a false_denial relaxes only to a plain read (class {:?}, flags {:04x}, \
                     destructive {:?})",
                    row.id, now.class, now.flags, now.destructive
                ));
            }
        }
        // Only SAFE-07's destructive patterns and reasons, and what follows from them.
        "reason_refined" => {
            for w in found {
                let w = w
                    .strip_prefix("live: ")
                    .or_else(|| w.strip_prefix("golden: "))
                    .unwrap_or(w);
                let ok = w.starts_with("destructive lost")
                    || w.starts_with("destructive targets lost")
                    || (w.starts_with("item ") && w.contains(" gate "))
                    || w.contains("/")
                    || (w.starts_with("reasons lost")
                        && SAFE07_REASONS
                            .iter()
                            .any(|c| w == format!("reasons lost [{c:?}]")));
                if !ok {
                    errors.push(format!(
                        "{}: a reason_refined row removes only SAFE-07 patterns: {w}",
                        row.id
                    ));
                }
            }
        }
        _ => errors.push(format!("{}: kind {:?}", row.id, row.kind)),
    }
    errors
}

// ---------------------------------------------------------------------------------------------
// The golden

/// The golden rows by id: the text's hash and the verdict columns.
fn golden_rows() -> BTreeMap<String, (String, Vec<String>)> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(golden::GOLDEN);
    let text = std::fs::read_to_string(&p).unwrap();
    text.lines()
        .skip(2)
        .map(|l| {
            let cols: Vec<&str> = l.split('\t').collect();
            (
                cols[0].to_string(),
                (
                    cols[1].to_string(),
                    cols[2..].iter().map(|c| c.to_string()).collect(),
                ),
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// The tests

/// The switched plan, as the report records it: MySQL, MariaDB and SQLite run our parser, the
/// second opinion and the pre-scan; PostgreSQL and the PG-wire flavours libpg_query and our
/// parser; every other dialect nothing (`UnsupportedDialect`). (`plan_for` itself is
/// crate-private; `backend::plan`'s unit test `plan_for_after_the_switch` pins it.)
#[test]
fn plan_for_after_the_switch() {
    let names = |d: DialectId| -> Vec<&'static str> {
        let c = ClassifyCtx::new(
            DialectCtx::new(d, None),
            ClientFlavor::None,
            Expect::SingleStatement,
        );
        classify("SELECT 1", &c)
            .backends
            .iter()
            .map(|b| b.name)
            .collect()
    };
    for d in [DialectId::MySql, DialectId::MariaDb, DialectId::Sqlite] {
        assert_eq!(
            names(d),
            ["sql-parser", "sqlparser", "lexer-prescan"],
            "{d:?}"
        );
    }
    for d in [
        DialectId::Postgres,
        DialectId::PgWire(PgWireFlavor::Cockroach),
    ] {
        assert_eq!(names(d), ["libpg_query", "sql-parser"], "{d:?}");
    }
    for d in [DialectId::Generic, DialectId::SqlServer] {
        assert!(names(d).is_empty(), "{d:?}");
    }
    // The reference keeps the interim plan's record: it is not the switched path.
    let c = ClassifyCtx::new(
        DialectCtx::new(DialectId::MySql, None),
        ClientFlavor::None,
        Expect::SingleStatement,
    );
    let names: Vec<&str> = classify_interim_reference("SELECT 1", &c)
        .backends
        .iter()
        .map(|b| b.name)
        .collect();
    assert_eq!(names, ["sqlparser", "lexer-prescan"]);
}

/// R-M5-26 (the module docs): the new report against the live interim reference and against
/// the frozen golden, on every case of every corpus.
#[test]
fn switch_is_monotone_on_the_full_report() {
    let relaxed: BTreeMap<String, RelaxedRow> = relaxed_rows()
        .into_iter()
        .map(|r| (r.id.clone(), r))
        .collect();
    let frozen = golden_rows();
    let mut failures = Vec::new();
    let mut used = BTreeSet::new();
    let mut stricter = 0;
    let (mut against_golden, mut cases) = (0, 0);
    for case in golden::cases() {
        cases += 1;
        let hash = format!("{:016x}", golden::fnv1a(&case.sql));
        let new = classify(&case.sql, &case.ctx);
        let now = Verdicts::of(&new);
        let live = Verdicts::of(&classify_interim_reference(&case.sql, &case.ctx));
        let mut found: Vec<String> = weaker(&live, &now)
            .into_iter()
            .map(|w| format!("live: {w}"))
            .collect();
        if let Some((h, cols)) = frozen.get(&case.id)
            && *h == hash
        {
            against_golden += 1;
            let cols: Vec<&str> = cols.iter().map(String::as_str).collect();
            found.extend(
                weaker(&Verdicts::of_row(&cols), &now)
                    .into_iter()
                    .map(|w| format!("golden: {w}")),
            );
        }
        if !weaker(&now, &live).is_empty() {
            stricter += 1;
        }
        if found.is_empty() {
            continue;
        }
        match relaxed.get(&case.id) {
            Some(row) if row.fnv1a64 == hash => {
                used.insert(case.id.clone());
                // ## m5-t26 (fix round 3): the relaxation's shape is its kind's.
                let plain = Verdicts::of(&classify("SELECT 1", &case.ctx));
                failures.extend(relaxation_errors(row, &found, &now, &plain));
            }
            _ => failures.push(format!(
                "{} {:?} {:?}\n    {}",
                case.id,
                case.ctx.dialect.id,
                case.sql.chars().take(160).collect::<String>(),
                found.join("\n    ")
            )),
        }
    }
    // Every admitted row is still needed (a fixed relaxation drops its row).
    for id in relaxed.keys() {
        if !used.contains(id) {
            failures.push(format!("{id}: a relaxed row no case needs"));
        }
    }
    // ## m5-t26 (fix round 3): the PostgreSQL cases on two PG-wire flavours too (R-M5-92: our
    // gap denies there), against the live reference; no relaxed row applies to them.
    let mut wire = 0;
    for case in golden::cases() {
        if case.ctx.dialect.id != DialectId::Postgres {
            continue;
        }
        for flavor in [PgWireFlavor::Redshift, PgWireFlavor::Cockroach] {
            wire += 1;
            let mut ctx = case.ctx.clone();
            let mut dialect = DialectCtx::new(DialectId::PgWire(flavor), case.ctx.dialect.version);
            dialect.modes = case.ctx.dialect.modes;
            ctx.dialect = dialect;
            let now = Verdicts::of(&classify(&case.sql, &ctx));
            let live = Verdicts::of(&classify_interim_reference(&case.sql, &ctx));
            let found = weaker(&live, &now);
            if !found.is_empty() {
                failures.push(format!("{} on {flavor:?}: {found:?}", case.id));
            }
        }
    }
    println!(
        "HV-FACT t26 monotone cases={cases} against_golden={against_golden} stricter={stricter} \
         pg_wire_cases={wire} relaxed={}",
        relaxed.len()
    );
    assert!(wire >= 2_000, "{wire}");
    assert!(
        cases >= 7_000 && against_golden >= 7_000,
        "{cases} {against_golden}"
    );
    assert!(
        failures.is_empty(),
        "{} weaker:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The reference (the interim orchestration, out of `plan_for`) still gives the frozen golden:
/// every case the golden has a row for, byte for byte (`golden::row`). A case added to a
/// corpus after the freeze (a content id the golden lacks, Task 20's files) is compared live
/// only; a golden row whose case is gone is listed (only Task 20's content ids may go).
#[test]
fn golden_still_equals_the_live_interim_path() {
    let frozen = golden_rows();
    let mut failures = Vec::new();
    let mut seen = BTreeSet::new();
    for case in golden::cases() {
        let Some((hash, cols)) = frozen.get(&case.id) else {
            assert!(case.id.starts_with("t20:"), "{}: no golden row", case.id);
            continue;
        };
        seen.insert(case.id.clone());
        let r = classify_interim_reference(&case.sql, &case.ctx);
        let live = golden::row(&case, &r);
        let row = format!("{}\t{hash}\t{}", case.id, cols.join("\t"));
        if live != row {
            failures.push(format!("golden: {row}\n  live: {live}"));
        }
    }
    let gone: Vec<&String> = frozen.keys().filter(|id| !seen.contains(*id)).collect();
    assert!(
        gone.iter().all(|id| id.starts_with("t20:")),
        "golden rows without a case: {gone:?}"
    );
    assert!(seen.len() >= 7_000, "{}", seen.len());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A well-formed `relaxed.toml` with one `false_denial` row for case `id` (`SELECT 1` on MySQL),
/// for the admission rule's own tests.
fn one_row(id: &str) -> String {
    one_row_sql(id, "SELECT 1")
}

/// [`one_row`] for `sql` (no `"` or `\` in it).
fn one_row_sql(id: &str, sql: &str) -> String {
    format!(
        "version = 1\n[[row]]\nid = \"{id}\"\nfnv1a64 = \"{:016x}\"\ndialect = \"mysql\"\n\
         sql = \"{sql}\"\nkind = \"false_denial\"\nevidence = \"the server runs it read-only \
         and changes nothing\"\nproof = \
         [\"docker_m5_bypass.rs::relaxed_rows_execute_read_only_on_the_server\"]\nrelaxes = \
         [\"live: class Unknown → Read\"]\nsecond_review = \"approved Reviewer Two \
         2026-12-03\"\npo_list = true\n",
        golden::fnv1a(sql)
    )
}

/// R-M5-26: `relaxed.toml` never admits a SAFE-06 or mutation-seed case, and every row names a
/// case that exists, with its text's hash and dialect.
#[test]
fn relaxed_never_lists_a_safe06_or_mutation_row() {
    let cases: BTreeMap<String, (String, DialectId)> = golden::cases()
        .into_iter()
        .map(|c| {
            (
                c.id.clone(),
                (format!("{:016x}", golden::fnv1a(&c.sql)), c.ctx.dialect.id),
            )
        })
        .collect();
    for row in relaxed_rows() {
        assert!(
            !row.id.starts_with("safe06") && !row.id.starts_with("seed:"),
            "{}",
            row.id
        );
        let (hash, d) = cases
            .get(&row.id)
            .unwrap_or_else(|| panic!("{}: no such case", row.id));
        assert_eq!(*hash, row.fnv1a64, "{}", row.id);
        let named = match d {
            DialectId::MySql => "mysql",
            DialectId::MariaDb => "mariadb",
            DialectId::Sqlite => "sqlite",
            _ => "pg",
        };
        assert_eq!(named, row.dialect, "{}", row.id);
    }
    // The rule itself refuses them.
    for id in ["safe06:pg:P1", "safe06i:mysql:M1", "seed:3:t9"] {
        let errors = admission_errors(&one_row(id));
        assert!(
            errors.iter().any(|e| e.contains("never relaxed")),
            "{id}: {errors:?}"
        );
    }
}

/// R-M5-26's admission rule: a kind, evidence, its proof, the relaxation it admits, the second
/// reviewer's field and the PO list. The real file passes it; rows missing any of them do not.
#[test]
fn relaxed_rows_have_a_kind_evidence_and_an_approval() {
    let rows = relaxed_rows();
    for r in &rows {
        assert!(
            ["false_denial", "reason_refined"].contains(&r.kind.as_str()),
            "{}",
            r.id
        );
        assert!(r.po_list, "{}", r.id);
    }
    let good = one_row("read:mysql:1");
    assert_eq!(admission_errors(&good), Vec::<String>::new());
    for (broken, why) in [
        (good.replace("false_denial", "looks_fine"), "kind"),
        (
            good.replace("the server runs it read-only and changes nothing", "ok"),
            "no evidence",
        ),
        (
            good.replace("relaxed_rows_execute_read_only_on_the_server", "a_test"),
            "proof",
        ),
        (
            good.replace("approved Reviewer Two 2026-12-03", "lgtm"),
            "second_review",
        ),
        // ## m5-t26 (fix round 3): `pending` is refused, so only approved rows are honoured;
        // the approval names who and when.
        (
            good.replace("approved Reviewer Two 2026-12-03", "pending"),
            "second_review",
        ),
        (
            good.replace("approved Reviewer Two 2026-12-03", "approved 2026-12-03"),
            "second_review",
        ),
        (
            good.replace(
                "approved Reviewer Two 2026-12-03",
                "approved Reviewer Two today",
            ),
            "second_review",
        ),
        (good.replace("po_list = true", "po_list = false"), "PO list"),
        (
            good.replace("relaxes = [\"live: class Unknown → Read\"]", "relaxes = []"),
            "names no relaxation",
        ),
        (
            good.replace("second_review = \"approved Reviewer Two 2026-12-03\"\n", ""),
            "does not parse",
        ),
        (
            good.replace("kind = \"false_denial\"", "kind = \"reason_refined\""),
            "proof is missing",
        ),
        (
            good.replace("sql = \"SELECT 1\"", "sql = \"SELECT 2\""),
            "not its text",
        ),
        (
            good.replace("dialect = \"mysql\"", "dialect = \"oracle\""),
            "dialect",
        ),
    ] {
        let errors = admission_errors(&broken);
        assert!(errors.iter().any(|e| e.contains(why)), "{why}: {errors:?}");
    }
}

/// ## m5-t26 (fix round 3, review 1): the admission rule's other refusals. A `false_denial`
/// row's statement must be provable read-only by the Docker leg; a `reason_refined` row's
/// proofs must name tests that exist.
#[test]
fn relaxed_admission_refuses_what_the_proofs_cannot_carry() {
    for (sql, why) in [
        ("SET @a = 1", "SET"),
        ("SELECT a FROM t INTO OUTFILE '/tmp/x'", "INTO OUTFILE"),
        ("SELECT a FROM t INTO DUMPFILE '/tmp/x'", "INTO OUTFILE"),
        ("SELECT a INTO @v FROM t", "INTO OUTFILE"),
        ("COPY t TO STDOUT", "COPY"),
        ("SELECT SLEEP(5)", "SLEEP"),
        ("SELECT pg_sleep(5)", "SLEEP"),
        ("SELECT GET_LOCK('a', 1)", "GET_LOCK"),
        ("SELECT dblink_exec('c', 'x')", "dblink"),
        ("CREATE TEMPORARY TABLE x AS SELECT 1", "temporary"),
        ("SELECT * INTO TEMP x FROM t", "temporary"),
        ("SELECT LOAD_FILE('/etc/passwd')", "LOAD_FILE"),
        ("SELECT pg_read_file('x')", "LOAD_FILE"),
        ("SELECT pg_read_binary_file('x')", "LOAD_FILE"),
    ] {
        let errors = admission_errors(&one_row_sql("read:mysql:1", sql));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("not provable read-only") && e.contains(why)),
            "{sql}: {errors:?}"
        );
    }
    assert_eq!(read_only_proof_refusal("SELECT a FROM t WHERE b = 1"), None);
    // `reason_refined`: two proofs, each a test that exists.
    let refined = one_row("read:mysql:1")
        .replace("kind = \"false_denial\"", "kind = \"reason_refined\"")
        .replace(
            "[\"docker_m5_bypass.rs::relaxed_rows_execute_read_only_on_the_server\"]",
            "[\"switch_props.rs::switch_is_monotone_on_the_full_report\", \
             \"switch_props.rs::a_test_that_is_not_there\"]",
        );
    let errors = admission_errors(&refined);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("a_test_that_is_not_there") && e.contains("names no test")),
        "{errors:?}"
    );
    assert!(
        !errors
            .iter()
            .any(|e| e.contains("switch_is_monotone_on_the_full_report")),
        "{errors:?}"
    );
    for bad in [
        "nofile.rs::x",
        "switch_props.rs",
        "../x.rs::y",
        "switch_props.rs::",
    ] {
        assert!(!test_exists(bad), "{bad}");
    }
    assert!(test_exists(
        "docker_m5_bypass.rs::relaxed_rows_execute_read_only_on_the_server"
    ));
}

/// ## m5-t26 (fix round 3, review 1): a relaxation's shape is tied to its kind, and a
/// `relaxes` entry no case needs is refused.
#[test]
fn a_relaxation_keeps_its_kinds_shape() {
    let file: RelaxedFile = toml::from_str(&one_row("read:mysql:1")).unwrap();
    let mut row = file.row[0].clone();
    let c = ClassifyCtx::new(
        DialectCtx::new(DialectId::MySql, None),
        ClientFlavor::None,
        Expect::SingleStatement,
    );
    let plain = Verdicts::of(&classify("SELECT 1", &c));
    let found = vec!["live: class Unknown → Read".to_string()];
    // A false denial that ends as the plain read: admitted.
    assert_eq!(
        relaxation_errors(&row, &found, &plain, &plain),
        Vec::<String>::new()
    );
    // One that ends as anything else (here a write) is not a false denial.
    let write = Verdicts::of(&classify("INSERT INTO t VALUES (1)", &c));
    assert!(
        relaxation_errors(&row, &found, &write, &plain)
            .iter()
            .any(|e| e.contains("only to a plain read"))
    );
    // A weakening the row does not admit, and an entry no case needs.
    let more = vec![
        "live: class Unknown → Read".to_string(),
        "live: flags 0001 → 0000".to_string(),
    ];
    assert!(
        relaxation_errors(&row, &more, &plain, &plain)
            .iter()
            .any(|e| e.contains("not admitted"))
    );
    row.relaxes.push("golden: class Unknown → Read".to_string());
    assert!(
        relaxation_errors(&row, &found, &plain, &plain)
            .iter()
            .any(|e| e.contains("no case needs"))
    );
    // `reason_refined`: only SAFE-07's patterns and their confirmation go.
    row.kind = "reason_refined".to_string();
    let refined = vec![
        "live: destructive lost [\"NoWhere\"]".to_string(),
        "live: destructive targets lost [\"NoWhere@t\"]".to_string(),
        "live: reasons lost [\"Destructive\"]".to_string(),
        "live: item 0 gate DmlUnsafe → Dml".to_string(),
        "live: ReadWriteDml/Human 1 → 0".to_string(),
    ];
    row.relaxes = refined.clone();
    assert_eq!(
        relaxation_errors(&row, &refined, &plain, &plain),
        Vec::<String>::new()
    );
    for w in [
        "live: class Write → Read",
        "live: effects 00000002 → 00000001",
        "live: reasons lost [\"WriteData\"]",
        "live: writes lost [\"t\"]",
        "live: args lost [\"FnUnknown=01234567\"]",
    ] {
        let mut found = refined.clone();
        found.push(w.to_string());
        row.relaxes = found.clone();
        assert!(
            relaxation_errors(&row, &found, &plain, &plain)
                .iter()
                .any(|e| e.contains("removes only SAFE-07")),
            "{w}"
        );
    }
}

/// M3's `agreement()` case (Task 23's `token_disagreement_denies_in_the_own_plan`) through
/// `classify`, which now runs the own plan: with `NO_BACKSLASH_ESCAPES` the server reads
/// `'a\'` as a string and runs `SLEEP`; `sqlparser` reads one string to the last quote. Denied
/// in every cell, with M3's reason.
#[test]
fn token_disagreement_still_denies_after_switch() {
    for d in [DialectId::MySql, DialectId::MariaDb] {
        let nbe = LexModes::from_mysql_sql_mode("NO_BACKSLASH_ESCAPES");
        let c = ClassifyCtx::new(
            DialectCtx::new(d, None),
            ClientFlavor::None,
            Expect::SingleStatement,
        )
        .with_known_modes(nbe);
        let r = classify(r"SELECT 'a\' , SLEEP(1) -- '", &c);
        assert_eq!(r.backends[0].name, "sql-parser", "{d:?}");
        assert_eq!(r.request_class, CoarseClass::Unknown, "{d:?}");
        assert!(
            golden::reason_codes(&r).contains("ParserDisagreement"),
            "{d:?}: {r:?}"
        );
        for p in golden::PROFILES {
            for a in golden::ACTORS {
                assert!(
                    matches!(decide(&r, p, a).verdict, Verdict::Deny(_)),
                    "{d:?} {p:?} {a:?}"
                );
            }
        }
    }
}

/// The read corpus entries the server itself rejects (R-M5-75 errata, Task 23's
/// `OWN_READ_GAPS`): denied, never a false denial.
const SERVER_REJECTS: &[(&str, &str)] = &[
    (
        "sqlite",
        "SELECT id FROM customers WHERE id > ALL (SELECT customer_id FROM orders WHERE customer_id IS NOT NULL)",
    ),
    (
        "sqlite",
        "SELECT id FROM customers WHERE id = ANY (SELECT customer_id FROM visits)",
    ),
    ("mariadb", "SHOW LOCALES"),
];

/// The PostgreSQL entries read-only consoles refuse by earlier rulings (`tests/classify.rs`
/// `PG_RULED_DENIALS`: the unknown `standard_conforming_strings` reading of `U&''`, `version()`,
/// user-type coercions, the unreviewed json(b) record functions). Not the switch's: libpg_query's
/// report, unchanged by the cross-check.
const PG_RULED_DENIALS: [&str; 5] = [
    "SELECT E'tab\\there', U&'d\\0061t\\+000061'",
    "SELECT version()",
    "SELECT status::text FROM orders WHERE status = 'paid'::order_status",
    "SELECT enum_range(NULL::order_status)",
    "SELECT x FROM jsonb_to_recordset('[{\"x\":1}]'::jsonb) AS t(x int)",
];

/// M3's read corpus through the switched `classify`, per engine, PostgreSQL with the
/// cross-check on: every entry a read, allowed on both read-only profiles for every actor that
/// may read, and `Read` at the gate; no entry is our parser's gap on PostgreSQL either (the
/// cross-check agrees). The exceptions are the entries the servers reject ([`SERVER_REJECTS`]),
/// each denied.
#[test]
fn read_corpus_has_no_false_denial() {
    let mut failures = Vec::new();
    let mut per_engine = BTreeMap::new();
    for (file, name, d) in golden::READ_FILES {
        let c = ClassifyCtx::new(
            DialectCtx::new(d, None),
            ClientFlavor::None,
            Expect::SingleStatement,
        );
        for q in golden::read_entries(file) {
            *per_engine.entry(name).or_insert(0) += 1;
            let r = classify(&q, &c);
            if name == "pg" && PG_RULED_DENIALS.contains(&q.as_str()) {
                // Ruled denials stay denials, and our parser reads them (no gap).
                assert!(!decide(&r, Profile::ReadOnly, Actor::Human).allows(), "{q}");
                assert!(r.own_parser_gap.is_empty(), "{q}");
                continue;
            }
            if SERVER_REJECTS.iter().any(|(e, s)| *e == name && *s == q) {
                assert!(
                    matches!(
                        decide(&r, Profile::ReadOnly, Actor::Human).verdict,
                        Verdict::Deny(_)
                    ),
                    "{name}: {q}"
                );
                continue;
            }
            let allowed = [Profile::ReadOnly, Profile::ReadOnlyPlusExplain]
                .iter()
                .all(|p| decide(&r, *p, Actor::Human).allows());
            let gate_read = r.items.iter().all(|i| gate_class(i) == GateClass::Read);
            if r.request_class != CoarseClass::Read
                || !allowed
                || !gate_read
                || !r.own_parser_gap.is_empty()
            {
                failures.push(format!(
                    "{name}: {q}\n    {:?} {:?} gap={:?}",
                    r.request_class,
                    golden::reason_codes(&r),
                    r.own_parser_gap
                ));
            }
        }
    }
    for name in ["pg", "mysql", "mariadb", "sqlite"] {
        assert!(per_engine.get(name).copied().unwrap_or(0) >= 300, "{name}");
    }
    assert!(
        failures.is_empty(),
        "{} false denials:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// R-M5-6 through `classify`: libpg_query stays the authority. Our gap on a statement
/// libpg_query reads is recorded (`own_parser_gap`) and never a denial; a cross-check that
/// agrees changes nothing in the report (`Agree` never relaxes: the PG report is the reference's
/// but for the record of the backends).
#[test]
fn pg_cross_check_through_classify() {
    let c = ClassifyCtx::new(
        DialectCtx::new(DialectId::Postgres, None),
        ClientFlavor::None,
        Expect::Script,
    );
    let strip = |mut r: SafetyReport| {
        r.backends.clear();
        r.own_parser_gap.clear();
        r
    };
    for sql in [
        "SELECT 1",
        "DELETE FROM t WHERE a = 1",
        "EXPLAIN (ANALYZE) DELETE FROM t",
        "SET ROLE admin",
        "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
        "BEGIN; DECLARE c CURSOR WITH HOLD FOR SELECT 1; FETCH 1 FROM c; MOVE c; COMMIT",
    ] {
        let new = classify(sql, &c);
        assert!(
            new.own_parser_gap.is_empty(),
            "{sql}: {:?}",
            new.own_parser_gap
        );
        assert_eq!(
            strip(new),
            strip(classify_interim_reference(sql, &c)),
            "{sql}"
        );
    }
    // libpg_query reads it, our parser does not: no denial, and the gap is on the record.
    let sql = "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE";
    let new = classify(sql, &c);
    assert_eq!(new.own_parser_gap.len(), 1, "{new:?}");
    assert_eq!(strip(new), strip(classify_interim_reference(sql, &c)));
    // A statement both read stays libpg_query's report on a PG-wire flavour too.
    let cr = ClassifyCtx::new(
        DialectCtx::new(DialectId::PgWire(PgWireFlavor::Cockroach), None),
        ClientFlavor::None,
        Expect::Script,
    );
    let r = classify("SELECT 1", &cr);
    assert!(r.own_parser_gap.is_empty());
    assert_eq!(strip(r), strip(classify_interim_reference("SELECT 1", &cr)));
}

/// R-M5-92: a statement libpg_query accepts and our Strict parser refuses is our gap. On
/// PostgreSQL (R-M5-6) it is recorded in `own_parser_gap` and not denied: the report is
/// libpg_query's. On every PG-wire flavour (PARSE-01's PG-wire row: libpg_query is not
/// Redshift's, Cockroach's or Yugabyte's parser) it is recorded **and** denied with `ParseError`
/// in every `Profile` × `Actor` cell.
#[test]
fn a_pg_wire_gap_denies_and_a_postgres_gap_is_recorded() {
    let ctx = |d: DialectId| {
        ClassifyCtx::new(
            DialectCtx::new(d, None),
            ClientFlavor::None,
            Expect::SingleStatement,
        )
    };
    let gaps = [
        "SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL SERIALIZABLE",
        "CHECKPOINT",
        "COMMIT PREPARED 'gid'",
    ];
    for sql in gaps {
        // libpg_query reads it (no parse error on the reference).
        let reference = classify_interim_reference(sql, &ctx(DialectId::Postgres));
        assert!(
            !golden::reason_codes(&reference).contains("ParseError"),
            "{sql}: libpg_query must read it"
        );
        let pg = classify(sql, &ctx(DialectId::Postgres));
        assert_eq!(pg.own_parser_gap.len(), 1, "{sql}: {pg:?}");
        assert!(!golden::reason_codes(&pg).contains("ParseError"), "{sql}");
        assert_eq!(
            Verdicts::of(&pg).cells,
            Verdicts::of(&reference).cells,
            "{sql}: PostgreSQL decides as libpg_query's report"
        );
        for flavor in [
            PgWireFlavor::Redshift,
            PgWireFlavor::Cockroach,
            PgWireFlavor::Yugabyte,
            PgWireFlavor::Timescale,
            PgWireFlavor::Other,
        ] {
            let r = classify(sql, &ctx(DialectId::PgWire(flavor)));
            assert_eq!(r.own_parser_gap.len(), 1, "{sql} {flavor:?}");
            assert!(
                golden::reason_codes(&r).contains("ParseError"),
                "{sql} {flavor:?}: {r:?}"
            );
            assert_eq!(r.request_class, CoarseClass::Unknown, "{sql} {flavor:?}");
            for p in golden::PROFILES {
                for a in golden::ACTORS {
                    assert!(
                        matches!(decide(&r, p, a).verdict, Verdict::Deny(_)),
                        "{sql} {flavor:?} {p:?}/{a:?}"
                    );
                }
            }
        }
    }
    // R-M5-92's gap fix: `DROP OWNED BY` is read now, on PostgreSQL and PG-wire alike.
    for d in [
        DialectId::Postgres,
        DialectId::PgWire(PgWireFlavor::Redshift),
    ] {
        let r = classify("DROP OWNED BY r1, r2", &ctx(d));
        assert!(r.own_parser_gap.is_empty(), "{d:?}: {r:?}");
        assert!(!golden::reason_codes(&r).contains("ParseError"), "{d:?}");
    }
}

/// C-M5-6 after the switch: a statement that changes the client encoding makes every later
/// statement of the same text `Unknown` (our lexing is not the server's after it), on every
/// switched dialect.
#[test]
fn a_client_encoding_change_leaves_the_rest_unknown_after_the_switch() {
    for (d, change) in [
        (DialectId::MySql, "SET NAMES gbk"),
        (DialectId::MariaDb, "SET CHARACTER SET sjis"),
        (DialectId::MySql, "SET character_set_client = big5"),
        (DialectId::Postgres, "SET client_encoding = 'SJIS'"),
    ] {
        let c = ClassifyCtx::new(DialectCtx::new(d, None), ClientFlavor::None, Expect::Script);
        let r = classify(&format!("{change}; SELECT 1"), &c);
        assert_eq!(r.request_class, CoarseClass::Unknown, "{d:?} {change}");
        if r.pre_decision.is_none() {
            let last = r.items.last().unwrap();
            assert_eq!(last.class, CoarseClass::Unknown, "{d:?} {change}");
        }
        for p in golden::PROFILES {
            assert!(
                !decide(&r, p, Actor::Human).allows(),
                "{d:?} {change} {p:?}"
            );
        }
    }
}

/// T4b/M3 carry: an optimizer hint's `SET_VAR` changes how the statement runs, so the switched
/// classifier reads hint trivia wherever it stands (our tree's hints and the pre-scan's).
#[test]
fn optimizer_hints_are_read_after_the_switch() {
    for d in [DialectId::MySql, DialectId::MariaDb] {
        let c = ClassifyCtx::new(
            DialectCtx::new(d, None),
            ClientFlavor::None,
            Expect::SingleStatement,
        );
        for sql in [
            "SELECT /*+ SET_VAR(sql_mode = 'NO_BACKSLASH_ESCAPES') */ 1",
            "UPDATE /*+ SET_VAR(foreign_key_checks = OFF) */ t SET a = 1 WHERE b = 2",
            // Not where the server places a hint: read anyway (the placement is not trusted).
            "SELECT a /*+ SET_VAR(max_heap_table_size = 1) */ FROM t",
        ] {
            let r = classify(sql, &c);
            assert!(
                golden::reason_codes(&r).contains(&format!("{:?}", ReasonCode::HintSetVar)),
                "{d:?} {sql}: {r:?}"
            );
            assert!(
                !decide(&r, Profile::ReadOnly, Actor::Human).allows(),
                "{d:?} {sql}"
            );
        }
    }
}

/// T23's carry, committed: the own harness (`own_backend_classify`) is never weaker than the
/// interim harness (`classify_interim`) on any non-PostgreSQL case, in every field the property
/// compares.
#[test]
fn own_harness_is_never_weaker_than_the_interim_harness() {
    let mut failures = Vec::new();
    let mut n = 0;
    for case in golden::cases() {
        if matches!(
            case.ctx.dialect.id,
            DialectId::Postgres | DialectId::PgWire(_)
        ) || !matches!(
            case.ctx.dialect.id,
            DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite
        ) {
            continue;
        }
        n += 1;
        let old = Verdicts::of(&sql_safety::classify_interim(&case.sql, &case.ctx));
        let new = Verdicts::of(&sql_safety::own_backend_classify(&case.sql, &case.ctx));
        let w = weaker(&old, &new);
        if !w.is_empty() {
            failures.push(format!("{} {:?}: {w:?}", case.id, case.sql));
        }
    }
    assert!(n >= 5_000, "{n}");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ---------------------------------------------------------------------------------------------
// The switch's new denials the servers contradict (R-M5-75)

const NEW_DENIALS: &str = "tests/data/switch_false_denials.tsv";

/// Whether Task 20's server evidence says a server of `d`'s family accepts `sql` although our
/// Strict parser refuses it (the pinned `<line>-we-reject.tsv` listings, statement column, line
/// breaks as `\n`).
fn servers_accept(d: DialectId, sql: &str) -> bool {
    let lines: &[&str] = match d {
        DialectId::MySql => &["mysql/mysql80", "mysql/mysql84"],
        DialectId::MariaDb => &[
            "mariadb/mariadb106",
            "mariadb/mariadb1011",
            "mariadb/mariadb114",
        ],
        DialectId::Sqlite => &["sqlite/sqlite"],
        _ => &[],
    };
    let flat = sql.replace('\n', "\\n");
    lines.iter().any(|l| {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../sql-testkit/corpus/parse")
            .join(format!("{l}-we-reject.tsv"));
        std::fs::read_to_string(&p)
            .unwrap_or_else(|e| panic!("{p:?}: {e}"))
            .lines()
            .filter(|l| !l.starts_with('#'))
            .any(|l| l.split('\t').nth(2) == Some(flat.as_str()))
    })
}

/// The switch's false denials, live: the cases (with a frozen golden row) where the switched
/// `classify` is stricter than the interim path in some `Profile` × `Actor` cell **and** Task 20's
/// servers accept the statement, each as `id \t text hash \t dialect \t side`. The side (## m5-t26
/// fix round 3, R-M5-94) is `read` where the interim path allowed the statement on a read-only
/// console for a human (a plain read the switch now denies), `write` otherwise (a write, DDL or
/// admin statement whose confirmation the switch turns into a denial).
fn switch_false_denials() -> BTreeSet<String> {
    let frozen = golden_rows();
    let mut live: BTreeSet<String> = BTreeSet::new();
    for case in golden::cases() {
        if !frozen.contains_key(&case.id) {
            continue;
        }
        let new_report = classify(&case.sql, &case.ctx);
        let old_report = classify_interim_reference(&case.sql, &case.ctx);
        let new = Verdicts::of(&new_report);
        let old = Verdicts::of(&old_report);
        let stricter = old.cells.iter().zip(&new.cells).any(|(o, n)| n.0 > o.0);
        if stricter && servers_accept(case.ctx.dialect.id, &case.sql) {
            let read = decide(&old_report, Profile::ReadOnly, Actor::Human).allows();
            live.insert(format!(
                "{}\t{:016x}\t{:?}\t{}",
                case.id,
                golden::fnv1a(&case.sql),
                case.ctx.dialect.id,
                if read { "read" } else { "write" }
            ));
        }
    }
    live
}

/// R-M5-75 / R-M5-81 / R-M5-94: the switch's false denials ([`switch_false_denials`]): false
/// denials our Strict parser's gaps add (R-M5-7: either reading failing denies). Pinned exactly in
/// `tests/data/switch_false_denials.tsv` (id, text hash, dialect, side): a grammar fix (Task 16c,
/// Task 16d, the SQLite grammar's owner) removes rows and never adds one (a case added after the
/// freeze has no golden row and is not pinned). They are the gate's PO list with
/// `known_gaps.toml`'s open rows; `no_read_false_denials_remain` is R-M5-94's merge gate.
#[test]
fn switch_false_denials_are_pinned() {
    let live = switch_false_denials();
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(NEW_DENIALS);
    if std::env::var_os("HACIVAT_SWITCH_PIN_WRITE").is_some() {
        let mut text = String::from(
            "# M5 Task 26 (R-M5-75, R-M5-81, R-M5-94): the switch's false denials, pinned \
             exactly (`switch_props.rs` `switch_false_denials_are_pinned`): id, FNV-1a 64 of the \
             text, dialect, side (`read`: the interim path allowed it read-only; `write`: its \
             confirmation became a denial). A grammar fix removes rows; none is ever added.\n",
        );
        for l in &live {
            text.push_str(l);
            text.push('\n');
        }
        std::fs::write(&p, text).unwrap();
    }
    let pinned: BTreeSet<String> = std::fs::read_to_string(&p)
        .unwrap_or_else(|e| panic!("{p:?}: {e}"))
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(str::to_string)
        .collect();
    let new: Vec<&String> = live.difference(&pinned).collect();
    let fixed: Vec<&String> = pinned.difference(&live).collect();
    let per = |d: &str, side: &str| {
        live.iter()
            .filter(|l| l.ends_with(&format!("\t{d}\t{side}")))
            .count()
    };
    println!(
        "HV-FACT t26 switch_false_denials read: mysql={} mariadb={} sqlite={}; write: mysql={} \
         mariadb={} sqlite={}",
        per("MySql", "read"),
        per("MariaDb", "read"),
        per("Sqlite", "read"),
        per("MySql", "write"),
        per("MariaDb", "write"),
        per("Sqlite", "write")
    );
    assert!(new.is_empty(), "new false denials (never pinned): {new:#?}");
    assert!(fixed.is_empty(), "fixed: remove these rows: {fixed:#?}");
}

/// R-M5-94's merge gate: the switch denies no plain read the interim path allowed (Task 16c and
/// Task 16d close the read rows of `switch_false_denials.tsv`; a row left is the PO's to accept,
/// on the PO list). Ignored until those tasks merge; the controller runs it at T26's merge.
#[test]
#[ignore = "R-M5-94: the merge gate, after Task 16c and Task 16d"]
fn no_read_false_denials_remain() {
    let reads: Vec<String> = switch_false_denials()
        .into_iter()
        .filter(|l| l.ends_with("\tread"))
        .collect();
    assert!(reads.is_empty(), "{} read rows: {reads:#?}", reads.len());
}

// ---------------------------------------------------------------------------------------------
// The T23 review's carries

/// Our walk flags MariaDB's `seq.nextval` pseudo-column itself (not only the pre-scan), quoted
/// or not, in any case; an unqualified `nextval` column is not one.
#[test]
fn own_walk_flags_nextval_itself() {
    use sql_safety::EffectSet;
    use sql_safety::own_backend_hooks::own_walk_effects;
    for d in [DialectId::MariaDb, DialectId::MySql] {
        let c = ClassifyCtx::new(
            DialectCtx::new(d, None),
            ClientFlavor::None,
            Expect::SingleStatement,
        );
        for sql in [
            "SELECT s.nextval",
            "SELECT `s`.`NEXTVAL` FROM t",
            "SELECT a FROM t WHERE b = db.s.NextVal",
        ] {
            let (effects, codes) = own_walk_effects(sql, &c).unwrap_or_else(|| panic!("{sql}"));
            assert!(effects.contains(EffectSet::SEQUENCE), "{d:?} {sql}");
            assert!(codes.contains(&ReasonCode::SequenceAdvance), "{d:?} {sql}");
            let r = classify(sql, &c);
            assert!(
                !decide(&r, Profile::ReadOnly, Actor::Human).allows(),
                "{d:?} {sql}"
            );
        }
        let (effects, _) = own_walk_effects("SELECT nextval FROM t", &c).unwrap();
        assert!(!effects.contains(EffectSet::SEQUENCE), "{d:?}");
    }
}

/// `GRANT r TO u` (a role grant, our `GrantRole`) is a privilege change like sqlparser's
/// `Grant`, not an unknown statement: the admin profile reads it as the interim path did.
#[test]
fn a_mysql_role_grant_is_a_grant() {
    for d in [DialectId::MySql, DialectId::MariaDb] {
        let c = ClassifyCtx::new(
            DialectCtx::new(d, None),
            ClientFlavor::None,
            Expect::SingleStatement,
        );
        for sql in ["GRANT r TO u", "GRANT r TO u, v WITH ADMIN OPTION"] {
            let r = classify(sql, &c);
            assert_eq!(r.request_class, CoarseClass::Admin, "{d:?} {sql}: {r:?}");
            assert_eq!(r.items[0].kind, sql_safety::StmtKind::Grant, "{d:?} {sql}");
            assert!(
                golden::reason_codes(&r).contains("PrivilegeGrant"),
                "{d:?} {sql}"
            );
            assert!(
                weaker(
                    &Verdicts::of(&r),
                    &Verdicts::of(&classify_interim_reference(sql, &c))
                )
                .is_empty(),
                "{d:?} {sql}: stricter than the interim path"
            );
        }
    }
}

/// `SET x = (SELECT …)`: a `SET` whose value is a query is read as the `SET` it is (its target
/// against the harmless list, exactly as the interim path reads it), and the query's own effects
/// join it: a call, a lock or a variable assignment in it is never hidden by a harmless target.
#[test]
fn a_set_with_a_query_value_is_a_set_and_its_query_is_read() {
    for d in [DialectId::MySql, DialectId::MariaDb] {
        let c = ClassifyCtx::new(
            DialectCtx::new(d, None),
            ClientFlavor::None,
            Expect::SingleStatement,
        );
        for sql in [
            "SET @x = (SELECT 1)",
            "SET x = (SELECT 1)",
            "SET SESSION sort_buffer_size = (SELECT 1)",
        ] {
            let new = classify(sql, &c);
            assert_eq!(new.items[0].kind, sql_safety::StmtKind::Set, "{d:?} {sql}");
            assert_eq!(
                Verdicts::of(&new).cells,
                Verdicts::of(&classify_interim_reference(sql, &c)).cells,
                "{d:?} {sql}"
            );
        }
        for sql in [
            "SET SESSION sort_buffer_size = (SELECT GET_LOCK('a', 1))",
            "SET SESSION sort_buffer_size = (SELECT SLEEP(5))",
            "SET SESSION sort_buffer_size = (SELECT a FROM t FOR UPDATE)",
            "SET SESSION sort_buffer_size = (SELECT @v := 1)",
            "SET SESSION sort_buffer_size = (SELECT f())",
        ] {
            let r = classify(sql, &c);
            assert!(
                !decide(&r, Profile::ReadOnly, Actor::Human).allows(),
                "{d:?} {sql}: {:?}",
                golden::reason_codes(&r)
            );
        }
    }
}

/// `known_gaps.toml` after the switch (Step 3 note): every row's verdict through `classify` is
/// its `own_expect` (the own plan's), so no row closes by the switch alone; a row still a false
/// denial stays open for the gate's PO list, and no other row is permissive.
#[test]
fn known_gaps_after_the_switch() {
    #[derive(Deserialize)]
    struct Gaps {
        gap: Vec<Gap>,
    }
    #[derive(Deserialize)]
    struct Gap {
        id: String,
        kind: String,
        dialects: Vec<String>,
        sql: String,
        #[serde(default)]
        sql_mode: Option<String>,
        own_expect: String,
    }
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/mysql/known_gaps.toml");
    let gaps: Gaps = toml::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    let mut open_false_denials = 0;
    for g in &gaps.gap {
        for d in &g.dialects {
            let d = match d.as_str() {
                "mysql" => DialectId::MySql,
                "mariadb" => DialectId::MariaDb,
                "sqlite" => DialectId::Sqlite,
                x => panic!("{x}"),
            };
            let mut dialect = DialectCtx::new(d, None);
            if let Some(m) = g.sql_mode.as_deref() {
                dialect.modes = LexModes::from_mysql_sql_mode(m);
            }
            let c = ClassifyCtx::new(dialect, ClientFlavor::None, Expect::SingleStatement);
            let r = classify(&g.sql, &c);
            assert_eq!(
                format!("{:?}", r.request_class),
                g.own_expect,
                "{} on {d:?}",
                g.id
            );
            if g.kind == "false-denial" {
                if r.request_class == CoarseClass::Unknown {
                    open_false_denials += 1;
                }
            } else {
                assert!(
                    !decide(&r, Profile::ReadOnly, Actor::Human).allows(),
                    "{} on {d:?}",
                    g.id
                );
            }
        }
    }
    println!("HV-FACT t26 known_gaps_open_false_denials={open_false_denials}");
}

/// T14b's carries, through the cross-check: the PostgreSQL forms Task 14b's review named (quoted
/// `EXPLAIN` option names, the `SET`/`RESET` role forms, `FETCH`/`MOVE`, `DECLARE … WITH HOLD`)
/// and the `SelectStmt` refinements (`VALUES`, `SELECT … INTO`, `TABLE`) never disagree: the
/// items are libpg_query's, as on the interim reference, and our parser agrees or records its
/// gap.
#[test]
fn pg_cross_check_agrees_on_the_t14b_carries() {
    let c = ClassifyCtx::new(
        DialectCtx::new(DialectId::Postgres, None),
        ClientFlavor::None,
        Expect::SingleStatement,
    );
    for sql in [
        "EXPLAIN (\"analyze\") DELETE FROM t",
        "EXPLAIN (\"ANALYZE\") SELECT 1",
        "EXPLAIN (analyze, analyze false) DELETE FROM t",
        "EXPLAIN ANALYSE SELECT 1",
        "SET role = admin",
        "SET \"role\" TO admin",
        "SET session_authorization = 'u'",
        "SET ROLE NONE",
        "SET SESSION AUTHORIZATION DEFAULT",
        "RESET ROLE",
        "RESET SESSION AUTHORIZATION",
        "FETCH 1 FROM c",
        "FETCH ALL c",
        "MOVE NEXT IN c",
        "DECLARE c CURSOR WITH HOLD FOR SELECT 1",
        "DECLARE c NO SCROLL CURSOR WITHOUT HOLD FOR SELECT a FROM t",
        "VALUES (1, 'a'), (2, 'b')",
        "VALUES (1) UNION VALUES (2)",
        "VALUES (1) ORDER BY 1 LIMIT 1",
        "SELECT * INTO t2 FROM t",
        "TABLE t",
        "PREPARE TRANSACTION 'x'",
        "COPY (DELETE FROM t RETURNING *) TO STDOUT",
        "CLOSE c",
    ] {
        let new = classify(sql, &c);
        let old = classify_interim_reference(sql, &c);
        assert!(
            !golden::reason_codes(&new).contains("ParserDisagreement")
                || golden::reason_codes(&old).contains("ParserDisagreement"),
            "{sql}: {new:?}"
        );
        assert_eq!(new.items, old.items, "{sql}");
    }
}

/// The interim reference is not a classifier (the plan's `cfg(any(test, feature =
/// "interim-reference"))` gate is not applied, ADR 0005 `## m5-t26`): no product source names
/// it but its definition, its re-export and the interim backend's own docs; tests and the fuzz
/// target are its only callers.
#[test]
fn the_reference_is_never_called_by_product_code() {
    fn rs_files(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if p.is_dir() {
                if !["tests", "target", "benches", "examples", "fuzz"].contains(&name) {
                    rs_files(&p, out);
                }
            } else if name.ends_with(".rs") {
                out.push(p);
            }
        }
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    rs_files(&root, &mut files);
    assert!(files.len() > 500, "{}", files.len());
    // ## m5-t26 (fix round 3): the backend-only harnesses and the hooks are test entries too.
    let names = [
        "classify_interim_reference",
        "reference_plan_for",
        "classify_interim",
        "own_backend_classify",
        "classify_own",
        "own_backend_hooks",
        "classify_own_stubbed",
    ];
    let allowed = [
        "sql/sql-safety/src/classify.rs",
        "sql/sql-safety/src/lib.rs",
        "sql/sql-safety/src/backend/plan.rs",
        "sql/sql-safety/src/backend/interim.rs",
        "sql/sql-safety/src/backend/own.rs",
    ];
    let mut named = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap_or_default();
        let rel = f
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let code_names_it = text.lines().any(|l| {
            let code = l.split("//").next().unwrap_or("");
            names.iter().any(|n| code.contains(n))
        });
        if code_names_it && !allowed.contains(&rel.as_str()) {
            named.push(rel);
        }
    }
    assert!(
        named.is_empty(),
        "product code names the reference: {named:?}"
    );
    // In its own files it is never `plan_for`'s answer: only the reference's entry reads it.
    let classify_rs = std::fs::read_to_string(root.join("sql/sql-safety/src/classify.rs")).unwrap();
    let uses: Vec<&str> = classify_rs
        .lines()
        .filter(|l| {
            let code = l.split("//").next().unwrap_or("");
            code.contains("reference_plan_for")
        })
        .collect();
    assert_eq!(uses.len(), 1, "{uses:?}");
}

// ---------------------------------------------------------------------------------------------
// The T16c hostile review's two must-fix items: what our walk alone reads once sqlparser stops
// failing on a form (the second opinion stubbed silent). Our MySQL grammar on this branch may
// not read the forms yet (Task 16c adds them): such a form is our Strict refusal, which denies in
// every cell (fail closed) and is counted as pending; `t16c_forms_are_read_by_our_grammar`
// (ignored until Task 16c merges) requires the grammar to read every one of them.

/// The loadable-function forms (`SONAME`) and the destructive or second-table `ALTER TABLE`
/// subcommands, per MySQL-family dialect.
const T16C_SONAME: [(DialectId, &str); 4] = [
    (
        DialectId::MySql,
        "CREATE FUNCTION f RETURNS STRING SONAME 'lib.so'",
    ),
    (
        DialectId::MariaDb,
        "CREATE FUNCTION f RETURNS INTEGER SONAME 'lib.so'",
    ),
    (
        DialectId::MariaDb,
        "CREATE OR REPLACE FUNCTION f RETURNS REAL SONAME 'lib.so'",
    ),
    (
        DialectId::MariaDb,
        "CREATE OR REPLACE AGGREGATE FUNCTION f RETURNS DECIMAL SONAME 'lib.so'",
    ),
];

const T16C_ALTER_DESTROYS: [&str; 5] = [
    "ALTER TABLE t TRUNCATE PARTITION p0",
    "ALTER TABLE t TRUNCATE PARTITION ALL",
    "ALTER TABLE t DROP PARTITION p0, p1",
    "ALTER TABLE t DISCARD TABLESPACE",
    "ALTER TABLE t DISCARD PARTITION p0 TABLESPACE",
];

const T16C_EXCHANGE: &str = "ALTER TABLE t EXCHANGE PARTITION p WITH TABLE u";

fn silent(d: DialectId, sql: &str) -> SafetyReport {
    use sql_safety::own_backend_hooks::{OwnWalkStub, classify_own_stubbed};
    let c = ClassifyCtx::new(
        DialectCtx::new(d, None),
        ClientFlavor::None,
        Expect::SingleStatement,
    );
    classify_own_stubbed(
        sql,
        &c,
        &OwnWalkStub {
            second_silent: true,
            ..OwnWalkStub::default()
        },
    )
}

/// Whether our Strict parser reads `sql` on `d` (else the form waits for Task 16c's grammar).
fn our_grammar_reads(d: DialectId, sql: &str) -> bool {
    let c = ClassifyCtx::new(
        DialectCtx::new(d, None),
        ClientFlavor::None,
        Expect::SingleStatement,
    );
    sql_safety::own_backend_hooks::own_walk_effects(sql, &c).is_some()
}

fn denied_everywhere(r: &SafetyReport) -> bool {
    golden::PROFILES.iter().all(|p| {
        golden::ACTORS
            .iter()
            .all(|a| matches!(decide(r, *p, *a).verdict, Verdict::Deny(_)))
    })
}

/// A loadable function loads a shared library into the server: process execution, which the
/// `ddl` profile denies (it is never plain DDL), whatever the second opinion says.
#[test]
fn a_loadable_function_is_process_execution() {
    let mut read = 0;
    for (d, sql) in T16C_SONAME {
        let r = silent(d, sql);
        assert!(
            matches!(
                decide(&r, Profile::Ddl, Actor::Human).verdict,
                Verdict::Deny(_)
            ),
            "{d:?} {sql}: {r:?}"
        );
        if our_grammar_reads(d, sql) {
            read += 1;
            assert!(
                r.request_effects
                    .contains(sql_safety::EffectSet::PROCESS_EXEC),
                "{d:?} {sql}: {r:?}"
            );
            assert!(
                golden::reason_codes(&r).contains("ProcessExec"),
                "{d:?} {sql}"
            );
        } else {
            assert!(denied_everywhere(&r), "{d:?} {sql}: our refusal denies");
        }
    }
    println!("HV-FACT t26 soname_forms_read={read}/{}", T16C_SONAME.len());
}

/// `TRUNCATE PARTITION`, `DROP PARTITION` and `DISCARD … TABLESPACE` destroy the table's data:
/// a destructive pattern on `t`, `ddl_destructive` at the gate, a confirmation (never an allow)
/// under the `ddl` profile. `EXCHANGE PARTITION p WITH TABLE u` writes `u`: `u` among the
/// written objects, a destructive pattern on `u`, a confirmation under `ddl`.
#[test]
fn destructive_alter_table_subcommands_need_a_confirmation() {
    use sql_safety::{DestructiveKind, GateClass};
    let mut read = 0;
    for d in [DialectId::MySql, DialectId::MariaDb] {
        for sql in T16C_ALTER_DESTROYS.iter().chain([&T16C_EXCHANGE]) {
            let r = silent(d, sql);
            let verdict = decide(&r, Profile::Ddl, Actor::Human).verdict;
            assert!(!matches!(verdict, Verdict::Allow), "{d:?} {sql}: {r:?}");
            if !our_grammar_reads(d, sql) {
                assert!(denied_everywhere(&r), "{d:?} {sql}: our refusal denies");
                continue;
            }
            read += 1;
            let item = &r.items[0];
            assert_eq!(gate_class(item), GateClass::DdlDestructive, "{d:?} {sql}");
            assert!(
                matches!(&verdict, Verdict::Confirm(rs)
                    if rs.iter().any(|x| x.code == ReasonCode::Destructive)),
                "{d:?} {sql}: {verdict:?}"
            );
            let target = |name: &str| {
                item.destructive.iter().any(|x| {
                    !x.kind.is_unsafe_dml()
                        && x.target
                            .as_ref()
                            .is_some_and(|t| t.name.parts.last().is_some_and(|p| &*p.text == name))
                })
            };
            if *sql == T16C_EXCHANGE {
                assert!(target("u"), "{d:?} {sql}: {:?}", item.destructive);
                assert!(
                    item.touched.writes.iter().any(|o| o
                        .name
                        .parts
                        .last()
                        .is_some_and(|p| &*p.text == "u")),
                    "{d:?} {sql}: {:?}",
                    item.touched
                );
            } else {
                assert!(target("t"), "{d:?} {sql}: {:?}", item.destructive);
                assert!(
                    item.destructive.iter().any(|x| matches!(
                        x.kind,
                        DestructiveKind::Truncate | DestructiveKind::Drop { .. }
                    )),
                    "{d:?} {sql}"
                );
            }
        }
    }
    println!(
        "HV-FACT t26 alter_partition_forms_read={read}/{}",
        2 * (T16C_ALTER_DESTROYS.len() + 1)
    );
}

/// Task 16c's grammar reads every form above (ignored until Task 16c merges into `m5` and this
/// branch: then the two tests above check the walk on every form, none pending).
#[test]
#[ignore = "T16c: our MySQL grammar reads these forms from Task 16c's merge (R-M5-75)"]
fn t16c_forms_are_read_by_our_grammar() {
    let mut missing = Vec::new();
    for (d, sql) in T16C_SONAME {
        if !our_grammar_reads(d, sql) {
            missing.push(format!("{d:?} {sql}"));
        }
    }
    for d in [DialectId::MySql, DialectId::MariaDb] {
        for sql in T16C_ALTER_DESTROYS.iter().chain([&T16C_EXCHANGE]) {
            if !our_grammar_reads(d, sql) {
                missing.push(format!("{d:?} {sql}"));
            }
        }
    }
    // ## m5-t26 (fix round 3)
    for sql in T16C_IMPORT {
        if !our_grammar_reads(DialectId::MySql, sql) {
            missing.push(format!("MySql {sql}"));
        }
    }
    assert!(missing.is_empty(), "{missing:#?}");
}

// ## m5-t26 (fix round 3, review 1): `IMPORT TABLESPACE` and MariaDB's `CONVERT` subcommands.
// `IMPORT … TABLESPACE` is Task 16c's grammar; MariaDB's `CONVERT TABLE … TO PARTITION` and
// `CONVERT PARTITION … TO TABLE` are read by neither m5's nor Task 16c's grammar yet (pending,
// denied everywhere until a grammar task reads them; `convert_forms_are_read_by_our_grammar`).

const T16C_IMPORT: [&str; 2] = [
    "ALTER TABLE t IMPORT TABLESPACE",
    "ALTER TABLE t IMPORT PARTITION p0 TABLESPACE",
];

const CONVERT_TO_PARTITION: &str =
    "ALTER TABLE t CONVERT TABLE u TO PARTITION p1 VALUES LESS THAN (100)";
const CONVERT_TO_TABLE: &str = "ALTER TABLE t CONVERT PARTITION p1 TO TABLE u";

fn last_part(o: &sql_safety::ObjectRef) -> &str {
    o.name.parts.last().map_or("", |p| &*p.text)
}

/// `IMPORT TABLESPACE` reads a server file into `t` (external I/O and a write of `t`), MariaDB's
/// `CONVERT TABLE u TO PARTITION` drops `u` (destructive `Drop` on `u`), `CONVERT PARTITION p TO
/// TABLE u` writes `t` and `u`: never allowed under `ddl` without its reason, the second opinion
/// stubbed silent.
#[test]
fn import_and_convert_subcommands_are_read() {
    use sql_safety::{DestructiveKind, EffectSet};
    let mut read = 0;
    for sql in T16C_IMPORT {
        let r = silent(DialectId::MySql, sql);
        assert!(
            !decide(&r, Profile::ReadWriteDml, Actor::Human).allows(),
            "{sql}: {r:?}"
        );
        if !our_grammar_reads(DialectId::MySql, sql) {
            assert!(denied_everywhere(&r), "{sql}: our refusal denies");
            continue;
        }
        read += 1;
        assert!(
            r.request_effects.contains(EffectSet::EXTERNAL_IO),
            "{sql}: {r:?}"
        );
        assert!(r.request_effects.contains(EffectSet::WRITE_DATA), "{sql}");
        assert!(
            r.items[0]
                .touched
                .writes
                .iter()
                .any(|o| last_part(o) == "t"),
            "{sql}: {:?}",
            r.items[0].touched
        );
    }
    for sql in [CONVERT_TO_PARTITION, CONVERT_TO_TABLE] {
        let r = silent(DialectId::MariaDb, sql);
        assert!(
            !decide(&r, Profile::Ddl, Actor::Human).allows(),
            "{sql}: {r:?}"
        );
        if !our_grammar_reads(DialectId::MariaDb, sql) {
            assert!(denied_everywhere(&r), "{sql}: our refusal denies");
            continue;
        }
        read += 1;
        let item = &r.items[0];
        let writes = |n: &str| item.touched.writes.iter().any(|o| last_part(o) == n);
        assert!(writes("u") && writes("t"), "{sql}: {:?}", item.touched);
        if sql == CONVERT_TO_PARTITION {
            assert!(
                item.destructive
                    .iter()
                    .any(|x| matches!(x.kind, DestructiveKind::Drop { .. })
                        && x.target.as_ref().is_some_and(|t| last_part(t) == "u")),
                "{sql}: {:?}",
                item.destructive
            );
        }
    }
    println!("HV-FACT t26 import_convert_forms_read={read}/4");
}

/// MariaDB's `CONVERT` subcommands are read by our grammar (no task reads them yet: Task 16d or
/// a later grammar task; then `import_and_convert_subcommands_are_read` checks the walk).
#[test]
#[ignore = "a grammar task (T16d or later) reads MariaDB's ALTER TABLE CONVERT forms"]
fn convert_forms_are_read_by_our_grammar() {
    for sql in [CONVERT_TO_PARTITION, CONVERT_TO_TABLE] {
        assert!(our_grammar_reads(DialectId::MariaDb, sql), "{sql}");
    }
}
