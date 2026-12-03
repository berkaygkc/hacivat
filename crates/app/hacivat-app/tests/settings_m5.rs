//! M5 Task 42: the Settings rows for completion, formatting and lint (`design/m5-language`
//! surface 7), the Editor section's M5 rows (`editor.soft_wrap`, `editor.resolve_mode.*`), the
//! formatter preview, the lint rule table with the project file's note, and "Clear completion
//! history" (R-M5-15), also run when a profile is deleted (R-M5-47).

mod support;

use std::sync::Arc;

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use hacivat_app::settings_ui::fixtures as settings_fixtures;
use hacivat_app::settings_ui::rows::{self, Section};
use hacivat_app::settings_ui::{SearchRow, filter_rows, lint, select_rows, settings_rows};
use hacivat_app::shell::flush_pending_writes;
use hacivat_exec::history::usage::{self, UsageItem, UsageKind};
use hacivat_exec::history::{HistoryMeta, HistoryOrigin};
use hacivat_l10n::{
    Catalogs, FormatInputs, L10n, MatchMode, NegotiationCtx, PrefSource, SearchOpts, build_runtime,
    negotiate,
};
use hacivat_proto::{EnvTag, ProfileId};
use hacivat_settings::{
    AliasMode, AliasTable, AliasWord, BlankLines, CaseStyle, CommaStyle, CompletionKeywordCase,
    CustomAliases, FormatIndent, FormatPreset, IdentifierCase, JoinOperandOrder, LINT_RULE_IDS,
    LineWidth, LintLevel, LocalPaths, LogicalOperatorStyle, QualifyPolicy, ResolveModeSetting,
    Settings, SuggestScope,
};
use support::*;

// ---- helpers ----------------------------------------------------------------------------------

/// A shell over a fresh root in `lang` with the settings tab open.
fn settings_tab(
    cx: &mut TestAppContext,
    lang: &str,
) -> (&'static mut VisualTestContext, LocalPaths) {
    let root = temp_root();
    let paths = LocalPaths::under(&root);
    write(
        paths.settings_toml(),
        "version = 1\n\n[ui]\ntime_zone = \"UTC\"\n",
    );
    let vcx = shell_at(cx, &root, lang);
    // The formatter preview answers from a thread of its own (a big stack): it wakes the page's
    // task from outside GPUI's test scheduler.
    vcx.executor().allow_parking();
    with_ws(vcx, |w, window, cx| {
        w.open_registered_tab("settings", window, cx)
    });
    vcx.run_until_parked();
    (vcx, paths)
}

fn selector(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn bounds(vcx: &mut VisualTestContext, name: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
    vcx.debug_bounds(selector(name.to_string()))
}

fn click_at(vcx: &mut VisualTestContext, name: &str) {
    reveal(vcx, name);
    let at = bounds(vcx, name)
        .unwrap_or_else(|| panic!("`{name}` is not on screen"))
        .center();
    vcx.simulate_click(at, Modifiers::none());
    vcx.run_until_parked();
}

/// Scrolls the settings rows until `name` is inside the page (the tab shares the window with
/// the results pane, so a long page scrolls), as a wheel over the rows does.
fn reveal(vcx: &mut VisualTestContext, name: &str) {
    for _ in 0..20 {
        let (Some(b), Some(page)) = (bounds(vcx, name), bounds(vcx, "settings-page")) else {
            return;
        };
        // The search field's band sits over the rows' top.
        let (top, bottom) = (page.top() + gpui::px(64.0), page.bottom() - gpui::px(8.0));
        let dy = if b.bottom() > bottom {
            bottom - b.bottom()
        } else if b.top() < top && b.top() >= page.top() - gpui::px(4000.0) {
            top - b.top()
        } else {
            return;
        };
        vcx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(page.center().x, page.center().y + gpui::px(40.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), dy)),
            ..Default::default()
        });
        redraw_full(vcx);
    }
}

fn show(vcx: &mut VisualTestContext, section: Section) {
    let index = Section::ALL
        .iter()
        .position(|s| *s == section)
        .expect("a section");
    click_at(vcx, &format!("settings-nav-{index}"));
}

/// Chooses `value` on row `key` as the pointer does: its segment, or its Select's menu item.
fn click_segment(vcx: &mut VisualTestContext, key: &str, value: &str) {
    let index = vcx
        .cx
        .read(|cx| rows::choices(cx, key))
        .iter()
        .position(|c| c.value == value)
        .unwrap_or_else(|| panic!("`{key}` has no choice `{value}`"));
    if select_rows::is_select(key) {
        click_at(vcx, &format!("settings-select-{key}"));
        click_at(vcx, &format!("menu-item-{index}"));
    } else {
        click_at(vcx, &format!("segmented-{key}-{index}"));
    }
}

fn label_with_id(vcx: &VisualTestContext, id: &str) -> Option<String> {
    let needle = format!("#{id}");
    registry_frame(vcx)
        .into_iter()
        .find(|r| r.path.ends_with(&needle))
        .map(|r| strip(&r.text))
}

fn drawn(vcx: &VisualTestContext) -> Vec<String> {
    registry_frame(vcx)
        .into_iter()
        .map(|r| strip(&r.text))
        .collect()
}

fn strip(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
        .collect()
}

fn settings(vcx: &VisualTestContext) -> Settings {
    vcx.cx
        .read(|cx| cx.global::<hacivat_app::AppState>().settings.clone())
}

fn file(vcx: &VisualTestContext, paths: &LocalPaths) -> String {
    vcx.cx.update(flush_pending_writes);
    vcx.run_until_parked();
    std::fs::read_to_string(paths.settings_toml()).expect("settings.toml")
}

