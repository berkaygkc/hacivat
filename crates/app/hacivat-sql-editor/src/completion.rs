// ## m5-t01b-seams
//! Completion wiring (Task 38): `request_completion` over the analysis host, the popup's
//! items mapped from `sql-ide`'s kinds. Empty until Task 38: completion is declined.
// ## m5-t38-completion
//!
//! **Task 38 (UI-EDIT-16 with the real service; ADR 0010 `## m5-t38`).**
//! - [`completion_config`]: the `[completion]` settings as `sql_ide::CompletionConfig`
//!   (qualification, aliases, keyword case, the suggestion scope, the custom aliases, the JOIN
//!   settings). Usage counts are added per request ([`usage_stats`]).
//! - [`response`]: a `CompletionAnswer` as the editor's `CompletionResponse`: kinds mapped to
//!   the editor's generic kinds, each item's detail rendered through Fluent (the detail codes of
//!   ADR 0010 `## m5-t33a`, their `-unverified` forms, the relation's row estimate formatted by
//!   the region's number format), the tolerant key folded by the editor's rule, and why an empty
//!   answer is empty ([`CompletionNotice`]).
//! - [`triggers`]: SQL's trigger character (`.`), the words after which a space opens the list
//!   (`FROM`, `JOIN`, `INTO`, `UPDATE`, `TABLE`) and the dialect's quote openers.
//! - Accepted items are counted through the service's usage sink (`record_accepted`), names and
//!   kinds only; a JOIN item or a value is never counted (it is text, not a name).

use std::sync::Arc;

use hacivat_settings::schema as settings;
use hacivat_ui_core::gpui_surface::{App, SharedString};
use hacivat_ui_editor::completion::{UiArg, tolerant_fold, ui_text};
use hacivat_ui_editor::{
    CompletionNotice, CompletionResponse, CompletionTrigger, CompletionTriggers, ItemEdit,
    ItemKind, PopupItem, ValidFor,
};
use sql_dialect::DialectId;
use sql_ide::completion::alias::CustomAliases;
use sql_ide::completion::insert::{
    AliasMode, InsertConfig, KeywordCase, QualifyConfig, QualifyPolicy, SuggestScope,
};
use sql_ide::completion::joins::{JoinSettings, OperandOrder};
use sql_ide::completion::rank::UsageStats;
use sql_ide::{CompletionConfig, CompletionItem, Trigger};
use sql_syntax::DiagArg;

use crate::service::CompletionAnswer;
use crate::usage::UsageScore;

/// How many of a profile's best-used names rank a request.
pub(crate) const USAGE_TOP: usize = 200;

/// The words after which a typed space opens the list (D-071, `completion.after_relation_keyword`).
const AFTER_WORDS: &[&str] = &["FROM", "JOIN", "INTO", "UPDATE", "TABLE"];

/// How completion activates in a document of `dialect` (UI-EDIT-16 step 2): `.` after a name,
/// a space after a relation keyword, and the characters that open a quoted name there.
pub(crate) fn triggers(dialect: DialectId) -> CompletionTriggers {
    let word_openers: &'static [char] = match dialect {
        DialectId::MySql | DialectId::MariaDb => &['`', '"'],
        DialectId::Sqlite => &['"', '`', '['],
        _ => &['"'],
    };
    CompletionTriggers {
        chars: &['.'],
        after_words: AFTER_WORDS,
        word_openers,
    }
}

/// What asked, as `sql-ide` names it.
pub(crate) fn trigger_of(t: CompletionTrigger) -> Trigger {
    match t {
        CompletionTrigger::Invoked => Trigger::Invoked,
        CompletionTrigger::Typed(_) => Trigger::Typing,
        CompletionTrigger::TriggerChar(c) => Trigger::Character(c),
    }
}

