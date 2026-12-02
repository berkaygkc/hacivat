//! M5 Task 34: JOIN and ON inference (alg/12 SQL-COMPL-02; corpus JOIN-01..09, -14,
//! COMPL-05, -06, -47 run through `corpus.rs`).

use std::sync::Arc;

use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_ide::completion::joins::{JoinSettings, OperandOrder, VfkRule};
use sql_ide::{CompletionConfig, CompletionList, ItemKind, Trigger, completions};
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_text::TextSize;

const SEED: &str = include_str!("../../sql-testkit/corpus/catalog/seed.json");

/// `users(id)`, `posts(id, user_id → users.id)`, `employees(id, manager_id → employees.id)`,
/// `orders`/`audit` without keys (the rule-based virtual FK cases).
const BLOG: &str = r#"{
  "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
  "search_path": ["public"],
  "schemas": [ { "name": "public", "relations": [
    { "name": "users", "columns": [ { "name": "id", "type": "bigint", "pk": true },
                                    { "name": "name", "type": "text" } ] },
    { "name": "posts", "columns": [ { "name": "id", "type": "bigint", "pk": true },
                                    { "name": "user_id", "type": "bigint" },
                                    { "name": "title", "type": "text" } ],
      "foreign_keys": [ { "name": "posts_user_id_fkey", "columns": ["user_id"],
                          "references": { "schema": "public", "table": "users", "columns": ["id"] } } ] },
    { "name": "employees", "columns": [ { "name": "id", "type": "bigint", "pk": true },
                                        { "name": "manager_id", "type": "bigint" } ],
      "foreign_keys": [ { "name": "employees_manager_fkey", "columns": ["manager_id"],
                          "references": { "schema": "public", "table": "employees", "columns": ["id"] } } ] },
    { "name": "musteriler", "columns": [ { "name": "no", "type": "bigint", "pk": true } ] },
    { "name": "siparis", "columns": [ { "name": "sip_no", "type": "bigint", "pk": true },
                                      { "name": "musteri_no", "type": "bigint" } ] } ] } ] }"#;