/// Replaces the text of the field `name` with `text` and presses Enter.
fn type_in(vcx: &mut VisualTestContext, name: &str, text: &str) {
    click_at(vcx, name);
    vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    vcx.simulate_keystrokes("backspace");
    vcx.simulate_input(text);
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
}

fn l10n_for(tag: &str) -> L10n {
    let catalogs = Catalogs::embedded();
    let ctx = NegotiationCtx {
        sources: vec![PrefSource::Setting(tag.to_string())],
        ..Default::default()
    };
    let neg = negotiate(&ctx, catalogs.locales());
    L10n::new(build_runtime(
        &catalogs,
        &neg,
        &FormatInputs::new(&neg, "UTC"),
        1,
    ))
}

fn tolerant() -> SearchOpts {
    SearchOpts {
        turkish_tolerant: true,
        mode: MatchMode::Contains,
    }
}

/// `text` with the Turkish letters typed on a keyboard without them (D-074's tolerant search
/// must still find the row).
fn ascii_folded(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'ı' | 'İ' => 'i',
            'ş' | 'Ş' => 's',
            'ç' | 'Ç' => 'c',
            'ğ' | 'Ğ' => 'g',
            'ö' | 'Ö' => 'o',
            'ü' | 'Ü' => 'u',
            c => c,
        })
        .collect()
}

/// Every key M5 adds to `settings.toml` (Task 1c's and Task 42's), as the store writes them:
/// each setting set away from its default and saved over a new file.
fn m5_keys() -> Vec<String> {
    let mut s = Settings::default();
    s.editor.soft_wrap = true;
    s.editor.resolve_mode.console = ResolveModeSetting::Script;
    s.editor.resolve_mode.file = ResolveModeSetting::Playground;
    let c = &mut s.completion;
    c.auto_popup = false;
    c.after_relation_keyword = false;
    c.aliases = AliasMode::WithAs;
    c.qualify.database = QualifyPolicy::Always;
    c.qualify.schema = QualifyPolicy::Always;
    c.qualify.table = QualifyPolicy::Always;
    c.keyword_case = CompletionKeywordCase::Upper;
    c.join_operand_order = JoinOperandOrder::NewFirst;
    c.name_heuristics = false;
    c.usage_ranking = false;
    c.suggest_scope = SuggestScope::AllSchemas;
    let mut aliases = CustomAliases::default();
    aliases.insert(
        AliasTable::new("customers").unwrap(),
        AliasWord::new("cu").unwrap(),
    );
    c.custom_aliases = aliases;
    let f = &mut s.format;
    f.preset = FormatPreset::Compact;
    f.on_save = true;
    f.line_width = LineWidth::new(80);
    f.indent = Some(FormatIndent::Tab);
    f.keyword_case = Some(CaseStyle::Lower);
    f.type_case = Some(CaseStyle::Upper);
    f.function_case = Some(CaseStyle::Upper);
    f.literal_case = Some(CaseStyle::Lower);
    f.identifier_case = Some(IdentifierCase::Preserve);
    f.comma = Some(CommaStyle::Leading);
    f.logical_operator = Some(LogicalOperatorStyle::After);
    f.align_aliases = Some(true);
    f.align_column_defs = Some(true);
    f.align_assignments = Some(true);
    f.values_matrix = Some(false);
    f.blank_lines_between_statements = BlankLines::new(2);
    f.semicolon_newline = Some(true);
    f.final_newline = Some(true);
    for id in LINT_RULE_IDS {
        s.lint.rules.insert((*id).to_string(), LintLevel::Off);
    }
    s.lint.missing_group_by_on_sqlite = false;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.toml");
    hacivat_settings::save_changes(&path, &Settings::default(), &s).unwrap();
    let mut table = String::new();
    let mut keys = Vec::new();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            table = name.to_string();
        } else if let Some((key, _)) = line.split_once(" =") {
            let key = key.trim_matches('"');
            if !table.is_empty() {
                keys.push(format!("{table}.{key}"));
            }
        }
    }
    keys
}

fn runtime(vcx: &VisualTestContext) -> tokio::runtime::Handle {
    vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .core_runtime()
            .handle()
            .clone()
    })
}

fn meta(profile: ProfileId) -> HistoryMeta {
    HistoryMeta {
        profile,
        console: 1,
        private: false,
        origin: HistoryOrigin::Console,
    }
}

/// Counts one use of `name` for `profile` (as accepting a suggestion does, Task 38).
fn record(vcx: &VisualTestContext, profile: ProfileId, kind: UsageKind, name: &str) {
    let store = vcx
        .cx
        .read(hacivat_app::history::store)
        .expect("the history store");
    let item = UsageItem {
        kind,
        name: Arc::from(name),
    };
    let rt = runtime(vcx);
    let fut = usage::record(&store, &meta(profile), item, 1_764_000_000_000);
    rt.block_on(fut).expect("recorded");
}

/// The names `profile`'s usage table ranks.
fn top(vcx: &VisualTestContext, profile: ProfileId) -> Vec<String> {
    let store = vcx
        .cx
        .read(hacivat_app::history::store)
        .expect("the history store");
    let rt = runtime(vcx);
    rt.block_on(usage::top(&store, profile, None, 50, 1_764_000_000_000))
        .expect("the usage table")
        .into_iter()
        .map(|s| s.item.name.to_string())
        .collect()
}

