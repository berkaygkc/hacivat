//! M5 Task 25 fix round 1: the reviewer's probes, kept as regression tests (ADR 0010
//! `## m5-t25-fr1`): an incremental database answers what a fresh one answers under random
//! edits, catalog and session changes, mode and tier switches, close/reopen, LRU pressure and
//! cancelled readers; a large file's statement 0 after a client command (I2); `CREATE TABLE IF
//! NOT EXISTS` fails closed; hints and executable comments are never canonicalised away; random
//! scripts equal the whole-prefix fold and `overlay_view`.

mod support;

use std::sync::Arc;

use sql_catalog::CatalogView;
use sql_catalog::MemCatalog;
use sql_catalog::lookup::Lookup;
use sql_dialect::ClientFlavor;
use sql_resolve::{PinnedSession, ResolveMode};
use sql_sema::{FileConfig, SqlDb};
use support::*;

const POOL: &[&str] = &[
    "CREATE TABLE zz (a int);",
    "CREATE TABLE IF NOT EXISTS zz (b int);",
    "CREATE TABLE IF NOT EXISTS public.zz (c int);",
    "CREATE TABLE IF NOT EXISTS public.customers (q int);",
    "CREATE TABLE IF NOT EXISTS customers (q int);",
    "CREATE TEMP TABLE IF NOT EXISTS tt (a int);",
    "DROP TABLE customers;",
    "DROP TABLE IF EXISTS zz;",
    "SET search_path = other, public;",
    "SET search_path = public;",
    "SET LOCAL search_path = other;",
    "BEGIN;",
    "COMMIT;",
    "ROLLBACK;",
    "SAVEPOINT s;",
    "ROLLBACK TO SAVEPOINT s;",
    "RELEASE s;",
    "CREATE SCHEMA other;",
    "CREATE TABLE other.zz (d int);",
    "SELECT a, b, c, d FROM zz;",
    "SELECT email, q FROM customers;",
    "SELECT * FROM products;",
    "SELECT d FROM other.zz;",
    "SELECT a FROM tt;",
    "ALTER TABLE customers RENAME TO cust;",
    "SELECT email FROM cust;",
    "DO $$ BEGIN END $$;",
    "\\c otherdb",
    "\\echo hi",
    "SELECT /* hi */ email   FROM customers;",
    "SELECT email FROM customers -- c\n;",
    "SELECT 'x' AS email FROM customers ORDER BY email;",
    "SELECT \"Email\" FROM customers;",
    "SELECT \"email\" FROM \"customers\";",
];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn variant(generation: u64, which: usize) -> MemCatalog {
    let mut json = seed_json().replacen(
        "\"generation\": 1",
        &format!("\"generation\": {generation}"),
        1,
    );
    match which {
        1 => json = json.replacen("\"name\": \"audit_log\"", "\"name\": \"zz\"", 1),
        2 => {
            json = json.replacen("\"name\": \"email\"", "\"name\": \"q\"", 1);
            json = json.replacen("\"name\": \"visits\"", "\"name\": \"cust\"", 1);
        }
        _ => {}
    }
    MemCatalog::from_json(&json).expect("a valid catalog")
}

#[derive(Clone)]
struct World {
    cat: usize,
    generation: u64,
    session: usize,
    mode: ResolveMode,
    tier: bool,
    flavor: ClientFlavor,
}

fn session_of(w: &World, cat: &MemCatalog) -> Option<PinnedSession> {
    match w.session {
        0 => None,
        1 => Some(PinnedSession::unknown()),
        _ => Some(PinnedSession {
            search_path: cat.search_path(),
            database: None,
        }),
    }
}

fn config(w: &World) -> FileConfig {
    FileConfig {
        connection: Some(C),
        mode: w.mode,
        reduced_tier: w.tier,
        ..FileConfig::default()
    }
}

type Snap = Vec<(
    String,
    Vec<sql_sema::NameAt>,
    Option<sql_resolve::StmtContext>,
    Option<Arc<sql_resolve::ScopeTree>>,
)>;

