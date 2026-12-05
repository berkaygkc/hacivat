//! ## m5-t39-fr1 (I1; the review's probe P1): what a SQLite `resolve.missing-column` covers on
//! a quoted one-part name and on qualified names. The app's C-M5-10 wording
//! (`hacivat_app::console::lang::is_sqlite_dqs`) reads the item's text and the character before
//! it: only a one-part name written as one quoted identifier (`"nope"`) may be SQLite's string
//! constant; `"t".nope` and `"t"."nope"` name a column of `t` whatever their quotes.

use std::sync::Arc;

use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_lint::LintConfig;
use sql_resolve::ResolveMode;
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_text::{TextRange, TextSize};

const SQLITE: &str = r#"{ "dialect": "sqlite", "search_path": ["main"],
    "schemas": [ { "name": "main", "relations": [
      { "name": "t", "kind": "table", "columns": [
          { "name": "id", "type": "integer", "pk": true } ] } ] } ] }"#;

/// `(code, the item's text, the character before it)` of each missing-column item of `text`.
fn missing_columns(text: &str) -> Vec<(String, String, Option<char>)> {
    let text = text.to_string();
    sql_text::stack::spawn_big_stack("t39-dqs".into(), move || {
        let mut db = SqlDb::new();
        db.set_catalog(
            ConnId(0),
            Arc::new(MemCatalog::from_json(SQLITE).expect("the catalog")),
        );
        let config = FileConfig {
            connection: Some(ConnId(0)),
            mode: ResolveMode::Playground,
            lint: Arc::new(LintConfig {
                budget: std::time::Duration::from_secs(10),
                ..LintConfig::default()
            }),
            ..FileConfig::default()
        };
        db.open(
            FileId(0),
            Arc::from(text.as_str()),
            DialectCtx::new(DialectId::Sqlite, None),
            ClientFlavor::None,
            &config,
        );
        let all = sql_ide::diagnostics::diagnostics_with(
            &db.analysis(),
            FileId(0),
            TextRange::up_to(TextSize::of(text.as_str())),
            None,
        )
        .expect("diagnostics")
        .into_items();
        all.into_iter()
            .filter(|d| {
                matches!(
                    &*d.code,
                    "resolve.missing-column" | "lint.correctness.unknown-column"
                )
            })
            .map(|d| {
                let r = usize::from(d.range.start())..usize::from(d.range.end());
                let before = text[..r.start].chars().last();
                (d.code.to_string(), text[r].to_string(), before)
            })
            .collect()
    })
    .expect("a big stack")
    .join()
    .expect("no panic")
}

#[test]
fn sqlite_missing_column_ranges_on_quoted_names() {
    // One item each, over the whole written name (a qualified one included).
    for (text, written) in [
        (r#"SELECT "nope" FROM t"#, r#""nope""#),
        (r#"SELECT "t".nope FROM t"#, r#""t".nope"#),
        (r#"SELECT "t"."nope" FROM t"#, r#""t"."nope""#),
    ] {
        assert_eq!(
            missing_columns(text),
            [(
                "resolve.missing-column".to_string(),
                written.to_string(),
                Some(' ')
            )],
            "{text}"
        );
    }
}
