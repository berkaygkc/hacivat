//! M5 Task 34: candidate ranking (alg/12 SQL-COMPL-05: hard filters, match tiers on folded
//! labels, additive scores, the deterministic sort, preselection, the 200-item cap, prefix
//! prefiltering above 10,000 candidates; corpus COMPL-28 and COMPL-32 run through `corpus.rs`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_ide::completion::rank::{UsageStats, match_tier};
use sql_ide::{CompletionConfig, CompletionList, ItemKind, MatchTier, Trigger, completions};
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_text::TextSize;

const SEED: &str = include_str!("../../sql-testkit/corpus/catalog/seed.json");

/// `users`, `user_settings` (public), `auth.users`, `pg_catalog.pg_user`; a `users` table with
/// `user_id`, `uid_legacy`, `email`; `t(ID, ID_KOD, kimlik)`; `müşteri` and `museum`.
const RANK: &str = r#"{
  "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
  "search_path": ["public", "auth", "pg_catalog"],
  "schemas": [
    { "name": "pg_catalog", "system": true,
      "relations": [ { "name": "pg_user", "columns": [ { "name": "usename", "type": "name" } ] } ] },
    { "name": "public", "relations": [
      { "name": "users", "columns": [ { "name": "user_id", "type": "int" },
                                      { "name": "uid_legacy", "type": "int" },
                                      { "name": "email", "type": "text" } ] },
      { "name": "user_settings", "columns": [ { "name": "k", "type": "text" } ] },
      { "name": "t", "columns": [ { "name": "ID", "type": "int" }, { "name": "ID_KOD", "type": "int" },
                                  { "name": "kimlik", "type": "int" } ] },
      { "name": "müşteri", "columns": [ { "name": "ad", "type": "text" } ] },
      { "name": "museum", "columns": [ { "name": "ad", "type": "text" } ] } ] },
    { "name": "auth", "relations": [ { "name": "users", "columns": [ { "name": "id", "type": "int" } ] } ] } ] }"#;

fn complete_with(catalog: &'static str, text: &str, cfg: CompletionConfig) -> CompletionList {
    let text = text.to_owned();
    sql_text::stack::spawn_big_stack("t34-rank".into(), move || {
        let at = text.find('┃').expect("a caret");
        let clean = text.replacen('┃', "", 1);
        let mut db = SqlDb::new();
        db.set_catalog(
            ConnId(0),
            Arc::new(MemCatalog::from_json(catalog).expect("catalog")),
        );
        db.open(
            FileId(0),
            Arc::from(clean.as_str()),
            DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0))),
            ClientFlavor::Psql,
            &FileConfig {
                connection: Some(ConnId(0)),
                ..FileConfig::default()
            },
        );
        completions(
            &db.analysis(),
            FileId(0),
            TextSize::from(at as u32),
            Trigger::Invoked,
            &cfg,
        )
        .expect("not cancelled")
    })
    .expect("a thread")
    .join()
    .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

fn complete(catalog: &'static str, text: &str) -> CompletionList {
    complete_with(catalog, text, CompletionConfig::default())
}

fn labels(l: &CompletionList) -> Vec<&str> {
    l.items.iter().map(|i| &*i.label).collect()
}

fn tier_of(l: &CompletionList, label: &str) -> MatchTier {
    l.items
        .iter()
        .find(|i| &*i.label == label)
        .unwrap_or_else(|| panic!("{label} among {:?}", labels(l)))
        .tier
}

#[test]
fn rank_us_puts_users_first_and_pg_user_last() {
    let l = complete(RANK, "SELECT * FROM us┃");
    let rels: Vec<(&str, &str)> = l
        .items
        .iter()
        .filter(|i| matches!(i.kind, ItemKind::Table | ItemKind::View))
        // `müşteri` matches `us` only Turkish-tolerantly (Folded, below every other tier).
        .filter(|i| i.tier != MatchTier::Folded)
        .map(|i| {
            let schema = match i.detail.as_ref().map(|d| &d.args[0]) {
                Some(sql_syntax::DiagArg::Sql(s)) => &**s,
                _ => "",
            };
            (&*i.label, schema)
        })
        .collect();
    assert_eq!(
        rels,
        vec![
            ("users", "public"),
            ("user_settings", "public"),
            ("users", "auth"),
            ("museum", "public"),
            ("pg_user", "pg_catalog"),
        ]
    );
    assert_eq!(tier_of(&l, "pg_user"), MatchTier::Substring);
    assert_eq!(tier_of(&l, "müşteri"), MatchTier::Folded);
    // `pg_user` is last of every item matched in an ASCII tier (keywords and schemas included).
    let last = l.items.iter().rev().find(|i| i.tier != MatchTier::Folded);
    assert_eq!(last.map(|i| &*i.label), Some("pg_user"));
    // The two `users` are told apart by their insertion. ## m5-t33b: `users` is in two schemas
    // of the suggestion scope (the search path holds `public` and `auth`), so OnCollisions
    // qualifies both (SQL-COMPL-04 step 2, QUAL-01).
    assert_eq!(&*l.items[0].insert.text, "public.users u");
    assert_eq!(&*l.items[2].insert.text, "auth.users u");
}