fn snapshot(db: &SqlDb) -> (Snap, Vec<sql_syntax::Diag>) {
    let a = db.analysis();
    let n = a.statement_count(F).unwrap();
    let mut out = Vec::new();
    for i in 0..n as u32 {
        let names = a.names(F, i).unwrap();
        let ctx = a.context_before(F, i).unwrap();
        let sc = a.scopes(F, i).unwrap();
        let p = a.parse(F, i).unwrap().map(|p| p.root().to_string());
        out.push((p.unwrap_or_default(), names, ctx, sc));
    }
    let mut d = a.diagnostics(F, everything()).unwrap();
    d.extend(a.lint(F, everything()).unwrap());
    (out, d)
}

fn fresh(text: &str, w: &World) -> SqlDb {
    let mut db = SqlDb::new();
    let cat = variant(w.generation, w.cat);
    let s = session_of(w, &cat);
    db.set_catalog(C, Arc::new(cat));
    if let Some(s) = s {
        db.set_session(C, s);
    }
    db.open(F, Arc::from(text), pg(), w.flavor, &config(w));
    db
}

fn trivia_edit(s: &str, r: &mut Rng) -> String {
    match r.below(3) {
        0 => s.replacen(' ', "  ", 1),
        1 => s.replacen(' ', " /* k */ ", 1),
        _ => s.replacen("  ", " ", 1),
    }
}