/// The `[completion]` settings as completion reads them (ADR 0010 `## m5-t33b` and
/// `## m5-t42-fr1` carries). The profile's virtual-FK rules (`[completion]` of the profile's
/// data file) are not read here: `joins.vfk_rules` stays empty.
pub fn completion_config(s: &settings::CompletionSettings) -> CompletionConfig {
    let policy = |p: settings::QualifyPolicy| match p {
        settings::QualifyPolicy::Always => QualifyPolicy::Always,
        settings::QualifyPolicy::OnCollisions => QualifyPolicy::OnCollisions,
        settings::QualifyPolicy::Never => QualifyPolicy::Never,
    };
    let aliases = match s.aliases {
        settings::AliasMode::Off => AliasMode::Off,
        settings::AliasMode::Plain => AliasMode::Plain,
        settings::AliasMode::WithAs => AliasMode::WithAs,
    };
    let mut custom_aliases = CustomAliases::default();
    for (table, alias) in s.custom_aliases.iter() {
        custom_aliases.insert(table, alias);
    }
    CompletionConfig {
        after_relation_keyword: s.after_relation_keyword,
        insertion: InsertConfig {
            qualify: QualifyConfig {
                database: policy(s.qualify.database),
                schema: policy(s.qualify.schema),
                table: policy(s.qualify.table),
            },
            aliases,
            keyword_case: match s.keyword_case {
                settings::CompletionKeywordCase::AsTyped => KeywordCase::AsTyped,
                settings::CompletionKeywordCase::Upper => KeywordCase::Upper,
                settings::CompletionKeywordCase::Lower => KeywordCase::Lower,
            },
            suggest_scope: match s.suggest_scope {
                settings::SuggestScope::SearchPath => SuggestScope::SearchPath,
                settings::SuggestScope::AllSchemas => SuggestScope::AllSchemas,
            },
            custom_aliases,
        },
        joins: JoinSettings {
            operand_order: match s.join_operand_order {
                settings::JoinOperandOrder::ExistingFirst => OperandOrder::ExistingFirst,
                settings::JoinOperandOrder::NewFirst => OperandOrder::NewFirst,
            },
            name_heuristics: s.name_heuristics,
            use_aliases: aliases != AliasMode::Off,
            ..JoinSettings::default()
        },
        ..CompletionConfig::default()
    }
}

/// The `sql-ide` kinds an editor kind stands for (usage counts are kept by the editor's kind).
fn ide_kinds(k: ItemKind) -> &'static [sql_ide::ItemKind] {
    use sql_ide::ItemKind as K;
    match k {
        ItemKind::Keyword => &[K::Keyword],
        ItemKind::Namespace => &[K::Schema, K::Database],
        ItemKind::Record => &[K::Table, K::View],
        ItemKind::Field => &[K::Column],
        ItemKind::Function => &[K::Function, K::Procedure],
        ItemKind::Variable => &[K::Alias, K::Cte],
        ItemKind::Snippet | ItemKind::Text => &[],
    }
}

/// Whether an accepted item of `kind` is a name worth counting (R-M5-15: names and kinds only;
/// a JOIN clause or a value is text).
pub(crate) fn counts(kind: ItemKind) -> bool {
    !ide_kinds(kind).is_empty()
}

/// The usage counts a request ranks with (`completion.usage_ranking`; the app's sink answers
/// none while it is off, history is off or the console is private).
pub(crate) fn usage_stats(scores: &[UsageScore]) -> UsageStats {
    let mut stats = UsageStats::default();
    for s in scores {
        for k in ide_kinds(s.kind) {
            stats.add_decayed(*k, &s.name, s.score);
        }
    }
    stats
}

/// The editor's generic kind of a `sql-ide` kind (its glyph and accessible name).
fn kind_of(k: sql_ide::ItemKind) -> ItemKind {
    use sql_ide::ItemKind as K;
    match k {
        K::Keyword => ItemKind::Keyword,
        K::Schema | K::Database => ItemKind::Namespace,
        K::Table | K::View => ItemKind::Record,
        K::Column => ItemKind::Field,
        K::Function | K::Procedure => ItemKind::Function,
        K::Alias | K::Cte | K::Variable | K::Parameter => ItemKind::Variable,
        K::Join => ItemKind::Snippet,
        _ => ItemKind::Text,
    }
}

/// The Fluent id of a kind's word ("table", "column").
fn kind_word(k: sql_ide::ItemKind) -> &'static str {
    use sql_ide::ItemKind as K;
    match k {
        K::Keyword => "hv-compl-kind-keyword",
        K::Schema => "hv-compl-kind-schema",
        K::Database => "hv-compl-kind-database",
        K::Table => "hv-compl-kind-table",
        K::View => "hv-compl-kind-view",
        K::Column => "hv-compl-kind-column",
        K::Alias => "hv-compl-kind-alias",
        K::Cte => "hv-compl-kind-cte",
        K::Function => "hv-compl-kind-function",
        K::Procedure => "hv-compl-kind-procedure",
        K::Type => "hv-compl-kind-type",
        K::Join => "hv-compl-kind-join",
        K::Parameter => "hv-compl-kind-parameter",
        K::Variable => "hv-compl-kind-variable",
        K::Setting => "hv-compl-kind-setting",
        _ => "hv-compl-kind-value",
    }
}

