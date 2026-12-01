//! ## m5-t01c-core: M5's settings keys (`[completion]`, `[format]`, `[lint]`, the `[editor]`
//! additions) and the `[completion]` section of the per-profile data file (R-M5-11, A-19).

use std::path::{Path, PathBuf};

use hacivat_settings::completion_data::{self, CompletionData, VfkRule};
use hacivat_settings::profile_data::ProfileDataDoc;
use hacivat_settings::{
    AliasMode, CaseStyle, CommaStyle, CompletionKeywordCase, FormatIndent, FormatPreset,
    JoinOperandOrder, LINT_RULE_IDS, LintLevel, LocalPaths, LogicalOperatorStyle, QualifyPolicy,
    ResolveModeSetting, Settings, SettingsDiag, load, save_changes,
};
use serde::{Deserialize, Serialize};

fn defaults() -> Settings {
    Settings::default()
}

struct Tmp {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

fn file(text: &str) -> Tmp {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("settings.toml");
    std::fs::write(&path, text).expect("write");
    Tmp { _dir: dir, path }
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).expect("read")
}

fn invalid(key: &str) -> SettingsDiag {
    SettingsDiag {
        code: "settings-invalid-value",
        key: key.into(),
    }
}

/// A settings file as an M4b build writes it: every key M4b knows, none at its default.
const M4B_SETTINGS_TEXT: &str = "version = 1\n\
[ui]\nlanguage = \"tr\"\nregional_format = \"en-GB\"\ntime_zone = \"Europe/Istanbul\"\ntheme = \"light\"\ntext_rendering = \"crisp\"\n\
[keymap]\npreset = \"datagrip\"\n\
[editor]\ntab_size = 2\ninsert_spaces = false\ncopy_line_without_selection = false\ncaret_blink = \"off\"\nfind_turkish_tolerant = \"on\"\n\
[exec]\nconfirm_unsafe_where = false\nerror_policy_ask = false\n\
[results]\nmax_value_bytes = 2097152\n\
[history]\nenabled = false\n\
[grid]\nraw_display = true\n\
[metadata]\nrefresh_after_ddl = \"ask\"\nvalidate_interval_min = 5\ncache_mb_per_profile = 256\ncache_mb_total = 1024\n";

#[test]
fn m4b_settings_file_loads_with_m5_defaults_and_no_diagnostic() {
    let t = file(M4B_SETTINGS_TEXT);
    let o = load(&t.path);
    assert!(o.diags.is_empty(), "{:?}", o.diags);
    assert!(o.quarantined.is_none());
    let s = o.settings;
    let d = defaults();
    assert_eq!(s.completion, d.completion);
    assert_eq!(s.format, d.format);
    assert_eq!(s.lint, d.lint);
    assert_eq!(s.editor.soft_wrap, d.editor.soft_wrap);
    assert_eq!(s.editor.resolve_mode, d.editor.resolve_mode);
    // The M4b keys still load.
    assert_eq!(s.editor.tab_size.get(), 2);
    assert!(!s.history.enabled);
    // Saving what was loaded leaves an M4b file byte for byte as it was.
    save_changes(&t.path, &s).expect("save");
    assert_eq!(read(&t.path), M4B_SETTINGS_TEXT);
}

#[test]
fn d071_defaults() {
    let s = defaults();
    assert!(!s.editor.soft_wrap);
    assert!(s.completion.after_relation_keyword);
    assert!(s.completion.auto_popup);
}

#[test]
fn d055_defaults() {
    assert_eq!(
        defaults().editor.resolve_mode.console,
        ResolveModeSetting::Playground
    );
    assert_eq!(
        defaults().editor.resolve_mode.file,
        ResolveModeSetting::Script
    );
}

#[test]
fn d060_format_on_save_is_off() {
    let f = defaults().format;
    assert!(!f.on_save);
    assert_eq!(f.preset, FormatPreset::Default);
    // Every option is the preset's until the user sets it.
    assert_eq!(f.line_width, None);
    assert_eq!(f.indent, None);
    assert_eq!(f.keyword_case, None);
    assert_eq!(f.comma, None);
    assert_eq!(f.logical_operator, None);
    assert_eq!(f.values_matrix, None);
}