#[test]
fn incremental_equals_fresh_under_random_edits() {
    big(|| {
        let seeds: u64 = std::env::var("SEEDS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(60);
        for seed in 0..seeds {
            let mut r = Rng(seed * 7919 + 1);
            let mut w = World {
                cat: 0,
                generation: 1,
                session: 0,
                mode: ResolveMode::Script,
                tier: false,
                flavor: ClientFlavor::Psql,
            };
            let mut stmts: Vec<String> = (0..6)
                .map(|_| POOL[r.below(POOL.len())].to_string())
                .collect();
            let mut db = fresh(&stmts.join("\n"), &w);
            let _ = snapshot(&db);
            for step in 0..40 {
                let op = r.below(16);
                let what: String;
                match op {
                    0..=3 => {
                        let at = r.below(stmts.len() + 1);
                        let s = POOL[r.below(POOL.len())].to_string();
                        what = format!("insert {at} {s}");
                        stmts.insert(at, s);
                    }
                    4..=5 if stmts.len() > 1 => {
                        let at = r.below(stmts.len());
                        what = format!("delete {at}");
                        stmts.remove(at);
                    }
                    6..=7 if !stmts.is_empty() => {
                        let at = r.below(stmts.len());
                        stmts[at] = POOL[r.below(POOL.len())].to_string();
                        what = format!("replace {at} {}", stmts[at]);
                    }
                    8..=9 if !stmts.is_empty() => {
                        let at = r.below(stmts.len());
                        stmts[at] = trivia_edit(&stmts[at], &mut r);
                        what = format!("trivia {at} {}", stmts[at]);
                    }
                    10 => {
                        w.generation += 1;
                        w.cat = r.below(3);
                        what = format!("catalog {}", w.cat);
                        db.set_catalog(C, Arc::new(variant(w.generation, w.cat)));
                    }
                    11 => {
                        w.session = 1 + r.below(2);
                        what = format!("session {}", w.session);
                        let cat = variant(w.generation, w.cat);
                        db.set_session(C, session_of(&w, &cat).unwrap());
                    }
                    12 => {
                        w.mode = if w.mode == ResolveMode::Script {
                            ResolveMode::Playground
                        } else {
                            ResolveMode::Script
                        };
                        what = format!("mode {:?}", w.mode);
                        db.set_config(F, &config(&w));
                    }
                    13 => {
                        w.tier = !w.tier;
                        what = format!("tier {}", w.tier);
                        db.set_config(F, &config(&w));
                    }
                    14 => {
                        w.flavor = if w.flavor == ClientFlavor::Psql {
                            ClientFlavor::None
                        } else {
                            ClientFlavor::Psql
                        };
                        what = format!("flavor {:?}", w.flavor);
                        db.set_dialect(F, pg(), w.flavor);
                    }
                    _ => {
                        what = "close/reopen".into();
                        db.close(F);
                        db.open(F, Arc::from(stmts.join("\n")), pg(), w.flavor, &config(&w));
                    }
                }
                let text = stmts.join("\n");
                db.set_text(F, Arc::from(text.as_str()));
                // Sometimes read only part, so some memos are stale-but-kept.
                if r.below(3) == 0 {
                    continue;
                }
                let got = snapshot(&db);
                let want = snapshot(&fresh(&text, &w));
                if got != want {
                    for (i, (g, e)) in got.0.iter().zip(want.0.iter()).enumerate() {
                        if g != e {
                            eprintln!("stmt {i} differs:\n got {:?}\nwant {:?}", g.1, e.1);
                            if g.2 != e.2 {
                                eprintln!(" ctx got {:?}\n ctx want {:?}", g.2, e.2);
                            }
                            if g.3 != e.3 {
                                eprintln!(" scopes differ");
                            }
                        }
                    }
                    panic!(
                        "seed {seed} step {step} after `{what}`: incremental != fresh\ntext:\n{text}\ndiags got {:?}\ndiags want {:?}",
                        got.1, want.1
                    );
                }
            }
        }
    });
}

/// R-M5-16 (I2): a large file's statement 0 after a leading client command that may change the
/// database (psql `\c`, mysql `source`, sqlite3 `.open`) must not report a certain `Missing`;
/// without the command it does (the check is not vacuous).
#[test]
fn large_file_statement_zero_after_client_command() {
    const MY: &str = r#"{ "dialect": "mysql", "lower_case_table_names": 0, "generation": 1,
  "search_path": [ { "schema": "app" } ],
  "schemas": [ { "name": "app", "relations": [
    { "name": "customers", "columns": [ { "name": "id", "type": "int", "pk": true } ] } ] } ] }"#;
    const LITE: &str = r#"{ "dialect": "sqlite", "generation": 1,
  "search_path": [ { "schema": "main" } ],
  "schemas": [ { "name": "main", "relations": [
    { "name": "customers", "columns": [ { "name": "id", "type": "integer", "pk": true } ] } ] } ] }"#;
    big(|| {
        let select = "SELECT nosuch_col FROM nosuch_table;";
        let cases: [(&str, sql_dialect::DialectCtx, ClientFlavor, MemCatalog); 3] = [
            ("\\c otherdb", pg(), ClientFlavor::Psql, seed()),
            (
                "source other.sql",
                mysql(),
                ClientFlavor::MySqlCli,
                catalog(MY),
            ),
            (
                ".open other.db",
                sql_dialect::DialectCtx::new(sql_dialect::DialectId::Sqlite, None),
                ClientFlavor::Sqlite3,
                catalog(LITE),
            ),
        ];
        for (command, d, flavor, cat) in cases {
            let cat = Arc::new(cat);
            for tier in [false, true] {
                for with_command in [true, false] {
                    let text = if with_command {
                        format!("{command}\n{select}")
                    } else {
                        select.to_string()
                    };
                    let mut db = SqlDb::new();
                    db.set_catalog(C, cat.clone());
                    let cfg = FileConfig {
                        connection: Some(C),
                        mode: ResolveMode::Script,
                        reduced_tier: tier,
                        ..FileConfig::default()
                    };
                    db.open(F, Arc::from(text.as_str()), d, flavor, &cfg);
                    let a = db.analysis();
                    assert_eq!(a.is_large(F).unwrap(), tier);
                    let missing = a
                        .names(F, 0)
                        .unwrap()
                        .iter()
                        .any(|n| matches!(n.resolution, Lookup::Missing(_)));
                    assert_eq!(
                        missing, !with_command,
                        "{command:?} tier={tier} with_command={with_command}"
                    );
                }
            }
        }
    });
}

fn names_of(text: &str) -> Vec<String> {
    let db = seeded(text, &script());
    let a = db.analysis();
    let n = a.statement_count(F).unwrap();
    let mut out = Vec::new();
    for i in 0..n as u32 {
        for x in a.names(F, i).unwrap() {
            out.push(format!(
                "{i}:{}",
                match &x.resolution {
                    Lookup::Found(r) => format!("Found({:?})", r.layer),
                    Lookup::Missing(_) => "Missing".into(),
                    Lookup::Unknown(_) => "Unknown".into(),
                }
            ));
        }
    }
    out
}