/// An item's detail line, rendered through Fluent: the detail code's message with its
/// arguments (SQL text verbatim; the row estimate as a number of the region's format), marked
/// "not verified" for a `-unverified` code; the kind's word for a code this build does not
/// know or an argument missing.
pub(crate) fn detail_text(item: &CompletionItem, cx: &App) -> SharedString {
    let kind = ui_text(cx, kind_word(item.kind), &[]);
    let Some(m) = &item.detail else {
        return kind;
    };
    let (code, unverified) = match m.code.strip_suffix("-unverified") {
        Some(c) => (c, true),
        None => (&*m.code, false),
    };
    let sql = |i: usize| match m.args.get(i) {
        Some(DiagArg::Sql(s)) => Some(UiArg::Text(SharedString::from(s.to_string()))),
        _ => None,
    };
    let int = |i: usize| match m.args.get(i) {
        Some(DiagArg::Int(n)) => u64::try_from(*n).ok().map(UiArg::Count),
        _ => None,
    };
    let one = |id: &'static str, name: &'static str, arg: Option<UiArg>| {
        arg.map(|a| ui_text(cx, id, &[(name, a)]))
    };
    let base = match code {
        "compl.detail.column" => one("hv-compl-detail-column", "item", sql(0)),
        "compl.detail.outer-column" => one("hv-compl-detail-outer-column", "item", sql(0)),
        "compl.detail.output-column" => Some(ui_text(cx, "hv-compl-detail-output-column", &[])),
        "compl.detail.relation" => sql(0).map(|schema| {
            let k = ("kind", UiArg::Text(kind.clone()));
            match int(1) {
                Some(rows) => ui_text(
                    cx,
                    "hv-compl-detail-relation-rows",
                    &[k, ("schema", schema), ("rows", rows)],
                ),
                None => ui_text(cx, "hv-compl-detail-relation", &[k, ("schema", schema)]),
            }
        }),
        "compl.detail.cte" => Some(ui_text(cx, "hv-compl-kind-cte", &[])),
        "compl.detail.file-ddl" => Some(ui_text(cx, "hv-compl-detail-file-ddl", &[])),
        "compl.detail.schema" => Some(ui_text(cx, "hv-compl-kind-schema", &[])),
        "compl.detail.database" => Some(ui_text(cx, "hv-compl-kind-database", &[])),
        "compl.detail.function" => one("hv-compl-detail-function", "schema", sql(0)),
        "compl.detail.builtin-function" => {
            Some(ui_text(cx, "hv-compl-detail-builtin-function", &[]))
        }
        "compl.detail.type" => one("hv-compl-detail-type", "schema", sql(0)),
        "compl.detail.setting" => Some(ui_text(cx, "hv-compl-kind-setting", &[])),
        "compl.detail.pragma" => Some(ui_text(cx, "hv-compl-detail-pragma", &[])),
        "compl.detail.enum-label" => one("hv-compl-detail-enum-label", "type", sql(0)),
        "compl.detail.alias" => one("hv-compl-detail-alias", "relation", sql(0)),
        "compl.detail.join" => one("hv-compl-detail-join", "schema", sql(0)),
        "compl.detail.join-condition" => sql(0).zip(sql(1)).map(|(l, r)| {
            ui_text(
                cx,
                "hv-compl-detail-join-condition",
                &[("left", l), ("right", r)],
            )
        }),
        "compl.detail.all-columns" => Some(ui_text(cx, "hv-compl-detail-all-columns", &[])),
        _ => None,
    };
    let base = base.unwrap_or(kind);
    if unverified {
        ui_text(
            cx,
            "hv-compl-detail-unverified",
            &[("detail", UiArg::Text(base))],
        )
    } else {
        base
    }
}

/// One popup row of `item`.
fn popup_item(item: &CompletionItem, cx: &App) -> PopupItem {
    let text: &str = &item.insert.text;
    let caret = item
        .insert
        .caret
        .map(usize::from)
        .filter(|c| *c <= text.len() && text.is_char_boundary(*c));
    PopupItem {
        label: SharedString::from(item.label.to_string()),
        kind: kind_of(item.kind),
        detail: Some(detail_text(item, cx)),
        insert: ItemEdit {
            text: SharedString::from(text.to_string()),
            caret,
            additional: Arc::from([]),
        },
        sort_score: item.sort_score,
        preselect: item.preselect,
        filter_key: SharedString::from(item.filter_key.to_string()),
        tolerant_key: SharedString::from(tolerant_fold(&item.filter_key)),
    }
}