#[test]
fn rank_ui_prefix_beats_word_prefix() {
    let l = complete(RANK, "SELECT ui┃ FROM users");
    let cols: Vec<&str> = l
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Column)
        .map(|i| &*i.label)
        .collect();
    assert_eq!(cols, vec!["uid_legacy", "user_id"]);
    assert_eq!(tier_of(&l, "uid_legacy"), MatchTier::Prefix);
    assert_eq!(tier_of(&l, "user_id"), MatchTier::WordPrefix);
    // `oi` → order_items (WordPrefix; COMPL-28 in the corpus).
    assert_eq!(match_tier("order_items", "oi"), Some(MatchTier::WordPrefix));
    assert_eq!(match_tier("OrderItems", "oi"), Some(MatchTier::WordPrefix));
    assert_eq!(match_tier("email", "ui"), None);
}

#[test]
#[allow(non_snake_case)]
fn rank_id_matches_ID_under_tr_tr() {
    // Matching never reads the process locale (the suite also runs under `LANG=tr_TR.UTF-8`,
    // `turkey-test`): `id` matches `ID` by ASCII rules, never as `ıd`.
    let l = complete(RANK, "SELECT id┃ FROM t");
    assert_eq!(labels(&l)[0], "ID");
    assert!(tier_of(&l, "ID") <= MatchTier::Prefix);
    assert_eq!(tier_of(&l, "ID_KOD"), MatchTier::Prefix);
    assert_eq!(match_tier("ID", "id"), Some(MatchTier::Exact));
    assert_eq!(match_tier("İD", "id"), Some(MatchTier::Exact));
    assert_eq!(match_tier("ıd", "id"), Some(MatchTier::Folded));
    // The Turkish prefix tier: `şeh` → şehir is a Prefix match (COMPL-32's carry, R-M5-58).
    assert_eq!(match_tier("şehir", "şeh"), Some(MatchTier::Prefix));
    assert_eq!(match_tier("Şehir", "şeh"), Some(MatchTier::Prefix));
}

#[test]
fn rank_mus_only_in_folded_tier() {
    let l = complete(RANK, "SELECT * FROM mus┃");
    assert_eq!(tier_of(&l, "museum"), MatchTier::Prefix);
    assert_eq!(tier_of(&l, "müşteri"), MatchTier::Folded);
    assert!(
        labels(&l).iter().position(|x| *x == "museum")
            < labels(&l).iter().position(|x| *x == "müşteri")
    );
    assert_eq!(match_tier("müşteri", "mus"), Some(MatchTier::Folded));
    assert_eq!(match_tier("müşteri", "müş"), Some(MatchTier::Prefix));
    assert_eq!(match_tier("MÜŞTERİ", "müşteri"), Some(MatchTier::Exact));
}

#[test]
fn count_paren_offers_star_first() {
    for text in [
        "SELECT count(┃) FROM orders o",
        "SELECT count(┃ FROM orders o",
        "SELECT count(┃",
        "SELECT o.id, COUNT(┃) FROM orders o GROUP BY o.id",
    ] {
        let l = complete(SEED, text);
        assert_eq!(
            labels(&l).first().copied(),
            Some("*"),
            "{text}: {:?}",
            labels(&l)
        );
        assert_eq!(&*l.items[0].insert.text, "*");
    }
    // Only in `count(`'s first argument, never after `DISTINCT`/`ALL` (## m5-t34-fr1 I5).
    for text in [
        "SELECT max(┃) FROM orders o",
        "SELECT count(o.id, ┃) FROM orders o",
        "SELECT count(DISTINCT ┃) FROM orders o",
        "SELECT count(ALL ┃) FROM orders o",
    ] {
        let l = complete(SEED, text);
        assert!(!labels(&l).contains(&"*"), "{text}: {:?}", labels(&l));
    }
}