#[test]
fn completion_defaults_match_the_rulings() {
    let c = defaults().completion;
    assert_eq!(c.aliases, AliasMode::Plain); // R-M5-24
    assert_eq!(c.qualify.database, QualifyPolicy::OnCollisions);
    assert_eq!(c.qualify.schema, QualifyPolicy::OnCollisions);
    assert_eq!(c.qualify.table, QualifyPolicy::OnCollisions);
    assert_eq!(c.keyword_case, CompletionKeywordCase::AsTyped);
    assert_eq!(c.join_operand_order, JoinOperandOrder::ExistingFirst); // D-056
    assert!(c.name_heuristics);
    assert!(c.usage_ranking); // R-M5-15
    // No lint rule is overridden.
    assert!(defaults().lint.rules.is_empty());
    for id in LINT_RULE_IDS {
        assert_eq!(defaults().lint.level(id), LintLevel::Default);
    }
}

#[test]
fn unknown_lint_rule_id_is_a_settings_diagnostic_not_an_error() {
    let text = "[lint.rules]\n\
                correctness.null-comparison = \"off\"\n\
                \"style.identifier-needs-quoting\" = \"error\"\n\
                correctness.no-such-rule = \"warning\"\n\
                suspicious.unused-cte = \"loud\"\n\
                [ui]\ntheme = \"light\"\n";
    let t = file(text);
    let o = load(&t.path);
    let lint = &o.settings.lint;
    // The good rows load, in both spellings of the key.
    assert_eq!(lint.level("correctness.null-comparison"), LintLevel::Off);
    assert_eq!(
        lint.level("style.identifier-needs-quoting"),
        LintLevel::Error
    );
    // The unknown rule and the bad severity are ignored, each with a diagnostic.
    assert_eq!(lint.rules.len(), 2, "{:?}", lint.rules);
    assert_eq!(lint.level("suspicious.unused-cte"), LintLevel::Default);
    assert_eq!(
        o.diags,
        vec![
            invalid("lint.rules.correctness.no-such-rule"),
            invalid("lint.rules.suspicious.unused-cte"),
        ]
    );
    // Everything else still loads and the file is kept.
    assert!(o.quarantined.is_none());
    assert_eq!(o.settings.ui.theme, hacivat_settings::ThemePref::Light);
    // A save keeps the unknown row as written; a known row it could not read takes the value
    // the settings hold (as every other key does).
    let mut s = o.settings;
    s.lint
        .rules
        .insert("destructive.join-without-on".into(), LintLevel::Info);
    save_changes(&t.path, &s).expect("save");
    let saved = read(&t.path);
    assert!(
        saved.contains("correctness.no-such-rule = \"warning\""),
        "{saved}"
    );
    assert!(
        saved.contains("suspicious.unused-cte = \"default\""),
        "{saved}"
    );
    let back = load(&t.path);
    assert_eq!(back.settings.lint.rules, s.lint.rules);
}

#[test]
fn lint_rules_write_where_the_user_wrote_them_and_nothing_at_default() {
    let t = file("[ui]\ntheme = \"light\"\n");
    let mut s = load(&t.path).settings;
    save_changes(&t.path, &s).expect("save");
    assert!(!read(&t.path).contains("lint"), "{}", read(&t.path));
    s.lint
        .rules
        .insert("correctness.null-comparison".into(), LintLevel::WeakWarning);
    s.lint
        .rules
        .insert("destructive.delete-without-where".into(), LintLevel::Off);
    save_changes(&t.path, &s).expect("save");
    let text = read(&t.path);
    assert!(text.contains("[lint.rules]"), "{text}");
    assert!(
        text.contains("correctness.null-comparison = \"weak_warning\""),
        "{text}"
    );
    assert!(
        text.contains("destructive.delete-without-where = \"off\""),
        "{text}"
    );
    let back = load(&t.path);
    assert!(back.diags.is_empty(), "{:?}", back.diags);
    assert_eq!(back.settings.lint, s.lint);

    // A quoted key is updated in place, never duplicated in the dotted spelling.
    let t = file("[lint.rules]\n\"correctness.null-comparison\" = \"off\" # mine\n");
    let mut s = load(&t.path).settings;
    s.lint
        .rules
        .insert("correctness.null-comparison".into(), LintLevel::Error);
    save_changes(&t.path, &s).expect("save");
    assert_eq!(
        read(&t.path),
        "version = 1\n[lint.rules]\n\"correctness.null-comparison\" = \"error\" # mine\n"
    );
}

