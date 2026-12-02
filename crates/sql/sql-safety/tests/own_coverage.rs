//! M5 Task 23: the own strict backend's walk reaches every node of every tree it is given
//! (R-M5-32: `VisitExhaustive`, every method required). An independent generic walk (rowan's
//! own preorder over the same parse) counts the node kinds of each corpus statement; the own
//! walk's record of what it entered (`own_backend_hooks::own_walk_record`) must hold every one
//! of them, as many times, each with a rule. The corpora: the MySQL/MariaDB and SQLite grammar
//! goldens and `ok` probes of `sql-parser`, the read corpus, and the SAFE-06 rows.

#[path = "support/golden.rs"]
mod golden;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
use sql_safety::own_backend_hooks::own_walk_record;
use sql_safety::{ClassifyCtx, Expect};
use sql_syntax::SyntaxNode;

fn ctx(d: DialectId, version: Option<ServerVersion>) -> ClassifyCtx {
    ClassifyCtx::new(
        DialectCtx::new(d, version),
        ClientFlavor::None,
        Expect::SingleStatement,
    )
}

fn parser_golden() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-parser/tests/golden")
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, out);
        } else if p.extension().is_some_and(|x| x == "txt") {
            out.push(p);
        }
    }
}

/// Every corpus statement with its dialect and server version.
fn corpus() -> Vec<(DialectId, Option<ServerVersion>, String)> {
    let mut out = Vec::new();
    // The grammar goldens: `-- …` header lines, the statement, `----`, the tree.
    for (dir, d) in [("mysql", DialectId::MySql), ("sqlite", DialectId::Sqlite)] {
        let mut fs = Vec::new();
        files(&parser_golden().join(dir), &mut fs);
        fs.sort();
        for f in fs {
            let text = std::fs::read_to_string(&f).unwrap();
            let Some((head, _)) = text.split_once("\n----\n") else {
                continue;
            };
            let mut dialect = d;
            let mut sql = Vec::new();
            for line in head.lines() {
                if let Some(v) = line.strip_prefix("-- dialect: ") {
                    dialect = match v.trim() {
                        "mariadb" => DialectId::MariaDb,
                        "mysql" => DialectId::MySql,
                        _ => d,
                    };
                } else if !line.starts_with("-- ") {
                    sql.push(line);
                }
            }
            out.push((dialect, None, sql.join("\n")));
        }
    }
    // The `ok` probes.
    for file in ["probes.txt", "stmt_probes.txt"] {
        let text = std::fs::read_to_string(parser_golden().join("mysql").join(file)).unwrap();
        for line in text.lines().filter(|l| l.starts_with("ok\t")) {
            let mut parts = line.splitn(3, '\t');
            let (_, dialects, sql) = (parts.next(), parts.next().unwrap(), parts.next().unwrap());
            let cases: &[(DialectId, Option<ServerVersion>)] = match dialects {
                "mysql" => &[(DialectId::MySql, None)],
                "mariadb" => &[(DialectId::MariaDb, None)],
                "mysql8.4" => &[(DialectId::MySql, Some(ServerVersion::new(8, 4, 0)))],
                // ## m5-t20-fr2: MySQL 8.0 (the forms 8.4 removed).
                "mysql8.0" => &[(DialectId::MySql, Some(ServerVersion::new(8, 0, 40)))],
                "mariadb11.4" => &[(DialectId::MariaDb, Some(ServerVersion::new(11, 4, 0)))],
                _ => &[(DialectId::MySql, None), (DialectId::MariaDb, None)],
            };
            for (d, v) in cases {
                out.push((*d, *v, sql.to_string()));
            }
        }
    }
    let text = std::fs::read_to_string(parser_golden().join("sqlite/probes.txt")).unwrap();
    for line in text.lines().filter(|l| l.starts_with("ok\t")) {
        let sql = line.splitn(3, '\t').nth(2).unwrap().replace("\\n", "\n");
        out.push((DialectId::Sqlite, None, sql));
    }
    // The read corpus and the SAFE-06 rows (their own context's dialect).
    for (file, _, d) in golden::READ_FILES {
        if d != DialectId::Postgres {
            for q in golden::read_entries(file) {
                out.push((d, None, q));
            }
        }
    }
    for c in golden::cases() {
        let d = c.ctx.dialect.id;
        if c.id.starts_with("safe06")
            && matches!(d, DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite)
        {
            out.push((d, c.ctx.dialect.version, c.sql));
        }
    }
    out
}

#[test]
fn own_visitor_reaches_every_node_kind_in_the_corpus() {
    let h = std::thread::Builder::new()
        .stack_size(sql_safety::CLASSIFIER_STACK_BYTES)
        .spawn(run)
        .unwrap();
    if let Err(p) = h.join() {
        std::panic::resume_unwind(p);
    }
}

fn run() {
    let mut failures = Vec::new();
    let mut accepted = 0;
    let mut kinds_seen: BTreeSet<String> = BTreeSet::new();
    let mut rules_seen: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (d, version, sql) in corpus() {
        let c = ctx(d, version);
        // The independent walk: rowan's preorder over a parse of our own, counting node kinds.
        let p = parse_statement(&sql, &c.dialect, ParseMode::Strict, Limits::STRICT);
        let strict = validate_strict(&p, &c.dialect);
        let record = own_walk_record(&sql, &c);
        let Ok(_) = strict else {
            if record.is_some() {
                failures.push(format!("{d:?}: a record for a refused tree: {sql}"));
            }
            continue;
        };
        accepted += 1;
        let root = SyntaxNode::new_root(p.green.clone());
        let mut generic: BTreeMap<String, usize> = BTreeMap::new();
        for n in root.descendants() {
            *generic.entry(format!("{:?}", n.kind())).or_default() += 1;
        }
        let Some(record) = record else {
            failures.push(format!("{d:?}: no record for an accepted tree: {sql}"));
            continue;
        };
        let mut visited: BTreeMap<String, usize> = BTreeMap::new();
        for (kind, rule) in &record {
            *visited.entry(kind.clone()).or_default() += 1;
            rules_seen
                .entry(kind.clone())
                .or_default()
                .insert(rule.clone());
            if rule.is_empty() {
                failures.push(format!("{d:?}: {kind} without a rule: {sql}"));
            }
            if rule == "Unknown" {
                failures.push(format!("{d:?}: {kind} unknown in an accepted tree: {sql}"));
            }
        }
        if visited != generic {
            failures.push(format!(
                "{d:?}: the walk entered {visited:?}, the tree holds {generic:?}: {sql}"
            ));
        }
        kinds_seen.extend(generic.into_keys());
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // The corpus is broad: most of the grammar's node kinds occur.
    assert!(accepted >= 1_000, "{accepted} accepted statements");
    assert!(kinds_seen.len() >= 200, "{} node kinds", kinds_seen.len());
    // Each kind has exactly one rule.
    for (kind, rules) in &rules_seen {
        assert_eq!(rules.len(), 1, "{kind}: {rules:?}");
    }
    eprintln!(
        "own walk coverage: {accepted} accepted statements, {} node kinds",
        kinds_seen.len()
    );
}