/// A connections shell with the history open and two profiles, each with one counted name.
fn shell_with_usage(
    cx: &mut TestAppContext,
) -> (&'static mut VisualTestContext, ProfileId, ProfileId) {
    let vcx = shell_with_connections_prepared(
        cx,
        "en",
        Arc::new(hacivat_secrets::MemoryBackend::new()),
        |_| {},
    );
    in_window(vcx, |window, _| window.activate_window());
    let a = add_profile(
        vcx,
        test_profile("orders-dev", Some(EnvTag::Dev), "127.0.0.1"),
    );
    let b = add_profile(vcx, test_profile("crm-dev", Some(EnvTag::Dev), "127.0.0.2"));
    wait_until(vcx, "the history store", |vcx| {
        vcx.cx.read(|cx| hacivat_app::history::store(cx).is_some())
    });
    record(vcx, a, UsageKind::Table, "public.orders");
    record(vcx, b, UsageKind::Column, "şehir");
    assert_eq!(top(vcx, a), ["public.orders"]);
    assert_eq!(top(vcx, b), ["şehir"]);
    (vcx, a, b)
}

// ---- the plan's tests ---------------------------------------------------------------------------

/// Every M5 key has a row in its section, and searching for the row's title finds it: in the
/// page (English) and through the Turkish-tolerant index (Turkish, typed without Turkish
/// letters; and the English title in a Turkish UI, D-074).
#[gpui::test]
fn every_m5_key_has_a_row_and_a_search_hit(cx: &mut TestAppContext) {
    let keys = m5_keys();
    // 3 editor + 12 completion + 18 formatting + 1 + 20 lint keys.
    assert_eq!(keys.len(), 54, "{keys:?}");
    for key in &keys {
        let section = rows::row_section(key).unwrap_or_else(|| panic!("`{key}` has no row"));
        let expected = if key.starts_with("editor.") {
            Section::Editor
        } else if key.starts_with("completion.") {
            Section::Completion
        } else if key.starts_with("format.") {
            Section::Formatting
        } else {
            Section::Lint
        };
        assert_eq!(section, expected, "{key}");
    }
    // "Clear completion history" is a row too (a button, not a stored value).
    assert_eq!(
        rows::row_section("completion.clear_history"),
        Some(Section::Completion)
    );

    // Turkish: each row's own title, typed without Turkish letters, finds it; so does its
    // English title (the English search layer).
    let tr = l10n_for("tr");
    let en = l10n_for("en");
    let all = settings_rows();
    let tr_rows: Vec<SearchRow> = all.iter().map(|r| SearchRow::of(r, &tr)).collect();
    for key in &keys {
        let row = tr_rows
            .iter()
            .find(|r| r.key == key.as_str())
            .unwrap_or_else(|| panic!("`{key}` is not searchable"));
        assert!(
            !row.local.is_empty() && row.local != row.english || key.starts_with("lint.rules."),
            "`{key}` has no Turkish title: {row:?}"
        );
        let folded = ascii_folded(&row.local);
        assert!(
            filter_rows(&folded, &tr_rows, &tolerant()).contains(&key.as_str()),
            "`{folded}` does not find `{key}`"
        );
        let english = all
            .iter()
            .find(|r| r.key == key.as_str())
            .map(|r| SearchRow::of(r, &en).local)
            .unwrap();
        assert!(
            filter_rows(&english, &tr_rows, &tolerant()).contains(&key.as_str()),
            "the English `{english}` does not find `{key}` in Turkish"
        );
    }

    // The page: typing each row's English title in the search field shows the row.
    let (vcx, _) = settings_tab(cx, "en");
    for key in &keys {
        let title = all
            .iter()
            .find(|r| r.key == key.as_str())
            .map(|r| SearchRow::of(r, &en).local)
            .unwrap();
        vcx.cx.update(|cx| settings_fixtures::search(&title, cx));
        vcx.run_until_parked();
        assert!(
            bounds(vcx, &format!("settings-row-{key}")).is_some(),
            "searching `{title}` does not show `{key}`"
        );
    }
    // And each section lists its rows (the Formatting page's extra options behind its button).
    for (section, prefix) in [
        (Section::Completion, "completion."),
        (Section::Lint, "lint."),
    ] {
        vcx.cx
            .update(|cx| settings_fixtures::show_section(section, cx));
        vcx.run_until_parked();
        for key in keys.iter().filter(|k| k.starts_with(prefix)) {
            assert!(
                bounds(vcx, &format!("settings-row-{key}")).is_some(),
                "{key} on its page"
            );
        }
    }
    vcx.cx
        .update(|cx| settings_fixtures::show_section(Section::Formatting, cx));
    vcx.run_until_parked();
    click_at(vcx, "settings-fmt-more");
    for key in keys.iter().filter(|k| k.starts_with("format.")) {
        assert!(
            bounds(vcx, &format!("settings-row-{key}")).is_some(),
            "{key} on its page"
        );
    }
    show(vcx, Section::Editor);
    for key in keys.iter().filter(|k| k.starts_with("editor.")) {
        assert!(
            bounds(vcx, &format!("settings-row-{key}")).is_some(),
            "{key}"
        );
    }
    assert_eq!(
        vcx.cx
            .read(|cx| rows::row_title_text(cx, "editor.soft_wrap"))
            .as_deref(),
        Some("Soft wrap")
    );
}