#[test]
fn if_not_exists_fail_closed_matrix() {
    big(|| {
        let cases = [
            // unqualified Found: may stand in a later schema → never Missing for `q`.
            (
                "CREATE TABLE IF NOT EXISTS customers (q int);\nSELECT q FROM customers;",
                "unq-found",
            ),
            // qualified Found: no effect → q Missing is correct (customers has no q).
            (
                "CREATE TABLE IF NOT EXISTS public.customers (q int);\nSELECT q FROM public.customers;",
                "q-found",
            ),
            // certain Missing → create → q Found.
            (
                "CREATE TABLE IF NOT EXISTS zz (q int);\nSELECT q FROM zz;",
                "missing",
            ),
            // temp: stays unknown.
            (
                "CREATE TEMP TABLE IF NOT EXISTS zz (q int);\nSELECT q FROM zz;",
                "temp",
            ),
            // inside a rolled-back txn.
            (
                "BEGIN;\nCREATE TABLE IF NOT EXISTS zz (q int);\nROLLBACK;\nSELECT q FROM zz;",
                "rollback",
            ),
            // after an unknown path.
            (
                "SET search_path = nosuch;\nCREATE TABLE IF NOT EXISTS customers (q int);\nSELECT q FROM customers;",
                "path",
            ),
            // unknown session path (no BEGIN) SET LOCAL.
            (
                "SET LOCAL search_path = public;\nCREATE TABLE IF NOT EXISTS zz (q int);\nSELECT q FROM zz;",
                "local",
            ),
            // created twice; second is Found (unqualified, from the file): unknown stands.
            (
                "CREATE TABLE zz (a int);\nCREATE TABLE IF NOT EXISTS zz (q int);\nSELECT q, a FROM zz;",
                "file-found",
            ),
            // pg_temp qualified.
            (
                "CREATE TABLE IF NOT EXISTS pg_temp.zz (q int);\nSELECT q FROM zz;",
                "pg_temp",
            ),
            (
                "CREATE UNLOGGED TABLE IF NOT EXISTS zz (q int);\nSELECT q FROM zz;",
                "unlogged",
            ),
            (
                "CREATE TABLE IF NOT EXISTS zz (q int) PARTITION BY RANGE (q);\nSELECT q FROM zz;",
                "partitioned",
            ),
            (
                "CREATE TABLE IF NOT EXISTS zz (LIKE customers);\nSELECT email FROM zz;",
                "like",
            ),
        ];
        for (text, label) in cases {
            let names = names_of(text);
            // The first name of the last statement: `q` (`email` for `like`).
            let last = text.matches(';').count() - 1;
            let q = names
                .iter()
                .find(|n| n.starts_with(&format!("{last}:")))
                .expect("a name in the last statement");
            match label {
                // Certain answers: the create (`Found`), or the catalog's table without `q`.
                "missing" => assert!(q.contains("Found"), "{label}: {names:?}"),
                "q-found" => assert!(q.contains("Missing"), "{label}: {names:?}"),
                // Everything else fails closed: never a certain miss.
                _ => assert!(!q.contains("Missing"), "{label}: {names:?}"),
            }
        }
    });
}

fn big_doc(n: usize, r: &mut Rng) -> Vec<String> {
    (0..n)
        .map(|_| POOL[r.below(POOL.len())].to_string())
        .collect()
}

/// LRU pressure (> 512 statements) and sweeps between edits.
#[test]
fn incremental_equals_fresh_under_lru_pressure() {
    big(|| {
        for seed in 0..3u64 {
            let mut r = Rng(seed + 99);
            let w = World {
                cat: 0,
                generation: 1,
                session: 2,
                mode: ResolveMode::Script,
                tier: false,
                flavor: ClientFlavor::Psql,
            };
            let mut stmts = big_doc(1200, &mut r);
            let mut db = fresh(&stmts.join("\n"), &w);
            let _ = snapshot(&db);
            for step in 0..12 {
                match r.below(4) {
                    0 => {
                        let at = r.below(stmts.len());
                        stmts.insert(at, POOL[r.below(POOL.len())].to_string());
                    }
                    1 => {
                        let at = r.below(stmts.len());
                        stmts.remove(at);
                    }
                    2 => {
                        for _ in 0..50 {
                            let at = r.below(stmts.len());
                            stmts[at] = trivia_edit(&stmts[at], &mut r);
                        }
                    }
                    _ => db.sweep(),
                }
                db.set_text(F, Arc::from(stmts.join("\n")));
                if step % 2 == 0 {
                    db.sweep();
                }
                let got = snapshot(&db);
                let want = snapshot(&fresh(&stmts.join("\n"), &w));
                assert!(
                    got == want,
                    "seed {seed} step {step}: LRU incremental != fresh"
                );
            }
        }
    });
}

