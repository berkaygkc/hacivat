//! The M5 perf gates' shared pieces (Task 43): the `HACIVAT_PERF=1` switch, percentiles, the
//! `bench-ide: {json}` result line `cargo xtask bench-ide` collects, the seed-schema statement
//! generator (P1's 1 MB file: mixed DQL/DML/DDL per dialect) and the 160k-column catalog.
//!
//! Every perf test is `#[ignore = "perf"]`, begins with `if !perf_enabled() { return; }` and
//! runs in `--release` (`cargo xtask bench-ide`). A test prints one result line per measure and
//! asserts its budget after printing, so a missed budget still leaves its number in the output.

use std::fmt::Write as _;
use std::time::Duration;

use sql_dialect::DialectId;

/// Whether perf tests run: `HACIVAT_PERF=1` exactly (the rule of `hacivat_testkit::perf_enabled`,
/// which the SQL crates cannot reach).
pub fn perf_enabled() -> bool {
    std::env::var("HACIVAT_PERF").as_deref() == Ok("1")
}

/// The prefix of a result line (`xtask/src/bench_ide.rs` reads it).
pub const PREFIX: &str = "bench-ide: ";

/// Best, percentiles and worst of a sample, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    pub n: usize,
    pub best: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

impl Stats {
    /// The statistics of `times` (sorted in place). Panics on an empty sample.
    pub fn of(times: &mut [Duration]) -> Stats {
        assert!(!times.is_empty(), "an empty sample");
        times.sort_unstable();
        let n = times.len();
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        let at = |q: usize| ms(times[((n * q).div_ceil(100)).saturating_sub(1).min(n - 1)]);
        Stats {
            n,
            best: ms(times[0]),
            p50: at(50),
            p95: at(95),
            p99: at(99),
            max: ms(times[n - 1]),
        }
    }

    /// The statistic a budget names (`"best"`, `"p50"`, `"p95"`, `"p99"`, `"max"`).
    pub fn get(&self, stat: &str) -> f64 {
        match stat {
            "best" => self.best,
            "p50" => self.p50,
            "p95" => self.p95,
            "p99" => self.p99,
            "max" => self.max,
            other => panic!("unknown statistic {other:?}"),
        }
    }
}

/// A budget: the statistic it reads and its bound in milliseconds (inclusive).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Budget {
    pub stat: &'static str,
    pub ms: f64,
}

/// One measure's result line. `id` is the plan's row (`P1` … `P13`), `name` the test's measure,
/// `budget` `None` for a reported figure. `extra` is a JSON object body without braces (`""` or
/// `"\"bytes\":1048576"`). Returns whether the budget holds (always `true` without one).
pub fn emit(id: &str, name: &str, s: &Stats, budget: Option<Budget>, extra: &str) -> bool {
    let pass = budget.is_none_or(|b| s.get(b.stat) <= b.ms);
    let mut line = format!(
        "{PREFIX}{{\"id\":\"{id}\",\"name\":\"{name}\",\"n\":{},\"best_ms\":{:.4},\"p50_ms\":{:.4},\"p95_ms\":{:.4},\"p99_ms\":{:.4},\"max_ms\":{:.4}",
        s.n, s.best, s.p50, s.p95, s.p99, s.max
    );
    match budget {
        Some(b) => {
            let _ = write!(
                line,
                ",\"stat\":\"{}\",\"budget_ms\":{:.4},\"pass\":{pass}",
                b.stat, b.ms
            );
        }
        None => line.push_str(",\"stat\":null,\"budget_ms\":null,\"pass\":true"),
    }
    if !extra.is_empty() {
        line.push(',');
        line.push_str(extra);
    }
    line.push('}');
    println!("{line}");
    pass
}

/// A figure that is not a timing (bytes, MB/s): one result line with `value` in `unit`, judged
/// `value <= max` when a bound is given.
pub fn emit_value(id: &str, name: &str, value: f64, unit: &str, max: Option<f64>, extra: &str) -> bool {
    let pass = max.is_none_or(|m| value <= m);
    let bound = max.map_or("null".to_string(), |m| format!("{m:.4}"));
    let extra = if extra.is_empty() {
        String::new()
    } else {
        format!(",{extra}")
    };
    println!(
        "{PREFIX}{{\"id\":\"{id}\",\"name\":\"{name}\",\"value\":{value:.4},\"unit\":\"{unit}\",\"max\":{bound},\"pass\":{pass}{extra}}}"
    );
    pass
}

/// SplitMix64: a fixed, portable sequence (the gen-sql fixture's generator).
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A value in `0..n` (`n > 0`).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }

    pub fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

/// The seed schema the generator writes against (and [`catalog_json`] lists): table, columns.
pub const SEED_TABLES: &[(&str, &[&str])] = &[
    (
        "customers",
        &["id", "full_name", "email", "city", "segment", "created_at"],
    ),
    (
        "orders",
        &["id", "customer_id", "status", "total", "ordered_at"],
    ),
    (
        "order_items",
        &["id", "order_id", "product_id", "qty", "line_total"],
    ),
    ("products", &["id", "sku", "name", "price", "category"]),
];

