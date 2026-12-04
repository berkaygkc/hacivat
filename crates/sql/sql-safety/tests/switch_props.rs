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
// ## m5-t26 (fix round 4): the Docker leg's allow-shape, shared with `docker_m5_bypass.rs`.
#[path = "support/read_only_proof.rs"]
mod read_only_proof;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::Deserialize;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes, PgWireFlavor};
use sql_safety::{
    Actor, ClassifyCtx, CoarseClass, Expect, GateClass, MAX_JOIN_CHAIN, Profile, ReasonCode,
    SafetyReport, Verdict, classify, classify_interim_reference, decide, gate_class,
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
    /// ## m5-t26 (fix round 4, I-1): each `SET` target as `name=value` (`?`: unread).
    set_targets: Option<BTreeSet<String>>,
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
            set_targets: Some(
                r.items
                    .iter()
                    .flat_map(|i| i.set_targets.iter())
                    .map(|t| format!("{}={}", t.name, t.value.as_deref().unwrap_or("?")))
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
            set_targets: None,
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
        ("set targets", &old.set_targets, &new.set_targets),
    ] {
        if let (Some(o), Some(n)) = (o, n)
            && !new.gates.is_empty()
        {
            // A `SET` target whose value two readings disagree on is unread (`name=?`): never
            // more permissive than either value.
            let lost: Vec<&String> = o
                .difference(n)
                .filter(|x| {
                    what != "set targets"
                        || !x
                            .split_once('=')
                            .is_some_and(|(name, _)| n.contains(&format!("{name}=?")))
                })
                .collect();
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
                if let Some(why) = read_only_proof::read_only_proof_refusal(&r.dialect, &r.sql) {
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
// ## m5-t26 (fix round 4, review 1 C-1, I-1, I-2, M-2; ruling R-M5-95): structural weakenings,
// each kind's shape tied to the old report, the reviewers' list, the allow-shape proof.

/// R-M5-95: who may approve a `relaxed.toml` row: Task 26's second independent reviewer, later
/// the PO and the gate's named second reviewers (each added here by its ruling).
const REVIEWERS: &[&str] = &["t26-review-2"];

/// The proleptic Gregorian date of `days` since 1970-01-01 (H. Hinnant's `civil_from_days`).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// Today's date (UTC).
fn today() -> (i64, u32, u32) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    civil(i64::try_from(secs / 86_400).unwrap_or(0))
}

/// A real calendar date `YYYY-MM-DD`.
fn calendar_date(s: &str) -> Option<(i64, u32, u32)> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = s[..4].parse().ok()?;
    let m: u32 = s[5..7].parse().ok()?;
    let d: u32 = s[8..].parse().ok()?;
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    (y >= 2026 && (1..=days).contains(&d)).then_some((y, m, d))
}

/// `approved <who> <YYYY-MM-DD>` (R-M5-95): `<who>` one of [`REVIEWERS`], the date a real one
/// that is not in the future.
fn approved(review: &str) -> bool {
    let Some(rest) = review.strip_prefix("approved ") else {
        return false;
    };
    let Some((who, date)) = rest.rsplit_once(' ') else {
        return false;
    };
    REVIEWERS.contains(&who) && calendar_date(date).is_some_and(|d| d <= today())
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

/// One way the new report is weaker than the old one, as `weaker` names it (parsed back from
/// its text: `relaxed.toml`'s `relaxes` are those texts).
#[derive(Debug, Clone, PartialEq)]
enum Weakening {
    Class(CoarseClass, CoarseClass),
    Effects(u64, u64),
    Flags(u64, u64),
    /// `<what> lost [..]`: `reasons`, `destructive`, `args`, `destructive targets`, `writes`,
    /// `set targets`.
    Lost(String, Vec<String>),
    Items(usize, usize),
    Gate(usize, GateClass, GateClass),
    Kind(usize, String, String),
    /// A decision cell (index into the 15) going from one rank to a lower one.
    Cell(usize, u8, u8),
    /// A decision cell's `Confirm` reasons no longer holding the old ones.
    Confirm(usize, BTreeSet<String>, BTreeSet<String>),
}

/// The strings of a `Debug` list or set of strings (`["a", "b"]`, `{"a"}`, `[]`).
fn debug_strings(s: &str) -> Option<Vec<String>> {
    let inner = s
        .strip_prefix('[')
        .and_then(|x| x.strip_suffix(']'))
        .or_else(|| s.strip_prefix('{').and_then(|x| x.strip_suffix('}')))?;
    let mut out = Vec::new();
    let mut chars = inner.chars().peekable();
    loop {
        while chars.next_if(|c| *c == ' ' || *c == ',').is_some() {}
        match chars.next() {
            None => return Some(out),
            Some('"') => {
                let mut cur = String::new();
                loop {
                    match chars.next()? {
                        '\\' => cur.push(chars.next()?),
                        '"' => break,
                        c => cur.push(c),
                    }
                }
                out.push(cur);
            }
            Some(_) => return None,
        }
    }
}

/// The index of a `Profile/Actor` cell name, in the golden's order.
fn cell_index(name: &str) -> Option<usize> {
    let (p, a) = name.split_once('/')?;
    let pi = golden::PROFILES
        .iter()
        .position(|x| format!("{x:?}") == p)?;
    let ai = golden::ACTORS.iter().position(|x| format!("{x:?}") == a)?;
    Some(pi * 3 + ai)
}

/// `w` (with or without its `live: `/`golden: ` prefix) as a [`Weakening`]; `None` when it is
/// not one `weaker` writes.
fn parse_weakening(w: &str) -> Option<Weakening> {
    let w = w
        .strip_prefix("live: ")
        .or_else(|| w.strip_prefix("golden: "))
        .unwrap_or(w);
    let pair = |rest: &str| -> Option<(String, String)> {
        let (a, b) = rest.split_once(" → ")?;
        Some((a.to_string(), b.to_string()))
    };
    let hex = |s: &str| u64::from_str_radix(s, 16).ok();
    if let Some(rest) = w.strip_prefix("class ") {
        let (a, b) = pair(rest)?;
        let class = |s: &str| {
            CoarseClass::ALL
                .iter()
                .copied()
                .find(|c| format!("{c:?}") == s)
        };
        return Some(Weakening::Class(class(&a)?, class(&b)?));
    }
    if let Some(rest) = w.strip_prefix("effects ") {
        let (a, b) = pair(rest)?;
        return Some(Weakening::Effects(hex(&a)?, hex(&b)?));
    }
    if let Some(rest) = w.strip_prefix("flags ") {
        let (a, b) = pair(rest)?;
        return Some(Weakening::Flags(hex(&a)?, hex(&b)?));
    }
    if let Some(rest) = w.strip_prefix("items ") {
        let (a, b) = pair(rest)?;
        return Some(Weakening::Items(a.parse().ok()?, b.parse().ok()?));
    }
    if let Some(rest) = w.strip_prefix("item ") {
        let (i, rest) = rest.split_once(' ')?;
        let i: usize = i.parse().ok()?;
        if let Some(g) = rest.strip_prefix("gate ") {
            let (a, b) = pair(g)?;
            let gate = |s: &str| {
                GateClass::ALL
                    .iter()
                    .copied()
                    .find(|c| format!("{c:?}") == s)
            };
            return Some(Weakening::Gate(i, gate(&a)?, gate(&b)?));
        }
        if let Some(k) = rest.strip_prefix("kind ") {
            let (a, b) = pair(k)?;
            return Some(Weakening::Kind(i, a, b));
        }
        return None;
    }
    for what in [
        "destructive targets",
        "set targets",
        "destructive",
        "reasons",
        "args",
        "writes",
    ] {
        if let Some(list) = w.strip_prefix(&format!("{what} lost ")) {
            return Some(Weakening::Lost(what.to_string(), debug_strings(list)?));
        }
    }
    let (cell, rest) = w.split_once(' ')?;
    let k = cell_index(cell)?;
    if let Some(sets) = rest.strip_prefix("confirm reasons ") {
        let (a, b) = pair(sets)?;
        let set = |s: &str| debug_strings(s).map(|v| v.into_iter().collect::<BTreeSet<_>>());
        return Some(Weakening::Confirm(k, set(&a)?, set(&b)?));
    }
    let (a, b) = pair(rest)?;
    Some(Weakening::Cell(k, a.parse().ok()?, b.parse().ok()?))
}

/// The doubt codes a `false_denial` may take away (the reasons a parser's failure gives).
const DOUBT_REASONS: [&str; 6] = [
    "ParseError",
    "ParserDisagreement",
    "EffectsUnknown",
    "LexError",
    "MultiStatement",
    "TooComplex",
];

/// The statement kinds a plain read has (`report::StmtKind`'s `Debug`, spaces removed; `Other`
/// is the kind of a statement no parser read).
const READ_KINDS: [&str; 7] = [
    "Select",
    "Show",
    "Values",
    "Table",
    "Explain{analyze:false}",
    "Pragma",
    "Other",
];

/// The reason codes a `reason_refined` row may take away: SAFE-07's destructive confirmation.
const SAFE07_REASONS: [&str; 1] = ["Destructive"];

const READ_BIT: u64 = 1;
/// `EffectSet::UNKNOWN`'s bit.
fn unknown_bit() -> u64 {
    u64::from(sql_safety::EffectSet::UNKNOWN.bits())
}

/// Why an admitted row's relaxation of a case is refused (empty: within its kind's shape).
/// `found` is every weakening the property names for the case, `old` the interim reference's
/// verdicts, `now` the switched report's and `plain` those of a plain read (`SELECT 1`) in the
/// case's context.
fn relaxation_errors(
    row: &RelaxedRow,
    found: &[String],
    old: &Verdicts,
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
    let mut parsed = Vec::new();
    for w in found {
        match parse_weakening(w) {
            Some(p) => parsed.push((w, p)),
            None => errors.push(format!(
                "{}: not a weakening the property names: {w}",
                row.id
            )),
        }
    }
    let code_of_arg = |a: &String| a.split('=').next().unwrap_or("").to_string();
    match row.kind.as_str() {
        // C-1: only an old report that denied by doubt, and only toward the plain read.
        "false_denial" => {
            let unknown = unknown_bit();
            let by_doubt = old.effects & !(READ_BIT | unknown) == 0
                && old.destructive.is_empty()
                && old.writes.as_ref().is_some_and(BTreeSet::is_empty)
                && old.kinds.iter().all(|k| READ_KINDS.contains(&k.as_str()));
            if !by_doubt {
                errors.push(format!(
                    "{}: a false_denial relaxes only a report that denied by doubt (old class \
                     {:?}, effects {:08x}, destructive {:?}, kinds {:?})",
                    row.id, old.class, old.effects, old.destructive, old.kinds
                ));
            }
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
            for (w, p) in &parsed {
                let ok = match p {
                    Weakening::Class(CoarseClass::Unknown, CoarseClass::Read) => true,
                    Weakening::Effects(o, n) => o & !n == unknown,
                    Weakening::Lost(what, list) if what == "reasons" => {
                        list.iter().all(|c| DOUBT_REASONS.contains(&c.as_str()))
                    }
                    Weakening::Lost(what, list) if what == "args" => list
                        .iter()
                        .all(|a| DOUBT_REASONS.contains(&code_of_arg(a).as_str())),
                    Weakening::Gate(_, GateClass::Unknown, GateClass::Read) => true,
                    Weakening::Kind(_, a, b) => {
                        READ_KINDS.contains(&a.as_str()) && READ_KINDS.contains(&b.as_str())
                    }
                    // The decisions the doubt's removal causes: the plain read's (checked
                    // above).
                    Weakening::Cell(..) | Weakening::Confirm(..) => true,
                    _ => false,
                };
                if !ok {
                    errors.push(format!(
                        "{}: a false_denial removes only doubt: {w}",
                        row.id
                    ));
                }
            }
        }
        // I-1, I-2: only SAFE-07's destructive patterns, their `Destructive` confirmation, and
        // the gate and decisions that follow from them.
        "reason_refined" => {
            let removed: Vec<sql_safety::DestructiveKind> = parsed
                .iter()
                .filter_map(|(_, p)| match p {
                    Weakening::Lost(what, list) if what == "destructive" => Some(list),
                    _ => None,
                })
                .flatten()
                .filter_map(|name| {
                    sql_safety::DestructiveKind::ALL
                        .iter()
                        .copied()
                        .find(|k| format!("{k:?}") == *name)
                })
                .collect();
            let ai_denied = removed.iter().any(|k| k.denied_for_ai());
            let removed_names: BTreeSet<String> =
                removed.iter().map(|k| format!("{k:?}")).collect();
            for (w, p) in &parsed {
                let ok = match p {
                    Weakening::Lost(what, _) if what == "destructive" => true,
                    // ## m5-t26 (fix round 5): a target goes only with its kind's removal; a
                    // pattern that stays but changes its target is a retarget.
                    Weakening::Lost(what, list) if what == "destructive targets" => {
                        list.iter().all(|t| {
                            t.split_once('@')
                                .is_some_and(|(k, _)| removed_names.contains(k))
                        })
                    }
                    Weakening::Lost(what, list) if what == "reasons" => {
                        list.iter().all(|c| SAFE07_REASONS.contains(&c.as_str()))
                    }
                    Weakening::Gate(_, GateClass::DdlDestructive, GateClass::DdlOther)
                    | Weakening::Gate(_, GateClass::DmlUnsafe, GateClass::Dml) => true,
                    Weakening::Confirm(_, o, n) => o
                        .difference(n)
                        .all(|c| SAFE07_REASONS.contains(&c.as_str())),
                    // Confirm → Allow: only when the old confirmation was SAFE-07's alone.
                    Weakening::Cell(k, 1, 0) => old.cells.get(*k).is_some_and(|(_, codes)| {
                        codes.iter().all(|c| SAFE07_REASONS.contains(&c.as_str()))
                    }),
                    // Deny → less: only an AI agent's, when a removed pattern is one AI is
                    // denied for.
                    Weakening::Cell(k, 2, _) => k % 3 == 1 && ai_denied,
                    _ => false,
                };
                if !ok {
                    errors.push(format!(
                        "{}: a reason_refined row removes only SAFE-07 patterns: {w}",
                        row.id
                    ));
                }
            }
            // ## m5-t26 (fix round 5): the patterns that stay keep their targets: the new
            // targets are a subset of the old. Unknown old targets (a golden row, after Task
            // 45) prove nothing: fail closed.
            match (&old.dest_targets, &now.dest_targets) {
                (Some(o), Some(n)) => {
                    for t in n.difference(o) {
                        errors.push(format!(
                            "{}: a reason_refined row retargets a destructive pattern: {t}",
                            row.id
                        ));
                    }
                }
                (_, n) if n.as_ref().is_none_or(|n| !n.is_empty()) => errors.push(format!(
                    "{}: a reason_refined row's old destructive targets are unknown",
                    row.id
                )),
                _ => {}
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
    golden::data_lines(&text)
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
                failures.extend(relaxation_errors(row, &found, &live, &now, &plain));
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
         [\"live: class Unknown → Read\"]\nsecond_review = \"approved t26-review-2 \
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
            good.replace("approved t26-review-2 2026-12-03", "lgtm"),
            "second_review",
        ),
        // ## m5-t26 (fix round 3): `pending` is refused, so only approved rows are honoured;
        // the approval names who and when.
        (
            good.replace("approved t26-review-2 2026-12-03", "pending"),
            "second_review",
        ),
        (
            good.replace("approved t26-review-2 2026-12-03", "approved 2026-12-03"),
            "second_review",
        ),
        (
            good.replace(
                "approved t26-review-2 2026-12-03",
                "approved t26-review-2 today",
            ),
            "second_review",
        ),
        // ## m5-t26 (fix round 4, R-M5-95): a listed reviewer, a real date not in the future.
        (
            good.replace(
                "approved t26-review-2 2026-12-03",
                "approved someone 2026-12-03",
            ),
            "second_review",
        ),
        (
            good.replace(
                "approved t26-review-2 2026-12-03",
                "approved t26-review-2 2026-02-30",
            ),
            "second_review",
        ),
        (
            good.replace(
                "approved t26-review-2 2026-12-03",
                "approved t26-review-2 2999-01-01",
            ),
            "second_review",
        ),
        (good.replace("po_list = true", "po_list = false"), "PO list"),
        (
            good.replace("relaxes = [\"live: class Unknown → Read\"]", "relaxes = []"),
            "names no relaxation",
        ),
        (
            good.replace("second_review = \"approved t26-review-2 2026-12-03\"\n", ""),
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

/// ## m5-t26 (fix round 3 and 4, review 1): the admission rule's other refusals. A
/// `false_denial` row's statement must be provable read-only by the Docker leg (an allow-shape
/// read with our lexer, fix round 4 M-2); a `reason_refined` row's proofs must name tests that
/// exist.
#[test]
fn relaxed_admission_refuses_what_the_proofs_cannot_carry() {
    for sql in [
        "SET @a = 1",
        "SELECT a FROM t INTO OUTFILE '/tmp/x'",
        "SELECT a FROM t INTO DUMPFILE '/tmp/x'",
        "SELECT a INTO @v FROM t",
        "COPY t TO STDOUT",
        "SELECT SLEEP(5)",
        "SELECT pg_sleep(5)",
        "SELECT GET_LOCK('a', 1)",
        "SELECT dblink_exec('c', 'x')",
        "CREATE TEMPORARY TABLE x AS SELECT 1",
        "SELECT * INTO TEMP x FROM t",
        "SELECT LOAD_FILE('/etc/passwd')",
        "SELECT pg_read_file('x')",
        "SELECT pg_read_binary_file('x')",
        // Fix round 4: the deny-list's holes.
        "SELECT @x := 1",
        "SELECT pg_terminate_backend(4242)",
        "SELECT lo_export(1, '/tmp/x')",
        "SELECT pg_sleep_for('1s')",
        "SELECT BENCHMARK(100000000, MD5('a'))",
        "SELECT pg_temp.count(1)",
        "ATTACH 'x' AS y",
        "PRAGMA foreign_keys = OFF",
        "SELECT 1 INTO /*c*/ OUTFILE '/tmp/x'",
        "SELECT 1; DELETE FROM t",
        "SELECT a FROM t /*!50000 , SLEEP(1) */",
    ] {
        let errors = admission_errors(&one_row_sql("read:mysql:1", sql));
        assert!(
            errors.iter().any(|e| e.contains("not provable read-only")),
            "{sql}: {errors:?}"
        );
    }
    // Fix round 5: a DML or routine word anywhere, a sequence pseudo-column, and a reading under
    // a server lexing mode (`NO_BACKSLASH_ESCAPES` ends the string at `\'`).
    for (dialect, sql) in [
        ("mysql", "WITH d AS (SELECT 1) DELETE FROM t"),
        ("mysql", "WITH d AS (SELECT 1) UPDATE t SET a = 1"),
        (
            "mysql",
            "SELECT a FROM t WHERE b IN (SELECT 1) UNION SELECT REPLACE INTO",
        ),
        ("mysql", "TABLE t UNION SELECT 1 FROM (DO 1) x"),
        (
            "pg",
            "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
        ),
        (
            "pg",
            "WITH d AS (INSERT INTO t VALUES (1) RETURNING *) SELECT * FROM d",
        ),
        (
            "pg",
            "WITH d AS (MERGE INTO t USING u ON true WHEN MATCHED THEN DELETE) SELECT 1",
        ),
        ("pg", "SELECT s.nextval FROM t"),
        ("mariadb", "SELECT s.nextval"),
        ("mariadb", "SELECT s.NEXTVAL, s.lastval"),
        ("mariadb", "SELECT `s`.`nextval`"),
        ("mariadb", "SELECT s.currval FROM dual"),
        ("mysql", "SELECT 'a\\' , SLEEP(1) -- '"),
        ("mariadb", "SELECT 'a\\' , SLEEP(1) -- '"),
        ("pg", "SELECT 'a\\' , pg_sleep(1) -- '"),
    ] {
        assert!(
            read_only_proof::read_only_proof_refusal(dialect, sql).is_some(),
            "{dialect}: {sql}"
        );
    }
    assert!(
        admission_errors(&one_row_sql(
            "read:mysql:1",
            "WITH d AS (SELECT 1) DELETE FROM t"
        ))
        .iter()
        .any(|e| e.contains("not provable read-only"))
    );
    for sql in [
        "SELECT a FROM t WHERE b = 1",
        "SELECT COUNT(*), MAX(a) FROM t GROUP BY b",
        "WITH c AS (SELECT a FROM t) SELECT a FROM c",
        "SHOW TABLES",
        "SELECT 'it''s' FROM t",
    ] {
        assert_eq!(
            read_only_proof::read_only_proof_refusal("mysql", sql),
            None,
            "{sql}"
        );
    }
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

/// A row for the shape checks: `kind` relaxing `relaxes` on `read:mysql:1`.
fn shape_row(kind: &str, relaxes: &[String]) -> RelaxedRow {
    let file: RelaxedFile = toml::from_str(&one_row("read:mysql:1")).unwrap();
    let mut row = file.row[0].clone();
    row.kind = kind.to_string();
    row.relaxes = relaxes.to_vec();
    row
}

fn mysql_verdicts(sql: &str, reference: bool) -> Verdicts {
    let c = ClassifyCtx::new(
        DialectCtx::new(DialectId::MySql, None),
        ClientFlavor::None,
        Expect::SingleStatement,
    );
    Verdicts::of(&if reference {
        classify_interim_reference(sql, &c)
    } else {
        classify(sql, &c)
    })
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// ## m5-t26 (fix round 3 and 4, review 1 C-1, I-1, I-2): a relaxation's shape is tied to its
/// kind and to the old report, every weakening is parsed structurally, and a `relaxes` entry no
/// case needs is refused.
#[test]
fn a_relaxation_keeps_its_kinds_shape() {
    let plain = mysql_verdicts("SELECT 1", false);
    // A false denial: the interim report denied a read by doubt (sqlparser refuses `MOD`).
    let doubt = mysql_verdicts("SELECT n FROM numbers WHERE n MOD 2 = 0", true);
    assert_eq!(doubt.class, CoarseClass::Unknown);
    let found = strings(&[
        "live: class Unknown → Read",
        "live: effects 80000001 → 00000001",
        "live: reasons lost [\"ParseError\"]",
        "live: item 0 gate Unknown → Read",
        "live: ReadOnly/Human 2 → 0",
    ]);
    let row = shape_row("false_denial", &found);
    assert_eq!(
        relaxation_errors(&row, &found, &doubt, &plain, &plain),
        Vec::<String>::new()
    );
    // It ends anything but the plain read: refused.
    let write = mysql_verdicts("INSERT INTO t VALUES (1)", false);
    assert!(
        relaxation_errors(&row, &found, &doubt, &write, &plain)
            .iter()
            .any(|e| e.contains("only to a plain read"))
    );
    // A doubt it may not take away (a lost `PrivilegeGrant`), an unparsable weakening, an
    // unadmitted one and an entry no case needs.
    let more = strings(&[
        "live: class Unknown → Read",
        "live: reasons lost [\"PrivilegeGrant\"]",
        "live: something else",
    ]);
    let errors = relaxation_errors(
        &shape_row("false_denial", &more[..2]),
        &more,
        &doubt,
        &plain,
        &plain,
    );
    for why in [
        "removes only doubt",
        "not a weakening the property names",
        "not admitted",
    ] {
        assert!(errors.iter().any(|e| e.contains(why)), "{why}: {errors:?}");
    }
    let mut extra = row.clone();
    extra
        .relaxes
        .push("golden: class Unknown → Read".to_string());
    assert!(
        relaxation_errors(&extra, &found, &doubt, &plain, &plain)
            .iter()
            .any(|e| e.contains("no case needs"))
    );
    // `reason_refined`: SAFE-07's patterns, their `Destructive` confirmation, the gate drop
    // they cause and the cells that confirmed for them only.
    let delete = mysql_verdicts("DELETE FROM t", true);
    let refined = strings(&[
        "live: destructive lost [\"NoWhere\"]",
        "live: destructive targets lost [\"NoWhere@t\"]",
        "live: reasons lost [\"Destructive\"]",
        "live: item 0 gate DmlUnsafe → Dml",
        "live: Admin/AiAgent 2 → 0",
    ]);
    let row = shape_row("reason_refined", &refined);
    assert_eq!(
        relaxation_errors(&row, &refined, &delete, &plain, &plain),
        Vec::<String>::new()
    );
    for w in [
        "live: class Write → Read",
        "live: effects 00000002 → 00000001",
        "live: reasons lost [\"WriteData\"]",
        "live: writes lost [\"t\"]",
        "live: set targets lost [\"x=1\"]",
        "live: args lost [\"FnUnknown=01234567\"]",
        "live: item 0 gate Admin → Read",
        "live: item 0 gate DdlDestructive → Read",
        // A human's denial is never a SAFE-07 refinement's to lift.
        "live: ReadOnly/Human 2 → 0",
        "live: ReadWriteDml/Human confirm reasons {\"SessionState\"} → {}",
    ] {
        let mut found = refined.clone();
        found.push(w.to_string());
        let row = shape_row("reason_refined", &found);
        assert!(
            relaxation_errors(&row, &found, &delete, &plain, &plain)
                .iter()
                .any(|e| e.contains("removes only SAFE-07")),
            "{w}"
        );
    }
}

/// ## m5-t26 (fix round 5): a `reason_refined` row never retargets a destructive pattern: a lost
/// target goes only with its kind, and the targets that stay are a subset of the old ones.
#[test]
fn a_reason_refined_row_never_retargets_a_destructive_pattern() {
    let delete = mysql_verdicts("DELETE FROM t", true);
    assert_eq!(
        delete.dest_targets,
        Some(BTreeSet::from(["NoWhere@t".to_string()]))
    );
    // `NoWhere@t` → `NoWhere@u`: the kind stays, its target moves.
    let mut moved = delete.clone();
    moved.dest_targets = Some(BTreeSet::from(["NoWhere@u".to_string()]));
    let found = strings(&["live: destructive targets lost [\"NoWhere@t\"]"]);
    let errors = relaxation_errors(
        &shape_row("reason_refined", &found),
        &found,
        &delete,
        &moved,
        &moved,
    );
    for why in [
        "removes only SAFE-07 patterns: live: destructive targets lost",
        "retargets a destructive pattern: NoWhere@u",
    ] {
        assert!(errors.iter().any(|e| e.contains(why)), "{why}: {errors:?}");
    }
    // A target added beside the old one: nothing is lost, the new one is still refused.
    let mut added = delete.clone();
    added.dest_targets = Some(BTreeSet::from([
        "NoWhere@t".to_string(),
        "NoWhere@u".to_string(),
    ]));
    let errors = relaxation_errors(
        &shape_row("reason_refined", &[]),
        &[],
        &delete,
        &added,
        &added,
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("retargets a destructive pattern: NoWhere@u")),
        "{errors:?}"
    );
    // Old targets unknown (a golden row) while a pattern stays: fail closed.
    let mut golden_old = delete.clone();
    golden_old.dest_targets = None;
    let errors = relaxation_errors(
        &shape_row("reason_refined", &[]),
        &[],
        &golden_old,
        &delete,
        &delete,
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("old destructive targets are unknown")),
        "{errors:?}"
    );
    // The kind removed with its target: admitted (the plain read keeps no target).
    let plain = mysql_verdicts("SELECT 1", false);
    let found = strings(&[
        "live: destructive lost [\"NoWhere\"]",
        "live: destructive targets lost [\"NoWhere@t\"]",
    ]);
    assert_eq!(
        relaxation_errors(
            &shape_row("reason_refined", &found),
            &found,
            &delete,
            &plain,
            &plain
        ),
        Vec::<String>::new()
    );
}

/// ## m5-t26 (fix round 4): reviewer 1's round-3 probes, adopted as negative tests: each now
/// meets an admission error (they were admitted on `f0474280`).
#[test]
fn review1_round3_probes_are_refused() {
    let plain = mysql_verdicts("SELECT 1", false);
    let set = mysql_verdicts("SET autocommit = 1", false);
    // (a) reason_refined: a pure cell relaxation (Deny → Allow on read-only), nothing SAFE-07.
    let found = strings(&[
        "live: ReadOnly/Human 2 → 0",
        "golden: ReadOnly/AiAgent 2 → 0",
        "live: ReadWriteDml/Human confirm reasons {\"SessionState\"} → {}",
    ]);
    let row = shape_row("reason_refined", &found);
    assert!(!relaxation_errors(&row, &found, &set, &set, &plain).is_empty());
    // (a2) reason_refined: a gate drop Admin → Read and a slash-named write.
    let found = strings(&[
        "live: item 0 gate Admin → Read",
        "live: writes lost [\"a/b\"]",
    ]);
    let row = shape_row("reason_refined", &found);
    assert!(!relaxation_errors(&row, &found, &set, &set, &plain).is_empty());
    // (b) false_denial of a report that knew it was a write.
    let delete = mysql_verdicts("DELETE FROM t", true);
    let found = strings(&[
        "live: class Write → Read",
        "live: effects 00000003 → 00000001",
        "live: destructive lost [\"NoWhere\"]",
        "live: writes lost [\"t\"]",
        "live: item 0 kind Delete → Select",
        "live: ReadOnly/Human 2 → 0",
    ]);
    let row = shape_row("false_denial", &found);
    let errors = relaxation_errors(&row, &found, &delete, &plain, &plain);
    assert!(
        errors.iter().any(|e| e.contains("denied by doubt")),
        "{errors:?}"
    );
    // (c) approvals.
    for s in [
        "approved x 9999-99-99",
        "approved me 2026-12-03",
        "approved  pending 0000-00-00",
    ] {
        assert!(!approved(s), "{s}");
    }
    assert!(approved("approved t26-review-2 2026-12-03"));
    // (d) the proof's former holes.
    for s in [
        "SELECT @x := 1",
        "SELECT pg_terminate_backend(4242)",
        "SELECT pg_cancel_backend(4242)",
        "SELECT lo_export(1, '/tmp/x')",
        "CREATE TABLE pg_temp.x (a int)",
        "SELECT BENCHMARK(100000000, MD5('a'))",
        "SELECT pg_reload_conf()",
        "ATTACH 'x' AS y",
        "PRAGMA foreign_keys = OFF",
        "SELECT RELEASE_ALL_LOCKS()",
        "SELECT pg_advisory_lock(1)",
        "SELECT nextval('s')",
        "SELECT NEXT VALUE FOR s",
        "DO 1",
        "SELECT * FROM t FOR UPDATE",
        "SELECT 1 INTO @ x",
        "SELECT 1 INTO /*c*/ OUTFILE '/tmp/x'",
        "SELECT 1 INTO`OUTFILE`",
        "COPY (SELECT 1) TO PROGRAM 'id'",
        "SELECT pg_sleep_for('1s')",
    ] {
        for d in ["mysql", "pg", "sqlite"] {
            assert!(
                read_only_proof::read_only_proof_refusal(d, s).is_some(),
                "{d} {s}"
            );
        }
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

/// The fuzz target's check (`classify_switch_monotone`) on one text: every dialect of the own
/// plan, one statement and a script, the lexing modes unknown and known. The failures, empty
/// when the switched report holds the interim reference's whole report.
fn fuzz_check(text: &str) -> Vec<String> {
    fuzz_check_in(
        text,
        &[DialectId::MySql, DialectId::MariaDb, DialectId::Sqlite],
    )
}

/// [`fuzz_check`] on `dialects` only.
fn fuzz_check_in(text: &str, dialects: &[DialectId]) -> Vec<String> {
    let mut failures = Vec::new();
    for &d in dialects {
        for expect in [Expect::SingleStatement, Expect::Script] {
            let unknown = ClassifyCtx::new(DialectCtx::new(d, None), ClientFlavor::None, expect);
            let known = unknown.clone().with_known_modes(LexModes::default_for(d));
            for (modes, c) in [("unknown", unknown), ("known", known)] {
                let new = classify(text, &c);
                let old = classify_interim_reference(text, &c);
                let at = format!("{d:?} {expect:?} modes {modes}");
                if new.request_class < old.request_class {
                    failures.push(format!(
                        "{at}: class {:?} → {:?}",
                        old.request_class, new.request_class
                    ));
                }
                if !new.request_effects.contains(old.request_effects) {
                    failures.push(format!(
                        "{at}: effects {:?} → {:?} (new: {} items, pre-decision {:?})",
                        old.request_effects,
                        new.request_effects,
                        new.items.len(),
                        new.pre_decision
                            .iter()
                            .flatten()
                            .map(|r| r.code)
                            .collect::<Vec<_>>()
                    ));
                }
                if !new.flags.contains(old.flags) {
                    failures.push(format!("{at}: flags {:?} → {:?}", old.flags, new.flags));
                }
                let (oc, nc) = (golden::reason_codes(&old), golden::reason_codes(&new));
                let lost: Vec<&String> = oc.difference(&nc).collect();
                if !lost.is_empty() {
                    failures.push(format!("{at}: reasons lost {lost:?}"));
                }
                for p in golden::PROFILES {
                    for a in golden::ACTORS {
                        let rank = |v: Verdict| match v {
                            Verdict::Allow => 0,
                            Verdict::Confirm(_) => 1,
                            Verdict::Deny(_) => 2,
                        };
                        if rank(decide(&new, p, a).verdict) < rank(decide(&old, p, a).verdict) {
                            failures.push(format!("{at}: {p:?}/{a:?} weaker"));
                        }
                    }
                }
            }
        }
    }
    failures
}

/// ## m5-t26 (CI 47230034461, the nightly `classify_switch_monotone` crash): a statement our
/// Strict parser refuses (`"lower"` is a string under MySQL's default modes, so `CALL
/// 'lower'(1)` is no statement) still carries the second opinion's and the pre-scan's evidence:
/// the switched report holds the interim one whole, in every reading, as one statement and in a
/// script.
#[test]
fn an_own_parse_failure_keeps_the_union() {
    let mut failures = Vec::new();
    for text in [
        "CALL \"lower\"(1); SELECT 1",
        "CALL \"lower\"(1)",
        "SELECT 1; CALL \"lower\"(1)",
        // Siblings: the other pre-decisions after a reading. A refused statement before a
        // character-set change and around one; a token disagreement (`ParserDisagreement`); our
        // Strict limits (`TooComplex`) and the statement bounds of fix round 6 in a script; a
        // `"` that only one lexing reading makes an identifier.
        "CALL \"lower\"(1); SET NAMES gbk; SELECT 1",
        "SET NAMES gbk; CALL \"lower\"(1)",
        "SELECT 'a\\' , SLEEP(1) -- '; SELECT 1",
        "CALL \"lower\"(1); SELECT 'a\\' , SLEEP(1) -- '",
        "DELETE FROM \"t\"; SELECT 1",
        "SELECT \"a\" FROM t; CALL \"p\"(1); SELECT 2",
        "CALL \"lower\"(1); SELECT 1 FROM t0 JOIN t1 JOIN t2",
        "PREPARE s FROM 'SELECT 1'; CALL \"lower\"(1)",
        // CI review I-1: the base reading pre-decided after its read, the `ANSI_QUOTES`
        // reading's evidence (`"get_lock"` and `"sleep"` are calls there) must join it.
        "CALL \"lower\"(1); SELECT \"get_lock\"('a', 1)",
        "CALL \"lower\"(1); SELECT \"sleep\"(1)",
        "CALL \"p\"(1); SELECT \"sleep\"(1)",
        "CALL \"p\"(1); SELECT \"get_lock\"('a', 1)",
        "DELETE FROM \"t\"; SELECT \"sleep\"(1)",
        "CALL \"lower\"(1); SELECT * FROM \"t\" FOR UPDATE",
        "SELECT \"sleep\"(1); CALL \"lower\"(1); SELECT \"get_lock\"('a', 1)",
    ] {
        failures.extend(
            fuzz_check(text)
                .into_iter()
                .map(|f| format!("{text:?} {f}")),
        );
    }
    let joins: String = (1..=MAX_JOIN_CHAIN + 1)
        .map(|i| format!(" JOIN t{i}"))
        .collect();
    for text in [
        format!("CALL \"lower\"(1); SELECT * FROM t0{joins}"),
        format!("SELECT * FROM t0{joins}; CALL \"lower\"(1)"),
        format!("SELECT 1{}; CALL \"lower\"(1)", " + 1".repeat(1_100)),
        format!(
            "CALL \"lower\"(1); SELECT {}1{}",
            "(".repeat(300),
            ")".repeat(300)
        ),
    ] {
        failures.extend(
            fuzz_check(&text)
                .into_iter()
                .map(|f| format!("{:?}… {f}", &text[..40])),
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ## m5-t26 (CI 47230034461): the same union, swept over every golden case of the own plan's
/// dialects as a script with a plain read before and after it (an item-level pre-decision, such
/// as a refused statement before a later one, is what a lone statement never meets).
#[test]
fn scripts_of_golden_cases_keep_the_union() {
    golden_script_sweep(&["SELECT 1"]);
}

/// ## m5-t26 (CI review I-1): the sweep with neighbours that are no plain read: one our
/// Strict parser refuses (`CALL "lower"(1)`: the script is pre-decided after its read) and
/// calls the `ANSI_QUOTES` reading reads differently, so the readings' evidence must unite
/// after a pre-decision too.
#[test]
fn scripts_of_golden_cases_with_refused_neighbours_keep_the_union() {
    golden_script_sweep(&["CALL \"lower\"(1)", "SELECT \"sleep\"(1)"]);
}

/// Every golden case of the own plan's dialects in a script before and after each of
/// `neighbours`, modes unknown and known: the switched report holds the interim one.
fn golden_script_sweep(neighbours: &[&str]) {
    let mut failures = Vec::new();
    let mut n = 0;
    for case in golden::cases() {
        let d = case.ctx.dialect.id;
        if !matches!(d, DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite) {
            continue;
        }
        let texts = neighbours.iter().flat_map(|nb| {
            [
                format!("{};\n{nb}", case.sql),
                format!("{nb};\n{}", case.sql),
            ]
        });
        for text in texts {
            n += 1;
            for expect_known in [false, true] {
                let mut c =
                    ClassifyCtx::new(DialectCtx::new(d, None), ClientFlavor::None, Expect::Script);
                if expect_known {
                    c = c.with_known_modes(LexModes::default_for(d));
                }
                let new = classify(&text, &c);
                let old = classify_interim_reference(&text, &c);
                let (oc, nc) = (golden::reason_codes(&old), golden::reason_codes(&new));
                if new.request_class < old.request_class
                    || !new.request_effects.contains(old.request_effects)
                    || !new.flags.contains(old.flags)
                    || !oc.is_subset(&nc)
                {
                    failures.push(format!(
                        "{} {d:?} known={expect_known}: effects {:?} → {:?}, reasons lost {:?}",
                        case.id,
                        old.request_effects,
                        new.request_effects,
                        oc.difference(&nc).collect::<Vec<_>>()
                    ));
                }
            }
        }
    }
    assert!(n >= 5_000, "{n}");
    assert!(
        failures.is_empty(),
        "{} of {n}:\n{}",
        failures.len(),
        failures
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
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

// ## m5-t26 (R-M5-96)
/// The pinned rows the switch denies correctly although the interim path's effects were reads:
/// dynamic SQL (MariaDB `EXECUTE IMMEDIATE`, whose statement is a string no parser reads) and
/// DDL (`CREATE SERVER`). Side `interim_wrong`: R-M5-94's read gate does not count them.
const INTERIM_WRONG: [(&str, &str); 4] = [
    (
        "t20:mariadb:c3d1d01afa4c93f4",
        "R-M5-96: dynamic SQL / DDL; the switch's denial is correct",
    ),
    (
        "t20:mariadb:9c2648c0baa9d665",
        "R-M5-96: dynamic SQL / DDL; the switch's denial is correct",
    ),
    (
        "t20:mysql:c380c24c2a5af64e",
        "R-M5-96: dynamic SQL / DDL; the switch's denial is correct",
    ),
    (
        "t20:mariadb:c380c24c2a5af64e",
        "R-M5-96: dynamic SQL / DDL; the switch's denial is correct",
    ),
];

/// R-M5-96: each `interim_wrong` row is `EXECUTE IMMEDIATE` or `CREATE SERVER`, and the switch
/// denies it in all 15 cells. Prints the interim reference's 15 decisions (`HV-FACT`, the
/// ruling's evidence of what the interim path allowed).
#[test]
fn interim_wrong_rows_are_dynamic_sql_or_ddl_and_denied() {
    let cases: BTreeMap<String, golden::Case> = golden::cases()
        .into_iter()
        .map(|c| (c.id.clone(), c))
        .collect();
    for (id, evidence) in INTERIM_WRONG {
        assert!(evidence.starts_with("R-M5-96: "), "{id}");
        let c = cases
            .get(id)
            .unwrap_or_else(|| panic!("{id}: no such case"));
        let upper = c.sql.to_ascii_uppercase();
        assert!(
            upper.starts_with("EXECUTE IMMEDIATE ") || upper.starts_with("CREATE SERVER "),
            "{id}: {}",
            c.sql
        );
        let new = classify(&c.sql, &c.ctx);
        let old = classify_interim_reference(&c.sql, &c.ctx);
        let mut cells = Vec::new();
        for p in golden::PROFILES {
            for a in golden::ACTORS {
                assert!(
                    matches!(decide(&new, p, a).verdict, Verdict::Deny(_)),
                    "{id}: {p:?}/{a:?}"
                );
                let v = match decide(&old, p, a).verdict {
                    Verdict::Allow => "A".to_string(),
                    Verdict::Confirm(r) => format!(
                        "C:{}",
                        r.iter()
                            .map(|x| format!("{:?}", x.code))
                            .collect::<Vec<_>>()
                            .join("+")
                    ),
                    Verdict::Deny(_) => "D".to_string(),
                };
                cells.push(format!("{p:?}/{a:?}={v}"));
            }
        }
        println!(
            "HV-FACT t26 R-M5-96 {id} {:?} {:?}: interim {:?} {}",
            c.ctx.dialect.id,
            c.sql,
            old.request_class,
            cells.join(" ")
        );
    }
}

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
/// fix round 3, R-M5-94; fix round 4: by the old effects) is `read` where the interim report's
/// effects are reads alone (its `UNKNOWN` doubt aside: a plain read the switch now denies),
/// `write` otherwise (a write, DDL or admin statement whose confirmation the switch turns into a
/// denial).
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
            // ## m5-t26 (fix round 4): labelled by the old effects (read, and the interim's
            // doubt), not by its read-only decision.
            let known = old_report
                .request_effects
                .difference(sql_safety::EffectSet::UNKNOWN);
            let read = known.difference(sql_safety::EffectSet::READ).is_empty();
            // ## m5-t26 (R-M5-96): a denial the ruling found correct, whatever the interim
            // report read.
            let side = if INTERIM_WRONG.iter().any(|(id, _)| *id == case.id) {
                "interim_wrong"
            } else if read {
                "read"
            } else {
                "write"
            };
            live.insert(format!(
                "{}\t{:016x}\t{:?}\t{side}",
                case.id,
                golden::fnv1a(&case.sql),
                case.ctx.dialect.id,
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
             text, dialect, side (`read`: the interim report's effects are reads alone, its \
             doubt aside; `write`: any other effect; `interim_wrong`: R-M5-96, a denial the \
             ruling found correct, `INTERIM_WRONG`). A grammar fix removes rows; none is ever \
             added.\n",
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
/// Task 16d closed the read rows of `switch_false_denials.tsv`; R-M5-96's `interim_wrong` rows
/// are no read). ## m5-t26: live since Task 16d merged into this branch.
#[test]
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
        // ## m5-t26 (fix round 4)
        "pg_backend_hooks",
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

/// Task 16c's grammar reads every form above (## m5-t26: live since Task 16c and Task 16d
/// merged into this branch; the two tests above check the walk on every form, none pending).
#[test]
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
