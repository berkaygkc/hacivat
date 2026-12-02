//! M5 Task 10: the COMPL, JOIN, ALIAS and QUAL corpus rows (`sql-testkit`'s
//! `corpus/datagrip/{compl,join,alias,qual}.toml`, ALG-TEST-01) through `sql_ide::completions`.
//!
//! A row runs once its task (T33a, T33b, T34) flips it from `pending` to `active`; the flipping
//! task also wires here what the row needs and the seam cannot take yet (the text, the catalog
//! fixture and the resolve mode through the analysis host, Task 25; the settings of
//! [`config`]). Until then an active row fails (F31): the seam's empty list fails every row
//! (`sql-testkit`'s `fail_closed_answers_fail_every_runnable_row`).

use std::sync::Arc;

use sql_catalog::MemCatalog;
use sql_dialect::ClientFlavor;
use sql_ide::completion::insert::{AliasMode, QualifyPolicy, SuggestScope};
use sql_ide::completion::joins::OperandOrder;
use sql_ide::{CompletionConfig, CompletionItem, ItemKind, Trigger, completions};
use sql_resolve::ResolveMode;
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_testkit::golden::ide::{
    self, CaseKind, CompletionOut, IdeCase, ItemOut, Prepared, check_completion, pending,
    run_active,
};
use sql_text::TextSize;

const FAMILIES: [&str; 4] = ["compl", "join", "alias", "qual"];

/// The completion settings of a row. A setting the seam cannot take yet fails the row.
fn config(p: &Prepared) -> Result<CompletionConfig, String> {
    let mut cfg = CompletionConfig::default();
    for (key, value) in &p.settings {
        // ## m5-t33b: SQL-COMPL-03/04's settings; ## m5-t34: the JOIN settings (Task 1c's keys).
        let ins = &mut cfg.insertion;
        let text = || {
            value
                .as_str()
                .ok_or_else(|| format!("setting {key}: not a string: {value}"))
        };
        let policy = || match text()? {
            "always" => Ok(QualifyPolicy::Always),
            "on_collisions" => Ok(QualifyPolicy::OnCollisions),
            "never" => Ok(QualifyPolicy::Never),
            other => Err(format!("setting {key}: unknown value {other:?}")),
        };
        match key.as_str() {
            "completion.qualify.database" => ins.qualify.database = policy()?,
            "completion.qualify.schema" => ins.qualify.schema = policy()?,
            "completion.qualify.table" => ins.qualify.table = policy()?,
            "completion.aliases" => {
                ins.aliases = match text()? {
                    "off" | "none" => AliasMode::Off,
                    "plain" => AliasMode::Plain,
                    "with_as" => AliasMode::WithAs,
                    other => return Err(format!("setting {key}: unknown value {other:?}")),
                };
                cfg.joins.use_aliases = ins.aliases != AliasMode::Off;
            }
            "completion.suggest_scope" => {
                ins.suggest_scope = match text()? {
                    "search_path" => SuggestScope::SearchPath,
                    "all_schemas" => SuggestScope::AllSchemas,
                    other => return Err(format!("setting {key}: unknown value {other:?}")),
                }
            }
            "completion.custom_aliases" => {
                let table = value
                    .as_table()
                    .ok_or_else(|| format!("setting {key}: not a table: {value}"))?;
                for (name, alias) in table {
                    let alias = alias
                        .as_str()
                        .ok_or_else(|| format!("setting {key}.{name}: not a string"))?;
                    ins.custom_aliases.insert(name, alias);
                }
            }
            "completion.name_heuristics" => {
                cfg.joins.name_heuristics = value
                    .as_bool()
                    .ok_or_else(|| format!("setting {key}: not a boolean: {value}"))?;
            }
            "completion.join_operand_order" => {
                cfg.joins.operand_order = match text()? {
                    "existing_first" => OperandOrder::ExistingFirst,
                    "new_first" => OperandOrder::NewFirst,
                    other => return Err(format!("setting {key}: unknown value {other:?}")),
                }
            }
            _ => {
                return Err(format!(
                    "setting {key} is not wired into CompletionConfig yet"
                ));
            }
        }
    }
    Ok(cfg)
}