/// ## m5-t34-fr1: above 10,000 candidates the first-character prefilter skips the separators
/// before a label's first word, so `_tmp_report` stays a WordPrefix match of `tr`.
#[test]
fn large_prefilter_keeps_word_prefix_after_a_leading_separator() {
    let mut s = String::from(
        r#"{"dialect":"postgres","encoding":"UTF8","databases":["postgres"],"search_path":["public"],"schemas":[{"name":"public","relations":[{"name":"_tmp_report","columns":[{"name":"a","type":"int"}]}"#,
    );
    for t in 0..10_500 {
        s.push_str(&format!(
            r#",{{"name":"x{t}","columns":[{{"name":"a","type":"int"}}]}}"#
        ));
    }
    s.push_str("]}]}");
    let cat: &'static str = Box::leak(s.into_boxed_str());
    let l = complete(cat, "SELECT * FROM tr┃");
    assert_eq!(tier_of(&l, "_tmp_report"), MatchTier::WordPrefix);
}

/// ## m5-t34-fr2: a typed leading `_` keeps the labels that start with it (12,000 candidates).
#[test]
fn large_prefilter_keeps_a_typed_leading_separator() {
    let mut s = String::from(
        r#"{"dialect":"postgres","encoding":"UTF8","databases":["postgres"],"search_path":["public"],"schemas":[{"name":"public","relations":[{"name":"_prisma_migrations","columns":[{"name":"a","type":"int"}]},{"name":"__diesel_schema","columns":[{"name":"a","type":"int"}]}"#,
    );
    for t in 0..12_000 {
        s.push_str(&format!(
            r#",{{"name":"x{t}","columns":[{{"name":"a","type":"int"}}]}}"#
        ));
    }
    s.push_str("]}]}");
    let cat: &'static str = Box::leak(s.into_boxed_str());
    let l = complete(cat, "SELECT * FROM _pr┃");
    assert_eq!(tier_of(&l, "_prisma_migrations"), MatchTier::Prefix);
    let l = complete(cat, "SELECT * FROM __d┃");
    assert_eq!(tier_of(&l, "__diesel_schema"), MatchTier::Prefix);
    let l = complete(cat, "SELECT * FROM pr┃");
    assert_eq!(tier_of(&l, "_prisma_migrations"), MatchTier::WordPrefix);
}

#[test]
fn usage_raises_a_picked_item_and_decays() {
    let l = complete(SEED, "SELECT * FROM ┃");
    assert_eq!(&labels(&l)[..3], ["orders", "select", "visits"]);
    // `visits` picked today: + min(30, 10·log2(1 + 1)) = +10.
    let mut usage = UsageStats::default();
    usage.record(ItemKind::Table, "visits", 0.0);
    let fresh = CompletionConfig {
        usage: usage.clone(),
        ..CompletionConfig::default()
    };
    let l = complete_with(SEED, "SELECT * FROM ┃", fresh);
    assert_eq!(labels(&l)[0], "visits");
    let base = l
        .items
        .iter()
        .find(|i| &*i.label == "orders")
        .unwrap()
        .sort_score;
    assert_eq!(l.items[0].sort_score, base + 10);
    // The same pick 140 days ago (ten half-lives) is worth nothing.
    let mut old = UsageStats::default();
    old.record(ItemKind::Table, "visits", 140.0);
    let l = complete_with(
        SEED,
        "SELECT * FROM ┃",
        CompletionConfig {
            usage: old,
            ..CompletionConfig::default()
        },
    );
    assert_eq!(&labels(&l)[..3], ["orders", "select", "visits"]);
    // Capped at +30 however often it was picked; another kind of the same name is not raised.
    let mut many = UsageStats::default();
    for _ in 0..1000 {
        many.record(ItemKind::Table, "visits", 0.0);
    }
    many.record(ItemKind::Column, "orders", 0.0);
    assert_eq!(many.bonus(ItemKind::Table, "visits"), 30);
    assert_eq!(many.bonus(ItemKind::Table, "orders"), 0);
    assert_eq!(usage.bonus(ItemKind::Table, "visits"), 10);
}