#[test]
fn every_new_key_round_trips_and_defaults_write_nothing() {
    let t = file("[ui]\ntheme = \"light\"\n");
    let mut s = load(&t.path).settings;
    save_changes(&t.path, &s).expect("save");
    assert_eq!(read(&t.path), "version = 1\n[ui]\ntheme = \"light\"\n");

    s.editor.soft_wrap = true;
    s.editor.resolve_mode.console = ResolveModeSetting::Script;
    s.editor.resolve_mode.file = ResolveModeSetting::Playground;
    let c = &mut s.completion;
    c.auto_popup = false;
    c.after_relation_keyword = false;
    c.aliases = AliasMode::WithAs;
    c.qualify.database = QualifyPolicy::Always;
    c.qualify.schema = QualifyPolicy::Never;
    c.qualify.table = QualifyPolicy::Always;
    c.keyword_case = CompletionKeywordCase::Lower;
    c.join_operand_order = JoinOperandOrder::NewFirst;
    c.name_heuristics = false;
    c.usage_ranking = false;
    let f = &mut s.format;
    f.preset = FormatPreset::Aligned;
    f.on_save = true;
    f.line_width = Some(120);
    f.indent = Some(FormatIndent::Tab);
    f.keyword_case = Some(CaseStyle::Lower);
    f.type_case = Some(CaseStyle::Upper);
    f.function_case = Some(CaseStyle::Preserve);
    f.literal_case = Some(CaseStyle::Upper);
    f.identifier_case = Some(CaseStyle::Preserve);
    f.comma = Some(CommaStyle::Leading);
    f.logical_operator = Some(LogicalOperatorStyle::After);
    f.align_aliases = Some(true);
    f.align_column_defs = Some(false);
    f.align_assignments = Some(true);
    f.values_matrix = Some(false);
    f.blank_lines_between_statements = Some(2);
    f.semicolon_newline = Some(true);
    f.final_newline = Some(false);
    save_changes(&t.path, &s).expect("save");
    let text = read(&t.path);
    for line in [
        "soft_wrap = true",
        "[editor.resolve_mode]",
        "console = \"script\"",
        "file = \"playground\"",
        "[completion]",
        "auto_popup = false",
        "after_relation_keyword = false",
        "aliases = \"with_as\"",
        "[completion.qualify]",
        "database = \"always\"",
        "schema = \"never\"",
        "table = \"always\"",
        "keyword_case = \"lower\"",
        "join_operand_order = \"new_first\"",
        "name_heuristics = false",
        "usage_ranking = false",
        "[format]",
        "preset = \"aligned\"",
        "on_save = true",
        "line_width = 120",
        "indent = \"tab\"",
        "type_case = \"upper\"",
        "function_case = \"preserve\"",
        "literal_case = \"upper\"",
        "identifier_case = \"preserve\"",
        "comma = \"leading\"",
        "logical_operator = \"after\"",
        "align_aliases = true",
        "align_column_defs = false",
        "align_assignments = true",
        "values_matrix = false",
        "blank_lines_between_statements = 2",
        "semicolon_newline = true",
        "final_newline = false",
    ] {
        assert!(text.contains(line), "{line} in:\n{text}");
    }
    assert!(
        text.starts_with("version = 1\n[ui]\ntheme = \"light\"\n"),
        "{text}"
    );
    let back = load(&t.path);
    assert!(back.diags.is_empty(), "{:?}", back.diags);
    assert_eq!(back.settings, s);

    // A format option set back to "the preset's" goes from the file; the others stay.
    s.format.line_width = None;
    s.format.indent = Some(FormatIndent::Spaces(2));
    save_changes(&t.path, &s).expect("save");
    let text = read(&t.path);
    assert!(!text.contains("line_width"), "{text}");
    assert!(text.contains("indent = 2"), "{text}");
    assert_eq!(load(&t.path).settings, s);
}

#[test]
fn a_nested_key_alone_writes_only_its_own_table() {
    let t = file("version = 1\n");
    let mut s = load(&t.path).settings;
    s.editor.resolve_mode.file = ResolveModeSetting::Playground;
    s.completion.qualify.schema = QualifyPolicy::Always;
    save_changes(&t.path, &s).expect("save");
    assert_eq!(
        read(&t.path),
        "version = 1\n\n[editor.resolve_mode]\nfile = \"playground\"\n\n\
         [completion.qualify]\nschema = \"always\"\n"
    );
    assert_eq!(load(&t.path).settings, s);
    // An inline table the user wrote is updated in place.
    let t = file("[editor]\nresolve_mode = { console = \"script\" } # mine\n");
    let mut s = load(&t.path).settings;
    assert_eq!(s.editor.resolve_mode.console, ResolveModeSetting::Script);
    s.editor.resolve_mode.console = ResolveModeSetting::Playground;
    save_changes(&t.path, &s).expect("save");
    assert_eq!(
        read(&t.path),
        "version = 1\n[editor]\nresolve_mode = { console = \"playground\" } # mine\n"
    );
}