/// The editor's response to `answer`. `bound`: the document is bound to a catalog that has not
/// failed, so an incomplete, empty answer means names are loading ("Loading…"); without one it
/// is "No suggestions".
pub(crate) fn response(answer: &CompletionAnswer, bound: bool, cx: &App) -> CompletionResponse {
    let list = &answer.list;
    let items: Arc<[PopupItem]> = list.items.iter().map(|i| popup_item(i, cx)).collect();
    let notice = if !items.is_empty() {
        None
    } else if answer.timed_out {
        Some(CompletionNotice::TimedOut)
    } else if list.unavailable {
        Some(CompletionNotice::NotHere)
    } else if list.is_incomplete && bound {
        Some(CompletionNotice::Loading)
    } else {
        Some(CompletionNotice::Empty)
    };
    let r = list.replace_range;
    CompletionResponse {
        version: answer.version,
        items,
        replace: usize::from(r.start())..usize::from(r.end()),
        valid_for: match list.valid_for {
            sql_ide::ValidFor::IdentifierPrefix => ValidFor::WordExtension,
            sql_ide::ValidFor::Nothing => ValidFor::Version,
        },
        is_incomplete: list.is_incomplete,
        notice,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `[completion]` key reaches `CompletionConfig` (the `## m5-t42-fr1` carry: the
    /// suggestion scope and the custom aliases, one `insert` per pair).
    #[test]
    fn every_completion_setting_reaches_the_config() {
        let mut s = settings::CompletionSettings {
            after_relation_keyword: false,
            aliases: settings::AliasMode::WithAs,
            qualify: settings::QualifySettings {
                database: settings::QualifyPolicy::Always,
                schema: settings::QualifyPolicy::Never,
                table: settings::QualifyPolicy::Always,
            },
            keyword_case: settings::CompletionKeywordCase::Lower,
            join_operand_order: settings::JoinOperandOrder::NewFirst,
            name_heuristics: false,
            suggest_scope: settings::SuggestScope::AllSchemas,
            ..settings::CompletionSettings::default()
        };
        let table = settings::AliasTable::new("sales.customers").expect("a table");
        let word = settings::AliasWord::new("cu").expect("an alias");
        assert!(s.custom_aliases.insert(table, word));
        let c = completion_config(&s);
        assert!(!c.after_relation_keyword);
        let i = &c.insertion;
        assert_eq!(i.aliases, AliasMode::WithAs);
        assert_eq!(i.qualify.database, QualifyPolicy::Always);
        assert_eq!(i.qualify.schema, QualifyPolicy::Never);
        assert_eq!(i.qualify.table, QualifyPolicy::Always);
        assert_eq!(i.keyword_case, KeywordCase::Lower);
        assert_eq!(i.suggest_scope, SuggestScope::AllSchemas);
        assert_eq!(
            i.custom_aliases.find(Some("sales"), "customers"),
            Some("cu")
        );
        assert_eq!(c.joins.operand_order, OperandOrder::NewFirst);
        assert!(!c.joins.name_heuristics);
        assert!(c.joins.use_aliases);
        s.aliases = settings::AliasMode::Off;
        assert!(!completion_config(&s).joins.use_aliases);
        // The defaults are `sql-ide`'s defaults.
        assert_eq!(
            completion_config(&settings::CompletionSettings::default()),
            CompletionConfig::default()
        );
    }

    #[test]
    fn usage_follows_the_kinds_an_editor_kind_stands_for() {
        let scores = [UsageScore {
            kind: ItemKind::Record,
            name: Arc::from("orders"),
            score: 3.0,
        }];
        let stats = usage_stats(&scores);
        assert_ne!(stats, UsageStats::default());
        assert!(!counts(ItemKind::Snippet), "a JOIN clause is no name");
        assert!(counts(ItemKind::Field));
    }

    #[test]
    fn sql_triggers_by_dialect() {
        let pg = triggers(DialectId::Postgres);
        assert_eq!(pg.chars, &['.']);
        assert_eq!(pg.word_openers, &['"']);
        assert!(pg.after_words.contains(&"FROM") && pg.after_words.contains(&"JOIN"));
        assert!(triggers(DialectId::MySql).word_openers.contains(&'`'));
        assert!(triggers(DialectId::Sqlite).word_openers.contains(&'['));
    }
}
