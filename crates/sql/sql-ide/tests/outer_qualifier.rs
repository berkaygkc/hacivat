//! M5 Task 38, carry C-M5-11 (ADR 0010 `## m5-t38`): an inserted relation never takes over a
//! qualifier an outer item answers today. `SELECT … FROM users WHERE EXISTS (SELECT 1 FROM
//! use┃ WHERE users.name = …)`: `users.name` binds to the outer `users`; a bare inner `users`
//! would bind it to the new item instead, so the new item gets an alias (as a self-join does),
//! and without one it is not offered. The `## m5-t38` counterpart: the same text with no outer
//! item keeps T33b's rule (no alias, the qualifier is the user's own).
//!
//! Every request runs on a big-stack thread, as the parse pool runs it (R-M5-25).

use std::sync::Arc;

use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_ide::completion::insert::AliasMode;
use sql_ide::{CompletionConfig, CompletionList, ItemKind, Trigger, completions};
use sql_resolve::ResolveMode;
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_text::TextSize;

/// `public.users(id, name)` and `public.orders(id, user_id)`.
const CATALOG: &str = r#"{
  "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
  "search_path": ["public"],
  "schemas": [ { "name": "public", "relations": [
    { "name": "users", "columns": [
      { "name": "id", "type": "bigint", "pk": true }, { "name": "name", "type": "text" } ] },
    { "name": "orders", "columns": [
      { "name": "id", "type": "bigint", "pk": true }, { "name": "user_id", "type": "bigint" } ],
      "foreign_keys": [ { "name": "orders_user_id_fkey", "columns": ["user_id"],
        "references": { "schema": "public", "table": "users", "columns": ["id"] } } ] } ] } ] }"#;

fn complete(cfg: CompletionConfig, text: &str) -> CompletionList {
    complete_t(cfg, text, Trigger::Invoked)
}

fn complete_t(cfg: CompletionConfig, text: &str, trigger: Trigger) -> CompletionList {
    let text = text.to_owned();
    sql_text::stack::spawn_big_stack("outer-qualifier".into(), move || {
        let at = text.find('┃').expect("a caret");
        let clean = text.replacen('┃', "", 1);
        let mut db = SqlDb::new();
        db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(CATALOG).unwrap()));
        let config = FileConfig {
            connection: Some(ConnId(0)),
            mode: ResolveMode::Playground,
            ..FileConfig::default()
        };
        db.open(
            FileId(0),
            Arc::from(clean.as_str()),
            DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0))),
            ClientFlavor::None,
            &config,
        );
        completions(
            &db.analysis(),
            FileId(0),
            TextSize::from(u32::try_from(at).unwrap()),
            trigger,
            &cfg,
        )
        .expect("not cancelled")
    })
    .expect("a thread")
    .join()
    .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

fn with_aliases(mode: AliasMode) -> CompletionConfig {
    let mut c = CompletionConfig::default();
    c.insertion.aliases = mode;
    c.joins.use_aliases = mode != AliasMode::Off;
    c
}

/// The texts the table items labelled `label` insert.
fn inserts(l: &CompletionList, label: &str) -> Vec<String> {
    l.items
        .iter()
        .filter(|i| &*i.label == label && i.kind == ItemKind::Table)
        .map(|i| i.insert.text.to_string())
        .collect()
}

const CORRELATED: &str =
    "SELECT * FROM users WHERE EXISTS (SELECT 1 FROM use┃ WHERE users.name = 'x')";

/// The outer `users` answers `users.name` today: the inner one comes with an alias, in every
/// alias mode (T33b's rule gave it none here).
#[test]
fn an_outer_bound_qualifier_keeps_its_item() {
    for mode in [AliasMode::Plain, AliasMode::WithAs, AliasMode::Off] {
        let l = complete(with_aliases(mode), CORRELATED);
        let got = inserts(&l, "users");
        assert_eq!(got.len(), 1, "{mode:?}: {got:?}");
        let text = &got[0];
        assert!(
            text.starts_with("users ") && text.len() > "users ".len(),
            "{mode:?}: an alias follows: {text:?}"
        );
        assert_ne!(text, "users", "{mode:?}: never bare");
    }
}

/// The control: with no outer `users`, the qualifier is the user's own (`SELECT users.name
/// FROM use┃`), so the item still comes bare (T33b fix round 1, I3).
#[test]
fn a_qualifier_with_no_outer_item_still_means_the_new_one() {
    let l = complete(
        with_aliases(AliasMode::Plain),
        "SELECT users.name FROM use┃",
    );
    assert_eq!(inserts(&l, "users"), vec!["users".to_owned()]);
}