/// The preview formats the fixed sample with the page's options, follows every change, keeps
/// the old text until the new one is ready and never moves the options column.
#[gpui::test]
fn formatter_preview_updates_on_option_change(cx: &mut TestAppContext) {
    let (vcx, paths) = settings_tab(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    show(vcx, Section::Formatting);
    let preview = |vcx: &VisualTestContext| vcx.cx.read(settings_fixtures::format_preview);
    wait_until(vcx, "the first preview", |vcx| {
        preview(vcx).is_some_and(|t| t.starts_with("SELECT"))
    });
    let upper = preview(vcx).unwrap();
    assert!(
        upper.contains("\nWHERE c.city = 'İzmir' AND o.created_at"),
        "{upper}"
    );
    assert!(
        drawn(vcx).iter().any(|t| t == "SELECT"),
        "the preview is drawn"
    );
    // Fix round 2 (I3): the gutter numbers the formatter's lines, each once, in order.
    assert_eq!(
        preview_numbers(vcx),
        (1..=upper.lines().count()).collect::<Vec<_>>()
    );
    assert_eq!(
        label_with_id(vcx, "settings-fmt-preview-title").as_deref(),
        Some("Preview")
    );
    // R-M5-70: what formatting may change, said where the formatter is set.
    assert!(
        label_with_id(vcx, "settings-fmt-result-names")
            .is_some_and(|t| t.contains("MySQL, MariaDB and SQLite")),
    );
    let row_before = bounds(vcx, "settings-row-format.keyword_case").unwrap();
    let layout_before = rows_layout(vcx);

    // Keywords in lower case: saved, and the preview follows.
    click_segment(vcx, "format.keyword_case", "lower");
    assert_eq!(settings(vcx).format.keyword_case, Some(CaseStyle::Lower));
    assert!(file(vcx, &paths).contains("keyword_case = \"lower\""));
    wait_until(vcx, "the lower-case preview", |vcx| {
        preview(vcx).is_some_and(|t| t.starts_with("select"))
    });
    let lower = preview(vcx).unwrap();
    assert!(
        !lower.contains("SELECT") && lower.contains("group by c.full_name;"),
        "{lower}"
    );
    assert!(drawn(vcx).iter().any(|t| t == "select"));
    assert_eq!(
        bounds(vcx, "settings-row-format.keyword_case"),
        Some(row_before),
        "the options column did not move"
    );
    assert!(
        label_with_id(vcx, "settings-fmt-custom").is_some_and(|t| t.starts_with("Custom: 1 ")),
        "the preset is now customized"
    );

    // Back to the preset's value: the option leaves the file, the preview is the first one.
    click_segment(vcx, "format.keyword_case", "upper");
    assert_eq!(settings(vcx).format.keyword_case, None);
    assert!(!file(vcx, &paths).contains("keyword_case"));
    wait_until(vcx, "the upper-case preview again", |vcx| {
        preview(vcx).as_deref() == Some(upper.as_str())
    });
    assert_eq!(label_with_id(vcx, "settings-fmt-custom"), None);

    // Commas at the start of the line.
    click_segment(vcx, "format.comma", "leading");
    assert_eq!(settings(vcx).format.comma, Some(CommaStyle::Leading));
    wait_until(vcx, "leading commas", |vcx| {
        preview(vcx).is_some_and(|t| t.lines().any(|l| l.trim_start().starts_with(", ")))
    });

    // The line width field: typed, saved, previewed.
    let before = preview(vcx).unwrap();
    type_in(vcx, "settings-fmt-width-field", "40");
    assert_eq!(settings(vcx).format.line_width, LineWidth::new(40));
    assert!(file(vcx, &paths).contains("line_width = 40"));
    wait_until(vcx, "the narrower preview", |vcx| {
        preview(vcx).is_some_and(|t| t != before)
    });
    assert_eq!(
        label_with_id(vcx, "settings-fmt-width-note").as_deref(),
        Some("20 to 1,000 characters")
    );
    // Outside 20–1,000: the nearest bound, and the row says so, beside the field: no option
    // moves while it shows (fix round 1, M1; the review's G2).
    type_in(vcx, "settings-fmt-width-field", "5");
    assert_eq!(settings(vcx).format.line_width, LineWidth::new(20));
    redraw_full(vcx);
    assert_eq!(
        label_with_id(vcx, "settings-fmt-width-note").as_deref(),
        Some("Set to 20 (20 to 1,000)")
    );
    assert_eq!(
        rows_layout(vcx),
        layout_before,
        "the clamp note moved no option"
    );

    // A preset resets the options to its own.
    click_segment(vcx, "format.preset", "compact");
    let s = settings(vcx).format;
    assert_eq!(s.preset, FormatPreset::Compact);
    assert_eq!((s.comma, s.line_width), (None, None));
    wait_until(vcx, "the compact preview", |vcx| {
        preview(vcx).is_some_and(|t| t.starts_with("SELECT\n\t"))
    });
    // The rows kept their places in the list (the list may have scrolled to reach a row).
    assert_eq!(rows_layout(vcx), layout_before, "no option moved");
}

/// The line numbers the preview's gutter draws, in order (continuation rows draw none).
fn preview_numbers(vcx: &VisualTestContext) -> Vec<usize> {
    full_frame(vcx)
        .into_iter()
        .filter(|r| r.path.contains("settings-fmt-preview-number"))
        .filter_map(|r| strip(&r.text).parse().ok())
        .collect()
}

/// Fix round 2 (I3, R-M5-91 amended): at the 960 px minimum the preview's long lines go on in
/// unnumbered continuation rows: there are more rows than numbers, and the numbers are still
/// exactly the formatter's lines.
#[gpui::test]
fn the_preview_numbers_only_the_formatters_lines(cx: &mut TestAppContext) {
    let (vcx, _) = settings_tab(cx, "en");
    vcx.simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
    vcx.run_until_parked();
    vcx.cx
        .update(|cx| settings_fixtures::show_section(Section::Formatting, cx));
    wait_until(vcx, "the preview", |vcx| {
        vcx.cx.read(settings_fixtures::format_preview).is_some()
    });
    let text = vcx.cx.read(settings_fixtures::format_preview).unwrap();
    redraw_full(vcx);
    let lines = text.lines().count();
    assert_eq!(preview_numbers(vcx), (1..=lines).collect::<Vec<_>>());
    // The rows drawn and the box's budget in characters (the test platform's font metrics are
    // not the real ones, so the budget is read, not assumed).
    let (rows, budget) = vcx
        .cx
        .read(settings_fixtures::format_preview_rows)
        .expect("the rows");
    let longest = text.lines().map(|l| l.chars().count()).max().unwrap_or(0);
    if longest > budget {
        assert!(
            rows > lines,
            "{rows} rows for {lines} lines, budget {budget}"
        );
    } else {
        assert_eq!(rows, lines, "budget {budget}");
    }
}

/// Where the Formatting rows sit relative to the first one (scrolling moves them all alike).
fn rows_layout(vcx: &mut VisualTestContext) -> Vec<f32> {
    let first = bounds(vcx, "settings-row-format.preset").expect("the preset row");
    [
        "format.keyword_case",
        "format.line_width",
        "format.comma",
        "format.on_save",
    ]
    .iter()
    .map(|k| {
        let b = bounds(vcx, &format!("settings-row-{k}")).expect("a row");
        f32::from(b.top() - first.top())
    })
    .collect()
}

/// "Clear completion history" deletes every profile's usage counts (R-M5-15) and says so.
#[gpui::test]
fn clear_completion_history_empties_the_table(cx: &mut TestAppContext) {
    let (vcx, a, b) = shell_with_usage(cx);
    with_ws(vcx, |w, window, cx| {
        w.open_registered_tab("settings", window, cx)
    });
    vcx.run_until_parked();
    show(vcx, Section::Completion);
    assert_eq!(
        label_with_id(vcx, "settings-row-title-completion.clear_history").as_deref(),
        Some("Completion history")
    );
    // It asks first (R-M5-90); Escape cancels and nothing goes.
    click_at(vcx, "settings-compl-clear");
    assert!(vcx.cx.read(settings_fixtures::clear_question_open));
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(!vcx.cx.read(settings_fixtures::clear_question_open));
    assert_eq!(top(vcx, a), ["public.orders"]);
    // Clear history (shift-tab from Cancel, then Enter).
    click_at(vcx, "settings-compl-clear");
    vcx.simulate_keystrokes("shift-tab enter");
    vcx.run_until_parked();
    wait_until(vcx, "the usage table emptied", |vcx| {
        top(vcx, a).is_empty() && top(vcx, b).is_empty()
    });
    wait_until(vcx, "the toast", |vcx| {
        toast_texts(vcx)
            .iter()
            .any(|t| strip(t) == "Cleared the completion history (2 names).")
    });
    // Again: nothing left to clear.
    click_at(vcx, "settings-compl-clear");
    vcx.simulate_keystrokes("shift-tab enter");
    vcx.run_until_parked();
    wait_until(vcx, "the second toast", |vcx| {
        toast_texts(vcx)
            .iter()
            .any(|t| strip(t) == "There was no completion history to clear.")
    });
    stop_core_runtime_test(cx);
}

// ---- carries and extras -----------------------------------------------------------------------

/// ADR 0010 `## m5-t01c` (R-M5-47): deleting a profile deletes its usage counts, and only its.
#[gpui::test]
fn deleting_a_profile_clears_its_completion_usage(cx: &mut TestAppContext) {
    let (vcx, a, b) = shell_with_usage(cx);
    let task = vcx
        .cx
        .update(|cx| hacivat_app::connections::ConnectionsModel::delete(cx, a));
    vcx.run_until_parked();
    wait_until(vcx, "the profile's usage deleted", |vcx| {
        top(vcx, a).is_empty()
    });
    assert_eq!(top(vcx, b), ["şehir"]);
    drop(task);
    stop_core_runtime_test(cx);
}

/// A rule's severity is saved as a `lint.rules` row only when it differs from the rule's own;
/// a rule the project file sets shows the file's value and cannot be changed here.
#[gpui::test]
fn lint_rows_write_levels_and_show_the_project_file(cx: &mut TestAppContext) {
    let (vcx, paths) = settings_tab(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    show(vcx, Section::Lint);
    let key = "lint.rules.correctness.null-comparison";
    assert_eq!(
        label_with_id(vcx, &format!("settings-row-title-{key}")).as_deref(),
        Some("Comparison with NULL")
    );
    assert_eq!(
        label_with_id(vcx, &format!("settings-lint-id-{key}")).as_deref(),
        Some("correctness.null-comparison")
    );
    // Its own severity is chosen.
    assert_eq!(
        vcx.cx
            .read(|cx| rows::current_value(&cx.global::<hacivat_app::AppState>().settings, key)),
        "warning"
    );
    let shown =
        |vcx: &VisualTestContext| vcx.cx.read(|cx| settings_fixtures::select_shown(key, cx));
    assert_eq!(shown(vcx).as_deref(), Some("Warning"));
    click_segment(vcx, key, "off");
    assert_eq!(
        settings(vcx).lint.level("correctness.null-comparison"),
        LintLevel::Off
    );
    assert!(file(vcx, &paths).contains("null-comparison = \"off\""));
    assert_eq!(shown(vcx).as_deref(), Some("Off"));
    click_segment(vcx, key, "warning");
    assert_eq!(
        settings(vcx).lint.level("correctness.null-comparison"),
        LintLevel::Default
    );
    // The SQLite switch.
    click_segment(vcx, "lint.missing_group_by_on_sqlite", "off");
    assert!(!settings(vcx).lint.missing_group_by_on_sqlite);
    assert!(file(vcx, &paths).contains("missing_group_by_on_sqlite = false"));
    // The fix column.
    assert_eq!(
        label_with_id(
            vcx,
            "settings-lint-fix-lint.rules.correctness.null-comparison"
        )
        .as_deref(),
        Some("Safe fix")
    );

    // A library's project file sets the destructive group off.
    vcx.cx.update(|cx| {
        lint::set_project_lint(
            Some(lint::ProjectLint {
                file: ".hacivat/sql.toml".into(),
                library: "orders-scripts".into(),
                levels: vec![("destructive".into(), sql_lint::RuleLevel::Off)],
            }),
            cx,
        );
    });
    vcx.run_until_parked();
    assert_eq!(
        label_with_id(vcx, "settings-lint-project").as_deref(),
        Some(
            ".hacivat/sql.toml sets 4 rules for scripts in orders-scripts. Hacivat only reads \
             that file; it never writes it."
        )
    );
    let set = "lint.rules.destructive.delete-without-where";
    assert_eq!(
        label_with_id(vcx, &format!("settings-lint-set-in-{set}")).as_deref(),
        Some("Off · set in .hacivat/sql.toml")
    );
    assert!(
        bounds(vcx, &format!("settings-select-{set}")).is_none(),
        "not editable here"
    );
    // Another group's rows stay editable.
    assert!(bounds(vcx, &format!("settings-select-{key}")).is_some());
    vcx.cx.update(|cx| lint::set_project_lint(None, cx));
    vcx.run_until_parked();
    assert!(label_with_id(vcx, "settings-lint-project").is_none());
    assert!(bounds(vcx, &format!("settings-select-{set}")).is_some());
}

/// The completion rows: a choice is saved; the alias field saves valid pairs and says why it
/// cannot save the others.
#[gpui::test]
fn completion_rows_and_the_alias_field_write_through_update_settings(cx: &mut TestAppContext) {
    let (vcx, paths) = settings_tab(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    show(vcx, Section::Completion);
    for (k, v) in [
        ("completion.auto_popup", "off"),
        ("completion.after_relation_keyword", "off"),
        ("completion.aliases", "with_as"),
        ("completion.qualify.schema", "never"),
        ("completion.keyword_case", "upper"),
        ("completion.usage_ranking", "off"),
    ] {
        click_segment(vcx, k, v);
    }
    click_segment(vcx, "completion.suggest_scope", "all_schemas");
    assert_eq!(
        settings(vcx).completion.suggest_scope,
        SuggestScope::AllSchemas
    );
    click_segment(vcx, "completion.qualify.schema", "always");
    assert_eq!(
        settings(vcx).completion.qualify.schema,
        QualifyPolicy::Always
    );
    click_segment(vcx, "completion.auto_popup", "off");
    assert!(!settings(vcx).completion.auto_popup);
    type_in(
        vcx,
        "settings-compl-custom-field",
        "customers = cu, sales.orders=so",
    );
    assert_eq!(
        settings(vcx).completion.custom_aliases.to_text(),
        "customers = cu, sales.orders = so"
    );
    let text = file(vcx, &paths);
    assert!(text.contains("suggest_scope = \"all_schemas\""), "{text}");
    assert!(
        text.contains("custom_aliases = { customers = \"cu\", \"sales.orders\" = \"so\" }"),
        "{text}"
    );
    type_in(
        vcx,
        "settings-compl-custom-field",
        "customers = cu, orders o",
    );
    assert_eq!(
        settings(vcx).completion.custom_aliases.to_text(),
        "customers = cu, sales.orders = so",
        "nothing saved"
    );
    assert!(
        label_with_id(vcx, "settings-compl-custom-error")
            .is_some_and(|t| t.contains("orders o is not a table = alias pair")),
    );
    // The soft wrap row (TR title "Satır sarma", ADR 0007 `## m5-t12b`).
    show(vcx, Section::Editor);
    click_segment(vcx, "editor.soft_wrap", "on");
    assert!(settings(vcx).editor.soft_wrap);
    click_segment(vcx, "editor.resolve_mode.console", "script");
    assert_eq!(
        settings(vcx).editor.resolve_mode.console,
        ResolveModeSetting::Script
    );
    let tr = l10n_for("tr");
    let soft_wrap = settings_rows()
        .into_iter()
        .find(|r| r.key == "editor.soft_wrap")
        .unwrap();
    assert_eq!(SearchRow::of(&soft_wrap, &tr).local, "Satır sarma");
}

/// What the frame drew cut or ellipsized (`(path, text)`), and the text it drew.
fn cut_texts(vcx: &VisualTestContext) -> Vec<(String, String)> {
    full_frame(vcx)
        .into_iter()
        .filter(|r| r.visible && (r.clipped || r.truncated || r.outside_card))
        .map(|r| (r.path.to_string(), strip(&r.text)))
        .collect()
}

/// The M5 pages at the 960 × 600 minimum in `lang` (fix round 1, I1; the review's G1): every
/// control is inside the page (each Segmented and Select, the alias field, the Clear button,
/// the width field, the preview), and no text the pages draw is cut or ellipsized (texts the
/// General page already draws that way, the explorer's, are left out). The project file sets a
/// group, so its "set in" text is drawn too.
fn check_m5_pages_fit_960(cx: &mut TestAppContext, lang: &str) {
    let (vcx, _) = settings_tab(cx, lang);
    vcx.simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
    vcx.run_until_parked();
    vcx.cx.update(|cx| {
        lint::set_project_lint(
            Some(lint::ProjectLint {
                file: ".hacivat/sql.toml".into(),
                library: "orders-scripts".into(),
                levels: vec![("destructive".into(), sql_lint::RuleLevel::Warning)],
            }),
            cx,
        );
    });
    vcx.cx
        .update(|cx| settings_fixtures::show_section(Section::General, cx));
    let baseline = cut_texts(vcx);
    let mut over = Vec::new();
    for section in [
        Section::Editor,
        Section::Completion,
        Section::Formatting,
        Section::Lint,
    ] {
        vcx.cx
            .update(|cx| settings_fixtures::show_section(section, cx));
        redraw_full(vcx);
        if section == Section::Formatting {
            click_at(vcx, "settings-fmt-more");
            wait_until(vcx, "the preview", |vcx| {
                vcx.cx.read(settings_fixtures::format_preview).is_some()
            });
        }
        let page = bounds(vcx, "settings-page").expect("the page");
        let mut names: Vec<String> = vec![
            "settings-compl-custom-field".into(),
            "settings-compl-clear".into(),
            "settings-fmt-width-field".into(),
            "settings-fmt-preview".into(),
            "settings-fmt-preview-panel".into(),
            "settings-fmt-more".into(),
        ];
        let keys: Vec<&str> = settings_rows()
            .iter()
            .filter(|r| rows::row_section(r.key) == Some(section))
            .map(|r| r.key)
            .collect();
        for key in keys {
            names.push(format!("settings-row-{key}"));
            let n = vcx.cx.read(|cx| rows::choices(cx, key)).len();
            let mut controls: Vec<String> =
                (0..n).map(|i| format!("segmented-{key}-{i}")).collect();
            controls.push(format!("settings-select-{key}"));
            let seen = controls.iter().filter(|c| bounds(vcx, c).is_some()).count();
            let set_in = label_with_id(vcx, &format!("settings-lint-set-in-{key}")).is_some();
            assert!(seen > 0 || n == 0 || set_in, "`{key}` drew no control");
            names.extend(controls);
        }
        for name in names {
            if let Some(b) = bounds(vcx, &name)
                && b.right() > page.right() + gpui::px(0.5)
            {
                over.push(format!("{section:?} {name} ends at {:?}", b.right()));
            }
        }
        // Fix round 2 (M8): a text scrolled out of view is never "cut", so the page is scrolled
        // through from its top, and every text it draws must have been in view once.
        let page_text = |r: &hacivat_ui::text::RenderedText| {
            r.path.contains("settings_ui")
                || r.path.contains("hacivat-ui/src/segmented.rs")
                || r.path.contains("hacivat-ui/src/select.rs")
        };
        let key = |r: &hacivat_ui::text::RenderedText| (r.path.to_string(), strip(&r.text));
        let mut all = std::collections::BTreeSet::new();
        let mut shown = std::collections::BTreeSet::new();
        scroll_page(vcx, gpui::px(100_000.0));
        let probe = format!("settings-row-{}", keys_of(section)[0]);
        for _ in 0..60 {
            for r in full_frame(vcx) {
                if page_text(&r) {
                    all.insert(key(&r));
                    if r.visible {
                        shown.insert(key(&r));
                    }
                }
                let cut = r.visible && (r.clipped || r.truncated || r.outside_card);
                if cut && !baseline.contains(&key(&r)) {
                    over.push(format!("{section:?} cut text {:?} at {}", r.text, r.path));
                }
            }
            let before = bounds(vcx, &probe).map(|b| b.top());
            let page = bounds(vcx, "settings-page").expect("the page");
            let step = ((page.size.height - gpui::px(64.0)) / 2.0).max(gpui::px(16.0));
            scroll_page(vcx, -step);
            if bounds(vcx, &probe).map(|b| b.top()) == before {
                break;
            }
        }
        let missed: Vec<_> = all.difference(&shown).collect();
        assert!(
            missed.is_empty(),
            "{lang} {section:?}: never in view: {missed:#?}"
        );
        assert!(all.len() > 10, "{lang} {section:?}: {} texts", all.len());
        over.dedup();
    }
    assert!(over.is_empty(), "{lang}: {over:#?}");
}

/// The keys of `section`'s rows, in page order.
fn keys_of(section: Section) -> Vec<&'static str> {
    settings_rows()
        .iter()
        .filter(|r| rows::row_section(r.key) == Some(section))
        .map(|r| r.key)
        .collect()
}

/// A wheel of `dy` over the settings rows (positive: towards the top).
fn scroll_page(vcx: &mut VisualTestContext, dy: gpui::Pixels) {
    let page = bounds(vcx, "settings-page").expect("the page");
    vcx.simulate_event(gpui::ScrollEvent {
        position: gpui::point(page.center().x, page.bottom() - gpui::px(8.0)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), dy)),
        ..Default::default()
    });
    redraw_full(vcx);
}