#[test]
fn bad_new_values_fall_back_alone_with_a_diagnostic() {
    let t = file(
        "[editor]\nsoft_wrap = \"yes\"\nresolve_mode = { console = \"script\", file = \"sometimes\" }\n\
         [completion]\naliases = \"camel\"\nusage_ranking = false\nqualify = 3\n\
         [format]\npreset = \"compact\"\nline_width = 5\nindent = 3\nidentifier_case = \"upper\"\n\
         blank_lines_between_statements = 0\ncomma = \"leading\"\n",
    );
    let o = load(&t.path);
    let s = &o.settings;
    assert!(!s.editor.soft_wrap);
    assert_eq!(s.editor.resolve_mode.console, ResolveModeSetting::Script);
    assert_eq!(s.editor.resolve_mode.file, ResolveModeSetting::Script);
    assert_eq!(s.completion.aliases, AliasMode::Plain);
    assert!(!s.completion.usage_ranking);
    assert_eq!(s.completion.qualify, defaults().completion.qualify);
    assert_eq!(s.format.preset, FormatPreset::Compact);
    assert_eq!(s.format.line_width, None);
    assert_eq!(s.format.indent, None);
    assert_eq!(s.format.identifier_case, None);
    assert_eq!(s.format.blank_lines_between_statements, None);
    assert_eq!(s.format.comma, Some(CommaStyle::Leading));
    assert_eq!(
        o.diags,
        vec![
            invalid("editor.soft_wrap"),
            invalid("editor.resolve_mode.file"),
            invalid("completion.aliases"),
            invalid("completion.qualify"),
            invalid("format.line_width"),
            invalid("format.indent"),
            invalid("format.identifier_case"),
            invalid("format.blank_lines_between_statements"),
        ]
    );
}

// ---------------------------------------------------------------------------------------------
// The `[completion]` section of `profiles/<uuid>.toml` (R-M5-11, A-19)

const UUID: &str = "6f9619ff-8b86-d011-b42d-00c04fc964ff";

fn paths() -> (LocalPaths, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("temp dir");
    (LocalPaths::under(dir.path()), dir)
}

fn profile_text(paths: &LocalPaths) -> String {
    read(&paths.profile_toml(UUID))
}

fn rules() -> CompletionData {
    CompletionData {
        vfk_rules: vec![
            VfkRule::new("(.*)_id", "$1s.id"),
            VfkRule::new("şehir_kodu", "şehirler.kod"),
        ],
        ..CompletionData::default()
    }
}

#[test]
fn vfk_rules_default_to_empty() {
    let (paths, _dir) = paths();
    assert_eq!(
        completion_data::load(&paths, UUID).expect("load"),
        CompletionData::default()
    );
    assert!(CompletionData::default().vfk_rules.is_empty());
}

#[test]
fn vfk_rules_round_trip_through_the_profile_data_writer() {
    let (paths, _dir) = paths();
    completion_data::save(&paths, UUID, &rules()).expect("save");
    let text = profile_text(&paths);
    assert!(text.contains("[[completion.vfk_rules]]"), "{text}");
    assert!(text.contains("column = \"(.*)_id\""), "{text}");
    assert!(text.contains("target = \"$1s.id\""), "{text}");
    assert_eq!(completion_data::load(&paths, UUID).expect("load"), rules());
    // The same through the single writer's own reader.
    let doc = ProfileDataDoc::load(&paths, UUID).expect("load");
    assert_eq!(
        doc.section::<CompletionData>(completion_data::SECTION)
            .expect("section"),
        Some(rules())
    );
}

