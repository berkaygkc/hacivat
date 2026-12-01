//! M5 Task 10: the COMPL, JOIN, ALIAS and QUAL corpus rows (`sql-testkit`'s
//! `corpus/datagrip/{compl,join,alias,qual}.toml`, ALG-TEST-01) through `sql_ide::completions`.
//!
//! A row runs once its task (T33a, T33b, T34) flips it from `pending` to `active`; the flipping
//! task also wires here what the row needs and the seam cannot take yet (the text, the catalog
//! fixture and the resolve mode through the analysis host, Task 25; the settings of
//! [`config`]). Until then an active row fails (F31): the seam's empty list fails every row
//! (`sql-testkit`'s `fail_closed_answers_fail_every_runnable_row`).

use sql_ide::{CompletionConfig, CompletionItem, ItemKind, Trigger, completions};
use sql_sema::{FileId, SqlDb};
use sql_testkit::golden::ide::{
    CaseKind, CompletionOut, IdeCase, ItemOut, Prepared, check_completion, pending, run_active,
};
use sql_text::TextSize;

const FAMILIES: [&str; 4] = ["compl", "join", "alias", "qual"];

/// The completion settings of a row. A setting the seam cannot take yet fails the row.
fn config(p: &Prepared) -> Result<CompletionConfig, String> {
    if let Some(key) = p.settings.keys().next() {
        return Err(format!(
            "setting {key} is not wired into CompletionConfig yet"
        ));
    }
    Ok(CompletionConfig::default())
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
        // Task 33a names the "outer level" detail code (COMPL-15).
        outer: i.detail.as_ref().is_some_and(|m| m.code.contains("outer")),
        preselect: i.preselect,
    }
}

/// The completion at the row's caret.
fn complete(_case: &IdeCase, p: &Prepared) -> Result<CompletionOut, String> {
    let cfg = config(p)?;
    let caret = p.caret.ok_or("a completion row has a caret")?;
    let at = TextSize::try_from(caret).map_err(|e| e.to_string())?;
    // Task 25's analysis host takes the text, the catalog (`p.catalog`) and the mode
    // (`p.mode`); the seam has no input yet, so this asks an empty analysis.
    let db = SqlDb::new();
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