/// A reader cancelled at random points; the next reads equal a fresh database's.
#[test]
fn cancelled_readers_cache_nothing_partial() {
    big(|| {
        let mut r = Rng(4242);
        let w = World {
            cat: 0,
            generation: 1,
            session: 2,
            mode: ResolveMode::Script,
            tier: false,
            flavor: ClientFlavor::Psql,
        };
        let mut stmts = big_doc(3000, &mut r);
        let mut db = fresh(&stmts.join("\n"), &w);
        let mut cancelled = 0;
        for round in 0..30u64 {
            let a = db.analysis();
            let h = sql_text::stack::spawn_big_stack("rd".into(), move || {
                let x = a.diagnostics(F, everything());
                let y = a.names(F, 2999);
                (x.is_err() || y.is_err(), x.map(|v| v.len()))
            })
            .unwrap();
            std::thread::sleep(std::time::Duration::from_micros(200 * round));
            let at = r.below(stmts.len());
            stmts[at] = POOL[r.below(POOL.len())].to_string();
            db.set_text(F, Arc::from(stmts.join("\n")));
            let (was_cancelled, _) = h.join().unwrap();
            cancelled += usize::from(was_cancelled);
            if round % 5 == 4 {
                let got = snapshot(&db);
                let want = snapshot(&fresh(&stmts.join("\n"), &w));
                assert!(
                    got == want,
                    "round {round}: after cancellation incremental != fresh"
                );
            }
        }
        eprintln!("cancelled {cancelled}/30");
    });
}

/// A MySQL executable comment and an optimizer hint are not trivia to the shape: an edit inside
/// them is a change, never backdated away.
#[test]
fn trivia_edit_keeps_hint_and_exec_comment() {
    big(|| {
        // MySQL executable comment and a hint are not canonicalised: an edit inside them must
        // change the shape (no backdating away).
        let mut db = SqlDb::new();
        db.set_catalog(
            C,
            Arc::new(catalog(
                r#"{ "dialect": "mysql", "lower_case_table_names": 0, "generation": 1,
  "search_path": [ { "schema": "app" } ],
  "schemas": [ { "name": "app", "relations": [
    { "name": "customers", "columns": [ { "name": "id", "type": "int", "pk": true } ] },
    { "name": "other", "columns": [ { "name": "x", "type": "int", "pk": true } ] } ] } ] }"#,
            )),
        );
        let cfg = FileConfig {
            connection: Some(C),
            mode: ResolveMode::Script,
            ..FileConfig::default()
        };
        let texts = [
            "SELECT id FROM customers /*!50000 , other */;",
            "SELECT id FROM customers /*!50000 , nosuch */;",
            "SELECT /*+ SET_VAR(sql_mode='ANSI_QUOTES') */ id FROM customers;",
            "SELECT /*+ SET_VAR(sql_mode='') */ id FROM customers;",
            "SELECT id FROM customers /* , nosuch */;",
        ];
        db.open(F, Arc::from(texts[0]), mysql(), ClientFlavor::None, &cfg);
        for t in texts {
            db.set_text(F, Arc::from(t));
            let got = snapshot(&db);
            let mut f = SqlDb::new();
            f.set_catalog(
                C,
                Arc::new(catalog(
                    r#"{ "dialect": "mysql", "lower_case_table_names": 0, "generation": 1,
  "search_path": [ { "schema": "app" } ],
  "schemas": [ { "name": "app", "relations": [
    { "name": "customers", "columns": [ { "name": "id", "type": "int", "pk": true } ] },
    { "name": "other", "columns": [ { "name": "x", "type": "int", "pk": true } ] } ] } ] }"#,
                )),
            );
            f.open(F, Arc::from(t), mysql(), ClientFlavor::None, &cfg);
            let want = snapshot(&f);
            eprintln!("{t}: {:?}", codes(&got.1));
            assert!(got == want, "{t}");
        }
    });
}