/// At the 960 × 600 minimum in Turkish (the longest shipped language) every M5 control and
/// text is whole.
#[gpui::test]
fn the_m5_pages_fit_960x600_in_tr(cx: &mut TestAppContext) {
    check_m5_pages_fit_960(cx, "tr");
}

/// The same in English.
#[gpui::test]
fn the_m5_pages_fit_960x600_in_en(cx: &mut TestAppContext) {
    check_m5_pages_fit_960(cx, "en");
}

/// Ruling R-M5-91: at the default 1,440 px window (and at 1,600 px, the review's G4), in
/// Turkish, the preview sits beside the options and no option runs under it.
#[gpui::test]
fn the_preview_sits_beside_the_options_at_1440_and_1600_in_tr(cx: &mut TestAppContext) {
    let (vcx, _) = settings_tab(cx, "tr");
    for width in [1440.0, 1600.0] {
        vcx.simulate_resize(gpui::size(gpui::px(width), gpui::px(900.0)));
        vcx.run_until_parked();
        vcx.cx
            .update(|cx| settings_fixtures::show_section(Section::Formatting, cx));
        redraw_full(vcx);
        if bounds(vcx, "settings-row-format.type_case").is_none() {
            click_at(vcx, "settings-fmt-more");
        }
        redraw_full(vcx);
        let panel = bounds(vcx, "settings-fmt-preview-panel").expect("the preview");
        let first = bounds(vcx, "settings-row-format.preset").expect("the first row");
        assert!(
            panel.top() <= first.top() + gpui::px(1.0) && panel.left() >= first.right(),
            "{width}: the preview {panel:?} is beside the options (first row {first:?})"
        );
        for r in settings_rows() {
            if rows::row_section(r.key) != Some(Section::Formatting) {
                continue;
            }
            let n = vcx.cx.read(|cx| rows::choices(cx, r.key)).len();
            let mut names: Vec<String> =
                (0..n).map(|i| format!("segmented-{}-{i}", r.key)).collect();
            names.push(format!("settings-select-{}", r.key));
            names.push(format!("settings-row-{}", r.key));
            for name in names {
                if let Some(b) = bounds(vcx, &name) {
                    assert!(
                        b.right() <= panel.left() + gpui::px(0.5),
                        "{width}: {name} runs under the preview ({b:?}, preview {panel:?})"
                    );
                }
            }
        }
    }
}