/// A catalog of `tables` relations of `cols` columns each.
fn wide_catalog(tables: usize, cols: usize) -> &'static str {
    let mut s = String::from(
        r#"{"dialect":"postgres","encoding":"UTF8","databases":["postgres"],"search_path":["public"],"schemas":[{"name":"public","relations":["#,
    );
    for t in 0..tables {
        if t > 0 {
            s.push(',');
        }
        s.push_str(&format!(r#"{{"name":"t{t}","columns":["#));
        // ## m5-t34-fr1: `id` is the key and `t<next>_id` refers to the next table by name (the
        // name heuristics' worst case: every table has `id`).
        for c in 0..cols {
            if c > 0 {
                s.push(',');
            }
            match c {
                0 => s.push_str(r#"{"name":"id","type":"int","pk":true}"#),
                1 => s.push_str(&format!(
                    r#"{{"name":"t{}_id","type":"int"}}"#,
                    (t + 1) % tables
                )),
                _ => s.push_str(&format!(r#"{{"name":"c{c}_of_{t}","type":"int"}}"#)),
            }
        }
        s.push_str("]}");
    }
    s.push_str("]}]}");
    Box::leak(s.into_boxed_str())
}

#[test]
fn huge_catalog_prefilters() {
    // 160,000 columns: 16,000 relations of 10 columns.
    let cat = wide_catalog(16_000, 10);
    let took = sql_text::stack::spawn_big_stack("t34-huge".into(), move || {
        let mut db = SqlDb::new();
        db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(cat).unwrap()));
        let text = "SELECT * FROM ";
        db.open(
            FileId(0),
            Arc::from(text),
            DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0))),
            ClientFlavor::Psql,
            &FileConfig {
                connection: Some(ConnId(0)),
                ..FileConfig::default()
            },
        );
        let a = db.analysis();
        let at = TextSize::of(text);
        let cfg = CompletionConfig::default();
        let first = completions(&a, FileId(0), at, Trigger::Invoked, &cfg).unwrap();
        let mut best = Duration::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            let l = completions(&a, FileId(0), at, Trigger::Invoked, &cfg).unwrap();
            best = best.min(t.elapsed());
            assert_eq!(l, first, "deterministic");
        }
        assert!(first.items.len() <= 200);
        assert!(first.is_incomplete, "cut at 200");
        // Above 10,000 candidates only prefix-like tiers are matched (first-character prefilter).
        let typed = "SELECT * FROM t1999";
        drop(a);
        db.set_text(FileId(0), Arc::from(typed));
        let a = db.analysis();
        let l = completions(&a, FileId(0), TextSize::of(typed), Trigger::Invoked, &cfg).unwrap();
        assert_eq!(l.items[0].label.as_ref(), "t1999");
        assert!(
            l.items.iter().all(|i| i.label.starts_with("t1999")),
            "{:?}",
            l.items.len()
        );
        // ## m5-t34-fr1 (I8): the JOIN position, heuristics on (the reverse scan reads up to
        // 5,000 relations), empty and typed prefixes.
        drop(a);
        let mut join_best = Duration::ZERO;
        for text in [
            "SELECT * FROM t1 a JOIN ",
            "SELECT * FROM t1 a JOIN t1",
            "SELECT * FROM t1 a JOIN t1x",
        ] {
            db.set_text(FileId(0), Arc::from(text));
            let a = db.analysis();
            let at = TextSize::of(text);
            let first = completions(&a, FileId(0), at, Trigger::Invoked, &cfg).unwrap();
            let mut one = Duration::MAX;
            for _ in 0..3 {
                let t = Instant::now();
                let l = completions(&a, FileId(0), at, Trigger::Invoked, &cfg).unwrap();
                one = one.min(t.elapsed());
                assert_eq!(l, first, "deterministic");
            }
            join_best = join_best.max(one);
            if text.ends_with("JOIN ") {
                // `t1.t2_id` → t2 and `t0.t1_id` → t1 (the key patterns) survive the cap of the
                // equal-`id` joins; join items lead the list.
                assert_eq!(first.items[0].kind, ItemKind::Join, "{text}");
                let labels: Vec<&str> = first.items.iter().map(|i| &*i.label).collect();
                assert!(
                    labels.iter().any(|x| x.contains("a.t2_id = ")),
                    "{labels:?}"
                );
                assert!(labels.iter().any(|x| x.ends_with(".t1_id")), "{labels:?}");
                assert!(first.is_incomplete);
            }
            drop(a);
        }
        (best, join_best)
    })
    .unwrap()
    .join()
    .unwrap();
    let (took, join) = took;
    println!(
        "HV-FACT T34 completion_160k_columns_ms={:.2}",
        took.as_secs_f64() * 1e3
    );
    println!(
        "HV-FACT T34 completion_160k_join_ms={:.2}",
        join.as_secs_f64() * 1e3
    );
    if !cfg!(debug_assertions) {
        assert!(took < Duration::from_millis(5), "{took:?}");
        assert!(join < Duration::from_millis(20), "{join:?}");
    }
}
