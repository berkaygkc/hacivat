//! M5 Task 33b: alias generation (alg/12 SQL-COMPL-03), through `generate_alias` and through
//! completion over Task 25's analysis (`SqlDb`) with the seed fixture. Every completion runs on
//! a big-stack thread, as the parse pool runs it (R-M5-25).

use std::sync::Arc;

use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_ide::completion::alias::{AliasRequest, CustomAliases, generate_alias, simple_lowercase};
use sql_ide::{CompletionConfig, CompletionList, Trigger, completions};
use sql_ident::Ident;
use sql_ident::key::IdentCtx;
use sql_ident::quote::{PgEncodingClass, QuoteCtx};
use sql_resolve::ResolveMode;
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_text::TextSize;

const SEED: &str = include_str!("../../sql-testkit/corpus/catalog/seed.json");

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0)))
}

fn utf8() -> QuoteCtx {
    QuoteCtx {
        pg_server_encoding: Some(PgEncodingClass::Multibyte),
        ..QuoteCtx::default()
    }
}

fn pg_ident() -> IdentCtx {
    IdentCtx {
        encoding: Some(Arc::from("UTF8")),
        ..IdentCtx::new(DialectId::Postgres)
    }
}

fn bare(s: &str) -> Ident {
    Ident {
        text: Arc::from(s),
        quoted: false,
    }
}

/// The alias of `name` on PostgreSQL (UTF-8) with `taken` names in scope.
fn pg_alias(name: &str, taken: &[Ident]) -> Option<String> {
    let (d, ident, q, custom) = (pg(), pg_ident(), utf8(), CustomAliases::default());
    generate_alias(&AliasRequest {
        dialect: &d,
        ident: &ident,
        quote: &q,
        schema: Some("public"),
        name,
        taken,
        custom: &custom,
        required: false,
    })
}

/// SQL-COMPL-03 step 5 and its test case: `is` is a keyword, so `in_stock` takes `is2`.
#[test]
fn in_stock_alias_is_is2() {
    assert_eq!(pg_alias("in_stock", &[]).as_deref(), Some("is2"));
    // `is2` collides too: the next free number.
    assert_eq!(pg_alias("in_stock", &[bare("is2")]).as_deref(), Some("is3"));
}

/// SQL-COMPL-03's test cases (steps 2-6).
#[test]
fn spec_test_cases() {
    assert_eq!(pg_alias("film_actor", &[]).as_deref(), Some("fa"));
    assert_eq!(pg_alias("actor", &[]).as_deref(), Some("a"));
    assert_eq!(pg_alias("actor", &[bare("a")]).as_deref(), Some("a2"));
    assert_eq!(pg_alias("order", &[]).as_deref(), Some("o"));
    assert_eq!(pg_alias("OrderItems", &[]).as_deref(), Some("oi"));
    assert_eq!(pg_alias("Order Details", &[]).as_deref(), Some("od"));
    assert_eq!(pg_alias("tbl_orders", &[]).as_deref(), Some("o"));
    assert_eq!(pg_alias("şube_kayıtları", &[]).as_deref(), Some("şk"));
    // Only digits or underscores: no initial that is an identifier → `t`.
    assert_eq!(pg_alias("_1", &[]).as_deref(), Some("t"));
    // Equal to the name (step 6): no alias.
    assert_eq!(pg_alias("t", &[]), None);
    assert_eq!(pg_alias("r", &[]), None);
}

/// Step 1: the custom alias table, schema-qualified first, then the bare name.
#[test]
fn custom_alias_comes_first() {
    let (d, ident, q) = (pg(), pg_ident(), utf8());
    let mut custom = CustomAliases::default();
    custom.insert("customers", "cu");
    custom.insert("sales.customers", "sc");
    let req = |schema, taken: &[Ident]| {
        generate_alias(&AliasRequest {
            dialect: &d,
            ident: &ident,
            quote: &q,
            schema: Some(schema),
            name: "customers",
            taken,
            custom: &custom,
            required: false,
        })
    };
    assert_eq!(req("public", &[]).as_deref(), Some("cu"));
    assert_eq!(req("sales", &[]).as_deref(), Some("sc"));
    // A custom alias still never collides.
    assert_eq!(req("public", &[bare("cu")]).as_deref(), Some("cu2"));
}

/// Step 3: capitals are lowered with the Unicode **simple** lowercase (`İ` → `i`, one code
/// point, never Turkish tailoring and never Rust's full mapping `i̇`).
#[test]
fn non_ascii_capital_initials_use_the_simple_lowercase() {
    assert_eq!(simple_lowercase('İ'), 'i');
    assert_eq!(simple_lowercase('I'), 'i');
    assert_eq!(simple_lowercase('Ş'), 'ş');
    assert_eq!(simple_lowercase('ı'), 'ı');
    assert_eq!(simple_lowercase('Ü'), 'ü');
    assert_eq!(pg_alias("İşlem", &[]).as_deref(), Some("i"));
    assert_eq!(pg_alias("Şube_Kayıt", &[]).as_deref(), Some("şk"));
    assert_eq!(pg_alias("MÜŞTERİ", &[]).as_deref(), Some("m"));
    assert_eq!(pg_alias("müşteriler", &[]).as_deref(), Some("m"));
    assert_eq!(pg_alias("ılık_su", &[]).as_deref(), Some("ıs"));
}