fn kind_name(k: ItemKind) -> String {
    let name = match k {
        ItemKind::Keyword => "keyword",
        ItemKind::Schema => "schema",
        ItemKind::Database => "database",
        ItemKind::Table => "table",
        ItemKind::View => "view",
        ItemKind::Column => "column",
        ItemKind::Alias => "alias",
        ItemKind::Cte => "cte",
        ItemKind::Function => "function",
        ItemKind::Procedure => "procedure",
        ItemKind::Type => "type",
        ItemKind::Join => "join",
        ItemKind::Parameter => "parameter",
        ItemKind::Variable => "variable",
        // ## m5-t33a
        ItemKind::Setting => "setting",
        ItemKind::Value => "value",
        _ => "other",
    };
    name.to_owned()
}

fn item(i: &CompletionItem) -> ItemOut {
    ItemOut {
        label: i.label.to_string(),
        kind: kind_name(i.kind),
        insert: i.insert.text.to_string(),
        caret: i.insert.caret.map(usize::from),
        // ## m5-t33a: a column of an outer level is `compl.detail.outer-column` (COMPL-15).
        outer: i
            .detail
            .as_ref()
            .is_some_and(|m| &*m.code == "compl.detail.outer-column"),
        preselect: i.preselect,
    }
}

/// The completion at the row's caret.
fn complete(_case: &IdeCase, p: &Prepared) -> Result<CompletionOut, String> {
    let cfg = config(p)?;
    let caret = p.caret.ok_or("a completion row has a caret")?;
    let at = TextSize::try_from(caret).map_err(|e| e.to_string())?;
    // ## m5-t33a: the row's text, catalog fixture and resolve mode through Task 25's database.
    let mut db = SqlDb::new();
    let connection = match &p.catalog {
        Some(path) => {
            let json = std::fs::read_to_string(path).map_err(|e| format!("{path:?}: {e}"))?;
            let cat = MemCatalog::from_json(&json).map_err(|e| format!("{path:?}: {e:?}"))?;
            db.set_catalog(ConnId(0), Arc::new(cat));
            Some(ConnId(0))
        }
        None => None,
    };
    let config = FileConfig {
        connection,
        mode: match p.mode {
            ide::ResolveMode::Playground => ResolveMode::Playground,
            ide::ResolveMode::Script => ResolveMode::Script,
        },
        ..FileConfig::default()
    };
    db.open(
        FileId(0),
        Arc::from(p.text.as_str()),
        p.ctx,
        ClientFlavor::None,
        &config,
    );
    let list = completions(&db.analysis(), FileId(0), at, Trigger::Invoked, &cfg)
        .map_err(|e| format!("cancelled: {e:?}"))?;
    Ok(CompletionOut {
        items: list.items.iter().map(item).collect(),
        replace: usize::from(list.replace_range.start())..usize::from(list.replace_range.end()),
    })
}

/// `f` on a 16 MiB thread, as every analysis read runs (R-M5-25).
fn on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let thread = sql_text::stack::spawn_big_stack("compl-corpus".into(), f).expect("a thread");
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

#[test]
fn compl_join_alias_qual_cases() {
    let tally = on_big_stack(|| {
        run_active(&FAMILIES, &[CaseKind::Completion], |case, p| {
            let out = complete(case, p)?;
            check_completion(case, p, &out)
        })
    });
    // COMPL 50 + JOIN 17 + ALIAS 8 + QUAL 6 rows: 3 skipped, 14 divergent, 64 runnable.
    assert_eq!(tally.skipped, 3);
    assert_eq!(tally.divergent, 14);
    assert_eq!(tally.ran + tally.pending, 64);
}

/// The M5 gate (E3): every runnable row is flipped and runs.
#[test]
#[ignore = "M5 gate E3: no pending COMPL/JOIN/ALIAS/QUAL row"]
fn no_pending_completion_rows_at_the_gate() {
    assert_eq!(pending(&FAMILIES), Vec::<String>::new());
}