/// Random scripts (no IF NOT EXISTS, no client commands): every context equals the
/// whole-prefix `fold_effects`, and every name equals resolution over `overlay_view(full)`.
#[test]
fn random_scripts_equal_prefix_fold_and_overlay_view() {
    use sql_resolve::{
        CatalogLookup, StmtContext, build_scopes, fold_effects, overlay_view, resolve_name,
        stmt_effects_in,
    };
    use sql_syntax::ast::{self, AstNode};
    big(|| {
        let pool: Vec<&str> = POOL
            .iter()
            .copied()
            .filter(|s| !s.contains("IF NOT EXISTS") && !s.starts_with('\\'))
            .chain([
                "SET LOCAL search_path = public;",
                "START TRANSACTION;",
                "END;",
                "ROLLBACK TO s;",
                "CREATE VIEW vv AS SELECT 1 AS a;",
                "SELECT a FROM vv;",
                "SET search_path TO DEFAULT;",
                "RESET search_path;",
                "CREATE TABLE other.cust (email text);",
                "SELECT email FROM cust;",
            ])
            .collect();
        let seed_v: Arc<dyn sql_catalog::CatalogView> = Arc::new(seed());
        let session = PinnedSession {
            search_path: seed_v.search_path(),
            database: None,
        };
        let mut checked = 0usize;
        for s in 0..300u64 {
            let mut r = Rng(s + 17);
            let n = 4 + r.below(14);
            let stmts: Vec<&str> = (0..n).map(|_| pool[r.below(pool.len())]).collect();
            let text = stmts.join("\n");
            let mut db = seeded(&text, &script());
            if s % 2 == 0 {
                db.set_session(C, session.clone());
            }
            let start = if s % 2 == 0 {
                StmtContext::from_session(session.clone())
            } else {
                StmtContext::from_session(PinnedSession::unknown())
            };
            let a = db.analysis();
            let cnt = a.statement_count(F).unwrap() as u32;
            let mut effects = Vec::new();
            for i in 0..cnt {
                let ctx = a.context_before(F, i).unwrap().unwrap();
                let expect = fold_effects(&start, &effects, ResolveMode::Script);
                assert_eq!(ctx, expect, "seed {s} ctx before {i}\n{text}");
                let p = a.parse(F, i).unwrap().unwrap();
                let root = p.root();
                let stmt = root.first_child().and_then(ast::Stmt::cast).unwrap();
                effects.push(Arc::new(stmt_effects_in(&stmt, &pg(), seed_v.ident_ctx())));
                // Oracle resolution.
                let view = overlay_view(seed_v.clone(), &expect);
                let scopes = build_scopes(&stmt, &pg(), &CatalogLookup::overlay(&view, &expect));
                let got = a.names(F, i).unwrap();
                let mut k = 0;
                for node in root.descendants() {
                    let kind = match node.kind() {
                        sql_syntax::SyntaxKind::COLUMN_REF => sql_resolve::NameKind::Column,
                        sql_syntax::SyntaxKind::TABLE_REF => sql_resolve::NameKind::Relation,
                        sql_syntax::SyntaxKind::CALL_EXPR => sql_resolve::NameKind::Function,
                        _ => continue,
                    };
                    let Some(q) = node.children().find_map(ast::QualifiedName::cast) else {
                        continue;
                    };
                    let g = &got[k];
                    k += 1;
                    let path: Option<Vec<sql_ident::Ident>> = q
                        .parts()
                        .map(|p| {
                            p.syntax()
                                .children_with_tokens()
                                .filter_map(sql_syntax::NodeOrToken::into_token)
                                .find(|t| !t.kind().is_trivia())
                                .and_then(|t| {
                                    sql_ident::parse_qualified(
                                        sql_dialect::DialectId::Postgres,
                                        t.text(),
                                    )
                                })
                                .and_then(|q| {
                                    (q.parts.len() == 1)
                                        .then(|| q.parts.into_iter().next().unwrap())
                                })
                        })
                        .collect();
                    if let Some(path) = path {
                        let want = resolve_name(
                            &path,
                            kind,
                            sql_syntax::SyntaxNodePtr::new(q.syntax()),
                            &scopes,
                            &expect,
                        );
                        assert_eq!(g.resolution, want, "seed {s} stmt {i} name {k}\n{text}");
                        checked += 1;
                    }
                }
                assert_eq!(k, got.len());
            }
        }
        eprintln!("names checked {checked}");
    });
}