/// A JOIN item inside the correlated subquery: the joined `users` gets an alias even with
/// aliases off.
#[test]
fn a_join_item_never_takes_over_an_outer_qualifier() {
    let text = "SELECT * FROM users WHERE EXISTS \
                (SELECT 1 FROM orders o JOIN ┃ WHERE users.name = 'x')";
    let l = complete(with_aliases(AliasMode::Off), text);
    let joins: Vec<String> = l
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Join && i.label.starts_with("users"))
        .map(|i| i.insert.text.to_string())
        .collect();
    assert!(!joins.is_empty(), "a JOIN item for users: {:?}", l.items);
    for j in &joins {
        assert!(!j.starts_with("users ON"), "never bare: {j:?}");
    }
}

// ## m5-t38-fr1 — the review's probes B and C, adopted as tests (printed with --nocapture)

/// Probe B: in every shape where the block that owns the new item writes `users.` and an outer
/// item answers it today, the inner `users` never comes bare, in either alias mode.
#[test]
fn probe_c11_cases() {
    let cases = [
        (
            "b outer alias named users",
            "SELECT * FROM orders users WHERE EXISTS (SELECT 1 FROM use┃ WHERE users.id = 1)",
        ),
        (
            "c deeper nested qualifier",
            "SELECT * FROM users WHERE EXISTS (SELECT 1 FROM use┃ WHERE EXISTS \
             (SELECT 1 FROM orders o WHERE users.id = o.user_id))",
        ),
        (
            "e upper-case qualifier",
            "SELECT * FROM users WHERE EXISTS (SELECT 1 FROM use┃ WHERE USERS.name = 'x')",
        ),
        (
            "f quoted outer",
            "SELECT * FROM \"users\" WHERE EXISTS (SELECT 1 FROM use┃ WHERE users.name = 'x')",
        ),
        (
            "k LATERAL",
            "SELECT * FROM users, LATERAL (SELECT 1 FROM use┃ WHERE users.id = 1) x",
        ),
        (
            "l ON clause",
            "SELECT * FROM users WHERE EXISTS \
             (SELECT 1 FROM orders o JOIN use┃ ON users.id = o.user_id)",
        ),
        (
            "m comma join",
            "SELECT * FROM users WHERE EXISTS \
             (SELECT 1 FROM orders o, use┃ WHERE users.id = o.user_id)",
        ),
        (
            "n schema-qualified qualifier",
            "SELECT * FROM users WHERE EXISTS (SELECT 1 FROM use┃ WHERE public.users.id = 1)",
        ),
    ];
    for mode in [AliasMode::Off, AliasMode::Plain] {
        for (id, text) in cases {
            let l = complete(with_aliases(mode), text);
            let got = inserts(&l, "users");
            eprintln!("PROBE B {mode:?} {id}: {got:?}");
            assert!(
                !got.iter().any(|t| t == "users"),
                "{mode:?} {id}: never bare: {got:?}"
            );
        }
    }
    // d: the alias of a new inner relation never equals an outer name the block writes.
    for (id, text, label, taken) in [
        (
            "d1 outer o, inner orders",
            "SELECT * FROM orders o WHERE EXISTS (SELECT 1 FROM ord┃ WHERE o.id = 1)",
            "orders",
            "orders o",
        ),
        (
            "d2 outer u, inner users",
            "SELECT * FROM users u WHERE EXISTS (SELECT 1 FROM use┃ WHERE u.id = 1)",
            "users",
            "users u",
        ),
    ] {
        let l = complete(with_aliases(AliasMode::Plain), text);
        let got = inserts(&l, label);
        eprintln!("PROBE B {id}: {got:?}");
        assert!(!got.iter().any(|t| t == taken), "{id}: {got:?}");
    }
}

/// Probe C: what a space after a relation keyword opens where a new name follows (`CREATE
/// TABLE`, `SELECT … INTO`): never an existing table to overwrite by mistake.
#[test]
fn probe_after_word_triggers() {
    for text in [
        "CREATE TABLE ┃",
        "CREATE TABLE IF NOT EXISTS ┃",
        "SELECT id INTO ┃ FROM users",
        "CREATE TEMP TABLE ┃",
    ] {
        let l = complete_t(CompletionConfig::default(), text, Trigger::Character(' '));
        let labels: Vec<String> = l
            .items
            .iter()
            .take(8)
            .map(|i| format!("{}:{:?}", i.label, i.kind))
            .collect();
        eprintln!(
            "PROBE C {text:?}: n={} incomplete={} unavailable={} {labels:?}",
            l.items.len(),
            l.is_incomplete,
            l.unavailable
        );
        assert!(
            !l.items
                .iter()
                .any(|i| i.kind == ItemKind::Table && &*i.label == "users"),
            "{text:?}: an existing table offered as the new name: {labels:?}"
        );
    }
}