/// A generated document and the identifiers in it a completion request may land in.
#[derive(Debug, Clone)]
pub struct Workload {
    pub text: String,
    /// `(start, len)` of every table or column name the generator wrote (byte offsets).
    pub idents: Vec<(usize, usize)>,
    pub statements: usize,
}

struct Out {
    text: String,
    idents: Vec<(usize, usize)>,
}

impl Out {
    fn s(&mut self, s: &str) {
        self.text.push_str(s);
    }

    /// An identifier the requests may land in.
    fn id(&mut self, name: &str) {
        self.idents.push((self.text.len(), name.len()));
        self.text.push_str(name);
    }
}

const CITIES: &[&str] = &["İstanbul", "Iğdır", "Şanlıurfa", "Çanakkale", "Muğla"];
const STATUSES: &[&str] = &["paid", "pending", "shipped", "cancelled"];

/// Mixed DQL/DML/DDL over the seed schema, in `dialect`'s spelling, until the text holds at least
/// `bytes` bytes (whole statements, each ending `;\n`). Deterministic for a seed.
pub fn seed_workload(dialect: DialectId, bytes: usize, seed: u64) -> Workload {
    let mut r = Rng::new(seed);
    let mut o = Out {
        text: String::with_capacity(bytes + 4096),
        idents: Vec::new(),
    };
    let mut n = 0usize;
    let (now, interval) = match dialect {
        DialectId::Sqlite => ("CURRENT_TIMESTAMP", None),
        DialectId::MySql | DialectId::MariaDb => ("NOW()", Some("INTERVAL 7 DAY")),
        _ => ("now()", Some("interval '7 days'")),
    };
    while o.text.len() < bytes {
        let k = r.below(10);
        match k {
            0..=3 => {
                // A join query.
                o.s("SELECT c.");
                o.id("full_name");
                o.s(", c.");
                o.id("city");
                o.s(", count(o.");
                o.id("id");
                o.s(") AS n, sum(oi.");
                o.id("line_total");
                o.s(") AS revenue\nFROM ");
                o.id("customers");
                o.s(" c\nJOIN ");
                o.id("orders");
                o.s(" o ON o.");
                o.id("customer_id");
                o.s(" = c.");
                o.id("id");
                o.s("\nJOIN ");
                o.id("order_items");
                o.s(" oi ON oi.");
                o.id("order_id");
                o.s(" = o.");
                o.id("id");
                o.s("\nWHERE o.");
                o.id("status");
                let _ = write!(o.text, " = '{}' AND c.", r.pick(STATUSES));
                o.id("city");
                let _ = write!(o.text, " <> '{}'", r.pick(CITIES));
                if let Some(iv) = interval {
                    o.s(" AND o.");
                    o.id("ordered_at");
                    let _ = write!(o.text, " > {now} - {iv}");
                }
                o.s("\nGROUP BY c.");
                o.id("full_name");
                o.s(", c.");
                o.id("city");
                let _ = writeln!(o.text, "\nORDER BY revenue DESC\nLIMIT {};", 10 + r.below(90));
            }
            4 => {
                o.s("INSERT INTO ");
                o.id("customers");
                o.s(" (");
                o.id("full_name");
                o.s(", ");
                o.id("city");
                o.s(", ");
                o.id("segment");
                let _ = writeln!(
                    o.text,
                    ") VALUES ('Ayşe {}', '{}', 'retail');",
                    r.below(100_000),
                    r.pick(CITIES)
                );
            }
            5 => {
                o.s("UPDATE ");
                o.id("orders");
                o.s(" SET ");
                o.id("status");
                o.s(" = 'cancelled' WHERE ");
                o.id("customer_id");
                let _ = writeln!(o.text, " = {} AND ", r.below(1_000_000));
                o.id("total");
                let _ = writeln!(o.text, " < {};", r.below(500));
            }
            6 => {
                o.s("DELETE FROM ");
                o.id("order_items");
                o.s(" WHERE ");
                o.id("qty");
                o.s(" = 0 AND ");
                o.id("order_id");
                let _ = writeln!(o.text, " > {};", r.below(1_000_000));
            }
            7 => {
                let t = n;
                let _ = write!(o.text, "CREATE TABLE IF NOT EXISTS tmp_{t} (\n    ");
                o.id("id");
                o.s(" INTEGER PRIMARY KEY,\n    ");
                o.id("note");
                o.s(" VARCHAR(200),\n    ");
                o.id("amount");
                o.s(" DECIMAL(12, 2)\n);\n");
                let _ = write!(o.text, "CREATE INDEX tmp_{t}_amount ON tmp_{t} (");
                o.id("amount");
                o.s(");\n");
                n += 1;
            }
            8 => {
                o.s("SELECT p.");
                o.id("sku");
                o.s(", p.");
                o.id("name");
                o.s(", p.");
                o.id("price");
                o.s("\nFROM ");
                o.id("products");
                o.s(" p\nWHERE p.");
                o.id("category");
                o.s(" IN (SELECT DISTINCT p2.");
                o.id("category");
                o.s(" FROM ");
                o.id("products");
                let _ = writeln!(o.text, " p2 WHERE p2.price > {})\nORDER BY p.price;", r.below(900));
            }
            _ => {
                o.s("-- a note between statements\nSELECT ");
                o.id("email");
                o.s(" FROM ");
                o.id("customers");
                o.s(" WHERE ");
                o.id("id");
                let _ = writeln!(o.text, " = {};", r.below(1_000_000));
            }
        }
        n += 1;
    }
    let statements = o.text.matches(";\n").count();
    Workload {
        text: o.text,
        idents: o.idents,
        statements,
    }
}