#[test]
fn keys_a_newer_build_wrote_survive_a_completion_save() {
    let (paths, _dir) = paths();
    let path = paths.profile_toml(UUID);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        "[completion]\nfuture = \"kept\"\n\n[[completion.vfk_rules]]\ncolumn = \"a\"\ntarget = \"b\"\nweight = 3\n",
    )
    .unwrap();
    let mut data = completion_data::load(&paths, UUID).expect("load");
    assert_eq!(data.vfk_rules.len(), 1);
    data.vfk_rules.push(VfkRule::new("c", "d"));
    completion_data::save(&paths, UUID, &data).expect("save");
    let text = profile_text(&paths);
    assert!(text.contains("future = \"kept\""), "{text}");
    assert!(text.contains("weight = 3"), "{text}");
    assert_eq!(completion_data::load(&paths, UUID).expect("load"), data);
}

/// The shape `hacivat_meta::ProfileUserData` writes as `[metadata]` (M4, A-19): a version, the
/// scope, pairs lists, the virtual FKs as an array of tables and the nested `ddl_view` table.
/// This crate cannot name that type, so the neighbour is written through the same writer the app
/// uses for it (`hacivat-app/src/explorer/userdata.rs` `read_modify_write`:
/// `ProfileDataDoc::save_section("metadata", …)`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct MetadataLike {
    version: u32,
    scope: Option<String>,
    view_filters: Vec<(String, String)>,
    virtual_fks: Vec<Vfk>,
    ddl_view: DdlView,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Vfk {
    from: String,
    to: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct DdlView {
    qualify: String,
    placement: String,
    server_definitions: bool,
    grants: bool,
    owner: bool,
}

fn metadata(scope: &str) -> MetadataLike {
    MetadataLike {
        version: 1,
        scope: Some(scope.into()),
        view_filters: vec![("public".into(), "orders*".into())],
        virtual_fks: vec![Vfk {
            from: "public.orders.customer_id".into(),
            to: "public.customers.id".into(),
        }],
        ddl_view: DdlView {
            qualify: "Auto".into(),
            placement: "InsideTable".into(),
            server_definitions: false,
            grants: true,
            owner: true,
        },
    }
}

/// The `[name]` table of `text` with everything under it, up to the next top-level table.
fn section_bytes<'a>(text: &'a str, name: &str) -> &'a str {
    let head = format!("[{name}]");
    let start = text.find(&head).expect("section");
    let after = &text[start + head.len()..];
    let mut end = after.len();
    let mut at = 0;
    for line in after.split_inclusive('\n') {
        let t = line.trim_start();
        if t.starts_with('[')
            && !t.starts_with(&format!("[{name}."))
            && !t.starts_with(&format!("[[{name}."))
        {
            end = at;
            break;
        }
        at += line.len();
    }
    // The blank line before the next table is that table's.
    text[start..start + head.len() + end].trim_end_matches('\n')
}

#[test]
fn completion_section_save_keeps_metadata_section_byte_for_byte() {
    let (paths, _dir) = paths();
    // M4's section first, as the app writes it.
    let mut m4 = ProfileDataDoc::load(&paths, UUID).expect("load");
    m4.save_section("metadata", &metadata("@:*")).expect("save");
    let before = profile_text(&paths);
    let meta_before = section_bytes(&before, "metadata").to_owned();
    assert!(meta_before.contains("[[metadata.virtual_fks]]"), "{before}");

    // M5's section is added and changed: the metadata bytes never move or change.
    completion_data::save(&paths, UUID, &rules()).expect("save");
    let after = profile_text(&paths);
    assert!(after.starts_with(&before), "{after}");
    assert_eq!(section_bytes(&after, "metadata"), meta_before);
    let mut fewer = rules();
    fewer.vfk_rules.pop();
    completion_data::save(&paths, UUID, &fewer).expect("save");
    let after = profile_text(&paths);
    assert!(after.starts_with(&before), "{after}");
    assert_eq!(section_bytes(&after, "metadata"), meta_before);

    // And the other way: an M4 save (from a doc loaded before M5 saved) keeps `[completion]`.
    let completion_before = section_bytes(&after, "completion").to_owned();
    m4.save_section("metadata", &metadata("public"))
        .expect("save");
    let last = profile_text(&paths);
    assert_eq!(section_bytes(&last, "completion"), completion_before);
    assert_eq!(completion_data::load(&paths, UUID).expect("load"), fewer);
    assert_eq!(
        ProfileDataDoc::load(&paths, UUID)
            .expect("load")
            .section::<MetadataLike>("metadata")
            .expect("section"),
        Some(metadata("public"))
    );
}