/// Step 4 on PostgreSQL: a non-ASCII alias stays bare only on a known multibyte server
/// encoding (R-M5-52); otherwise the fallback `t`.
#[test]
fn pg_non_ascii_alias_needs_a_known_multibyte_encoding() {
    let (d, custom) = (pg(), CustomAliases::default());
    let ident = IdentCtx::new(DialectId::Postgres);
    let q = QuoteCtx::default();
    let a = generate_alias(&AliasRequest {
        dialect: &d,
        ident: &ident,
        quote: &q,
        schema: None,
        name: "şube_kayıtları",
        taken: &[],
        custom: &custom,
        required: false,
    });
    assert_eq!(a.as_deref(), Some("t"));
}

/// Step 5's collisions follow the server's rule for table aliases: MySQL compares them exactly
/// under `lower_case_table_names = 0`, caselessly under 1, and an unknown value is treated as
/// colliding for every case variant (Turkish `I`/`ı`/`İ`/`i` included).
#[test]
fn collisions_follow_the_server_rule_and_unknown_is_colliding() {
    let d = DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(8, 4, 0)));
    let q = QuoteCtx::default();
    let custom = CustomAliases::default();
    let alias = |lctn: u8, name: &str, taken: &[Ident]| {
        let ident = IdentCtx {
            lower_case_table_names: lctn,
            ..IdentCtx::new(DialectId::MySql)
        };
        generate_alias(&AliasRequest {
            dialect: &d,
            ident: &ident,
            quote: &q,
            schema: Some("hv"),
            name,
            taken,
            custom: &custom,
            required: false,
        })
    };
    assert_eq!(alias(0, "orders", &[bare("O")]).as_deref(), Some("o"));
    assert_eq!(alias(1, "orders", &[bare("O")]).as_deref(), Some("o2"));
    assert_eq!(alias(9, "orders", &[bare("O")]).as_deref(), Some("o2"));
    // Unknown rule: `ı` against `I` may compare equal on the server.
    assert_eq!(alias(9, "ılık", &[bare("I")]).as_deref(), Some("ı2"));
    assert_eq!(alias(9, "İşlem", &[bare("ı")]).as_deref(), Some("i2"));
    // Pinned exact rule: they differ.
    assert_eq!(alias(0, "ılık", &[bare("I")]).as_deref(), Some("ı"));
    // PostgreSQL folds ASCII only: `ı` never meets `I` (which folds to `i`).
    assert_eq!(pg_alias("ılık", &[bare("I")]).as_deref(), Some("ı"));
    assert_eq!(pg_alias("items", &[bare("I")]).as_deref(), Some("i2"));
}

// ## m5-t33b-fr1

/// Step 6 after the suffix: a numbered alias equal to the name tries the next number; a
/// required alias (a self-join) numbers even a name equal to its initials.
#[test]
fn a_numbered_alias_equal_to_the_name_takes_the_next_number() {
    let (d, ident, q) = (pg(), pg_ident(), utf8());
    let mut custom = CustomAliases::default();
    custom.insert("c2", "c");
    let req = |name, taken: &[Ident], required| {
        generate_alias(&AliasRequest {
            dialect: &d,
            ident: &ident,
            quote: &q,
            schema: None,
            name,
            taken,
            custom: &custom,
            required,
        })
    };
    assert_eq!(req("c2", &[bare("c")], false).as_deref(), Some("c3"));
    assert_eq!(req("t", &[], false), None);
    assert_eq!(req("t", &[], true).as_deref(), Some("t2"));
}

/// MySQL 8.0.32 deprecates unquoted names starting with `$`: such a custom alias is not used.
#[test]
fn mysql_custom_alias_starting_with_a_dollar_is_refused() {
    let d = DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(8, 4, 0)));
    let ident = IdentCtx::new(DialectId::MySql);
    let q = QuoteCtx::default();
    let mut custom = CustomAliases::default();
    custom.insert("orders", "$o");
    let a = generate_alias(&AliasRequest {
        dialect: &d,
        ident: &ident,
        quote: &q,
        schema: Some("hv"),
        name: "orders",
        taken: &[],
        custom: &custom,
        required: false,
    });
    assert_eq!(a.as_deref(), Some("o"));
}

// --- through completion -------------------------------------------------------------------

fn complete(text: &str) -> (CompletionList, String) {
    let text = text.to_owned();
    sql_text::stack::spawn_big_stack("alias-test".into(), move || {
        let at = text.find('┃').expect("a caret");
        let clean = text.replacen('┃', "", 1);
        let mut db = SqlDb::new();
        db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(SEED).unwrap()));
        let config = FileConfig {
            connection: Some(ConnId(0)),
            mode: ResolveMode::Playground,
            ..FileConfig::default()
        };
        db.open(
            FileId(0),
            Arc::from(clean.as_str()),
            pg(),
            ClientFlavor::Psql,
            &config,
        );
        let l = completions(
            &db.analysis(),
            FileId(0),
            TextSize::from(at as u32),
            Trigger::Invoked,
            &CompletionConfig::default(),
        )
        .expect("not cancelled");
        (l, clean)
    })
    .expect("a thread")
    .join()
    .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

/// ALIAS-03: a second `customers` beside `customers c` takes `c2`; COMPL-39 (R-M5-56): at the
/// alias position after `customers c1 JOIN customers`, the suggestion is `c` (no collision).
#[test]
fn self_join_alias_is_c2() {
    let (l, clean) = complete("SELECT * FROM customers c JOIN customers┃");
    let first = l.items.first().expect("an item");
    assert_eq!(&*first.label, "customers");
    let r = l.replace_range;
    let got = format!(
        "{}{}{}",
        &clean[..usize::from(r.start())],
        first.insert.text,
        &clean[usize::from(r.end())..]
    );
    assert_eq!(got, "SELECT * FROM customers c JOIN customers c2");

    let (l, _) = complete("SELECT * FROM customers c1 JOIN customers ┃");
    let first = l.items.first().expect("an alias suggestion");
    assert_eq!(&*first.label, "c");
}