/// The catalog P1 completes against: the seed tables plus `tables` × `cols` wide relations
/// (16,000 × 10 = 160,000 columns, the HV-MODEL-03 scale), in `dialect`'s JSON fixture form
/// (`sql_catalog::MemCatalog::from_json`).
pub fn catalog_json(dialect: DialectId, tables: usize, cols: usize) -> String {
    let (name, schema, path) = match dialect {
        DialectId::MySql => ("mysql", "app", "\"search_path\":[\"app\"],"),
        DialectId::MariaDb => ("mariadb", "app", "\"search_path\":[\"app\"],"),
        DialectId::Sqlite => ("sqlite", "main", "\"search_path\":[\"main\"],"),
        _ => ("postgres", "public", "\"search_path\":[\"public\"],"),
    };
    let mut s = format!(
        "{{\"dialect\":\"{name}\",\"encoding\":\"UTF8\",\"databases\":[\"{schema}\"],{path}\"schemas\":[{{\"name\":\"{schema}\",\"relations\":["
    );
    let mut first = true;
    let mut sep = |s: &mut String| {
        if !first {
            s.push(',');
        }
        first = false;
    };
    for (t, columns) in SEED_TABLES {
        sep(&mut s);
        let _ = write!(s, "{{\"name\":\"{t}\",\"columns\":[");
        for (i, c) in columns.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let pk = if *c == "id" { ",\"pk\":true" } else { "" };
            let _ = write!(s, "{{\"name\":\"{c}\",\"type\":\"int\"{pk}}}");
        }
        s.push_str("]}");
    }
    for t in 0..tables {
        sep(&mut s);
        let _ = write!(s, "{{\"name\":\"t{t}\",\"columns\":[");
        for c in 0..cols {
            if c > 0 {
                s.push(',');
            }
            match c {
                0 => s.push_str("{\"name\":\"id\",\"type\":\"int\",\"pk\":true}"),
                1 => {
                    let _ = write!(s, "{{\"name\":\"t{}_id\",\"type\":\"int\"}}", (t + 1) % tables);
                }
                _ => {
                    let _ = write!(s, "{{\"name\":\"c{c}_of_{t}\",\"type\":\"int\"}}");
                }
            }
        }
        s.push_str("]}");
    }
    s.push_str("]}]}");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_read_nearest_rank_percentiles() {
        let mut t: Vec<Duration> = (1..=100).rev().map(Duration::from_millis).collect();
        let s = Stats::of(&mut t);
        assert_eq!((s.n, s.best, s.p50, s.p95, s.p99, s.max), (100, 1.0, 50.0, 95.0, 99.0, 100.0));
        let mut one = vec![Duration::from_millis(7)];
        assert_eq!(Stats::of(&mut one).p95, 7.0);
    }

    #[test]
    fn workloads_are_whole_statements_with_identifiers_in_place() {
        for d in [DialectId::Postgres, DialectId::MySql, DialectId::Sqlite] {
            let w = seed_workload(d, 64 * 1024, 7);
            assert!(w.text.len() >= 64 * 1024);
            assert!(w.text.ends_with(";\n"), "{d:?}");
            assert!(w.statements > 100);
            for &(at, len) in &w.idents {
                let word = &w.text[at..at + len];
                assert!(word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'), "{word:?}");
            }
            // Deterministic.
            assert_eq!(seed_workload(d, 64 * 1024, 7).text, w.text);
        }
        let w = seed_workload(DialectId::Postgres, 64 * 1024, 7);
        for kw in ["SELECT", "INSERT", "UPDATE", "DELETE", "CREATE TABLE", "CREATE INDEX"] {
            assert!(w.text.contains(kw), "{kw}");
        }
    }

    #[test]
    fn the_catalog_lists_the_seed_tables_and_the_wide_ones() {
        let j = catalog_json(DialectId::MySql, 3, 4);
        assert!(j.starts_with("{\"dialect\":\"mysql\""));
        assert!(j.contains("\"name\":\"order_items\""));
        assert!(j.contains("\"name\":\"c3_of_2\""));
        assert!(j.contains("\"name\":\"t0_id\""));
    }
}