fn complete_with(catalog: &'static str, text: &str, cfg: CompletionConfig) -> CompletionList {
    let text = text.to_owned();
    sql_text::stack::spawn_big_stack("t34-joins".into(), move || {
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

fn joins(l: &CompletionList) -> Vec<&str> {
    l.items
        .iter()
        .filter(|i| i.kind == ItemKind::Join)
        .map(|i| &*i.label)
        .collect()
}

fn position(l: &CompletionList, label: &str) -> usize {
    labels(l)
        .iter()
        .position(|x| *x == label)
        .unwrap_or_else(|| panic!("{label} among {:?}", labels(l)))
}

#[test]
fn users_join_offers_posts_existing_first() {
    let l = complete(BLOG, "SELECT * FROM users u JOIN ┃");
    assert_eq!(labels(&l)[0], "posts p ON u.id = p.user_id");
    assert_eq!(l.items[0].kind, ItemKind::Join);
    assert_eq!(&*l.items[0].insert.text, "posts p ON u.id = p.user_id");
    // Join items rank above the plain relation items (step 1g).
    assert!(position(&l, "posts p ON u.id = p.user_id") < position(&l, "posts"));
}

#[test]
fn posts_join_offers_users() {
    let l = complete(BLOG, "SELECT * FROM posts p JOIN ┃");
    assert_eq!(labels(&l)[0], "users u ON p.user_id = u.id");
    let l = complete(BLOG, "SELECT * FROM posts p JOIN us┃");
    assert_eq!(labels(&l)[0], "users u ON p.user_id = u.id");
    assert_eq!(l.replace_range.len(), TextSize::from(2));
}

#[test]
fn on_offers_fk_condition_before_name_join() {
    let l = complete(BLOG, "SELECT * FROM users u JOIN posts p ON ┃");
    assert_eq!(labels(&l)[0], "u.id = p.user_id");
    assert!(position(&l, "u.id = p.user_id") < position(&l, "u.id = p.id"));
    // A condition already written is not offered again.
    let l = complete(
        BLOG,
        "SELECT * FROM users u JOIN posts p ON u.id = p.user_id AND ┃",
    );
    assert!(!joins(&l).contains(&"u.id = p.user_id"), "{:?}", joins(&l));
    assert!(joins(&l).contains(&"u.id = p.id"), "{:?}", joins(&l));
    // A typed qualifier keeps its conditions, rendered without repeating it.
    let l = complete(BLOG, "SELECT * FROM users u JOIN posts p ON p.┃");
    assert_eq!(joins(&l)[0], "user_id = u.id");
    assert!(joins(&l).iter().all(|j| !j.starts_with("p.")));
    // NATURAL and CROSS joins take no condition.
    let l = complete(BLOG, "SELECT * FROM users u NATURAL JOIN posts p ON ┃");
    assert!(joins(&l).is_empty(), "{:?}", joins(&l));
}

#[test]
fn self_join_alias_m_or_e2() {
    let l = complete(BLOG, "SELECT * FROM employees e JOIN ┃");
    let top: Vec<&str> = labels(&l).into_iter().take(2).collect();
    let manager = [
        "employees e2 ON e.manager_id = e2.id",
        "employees m ON e.manager_id = m.id",
    ];
    assert!(
        top.iter().any(|t| manager.contains(t)),
        "the self join on the manager key: {top:?}"
    );
    // The relation is in scope already: an alias is mandatory even with aliases off.
    let off = CompletionConfig {
        joins: JoinSettings {
            use_aliases: false,
            ..JoinSettings::default()
        },
        ..CompletionConfig::default()
    };
    let l = complete_with(BLOG, "SELECT * FROM employees e JOIN ┃", off);
    assert!(
        joins(&l).iter().any(|t| manager.contains(t)),
        "{:?}",
        joins(&l)
    );
}

#[test]
fn composite_fk_joins_with_and() {
    let l = complete(SEED, "SELECT * FROM shipments s JOIN ┃");
    assert_eq!(
        labels(&l)[0],
        "order_items oi ON s.order_id = oi.order_id AND s.line_no = oi.line_no"
    );
    // From the referenced side the pairs keep the FK's column order too.
    let l = complete(SEED, "SELECT * FROM order_items oi JOIN ┃");
    assert!(
        joins(&l).contains(&"shipments s ON oi.order_id = s.order_id AND oi.line_no = s.line_no"),
        "{:?}",
        joins(&l)
    );
    let new_first = CompletionConfig {
        joins: JoinSettings {
            operand_order: OperandOrder::NewFirst,
            ..JoinSettings::default()
        },
        ..CompletionConfig::default()
    };
    let l = complete_with(SEED, "SELECT * FROM shipments s JOIN ┃", new_first);
    assert_eq!(
        labels(&l)[0],
        "order_items oi ON oi.order_id = s.order_id AND oi.line_no = s.line_no"
    );
}

#[test]
fn name_heuristic_on_off() {
    let on = complete(SEED, "SELECT * FROM visits v JOIN ┃");
    assert_eq!(labels(&on)[0], "customers c ON v.customer_id = c.id");
    let off = CompletionConfig {
        joins: JoinSettings {
            name_heuristics: false,
            ..JoinSettings::default()
        },
        ..CompletionConfig::default()
    };
    let l = complete_with(SEED, "SELECT * FROM visits v JOIN ┃", off.clone());
    assert!(joins(&l).is_empty(), "{:?}", joins(&l));
    assert!(labels(&l).contains(&"customers"));
    // A rule-based virtual FK (tier 3) needs no heuristic: `musteri_no` → `musteriler.no`.
    let rules = CompletionConfig {
        joins: JoinSettings {
            vfk_rules: Arc::from([VfkRule::new("(.*)_no", "$1ler.no")]),
            ..off.joins.clone()
        },
        ..off
    };
    let l = complete_with(BLOG, "SELECT * FROM siparis s JOIN ┃", rules.clone());
    assert_eq!(joins(&l), vec!["musteriler m ON s.musteri_no = m.no"]);
    let l = complete_with(BLOG, "SELECT * FROM musteriler m JOIN ┃", rules);
    assert_eq!(joins(&l), vec!["siparis s ON m.no = s.musteri_no"]);
}

#[test]
fn second_join_first_on_offers_only_its_pair() {
    let l = complete(
        SEED,
        "SELECT * FROM customers c JOIN orders o ON ┃ JOIN order_items oi ON oi.order_id = o.id",
    );
    let j = joins(&l);
    assert_eq!(j.first().copied(), Some("c.id = o.customer_id"), "{j:?}");
    assert!(j.iter().all(|c| !c.contains("oi.")), "{j:?}");
    // The second ON sees both items on its left, the nearest first.
    let l = complete(
        SEED,
        "SELECT * FROM customers c JOIN orders o ON o.customer_id = c.id JOIN order_items oi ON ┃",
    );
    assert_eq!(joins(&l).first().copied(), Some("o.id = oi.order_id"));
}

// --- ## m5-t34-fr1 ------------------------------------------------------------------------------

/// I1: a JOIN sees its left operand only; a comma or parentheses bound it.
#[test]
fn join_items_come_from_the_join_left_operand_only() {
    for text in [
        "SELECT * FROM users u, employees e JOIN ┃",
        "SELECT * FROM users u JOIN (employees e JOIN ┃",
    ] {
        let l = complete(BLOG, text);
        let j = joins(&l);
        assert!(j.iter().all(|x| !x.contains("u.")), "{text}: {j:?}");
        assert!(
            j.iter().any(|x| x.contains("e.manager_id")),
            "{text}: {j:?}"
        );
    }
}

/// I2: a one-part name a visible CTE takes is the CTE, not the catalog table.
#[test]
fn a_cte_shadowing_a_table_has_no_key_joins() {
    let l = complete(
        BLOG,
        "WITH posts AS (SELECT 1 AS x) SELECT * FROM posts p JOIN ┃",
    );
    assert!(joins(&l).is_empty(), "{:?}", joins(&l));
    let l = complete(
        BLOG,
        "WITH posts AS (SELECT 1 AS x) SELECT * FROM users u JOIN posts p ON ┃",
    );
    assert!(joins(&l).is_empty(), "{:?}", joins(&l));
}

/// I3: `(` starts a condition only as a parenthesised boolean of the ON condition.
#[test]
fn conditions_start_only_where_a_boolean_starts() {
    let l = complete(BLOG, "SELECT * FROM users u JOIN posts p ON (┃");
    assert_eq!(joins(&l).first().copied(), Some("u.id = p.user_id"));
    let l = complete(
        BLOG,
        "SELECT * FROM users u JOIN posts p ON u.id = 1 AND (┃",
    );
    assert_eq!(joins(&l).first().copied(), Some("u.id = p.user_id"));
    for text in [
        "SELECT * FROM users u JOIN posts p ON coalesce(┃",
        "SELECT * FROM users u JOIN posts p ON u.id IN (┃",
        "SELECT * FROM users u JOIN posts p ON u.id = (┃",
        "SELECT * FROM users u JOIN posts p ON u.id IN (SELECT ┃",
        "SELECT * FROM users u JOIN posts p ON u.id BETWEEN 1 AND ┃",
    ] {
        let l = complete(BLOG, text);
        assert!(joins(&l).is_empty(), "{text}: {:?}", joins(&l));
    }
}

/// I4: written conditions compare by the dialect's quoting and case rules; a bare one counts.
#[test]
fn written_conditions_compare_like_the_server() {
    let l = complete(
        BLOG,
        r#"SELECT * FROM users "U" JOIN posts p ON "U".id = p.user_id AND ┃"#,
    );
    assert!(
        !joins(&l).contains(&r#""U".id = p.user_id"#),
        "{:?}",
        joins(&l)
    );
    // `U.id` is `u.id` on PostgreSQL: not the quoted `"U"`'s condition.
    let l = complete(
        BLOG,
        r#"SELECT * FROM users "U" JOIN posts p ON U.id = p.user_id AND ┃"#,
    );
    assert!(
        joins(&l).contains(&r#""U".id = p.user_id"#),
        "{:?}",
        joins(&l)
    );
    let l = complete(
        BLOG,
        "SELECT * FROM users u JOIN posts p ON P.USER_ID = U.ID AND ┃",
    );
    assert!(!joins(&l).contains(&"u.id = p.user_id"), "{:?}", joins(&l));
    let l = complete(
        BLOG,
        "SELECT * FROM users u JOIN posts p ON user_id = u.id AND ┃",
    );
    assert!(!joins(&l).contains(&"u.id = p.user_id"), "{:?}", joins(&l));
    // A quoted alias holding a dot: the typed qualifier is not repeated.
    let l = complete(BLOG, r#"SELECT * FROM users "a.b" JOIN posts p ON "a.b".┃"#);
    assert_eq!(joins(&l).first().copied(), Some("id = p.user_id"));
}