/// Fix round 1 (M4): a preview that fails (its job panics) says the preview is unavailable,
/// keeps the box's height, and is asked again once the options change.
#[gpui::test]
fn a_failed_preview_says_so_and_is_asked_again_on_change(cx: &mut TestAppContext) {
    let (vcx, _) = settings_tab(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    vcx.cx
        .update(|cx| settings_fixtures::fail_previews(true, cx));
    show(vcx, Section::Formatting);
    wait_until(vcx, "the failure", |vcx| {
        vcx.cx.read(settings_fixtures::preview_failed)
    });
    redraw_full(vcx);
    assert_eq!(vcx.cx.read(settings_fixtures::format_preview), None);
    assert_eq!(
        label_with_id(vcx, "settings-fmt-preview-unavailable").as_deref(),
        Some("The preview is not available for these options.")
    );
    let failed_box = bounds(vcx, "settings-fmt-preview").expect("the box");
    // Not asked again for the same options (no loop of failing jobs).
    redraw_full(vcx);
    assert!(vcx.cx.read(settings_fixtures::preview_failed));
    // The next change asks again; it answers.
    vcx.cx
        .update(|cx| settings_fixtures::fail_previews(false, cx));
    click_segment(vcx, "format.keyword_case", "lower");
    wait_until(vcx, "a preview again", |vcx| {
        vcx.cx
            .read(settings_fixtures::format_preview)
            .is_some_and(|t| t.starts_with("select"))
    });
    assert!(!vcx.cx.read(settings_fixtures::preview_failed));
    assert!(label_with_id(vcx, "settings-fmt-preview-unavailable").is_none());
    assert_eq!(
        bounds(vcx, "settings-fmt-preview").map(|b| b.top()),
        Some(failed_box.top())
    );
}

/// Fix round 1 (M5; the review's G3): arrow keys on the preset row move the focus only, and
/// pressing the preset already chosen keeps the options the user set.
#[gpui::test]
fn the_preset_row_is_a_guard(cx: &mut TestAppContext) {
    let (vcx, _) = settings_tab(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    show(vcx, Section::Formatting);
    assert!(rows::is_guard("format.preset"));
    click_segment(vcx, "format.comma", "leading");
    click_segment(vcx, "format.keyword_case", "lower");
    // Pressing Default (already chosen) changes nothing.
    click_segment(vcx, "format.preset", "default");
    let s = settings(vcx).format;
    assert_eq!(
        (s.comma, s.keyword_case),
        (Some(CommaStyle::Leading), Some(CaseStyle::Lower))
    );
    // The focus is on the Default segment now; → and ← move it without choosing.
    vcx.simulate_keystrokes("right");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("right");
    vcx.run_until_parked();
    let s = settings(vcx).format;
    assert_eq!(s.preset, FormatPreset::Default);
    assert_eq!(
        (s.comma, s.keyword_case),
        (Some(CommaStyle::Leading), Some(CaseStyle::Lower))
    );
    // Enter chooses the focused one (Aligned) and resets the options (Enter down and up:
    // GPUI makes it a click on key-up).
    vcx.simulate_keystrokes("enter");
    vcx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    vcx.run_until_parked();
    let s = settings(vcx).format;
    assert_eq!(s.preset, FormatPreset::Aligned);
    assert_eq!((s.comma, s.keyword_case), (None, None));
}

/// Fix round 1 (M3, ruling R-M5-90): "Clear completion history" asks first; Cancel is the
/// default, so Enter clears nothing.
#[gpui::test]
fn clearing_completion_history_asks_first(cx: &mut TestAppContext) {
    let (vcx, _) = settings_tab(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    show(vcx, Section::Completion);
    click_at(vcx, "settings-compl-clear");
    assert!(vcx.cx.read(settings_fixtures::clear_question_open));
    assert_eq!(strip(&dialog_title(vcx)), "Clear the completion history?");
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert!(!vcx.cx.read(settings_fixtures::clear_question_open));
    assert!(
        !toast_texts(vcx)
            .iter()
            .any(|t| strip(t).starts_with("Cleared") || strip(t).starts_with("There was")),
        "Enter cancels: {:?}",
        toast_texts(vcx)
    );
}
