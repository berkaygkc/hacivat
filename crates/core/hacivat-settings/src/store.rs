//! Reading and writing `settings.toml`.

use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use toml_edit::{DocumentMut, Item, Table, TableLike, Value, value};
use unic_langid::LanguageIdentifier;

use crate::fsio;
use crate::schema::{
    CaretBlinkPref, EditorSettings, FindTolerancePref, KeymapPreset, LanguagePref,
    SETTINGS_VERSION, Settings, TabSize, TextRenderingPref, ThemePref, TimeZonePref,
};
// ## m3b-t01c-core-seams
use crate::schema::{ExecSettings, HistorySettings, ValueLimit};
// ## m4-t01c-core
use crate::schema::{CacheMb, MetadataSettings, RefreshAfterDdl, ValidateInterval};
// ## m5-t01c-core
use crate::schema::{
    AliasMode, CaseStyle, CommaStyle, CompletionKeywordCase, CompletionSettings, FormatIndent,
    FormatPreset, FormatSettings, JoinOperandOrder, LINT_RULE_IDS, LintLevel, LintSettings,
    LogicalOperatorStyle, QualifyPolicy, ResolveModeSetting,
};
// ## m5-t01c fix round 1 (M4)
use crate::schema::{BlankLines, IdentifierCase, LineWidth};
// ## m5-t42 (named exception: the append-only key list)
use crate::schema::{AliasTable, AliasWord, CustomAliases, SuggestScope};

/// A problem found while loading; Task 13 shows each code as a toast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsDiag {
    pub code: &'static str,
    pub key: String,
}

/// The result of [`load`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadOutcome {
    pub settings: Settings,
    pub diags: Vec<SettingsDiag>,
    pub quarantined: Option<PathBuf>,
}

/// Loads `path`, validating every key on its own so one bad value never resets the others.
/// A missing file gives the defaults; an unparsable one is set aside as `*.corrupt-<ts>`.
pub fn load(path: &Path) -> LoadOutcome {
    let mut out = LoadOutcome {
        settings: Settings::default(),
        diags: Vec::new(),
        quarantined: None,
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        if path.exists() {
            out.quarantined = fsio::quarantine(path, "corrupt", SystemTime::now()).ok();
        }
        return out;
    };
    let Ok(doc) = text.parse::<DocumentMut>() else {
        out.quarantined = fsio::quarantine(path, "corrupt", SystemTime::now()).ok();
        return out;
    };
    let root = doc.as_table();
    let s = &mut out.settings;
    let d = &mut out.diags;

    match root.get("version") {
        None => {}
        Some(item) => match item.as_integer().and_then(|v| u32::try_from(v).ok()) {
            Some(v) if v >= 1 => {
                s.version = v;
                if v > SETTINGS_VERSION {
                    d.push(diag("settings-newer-version", "version"));
                }
            }
            _ => d.push(diag("settings-invalid-value", "version")),
        },
    }
    if let Some(ui) = section(root, "ui", d) {
        s.ui.language = read_key(ui, "ui", "language", d);
        s.ui.regional_format = read_key(ui, "ui", "regional_format", d);
        s.ui.time_zone = read_key(ui, "ui", "time_zone", d);
        s.ui.theme = read_key(ui, "ui", "theme", d);
        s.ui.text_rendering = read_key(ui, "ui", "text_rendering", d);
    }
    if let Some(km) = section(root, "keymap", d) {
        s.keymap.preset = read_key(km, "keymap", "preset", d);
    }
    // ## m3a-t01b-seams
    if let Some(ed) = section(root, "editor", d) {
        let def = EditorSettings::default();
        s.editor.tab_size = read_key_or(ed, "editor", "tab_size", def.tab_size, d);
        s.editor.insert_spaces = read_key_or(ed, "editor", "insert_spaces", def.insert_spaces, d);
        s.editor.copy_line_without_selection = read_key_or(
            ed,
            "editor",
            "copy_line_without_selection",
            def.copy_line_without_selection,
            d,
        );
        s.editor.caret_blink = read_key_or(ed, "editor", "caret_blink", def.caret_blink, d);
        // ## m3c-t33-find
        s.editor.find_turkish_tolerant = read_key_or(
            ed,
            "editor",
            "find_turkish_tolerant",
            def.find_turkish_tolerant,
            d,
        );
        // ## m5-t01c-core
        s.editor.soft_wrap = read_key_or(ed, "editor", "soft_wrap", def.soft_wrap, d);
        if let Some(rm) = subsection(ed, "editor.resolve_mode", "resolve_mode", d) {
            let (sec, def) = ("editor.resolve_mode", def.resolve_mode);
            s.editor.resolve_mode.console = read_key_or(rm, sec, "console", def.console, d);
            s.editor.resolve_mode.file = read_key_or(rm, sec, "file", def.file, d);
        }
    }
    // ## m3b-t01c-core-seams (P-M3b-9): a missing table means its defaults.
    if let Some(ex) = section(root, "exec", d) {
        let def = ExecSettings::default();
        s.exec.confirm_unsafe_where = read_key_or(
            ex,
            "exec",
            "confirm_unsafe_where",
            def.confirm_unsafe_where,
            d,
        );
        s.exec.error_policy_ask =
            read_key_or(ex, "exec", "error_policy_ask", def.error_policy_ask, d);
    }
    if let Some(rs) = section(root, "results", d) {
        s.results.max_value_bytes = read_value_limit(rs, d);
    }
    if let Some(hi) = section(root, "history", d) {
        let def = HistorySettings::default();
        s.history.enabled = read_key_or(hi, "history", "enabled", def.enabled, d);
    }
    if let Some(gr) = section(root, "grid", d) {
        s.grid.raw_display = read_key(gr, "grid", "raw_display", d);
    }
    // ## m4-t01c-core: a missing table means its defaults; a bad value is its default, with a
    // diagnostic.
    if let Some(md) = section(root, "metadata", d) {
        let def = MetadataSettings::default();
        s.metadata.refresh_after_ddl = read_key(md, "metadata", "refresh_after_ddl", d);
        s.metadata.validate_interval_min = read_key(md, "metadata", "validate_interval_min", d);
        s.metadata.cache_mb_per_profile = read_key_or(
            md,
            "metadata",
            "cache_mb_per_profile",
            def.cache_mb_per_profile,
            d,
        );
        s.metadata.cache_mb_total =
            read_key_or(md, "metadata", "cache_mb_total", def.cache_mb_total, d);
    }
    // ## m5-t01c-core: a missing table means its defaults; a bad value is its default (a
    // `[format]` option: the preset's), with a diagnostic.
    if let Some(co) = section(root, "completion", d) {
        read_completion(co, &mut s.completion, d);
    }
    if let Some(fm) = section(root, "format", d) {
        read_format(fm, &mut s.format, d);
    }
    // ## m5-t42 (named lines): `lint.missing_group_by_on_sqlite` beside `[lint.rules]`.
    if let Some(li) = section(root, "lint", d) {
        s.lint.missing_group_by_on_sqlite = read_key_or(
            li,
            "lint",
            "missing_group_by_on_sqlite",
            s.lint.missing_group_by_on_sqlite,
            d,
        );
        if let Some(rules) = subsection(li, "lint.rules", "rules", d) {
            read_lint_rules(rules, "", &mut s.lint, d);
        }
    }
    out
}

// ## m5-t01c-core

/// The table `name` inside `table` (its full key is `key`), or `None` (with a diagnostic when it
/// exists but is not a table).
fn subsection<'a>(
    table: &'a dyn TableLike,
    key: &str,
    name: &str,
    diags: &mut Vec<SettingsDiag>,
) -> Option<&'a dyn TableLike> {
    let item = table.get(name)?;
    let sub = item.as_table_like();
    if sub.is_none() {
        diags.push(diag("settings-invalid-value", key));
    }
    sub
}

fn read_completion(co: &dyn TableLike, c: &mut CompletionSettings, d: &mut Vec<SettingsDiag>) {
    const SEC: &str = "completion";
    let def = CompletionSettings::default();
    c.auto_popup = read_key_or(co, SEC, "auto_popup", def.auto_popup, d);
    c.after_relation_keyword = read_key_or(
        co,
        SEC,
        "after_relation_keyword",
        def.after_relation_keyword,
        d,
    );
    c.aliases = read_key(co, SEC, "aliases", d);
    if let Some(q) = subsection(co, "completion.qualify", "qualify", d) {
        let sec = "completion.qualify";
        c.qualify.database = read_key(q, sec, "database", d);
        c.qualify.schema = read_key(q, sec, "schema", d);
        c.qualify.table = read_key(q, sec, "table", d);
    }
    c.keyword_case = read_key(co, SEC, "keyword_case", d);
    c.join_operand_order = read_key(co, SEC, "join_operand_order", d);
    c.name_heuristics = read_key_or(co, SEC, "name_heuristics", def.name_heuristics, d);
    c.usage_ranking = read_key_or(co, SEC, "usage_ranking", def.usage_ranking, d);
    // ## m5-t42 (named lines)
    c.suggest_scope = read_key(co, SEC, "suggest_scope", d);
    if let Some(item) = co.get("custom_aliases") {
        c.custom_aliases = read_custom_aliases(item, d);
    }
}

// ## m5-t42
/// `completion.custom_aliases`: a table (inline or not) of strings. An entry that is not a valid
/// [`AliasTable`] = [`AliasWord`] pair, or past [`CustomAliases::MAX_ENTRIES`], is left out with
/// a diagnostic; anything but a table is no aliases, with a diagnostic.
fn read_custom_aliases(item: &Item, d: &mut Vec<SettingsDiag>) -> CustomAliases {
    const KEY: &str = "completion.custom_aliases";
    let mut out = CustomAliases::default();
    let Some(table) = item.as_table_like() else {
        d.push(diag("settings-invalid-value", KEY));
        return out;
    };
    for (name, value) in table.iter() {
        let pair = AliasTable::new(name).zip(value.as_str().and_then(AliasWord::new));
        let added = pair.is_some_and(|(t, a)| out.insert(t, a));
        if !added {
            d.push(diag("settings-invalid-value", &format!("{KEY}.{name}")));
        }
    }
    out
}

fn read_format(fm: &dyn TableLike, f: &mut FormatSettings, d: &mut Vec<SettingsDiag>) {
    const SEC: &str = "format";
    f.preset = read_key(fm, SEC, "preset", d);
    f.on_save = read_key(fm, SEC, "on_save", d);
    f.line_width = read_opt(fm, SEC, "line_width", d);
    f.indent = read_opt(fm, SEC, "indent", d);
    f.keyword_case = read_opt(fm, SEC, "keyword_case", d);
    f.type_case = read_opt(fm, SEC, "type_case", d);
    f.function_case = read_opt(fm, SEC, "function_case", d);
    f.literal_case = read_opt(fm, SEC, "literal_case", d);
    f.identifier_case = read_opt(fm, SEC, "identifier_case", d);
    f.comma = read_opt(fm, SEC, "comma", d);
    f.logical_operator = read_opt(fm, SEC, "logical_operator", d);
    f.align_aliases = read_opt(fm, SEC, "align_aliases", d);
    f.align_column_defs = read_opt(fm, SEC, "align_column_defs", d);
    f.align_assignments = read_opt(fm, SEC, "align_assignments", d);
    f.values_matrix = read_opt(fm, SEC, "values_matrix", d);
    f.blank_lines_between_statements = read_opt(fm, SEC, "blank_lines_between_statements", d);
    f.semicolon_newline = read_opt(fm, SEC, "semicolon_newline", d);
    f.final_newline = read_opt(fm, SEC, "final_newline", d);
}

/// The rows of `[lint.rules]`, in either spelling (`group.name = …` nests a table, `"group.name"
/// = …` does not): a row for a rule this build does not know, or with a value it cannot read, is
/// left out with a diagnostic. A `"default"` row is the same as no row.
fn read_lint_rules(
    table: &dyn TableLike,
    prefix: &str,
    lint: &mut LintSettings,
    diags: &mut Vec<SettingsDiag>,
) {
    for (key, item) in table.iter() {
        let id = if prefix.is_empty() {
            key.to_owned()
        } else {
            format!("{prefix}.{key}")
        };
        if let Some(nested) = item.as_table_like() {
            read_lint_rules(nested, &id, lint, diags);
            continue;
        }
        let level = LINT_RULE_IDS
            .contains(&id.as_str())
            .then(|| LintLevel::from_item(item))
            .flatten();
        match level {
            Some(LintLevel::Default) => {
                lint.rules.remove(&id);
            }
            Some(level) => {
                lint.rules.insert(id, level);
            }
            None => diags.push(diag("settings-invalid-value", &format!("lint.rules.{id}"))),
        }
    }
}

/// An option that is absent unless the user set it (a `[format]` key): a bad value is absent,
/// with a diagnostic.
fn read_opt<T: Pref>(
    table: &dyn TableLike,
    section: &str,
    key: &str,
    diags: &mut Vec<SettingsDiag>,
) -> Option<T> {
    let item = table.get(key)?;
    let value = T::from_item(item);
    if value.is_none() {
        diags.push(diag("settings-invalid-value", &format!("{section}.{key}")));
    }
    value
}

// ## m3b-t01c-core-seams (P-M3b-9)
/// `results.max_value_bytes`: an integer clamped to `ValueLimit`'s range, with a diagnostic
/// when it was out of it (the value still counts, at the nearest bound); anything else is the
/// default, with a diagnostic.
fn read_value_limit(table: &dyn TableLike, diags: &mut Vec<SettingsDiag>) -> ValueLimit {
    const KEY: &str = "results.max_value_bytes";
    match table.get("max_value_bytes") {
        None => ValueLimit::default(),
        Some(item) => match item.as_integer() {
            Some(n) => {
                let limit = ValueLimit::clamped(n);
                if i64::from(limit.get()) != n {
                    diags.push(diag("settings-invalid-value", KEY));
                }
                limit
            }
            None => {
                diags.push(diag("settings-invalid-value", KEY));
                ValueLimit::default()
            }
        },
    }
}

// ## m5-t01c fix round 2 (R-M5-46 revised)
/// Writes the setting at `$($field).+` under `$path`/`$key` when it changed (`$default`: what
/// the key loads as when missing).
macro_rules! changed {
    ($w:expr, $path:expr, $key:expr, $($field:ident).+ ; $default:expr) => {{
        let (base, new) = ($w.base, $w.new);
        $w.key($path, $key, &base.$($field).+, &new.$($field).+, $default)
    }};
}

/// Writes the `Option` setting at `$($field).+` when it changed (`None`: removed).
macro_rules! changed_opt {
    ($w:expr, $path:expr, $key:expr, $($field:ident).+) => {{
        let (base, new) = ($w.base, $w.new);
        $w.opt($path, $key, base.$($field).+, new.$($field).+)
    }};
}

/// Saves the settings the user changed: `base` is what the file held when it was loaded (or last
/// saved through this function), `new` the settings now. Merged into the file with `toml_edit`,
/// then the file is replaced atomically. Comments, unknown keys and a newer `version` stay.
///
/// ## m5-t01c fix round 2 (R-M5-46 revised, controller): a three-way compare. A key is written
/// only when `new` differs from `base` for it (an option set back to the preset's is removed
/// likewise); a key the user did not change is never written, whatever the file holds now. A
/// value this build cannot read (a newer build's, or a typo: it loaded as the default, with a
/// `settings-invalid-value` diagnostic) and a hand edit made while the app runs both survive
/// every save that does not change that setting. A changed key that the file already means is
/// left as it is.
///
/// A table on a key's path that the file holds as a value (`completion.qualify = 3`) is never
/// replaced: that key is not written and comes back as a `settings-not-saved` diagnostic (the
/// file still loads with `settings-invalid-value` for it). The caller makes `new` its next `base`
/// only after this returns `Ok`.
pub fn save_changes(path: &Path, base: &Settings, new: &Settings) -> io::Result<Vec<SettingsDiag>> {
    let doc = match std::fs::read_to_string(path) {
        Ok(t) => t
            .parse::<DocumentMut>()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => DocumentMut::new(),
        Err(e) => return Err(e),
    };
    let mut w = Writer {
        doc,
        base,
        new,
        skipped: Vec::new(),
    };
    if !w.doc.contains_key("version") {
        w.doc["version"] = value(i64::from(new.version));
    }
    let ui = ["ui"];
    changed!(w, &ui, "language", ui.language; &LanguagePref::default());
    changed!(w, &ui, "regional_format", ui.regional_format; &LanguagePref::default());
    changed!(w, &ui, "time_zone", ui.time_zone; &TimeZonePref::default());
    changed!(w, &ui, "theme", ui.theme; &ThemePref::default());
    changed!(w, &ui, "text_rendering", ui.text_rendering; &TextRenderingPref::default());
    changed!(w, &["keymap"], "preset", keymap.preset; &KeymapPreset::default());
    // ## m3a-t01b-seams
    let def = EditorSettings::default();
    let ed = ["editor"];
    changed!(w, &ed, "tab_size", editor.tab_size; &def.tab_size);
    changed!(w, &ed, "insert_spaces", editor.insert_spaces; &def.insert_spaces);
    changed!(
        w, &ed, "copy_line_without_selection", editor.copy_line_without_selection;
        &def.copy_line_without_selection
    );
    changed!(w, &ed, "caret_blink", editor.caret_blink; &def.caret_blink);
    // ## m3c-t33-find
    changed!(w, &ed, "find_turkish_tolerant", editor.find_turkish_tolerant; &def.find_turkish_tolerant);
    // ## m3b-t01c-core-seams (P-M3b-9)
    let def = ExecSettings::default();
    let ex = ["exec"];
    changed!(w, &ex, "confirm_unsafe_where", exec.confirm_unsafe_where; &def.confirm_unsafe_where);
    changed!(w, &ex, "error_policy_ask", exec.error_policy_ask; &def.error_policy_ask);
    changed!(w, &["results"], "max_value_bytes", results.max_value_bytes; &ValueLimit::default());
    changed!(w, &["history"], "enabled", history.enabled; &HistorySettings::default().enabled);
    changed!(w, &["grid"], "raw_display", grid.raw_display; &false);
    // ## m4-t01c-core
    let def = MetadataSettings::default();
    let md = ["metadata"];
    changed!(w, &md, "refresh_after_ddl", metadata.refresh_after_ddl; &RefreshAfterDdl::default());
    changed!(
        w, &md, "validate_interval_min", metadata.validate_interval_min;
        &ValidateInterval::default()
    );
    changed!(w, &md, "cache_mb_per_profile", metadata.cache_mb_per_profile; &def.cache_mb_per_profile);
    changed!(w, &md, "cache_mb_total", metadata.cache_mb_total; &def.cache_mb_total);
    // ## m5-t01c-core
    write_m5_keys(&mut w);
    fsio::atomic_write(path, w.doc.to_string().as_bytes())?;
    Ok(w.skipped)
}

// ## m5-t01c fix round 2 (R-M5-46 revised)

/// One save: the file being edited, the settings as last saved and as now, and the keys a value
/// in the way kept from being written.
struct Writer<'a> {
    doc: DocumentMut,
    base: &'a Settings,
    new: &'a Settings,
    skipped: Vec<SettingsDiag>,
}

impl Writer<'_> {
    /// `new` at `path`.`key` when it differs from `base` and the file does not already mean it.
    fn key<T: Pref>(&mut self, path: &[&str], key: &str, base: &T, new: &T, default: &T) {
        if base != new {
            self.put(path, key, new, Some(default));
        }
    }

    /// An option that is in the file only when set: written when it changed, removed when it
    /// changed to `None` (a value this build cannot read stays: it is not the user's `Some`).
    fn opt<T: Pref>(&mut self, path: &[&str], key: &str, base: Option<T>, new: Option<T>) {
        if base == new {
            return;
        }
        match new {
            Some(v) => self.put(path, key, &v, None),
            None => {
                if item_at(&self.doc, path, key)
                    .and_then(T::from_item)
                    .is_some()
                {
                    remove_key(&mut self.doc, path, key);
                }
            }
        }
    }

    /// Writes `new` unless the file already means it (`default`: what a missing key means),
    /// keeping the decor of the value it replaces.
    fn put<T: Pref>(&mut self, path: &[&str], key: &str, new: &T, default: Option<&T>) {
        let existing = item_at(&self.doc, path, key);
        let already = match existing.map(T::from_item) {
            Some(Some(there)) => there == *new,
            Some(None) => false,
            None => default == Some(new),
        };
        if already {
            return;
        }
        let mut v = new.to_value();
        if let Some(old) = existing.and_then(Item::as_value) {
            *v.decor_mut() = old.decor().clone();
        }
        match table_mut(&mut self.doc, path) {
            Some(table) => {
                table.insert(key, Item::Value(v));
            }
            None => self.not_saved(path, key),
        }
    }

    fn not_saved(&mut self, path: &[&str], key: &str) {
        let mut full = path.join(".");
        full.push('.');
        full.push_str(key);
        self.skipped.push(diag("settings-not-saved", &full));
    }
}

// ## m5-t01c-core
fn write_m5_keys(w: &mut Writer<'_>) {
    let def = EditorSettings::default();
    changed!(w, &["editor"], "soft_wrap", editor.soft_wrap; &def.soft_wrap);
    let rm = ["editor", "resolve_mode"];
    changed!(w, &rm, "console", editor.resolve_mode.console; &def.resolve_mode.console);
    changed!(w, &rm, "file", editor.resolve_mode.file; &def.resolve_mode.file);

    let def = CompletionSettings::default();
    let co = ["completion"];
    changed!(w, &co, "auto_popup", completion.auto_popup; &def.auto_popup);
    changed!(
        w, &co, "after_relation_keyword", completion.after_relation_keyword;
        &def.after_relation_keyword
    );
    changed!(w, &co, "aliases", completion.aliases; &def.aliases);
    let q = ["completion", "qualify"];
    changed!(w, &q, "database", completion.qualify.database; &def.qualify.database);
    changed!(w, &q, "schema", completion.qualify.schema; &def.qualify.schema);
    changed!(w, &q, "table", completion.qualify.table; &def.qualify.table);
    changed!(w, &co, "keyword_case", completion.keyword_case; &def.keyword_case);
    changed!(w, &co, "join_operand_order", completion.join_operand_order; &def.join_operand_order);
    changed!(w, &co, "name_heuristics", completion.name_heuristics; &def.name_heuristics);
    changed!(w, &co, "usage_ranking", completion.usage_ranking; &def.usage_ranking);
    // ## m5-t42 (named lines)
    changed!(w, &co, "suggest_scope", completion.suggest_scope; &def.suggest_scope);
    changed!(w, &co, "custom_aliases", completion.custom_aliases; &def.custom_aliases);

    let fm = ["format"];
    changed!(w, &fm, "preset", format.preset; &FormatPreset::default());
    changed!(w, &fm, "on_save", format.on_save; &false);
    changed_opt!(w, &fm, "line_width", format.line_width);
    changed_opt!(w, &fm, "indent", format.indent);
    changed_opt!(w, &fm, "keyword_case", format.keyword_case);
    changed_opt!(w, &fm, "type_case", format.type_case);
    changed_opt!(w, &fm, "function_case", format.function_case);
    changed_opt!(w, &fm, "literal_case", format.literal_case);
    changed_opt!(w, &fm, "identifier_case", format.identifier_case);
    changed_opt!(w, &fm, "comma", format.comma);
    changed_opt!(w, &fm, "logical_operator", format.logical_operator);
    changed_opt!(w, &fm, "align_aliases", format.align_aliases);
    changed_opt!(w, &fm, "align_column_defs", format.align_column_defs);
    changed_opt!(w, &fm, "align_assignments", format.align_assignments);
    changed_opt!(w, &fm, "values_matrix", format.values_matrix);
    changed_opt!(
        w,
        &fm,
        "blank_lines_between_statements",
        format.blank_lines_between_statements
    );
    changed_opt!(w, &fm, "semicolon_newline", format.semicolon_newline);
    changed_opt!(w, &fm, "final_newline", format.final_newline);

    // ## m5-t42 (named line)
    changed!(
        w, &["lint"], "missing_group_by_on_sqlite", lint.missing_group_by_on_sqlite;
        &true
    );
    write_lint_rules(w);
}

/// The item at `path` + `key`, when every table on the way exists.
fn item_at<'a>(doc: &'a DocumentMut, path: &[&str], key: &str) -> Option<&'a Item> {
    let mut table: &dyn TableLike = doc.as_table();
    for name in path {
        table = table.get(name)?.as_table_like()?;
    }
    table.get(key)
}

/// The table at `path`, made when missing: the last one as a standard table, the ones above it
/// implicit (no header of their own).
///
/// ## m5-t01c fix round 2 (M-a): `None` when a value that is not a table is in the way; it is
/// never replaced.
fn table_mut<'a>(doc: &'a mut DocumentMut, path: &[&str]) -> Option<&'a mut dyn TableLike> {
    let mut table: &mut dyn TableLike = doc.as_table_mut();
    for (i, name) in path.iter().enumerate() {
        match table.get(name) {
            Some(item) if !item.is_table_like() => return None,
            Some(_) => {}
            None => {
                let mut fresh = Table::new();
                fresh.set_implicit(i + 1 < path.len());
                table.insert(name, Item::Table(fresh));
            }
        }
        table = table.get_mut(name)?.as_table_like_mut()?;
    }
    Some(table)
}

// ## m5-t01c fix round 1 (M2); fix round 2 (M-b)
/// Removes `key` from the table at `path`. The comment lines above it move to the item after it
/// (a key, or a sub-table's header). A table left empty goes too (no empty header is left),
/// unless a comment sits above its header: then the header stays with its comment. A comment
/// above the removed key with no item after it to carry it is dropped (toml_edit has no place
/// for it).
fn remove_key(doc: &mut DocumentMut, path: &[&str], key: &str) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let Some(table) = existing_table_mut(doc, path) else {
        return;
    };
    let comment = table
        .key(key)
        .and_then(|k| k.leaf_decor().prefix())
        .and_then(|p| p.as_str())
        .filter(|p| p.contains('#'))
        .map(str::to_owned);
    let names: Vec<String> = table.iter().map(|(k, _)| k.to_owned()).collect();
    let next = names
        .iter()
        .position(|k| k == key)
        .and_then(|i| names.get(i + 1))
        .cloned();
    table.remove(key);
    if let (Some(comment), Some(next)) = (comment, next) {
        hand_on(table, &next, &comment);
    }
    if table.is_empty()
        && let Some(parent) = existing_table_mut(doc, parents)
        && let Some(Item::Table(t)) = parent.get(last)
        && !has_comment(t.decor().prefix())
    {
        parent.remove(last);
    }
}

/// Puts `comment` above the item `next` of `table`: a standard sub-table's header, or the key.
fn hand_on(table: &mut dyn TableLike, next: &str, comment: &str) {
    let join = |own: Option<&toml_edit::RawString>| {
        let own = own.and_then(|p| p.as_str()).unwrap_or("");
        format!("{comment}{}", own.trim_start_matches([' ', '\t']))
    };
    if let Some(Item::Table(sub)) = table.get_mut(next)
        && !sub.is_dotted()
    {
        let prefix = join(sub.decor().prefix());
        sub.decor_mut().set_prefix(prefix);
        return;
    }
    if let Some(mut k) = table.key_mut(next) {
        let prefix = join(k.leaf_decor().prefix());
        k.leaf_decor_mut().set_prefix(prefix);
    }
}

fn has_comment(prefix: Option<&toml_edit::RawString>) -> bool {
    prefix
        .and_then(|p| p.as_str())
        .is_some_and(|p| p.contains('#'))
}

/// The table at `path`, when every table on the way exists (nothing is made).
fn existing_table_mut<'a>(
    doc: &'a mut DocumentMut,
    path: &[&str],
) -> Option<&'a mut dyn TableLike> {
    let mut table: &mut dyn TableLike = doc.as_table_mut();
    for name in path {
        table = table.get_mut(name)?.as_table_like_mut()?;
    }
    Some(table)
}

/// Every place `[lint.rules]` spells rule `id`, in the order [`read_lint_rules`] reads them (the
/// last one read wins): each a path of keys under `rules`.
fn lint_spellings(doc: &DocumentMut, id: &str) -> Vec<Vec<String>> {
    fn walk(table: &dyn TableLike, prefix: &mut Vec<String>, id: &str, out: &mut Vec<Vec<String>>) {
        for (key, item) in table.iter() {
            prefix.push(key.to_owned());
            match item.as_table_like() {
                Some(nested) => walk(nested, prefix, id, out),
                None if prefix.join(".") == id => out.push(prefix.clone()),
                None => {}
            }
            prefix.pop();
        }
    }
    let mut out = Vec::new();
    if let Some(rules) = doc
        .get("lint")
        .and_then(Item::as_table_like)
        .and_then(|l| l.get("rules"))
        .and_then(Item::as_table_like)
    {
        walk(rules, &mut Vec::new(), id, &mut out);
    }
    out
}

/// The full path of a spelling under `[lint.rules]` and its last key.
fn rule_path(keys: &[String]) -> (Vec<&str>, &str) {
    let mut path = vec!["lint", "rules"];
    let (last, above) = keys
        .split_last()
        .map_or(("", &[][..]), |(l, a)| (l.as_str(), a));
    path.extend(above.iter().map(String::as_str));
    (path, last)
}

/// Each known rule whose level the user changed (against `base`; R-M5-46 revised): rows of
/// unchanged rules, rows this build cannot read and rows for rules it does not know stay as
/// written.
///
/// ## m5-t01c fix round 1 (I1, M3): a changed rule is written where the file already spells it;
/// with two spellings (`"group.name"` and `group.name`), at the one read last (the one that
/// decides what loads), and the other stays. A new row is a dotted key under `[lint.rules]`,
/// unless `group` there already holds a value that is not a table: that value is never replaced,
/// and the row is the quoted key. When `lint` or `lint.rules` itself is a value (fix round 2,
/// M-a), nothing is written and the rule comes back as `settings-not-saved`.
fn write_lint_rules(w: &mut Writer<'_>) {
    for id in LINT_RULE_IDS {
        let Some((group, name)) = id.split_once('.') else {
            continue;
        };
        let new = w.new.lint.level(id);
        if w.base.lint.level(id) == new {
            continue;
        }
        let spellings = lint_spellings(&w.doc, id);
        let in_file = spellings.iter().fold(LintLevel::Default, |acc, keys| {
            let (path, key) = rule_path(keys);
            item_at(&w.doc, &path, key)
                .and_then(LintLevel::from_item)
                .unwrap_or(acc)
        });
        if new == in_file {
            continue;
        }
        if let Some(keys) = spellings.last() {
            let (path, key) = rule_path(keys);
            w.put(&path, key, &new, None);
            continue;
        }
        let Some(rules) = table_mut(&mut w.doc, &["lint", "rules"]) else {
            w.not_saved(&["lint", "rules"], id);
            continue;
        };
        let group_is_a_value = match rules.get(group) {
            Some(item) => !item.is_table_like(),
            None => {
                let mut t = Table::new();
                t.set_dotted(true);
                rules.insert(group, Item::Table(t));
                false
            }
        };
        if group_is_a_value {
            w.put(&["lint", "rules"], id, &new, None);
        } else {
            w.put(&["lint", "rules", group], name, &new, None);
        }
    }
}

fn diag(code: &'static str, key: &str) -> SettingsDiag {
    SettingsDiag {
        code,
        key: key.to_owned(),
    }
}

/// The named table, or `None` (with a diagnostic when it exists but is not a table).
fn section<'a>(
    root: &'a Table,
    name: &str,
    diags: &mut Vec<SettingsDiag>,
) -> Option<&'a dyn TableLike> {
    let item = root.get(name)?;
    let table = item.as_table_like();
    if table.is_none() {
        diags.push(diag("settings-invalid-value", name));
    }
    table
}

fn read_key<T: Pref + Default>(
    table: &dyn TableLike,
    section: &str,
    key: &str,
    diags: &mut Vec<SettingsDiag>,
) -> T {
    read_key_or(table, section, key, T::default(), diags)
}

/// [`read_key`] with the key's own default (## m3a-t01b-seams: a `bool` key that defaults to
/// `true`).
fn read_key_or<T: Pref>(
    table: &dyn TableLike,
    section: &str,
    key: &str,
    default: T,
    diags: &mut Vec<SettingsDiag>,
) -> T {
    match table.get(key) {
        None => default,
        Some(item) => T::from_item(item).unwrap_or_else(|| {
            diags.push(diag("settings-invalid-value", &format!("{section}.{key}")));
            default
        }),
    }
}

/// A setting that is stored as a TOML string (an integer or a boolean overrides `from_item` and
/// `to_value`, ## m3a-t01b-seams). ## m5-t01c-core: `Default` is asked only where a key's
/// default is its type's ([`read_key`]).
trait Pref: Sized + PartialEq {
    fn parse(text: &str) -> Option<Self>;
    fn as_text(&self) -> String;
    fn from_item(item: &Item) -> Option<Self> {
        item.as_str().and_then(Self::parse)
    }
    fn to_value(&self) -> Value {
        Value::from(self.as_text())
    }
}

impl Pref for LanguagePref {
    fn parse(text: &str) -> Option<Self> {
        if text == "system" {
            return Some(Self::System);
        }
        text.parse::<LanguageIdentifier>()
            .ok()
            .map(|l| Self::Tag(l.to_string()))
    }
    fn as_text(&self) -> String {
        match self {
            Self::System => "system".to_owned(),
            Self::Tag(t) => t.clone(),
        }
    }
}

impl Pref for TimeZonePref {
    /// Shape check only (this crate carries no tz database): `Area/Location` style names.
    fn parse(text: &str) -> Option<Self> {
        if text == "system" {
            return Some(Self::System);
        }
        let ok = !text.is_empty()
            && text.len() <= 64
            && !text.starts_with('/')
            && !text.ends_with('/')
            && !text.contains("//")
            && !text.contains("..")
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'));
        ok.then(|| Self::Iana(text.to_owned()))
    }
    fn as_text(&self) -> String {
        match self {
            Self::System => "system".to_owned(),
            Self::Iana(z) => z.clone(),
        }
    }
}

impl Pref for ThemePref {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            "system" => Some(Self::System),
            _ => None,
        }
    }
    fn as_text(&self) -> String {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::System => "system",
        }
        .to_owned()
    }
}

impl Pref for TextRenderingPref {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "crisp" => Some(Self::Crisp),
            "standard" => Some(Self::Standard),
            _ => None,
        }
    }
    fn as_text(&self) -> String {
        match self {
            Self::Crisp => "crisp",
            Self::Standard => "standard",
        }
        .to_owned()
    }
}

impl Pref for KeymapPreset {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "hacivat" => Some(Self::Hacivat),
            "datagrip" => Some(Self::Datagrip),
            _ => None,
        }
    }
    fn as_text(&self) -> String {
        match self {
            Self::Hacivat => "hacivat",
            Self::Datagrip => "datagrip",
        }
        .to_owned()
    }
}

// ## m3a-t01b-seams

/// `editor.tab_size`: a TOML integer, 1 to 16.
impl Pref for TabSize {
    fn parse(text: &str) -> Option<Self> {
        text.parse::<u8>().ok().and_then(TabSize::new)
    }
    fn as_text(&self) -> String {
        self.get().to_string()
    }
    fn from_item(item: &Item) -> Option<Self> {
        item.as_integer()
            .and_then(|v| u8::try_from(v).ok())
            .and_then(TabSize::new)
    }
    fn to_value(&self) -> Value {
        Value::from(i64::from(self.get()))
    }
}

/// A TOML boolean (`editor.insert_spaces`, `editor.copy_line_without_selection`).
impl Pref for bool {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }
    fn as_text(&self) -> String {
        self.to_string()
    }
    fn from_item(item: &Item) -> Option<Self> {
        item.as_bool()
    }
    fn to_value(&self) -> Value {
        Value::from(*self)
    }
}

// ## m3b-t01c-core-seams
/// `results.max_value_bytes`: a TOML integer, clamped to `ValueLimit`'s range (loading also
/// reports one out of it, `read_value_limit`). ## m5-t01c fix round 2: `from_item` clamps too,
/// so a save sees the file's `1` as the 64 KiB it loaded as.
impl Pref for ValueLimit {
    fn parse(text: &str) -> Option<Self> {
        text.parse::<i64>().ok().map(ValueLimit::clamped)
    }
    fn as_text(&self) -> String {
        self.get().to_string()
    }
    fn from_item(item: &Item) -> Option<Self> {
        item.as_integer().map(ValueLimit::clamped)
    }
    fn to_value(&self) -> Value {
        Value::from(i64::from(self.get()))
    }
}

impl Pref for CaretBlinkPref {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "system" => Some(Self::System),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
    fn as_text(&self) -> String {
        match self {
            Self::System => "system",
            Self::Off => "off",
        }
        .to_owned()
    }
}

// ## m3c-t33-find
/// `editor.find_turkish_tolerant`: `"auto"`, `"on"` or `"off"`.
impl Pref for FindTolerancePref {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "auto" => Some(Self::Auto),
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
    fn as_text(&self) -> String {
        match self {
            Self::Auto => "auto",
            Self::On => "on",
            Self::Off => "off",
        }
        .to_owned()
    }
}

// ## m4-t01c-core
/// `metadata.refresh_after_ddl`: `"always"`, `"ask"` or `"never"`.
impl Pref for RefreshAfterDdl {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "always" => Some(Self::Always),
            "ask" => Some(Self::Ask),
            "never" => Some(Self::Never),
            _ => None,
        }
    }
    fn as_text(&self) -> String {
        match self {
            Self::Always => "always",
            Self::Ask => "ask",
            Self::Never => "never",
        }
        .to_owned()
    }
}

/// `metadata.validate_interval_min`: the string `"auto"` or a TOML integer `0`, `5`, `10`,
/// `30`.
impl Pref for ValidateInterval {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
    fn as_text(&self) -> String {
        match self {
            Self::Auto => "auto".to_owned(),
            Self::Off => "0".to_owned(),
            Self::Minutes(m) => m.get().to_string(),
        }
    }
    fn from_item(item: &Item) -> Option<Self> {
        match item.as_integer() {
            Some(n) => ValidateInterval::from_minutes(n),
            None => item.as_str().and_then(Self::parse),
        }
    }
    fn to_value(&self) -> Value {
        match self {
            Self::Auto => Value::from("auto"),
            Self::Off => Value::from(0_i64),
            Self::Minutes(m) => Value::from(i64::from(m.get())),
        }
    }
}

/// `metadata.cache_mb_*`: a TOML integer in `CacheMb`'s range.
impl Pref for CacheMb {
    fn parse(text: &str) -> Option<Self> {
        text.parse::<u32>().ok().and_then(CacheMb::new)
    }
    fn as_text(&self) -> String {
        self.get().to_string()
    }
    fn from_item(item: &Item) -> Option<Self> {
        item.as_integer()
            .and_then(|v| u32::try_from(v).ok())
            .and_then(CacheMb::new)
    }
    fn to_value(&self) -> Value {
        Value::from(i64::from(self.get()))
    }
}

// ## m5-t01c-core

/// A setting stored as one of a fixed set of TOML strings.
macro_rules! text_pref {
    ($ty:ty { $($variant:ident => $text:literal),+ $(,)? }) => {
        impl Pref for $ty {
            fn parse(text: &str) -> Option<Self> {
                match text {
                    $($text => Some(Self::$variant),)+
                    _ => None,
                }
            }
            fn as_text(&self) -> String {
                match self {
                    $(Self::$variant => $text,)+
                }
                .to_owned()
            }
        }
    };
}

text_pref!(ResolveModeSetting { Playground => "playground", Script => "script" });
text_pref!(AliasMode { Off => "off", Plain => "plain", WithAs => "with_as" });
text_pref!(QualifyPolicy { Always => "always", OnCollisions => "on_collisions", Never => "never" });
text_pref!(CompletionKeywordCase { AsTyped => "as_typed", Upper => "upper", Lower => "lower" });
text_pref!(JoinOperandOrder { ExistingFirst => "existing_first", NewFirst => "new_first" });
text_pref!(FormatPreset { Default => "default", Compact => "compact", Aligned => "aligned" });
text_pref!(CaseStyle { Upper => "upper", Lower => "lower", Preserve => "preserve" });
text_pref!(CommaStyle { Trailing => "trailing", Leading => "leading" });
text_pref!(LogicalOperatorStyle { Before => "before", After => "after" });
text_pref!(LintLevel {
    Default => "default",
    Off => "off",
    Error => "error",
    Warning => "warning",
    WeakWarning => "weak_warning",
    Info => "info",
});

/// `format.indent`: a TOML integer `2` or `4`, or the string `"tab"`.
impl Pref for FormatIndent {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "tab" => Some(Self::Tab),
            _ => None,
        }
    }
    fn as_text(&self) -> String {
        match self {
            Self::Spaces(n) => n.get().to_string(),
            Self::Tab => "tab".to_owned(),
        }
    }
    fn from_item(item: &Item) -> Option<Self> {
        match item.as_integer() {
            Some(n) => u8::try_from(n).ok().and_then(FormatIndent::spaces),
            None => item.as_str().and_then(Self::parse),
        }
    }
    fn to_value(&self) -> Value {
        match self {
            Self::Spaces(n) => Value::from(i64::from(n.get())),
            Self::Tab => Value::from("tab"),
        }
    }
}

/// `format.line_width`: a TOML integer in [`LineWidth`]'s range.
impl Pref for LineWidth {
    fn parse(text: &str) -> Option<Self> {
        text.parse::<u16>().ok().and_then(LineWidth::new)
    }
    fn as_text(&self) -> String {
        self.get().to_string()
    }
    fn from_item(item: &Item) -> Option<Self> {
        item.as_integer()
            .and_then(|v| u16::try_from(v).ok())
            .and_then(LineWidth::new)
    }
    fn to_value(&self) -> Value {
        Value::from(i64::from(self.get()))
    }
}

/// `format.blank_lines_between_statements`: a TOML integer, 1 or 2.
impl Pref for BlankLines {
    fn parse(text: &str) -> Option<Self> {
        text.parse::<u8>().ok().and_then(BlankLines::new)
    }
    fn as_text(&self) -> String {
        self.get().to_string()
    }
    fn from_item(item: &Item) -> Option<Self> {
        item.as_integer()
            .and_then(|v| u8::try_from(v).ok())
            .and_then(BlankLines::new)
    }
    fn to_value(&self) -> Value {
        Value::from(i64::from(self.get()))
    }
}

text_pref!(IdentifierCase { Preserve => "preserve" });

// ## m5-t42 (named exception: the append-only key list)
text_pref!(SuggestScope { SearchPath => "search_path", AllSchemas => "all_schemas" });

/// `completion.custom_aliases`: written as one inline table (`{ customers = "cu" }`), which
/// replaces a `[completion.custom_aliases]` table the file held; read entry by entry
/// (`read_custom_aliases`). `from_item` (whether the file already means the value) reads
/// strictly: one unreadable entry is not the user's value.
impl Pref for CustomAliases {
    fn parse(_text: &str) -> Option<Self> {
        None
    }
    fn as_text(&self) -> String {
        self.to_text()
    }
    fn from_item(item: &Item) -> Option<Self> {
        let table = item.as_table_like()?;
        let mut out = CustomAliases::default();
        for (name, value) in table.iter() {
            let t = AliasTable::new(name)?;
            let a = value.as_str().and_then(AliasWord::new)?;
            if !out.insert(t, a) {
                return None;
            }
        }
        Some(out)
    }
    fn to_value(&self) -> Value {
        let mut t = toml_edit::InlineTable::new();
        for (name, alias) in self.iter() {
            t.insert(name, Value::from(alias));
        }
        Value::InlineTable(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{LanguagePref, ThemePref};
    use crate::{LocalPaths, workspace_state};

    thread_local! {
        /// Keeps each fixture's directory until the test thread ends, then removes it.
        static DIRS: std::cell::RefCell<Vec<tempfile::TempDir>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    /// A fresh directory that lives until the test thread ends.
    fn tmp() -> PathBuf {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        DIRS.with(|d| d.borrow_mut().push(dir));
        path
    }
    fn write_tmp_named(name: &str, content: &str) -> PathBuf {
        let p = tmp().join(name);
        std::fs::write(&p, content).unwrap();
        p
    }
    fn write_tmp(content: &str) -> PathBuf {
        write_tmp_named("settings.toml", content)
    }
    /// ## m5-t01c fix round 2: saves `s` against the settings `p` holds now (the app's writer
    /// with a base loaded from this file).
    fn save(p: &Path, s: &Settings) {
        let base = load(p).settings;
        assert_eq!(save_changes(p, &base, s).unwrap(), vec![]);
    }
    fn sibling_with_prefix(p: &Path, prefix: &str) -> bool {
        std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .any(|e| e.unwrap().file_name().to_string_lossy().starts_with(prefix))
    }
    #[cfg(unix)]
    fn mode(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn defaults_when_file_missing() {
        let o = load(&tmp().join("settings.toml"));
        assert_eq!(o.settings, Settings::default());
        assert!(o.diags.is_empty());
    }

    #[test]
    fn round_trip_keeps_unknown_keys_and_comments() {
        let p = write_tmp("# mine\nversion = 1\n[ui]\ntheme = \"light\"\nfuture_key = 3\n");
        let mut s = load(&p).settings;
        s.ui.theme = ThemePref::Dark;
        save(&p, &s);
        let t = std::fs::read_to_string(&p).unwrap();
        assert!(
            t.contains("# mine") && t.contains("future_key = 3") && t.contains("theme = \"dark\"")
        );
    }

    // ## m4b-demofix-4 (R-DF-5)
    /// The default is macOS standard text: an install that never chose (no key; a default
    /// value is never written) runs Standard, a stored `"crisp"` (a choice) stays Crisp, and
    /// choosing Crisp writes it.
    #[test]
    fn text_rendering_unset_is_standard_and_a_chosen_crisp_stays() {
        let unset = write_tmp("version = 1\n[ui]\ntheme = \"light\"\n");
        let s = load(&unset).settings;
        assert_eq!(s.ui.text_rendering, TextRenderingPref::Standard);
        save(&unset, &s);
        assert!(
            !std::fs::read_to_string(&unset)
                .unwrap()
                .contains("text_rendering")
        );
        let chosen = write_tmp("version = 1\n[ui]\ntext_rendering = \"crisp\"\n");
        assert_eq!(
            load(&chosen).settings.ui.text_rendering,
            TextRenderingPref::Crisp
        );
        let mut s = load(&unset).settings;
        s.ui.text_rendering = TextRenderingPref::Crisp;
        save(&unset, &s);
        assert!(
            std::fs::read_to_string(&unset)
                .unwrap()
                .contains("text_rendering = \"crisp\"")
        );
        assert_eq!(
            load(&unset).settings.ui.text_rendering,
            TextRenderingPref::Crisp
        );
    }

    #[test]
    fn invalid_language_tag_falls_back_to_system() {
        let o = load(&write_tmp("[ui]\nlanguage = \"klingon!!\"\n"));
        assert_eq!(o.settings.ui.language, LanguagePref::System);
        assert_eq!(
            o.diags,
            vec![SettingsDiag {
                code: "settings-invalid-value",
                key: "ui.language".into()
            }]
        );
    }

    #[test]
    fn wrong_type_uses_default() {
        let o = load(&write_tmp("[ui]\ntheme = 3\nlanguage = \"tr\"\n"));
        assert_eq!(o.settings.ui.theme, ThemePref::Dark);
        assert_eq!(o.settings.ui.language, LanguagePref::Tag("tr".into()));
        assert_eq!(
            o.diags,
            vec![SettingsDiag {
                code: "settings-invalid-value",
                key: "ui.theme".into()
            }]
        );
    }

    #[test]
    fn unparsable_file_is_quarantined_not_overwritten() {
        let p = write_tmp("[[[");
        let o = load(&p);
        assert!(
            o.quarantined
                .unwrap()
                .to_string_lossy()
                .contains("settings.toml.corrupt-")
        );
        assert!(!p.exists());
        assert_eq!(o.settings, Settings::default());
    }

    #[cfg(unix)]
    #[test]
    fn permissions_are_0700_and_0600() {
        let r = tmp();
        let p = LocalPaths::under(&r);
        p.ensure_dirs().unwrap();
        assert_eq!(mode(&p.config), 0o700);
        assert_eq!(mode(&p.data), 0o700);
        assert_eq!(mode(&p.cache), 0o700);
        save(&p.settings_toml(), &Settings::default());
        assert_eq!(mode(&p.settings_toml()), 0o600);
    }

    #[test]
    fn local_paths_follow_spec_table() {
        let p = LocalPaths::under(Path::new("/r"));
        let u = "6f1c…";
        assert_eq!(p.settings_toml(), Path::new("/r/config/settings.toml"));
        assert_eq!(p.history_db(), Path::new("/r/data/history.sqlite"));
        assert_eq!(
            p.catalog_db(u, 1),
            Path::new("/r/data/catalog").join(format!("{u}.v1.sqlite"))
        );
        assert_eq!(p.workspace_json(), Path::new("/r/data/workspace.json"));
        assert_eq!(p.logs_dir(), Path::new("/r/cache/logs"));
        assert_eq!(p.locales_overlay_dir(), Path::new("/r/config/locales"));
        assert_eq!(
            p.ipc_endpoint(Some("S-1-5-21-1")).to_string_lossy(),
            if cfg!(windows) {
                r"\\.\pipe\hacivat-S-1-5-21-1"
            } else {
                "/r/runtime/hacivat/broker.sock"
            }
        );
    }

    #[test]
    fn future_workspace_version_is_set_aside() {
        let p = write_tmp_named("workspace.json", r#"{"version":2,"panes":{}}"#);
        assert!(workspace_state::load(&p, 1).is_none());
        assert!(sibling_with_prefix(&p, "workspace.json.newer-"));
        assert!(!p.exists());
    }

    #[test]
    fn newer_settings_version_loads_known_keys_and_keeps_the_file() {
        let p = write_tmp("version = 2\n[ui]\ntheme = \"light\"\nnew_thing = true\n");
        let o = load(&p);
        assert_eq!(o.settings.ui.theme, ThemePref::Light);
        assert_eq!(
            o.diags,
            vec![SettingsDiag {
                code: "settings-newer-version",
                key: "version".into()
            }]
        );
        assert!(o.quarantined.is_none());
        let mut s = o.settings;
        s.ui.theme = ThemePref::Dark;
        save(&p, &s);
        let t = std::fs::read_to_string(&p).unwrap();
        assert!(
            t.contains("version = 2")
                && t.contains("new_thing = true")
                && t.contains("theme = \"dark\"")
        );
    }

    #[test]
    fn wrong_typed_version_uses_default_and_keeps_the_file() {
        let p = write_tmp("version = \"one\"\n[ui]\ntheme = \"light\"\n");
        let o = load(&p);
        assert_eq!(o.settings.version, 1);
        assert_eq!(o.settings.ui.theme, ThemePref::Light);
        assert_eq!(
            o.diags,
            vec![SettingsDiag {
                code: "settings-invalid-value",
                key: "version".into()
            }]
        );
        assert!(o.quarantined.is_none() && p.exists());
    }

    #[test]
    fn unparsable_workspace_json_is_set_aside_as_corrupt() {
        let p = write_tmp_named("workspace.json", "{not json");
        assert!(workspace_state::load(&p, 1).is_none());
        assert!(sibling_with_prefix(&p, "workspace.json.corrupt-"));
        assert!(!p.exists());
    }

    #[test]
    fn misspelled_key_is_kept_as_unknown() {
        let p = write_tmp("[ui]\nthem = \"light\"\n");
        let o = load(&p);
        assert_eq!(o.settings.ui.theme, ThemePref::Dark);
        assert!(o.diags.is_empty());
        let mut s = o.settings;
        s.ui.theme = ThemePref::Light;
        save(&p, &s);
        let t = std::fs::read_to_string(&p).unwrap();
        assert!(t.contains("them = \"light\"") && t.contains("theme = \"light\""));
    }

    // ## m3a-t01b-seams
    #[test]
    fn editor_keys_load_and_bad_ones_fall_back_alone() {
        let p = write_tmp(
            "[editor]\ntab_size = 2\ninsert_spaces = false\ncopy_line_without_selection = \"yes\"\ncaret_blink = \"off\"\n",
        );
        let o = load(&p);
        let e = o.settings.editor;
        assert_eq!(e.tab_size, TabSize::new(2).unwrap());
        assert!(!e.insert_spaces);
        assert!(
            e.copy_line_without_selection,
            "the bad value keeps the default"
        );
        assert_eq!(e.caret_blink, CaretBlinkPref::Off);
        assert_eq!(
            o.diags,
            vec![SettingsDiag {
                code: "settings-invalid-value",
                key: "editor.copy_line_without_selection".into()
            }]
        );
        let o = load(&write_tmp("[editor]\ntab_size = 40\n"));
        assert_eq!(o.settings.editor.tab_size, TabSize::default());
        assert_eq!(o.diags.len(), 1);
    }

    #[test]
    fn editor_keys_round_trip_and_defaults_write_nothing() {
        let p = write_tmp("[ui]\ntheme = \"light\"\n");
        let mut s = load(&p).settings;
        save(&p, &s);
        assert!(!std::fs::read_to_string(&p).unwrap().contains("[editor]"));
        s.editor.tab_size = TabSize::new(8).unwrap();
        s.editor.insert_spaces = false;
        s.editor.caret_blink = CaretBlinkPref::Off;
        save(&p, &s);
        let t = std::fs::read_to_string(&p).unwrap();
        assert!(
            t.contains("tab_size = 8") && t.contains("insert_spaces = false"),
            "{t}"
        );
        assert!(!t.contains("copy_line_without_selection"), "{t}");
        assert_eq!(load(&p).settings.editor, s.editor);
    }

    // ## m3c-t33-find
    #[test]
    fn find_tolerance_round_trips_and_auto_writes_nothing() {
        let p = write_tmp("[editor]\nfind_turkish_tolerant = \"sometimes\"\n");
        let o = load(&p);
        assert_eq!(
            o.settings.editor.find_turkish_tolerant,
            FindTolerancePref::Auto
        );
        assert_eq!(o.diags.len(), 1, "{:?}", o.diags);
        let p = write_tmp("[ui]\ntheme = \"light\"\n");
        let mut s = load(&p).settings;
        save(&p, &s);
        assert!(!std::fs::read_to_string(&p).unwrap().contains("find_"));
        s.editor.find_turkish_tolerant = FindTolerancePref::Off;
        save(&p, &s);
        let t = std::fs::read_to_string(&p).unwrap();
        assert!(t.contains("find_turkish_tolerant = \"off\""), "{t}");
        assert_eq!(
            load(&p).settings.editor.find_turkish_tolerant,
            FindTolerancePref::Off
        );
    }

    // ## m3b-t01c-core-seams (P-M3b-9)

    /// A settings file as an M3a build writes it.
    const M3A_SETTINGS_TEXT: &str = "version = 1\n[ui]\ntheme = \"light\"\nlanguage = \"tr\"\n[keymap]\npreset = \"datagrip\"\n[editor]\ntab_size = 2\n";

    #[test]
    fn m3a_settings_file_loads_with_new_defaults_and_no_diagnostic() {
        let o = load(&write_tmp(M3A_SETTINGS_TEXT));
        assert!(o.diags.is_empty(), "{:?}", o.diags);
        assert!(o.settings.exec.confirm_unsafe_where);
        assert!(o.settings.exec.error_policy_ask);
        assert_eq!(o.settings.results.max_value_bytes.get(), 1 << 20);
        assert!(o.settings.history.enabled);
        assert!(!o.settings.grid.raw_display);
        assert_eq!(o.settings.ui.theme, ThemePref::Light);
    }

    #[test]
    fn value_limit_clamps_with_a_diagnostic() {
        let o = load(&write_tmp("[results]\nmax_value_bytes = 1\n"));
        assert_eq!(o.settings.results.max_value_bytes.get(), 65_536);
        assert_eq!(o.diags.len(), 1);
        assert_eq!(o.diags[0].key, "results.max_value_bytes");
        let o = load(&write_tmp("[results]\nmax_value_bytes = 1000000000000\n"));
        assert_eq!(o.settings.results.max_value_bytes.get(), 67_108_864);
        assert_eq!(o.diags.len(), 1);
        let o = load(&write_tmp("[results]\nmax_value_bytes = \"big\"\n"));
        assert_eq!(o.settings.results.max_value_bytes.get(), 1 << 20);
        assert_eq!(o.diags.len(), 1);
        let o = load(&write_tmp("[results]\nmax_value_bytes = 2097152\n"));
        assert_eq!(o.settings.results.max_value_bytes.get(), 2 << 20);
        assert!(o.diags.is_empty());
    }

    #[test]
    fn new_tables_round_trip_through_save() {
        let p = write_tmp(M3A_SETTINGS_TEXT);
        let mut s = load(&p).settings;
        // Defaults write nothing: an M3a file stays as it was.
        save(&p, &s);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), M3A_SETTINGS_TEXT);
        s.exec.confirm_unsafe_where = false;
        s.exec.error_policy_ask = false;
        s.results.max_value_bytes = ValueLimit::new(8 << 20).unwrap();
        s.history.enabled = false;
        s.grid.raw_display = true;
        save(&p, &s);
        let t = std::fs::read_to_string(&p).unwrap();
        for line in [
            "confirm_unsafe_where = false",
            "error_policy_ask = false",
            "max_value_bytes = 8388608",
            "enabled = false",
            "raw_display = true",
        ] {
            assert!(t.contains(line), "{line} in {t}");
        }
        let back = load(&p);
        assert!(back.diags.is_empty());
        assert_eq!(back.settings, s);
        // A wrong type keeps the default alone, beside the good keys.
        let o = load(&write_tmp(
            "[exec]\nconfirm_unsafe_where = \"no\"\nerror_policy_ask = false\n",
        ));
        assert!(o.settings.exec.confirm_unsafe_where);
        assert!(!o.settings.exec.error_policy_ask);
        assert_eq!(o.diags[0].key, "exec.confirm_unsafe_where");
    }

    // ## m4-t01c-core
    #[test]
    fn metadata_keys_load_save_and_validate() {
        use crate::schema::ValidateMinutes;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        // Missing table: the defaults; saving the defaults adds no table.
        save(&path, &Settings::default());
        assert!(!std::fs::read_to_string(&path).unwrap().contains("metadata"));
        let mut s = Settings::default();
        s.metadata.refresh_after_ddl = RefreshAfterDdl::Ask;
        s.metadata.validate_interval_min = ValidateInterval::Minutes(ValidateMinutes::Thirty);
        s.metadata.cache_mb_per_profile = CacheMb::new(256).unwrap();
        s.metadata.cache_mb_total = CacheMb::new(1024).unwrap();
        save(&path, &s);
        let text = std::fs::read_to_string(&path).unwrap();
        for line in [
            "refresh_after_ddl = \"ask\"",
            "validate_interval_min = 30",
            "cache_mb_per_profile = 256",
            "cache_mb_total = 1024",
        ] {
            assert!(text.contains(line), "{line} in:\n{text}");
        }
        let o = load(&path);
        assert!(o.diags.is_empty(), "{:?}", o.diags);
        assert_eq!(o.settings.metadata, s.metadata);
        // `0` is off, `"auto"` is auto; anything else is the default with a diagnostic.
        std::fs::write(
            &path,
            "[metadata]\nvalidate_interval_min = 0\nrefresh_after_ddl = \"sometimes\"\n\
             cache_mb_total = 0\ncache_mb_per_profile = \"512\"\n",
        )
        .unwrap();
        let o = load(&path);
        assert_eq!(
            o.settings.metadata.validate_interval_min,
            ValidateInterval::Off
        );
        assert_eq!(
            o.settings.metadata.refresh_after_ddl,
            RefreshAfterDdl::Always
        );
        assert_eq!(o.settings.metadata.cache_mb_total.get(), 4096);
        assert_eq!(o.settings.metadata.cache_mb_per_profile.get(), 512);
        let keys: Vec<&str> = o.diags.iter().map(|d| d.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "metadata.refresh_after_ddl",
                "metadata.cache_mb_per_profile",
                "metadata.cache_mb_total"
            ]
        );
        std::fs::write(&path, "[metadata]\nvalidate_interval_min = \"auto\"\n").unwrap();
        assert_eq!(
            load(&path).settings.metadata.validate_interval_min,
            ValidateInterval::Auto
        );
        std::fs::write(&path, "[metadata]\nvalidate_interval_min = 15\n").unwrap();
        assert_eq!(load(&path).diags[0].key, "metadata.validate_interval_min");
    }

    // ## m5-t42 (named exception: the append-only key list)
    #[test]
    fn m5_t42_keys_round_trip_and_write_only_what_changed() {
        use crate::schema::{AliasTable, AliasWord, CustomAliases, SuggestScope};
        let p = write_tmp("version = 1\n# mine\n[completion]\nauto_popup = false\n");
        let mut s = load(&p).settings;
        assert_eq!(s.completion.suggest_scope, SuggestScope::SearchPath);
        assert!(s.completion.custom_aliases.is_empty());
        assert!(s.lint.missing_group_by_on_sqlite);
        s.completion.suggest_scope = SuggestScope::AllSchemas;
        let mut aliases = CustomAliases::default();
        aliases.insert(
            AliasTable::new("customers").unwrap(),
            AliasWord::new("cu").unwrap(),
        );
        aliases.insert(
            AliasTable::new("sales.orders").unwrap(),
            AliasWord::new("so").unwrap(),
        );
        s.completion.custom_aliases = aliases;
        s.lint.missing_group_by_on_sqlite = false;
        save(&p, &s);
        let t = std::fs::read_to_string(&p).unwrap();
        assert!(
            t.contains("# mine\n[completion]\nauto_popup = false\n"),
            "{t}"
        );
        assert!(t.contains("suggest_scope = \"all_schemas\""), "{t}");
        assert!(
            t.contains("custom_aliases = { customers = \"cu\", \"sales.orders\" = \"so\" }"),
            "{t}"
        );
        assert!(
            t.contains("[lint]\nmissing_group_by_on_sqlite = false"),
            "{t}"
        );
        let o = load(&p);
        assert_eq!(o.diags, vec![]);
        assert_eq!(o.settings, s);
        // Back to the defaults: written (the user changed them) and read back equal.
        let mut d = o.settings.clone();
        d.completion.suggest_scope = SuggestScope::SearchPath;
        d.completion.custom_aliases = CustomAliases::default();
        d.lint.missing_group_by_on_sqlite = true;
        save(&p, &d);
        assert_eq!(load(&p).settings, d);
    }

    // ## m5-t42
    #[test]
    fn m5_t42_custom_aliases_validate_each_entry() {
        use crate::schema::{AliasTable, AliasWord, CustomAliasError, CustomAliases};
        // A `[completion.custom_aliases]` table: bad entries are left out with a diagnostic.
        let p = write_tmp(
            "[completion.custom_aliases]\ncustomers = \"cu\"\nbad = \"two words\"\n\
             \"x=y\" = \"z\"\nnum = 3\n\"ödeme\" = \"ö\"\n",
        );
        let o = load(&p);
        let got: Vec<(&str, &str)> = o.settings.completion.custom_aliases.iter().collect();
        assert_eq!(got, [("customers", "cu"), ("ödeme", "ö")]);
        let keys: Vec<&str> = o.diags.iter().map(|d| d.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "completion.custom_aliases.bad",
                "completion.custom_aliases.x=y",
                "completion.custom_aliases.num"
            ]
        );
        // Not a table at all.
        std::fs::write(&p, "[completion]\ncustom_aliases = \"cu\"\n").unwrap();
        let o = load(&p);
        assert!(o.settings.completion.custom_aliases.is_empty());
        assert_eq!(o.diags[0].key, "completion.custom_aliases");
        // The validated constructors.
        assert_eq!(AliasWord::new("1a"), None);
        assert_eq!(AliasWord::new(""), None);
        assert_eq!(AliasWord::new("a-b"), None);
        assert!(AliasWord::new("_a$1").is_some());
        assert!(AliasWord::new(&"a".repeat(65)).is_none());
        assert_eq!(AliasTable::new(" t"), None);
        assert_eq!(AliasTable::new("a,b"), None);
        assert!(AliasTable::new("Order Details").is_some());
        // The Settings field's text.
        let parsed = CustomAliases::parse(" customers = cu ,, sales.orders=so ").unwrap();
        assert_eq!(parsed.to_text(), "customers = cu, sales.orders = so");
        assert_eq!(CustomAliases::parse(""), Ok(CustomAliases::default()));
        assert_eq!(
            CustomAliases::parse("customers = cu, orders o"),
            Err(CustomAliasError::Pair("orders o".into()))
        );
        let many: Vec<String> = (0..=CustomAliases::MAX_ENTRIES)
            .map(|i| format!("t{i} = a{i}"))
            .collect();
        assert_eq!(
            CustomAliases::parse(&many.join(",")),
            Err(CustomAliasError::TooMany)
        );
    }

    // ## m5-t42
    #[test]
    fn m5_t42_a_bad_lint_switch_is_its_default() {
        let p =
            write_tmp("[lint]\nmissing_group_by_on_sqlite = \"no\"\n[lint.rules]\nall = \"off\"\n");
        let o = load(&p);
        assert!(o.settings.lint.missing_group_by_on_sqlite);
        let keys: Vec<&str> = o.diags.iter().map(|d| d.key.as_str()).collect();
        assert_eq!(keys, ["lint.missing_group_by_on_sqlite", "lint.rules.all"]);
    }

    // ## m5-t42 fix round 1 (M6)
    #[test]
    fn m5_t42_alias_tables_refuse_format_characters_and_empty_parts() {
        use crate::schema::{AliasTable, AliasWord, CustomAliasError, CustomAliases};
        for bad in [
            "\u{202e}x",
            "a\u{200d}b",
            "a\u{200b}",
            "\u{feff}t",
            "a\u{2066}b",
            ".",
            ".a",
            "a.",
            "a..b",
            "a\u{00a0}",
        ] {
            assert_eq!(AliasTable::new(bad), None, "{bad:?}");
        }
        for good in [
            "a.b",
            "sales.orders",
            "x.y.z",
            "Order Details",
            "şehir",
            "a\"b",
            "\\",
        ] {
            assert!(AliasTable::new(good).is_some(), "{good:?}");
        }
        // The alias: a letter or `_` first, then letters, digits, `_` or `$`.
        assert!(AliasWord::new("a$").is_some());
        assert_eq!(AliasWord::new("$a"), None);
        assert_eq!(AliasWord::new("a\u{200d}b"), None);
        assert_eq!(
            CustomAliases::parse("sales..orders = so"),
            Err(CustomAliasError::Pair("sales..orders = so".into()))
        );
    }

    // ## m5-t42 fix round 1: the review's probes P2 and P3, kept.
    #[test]
    fn m5_t42_alias_tables_round_trip_over_a_standard_table_and_odd_keys() {
        use crate::schema::{AliasTable, AliasWord, CustomAliases};
        let p = write_tmp(
            "version = 1\n[completion.custom_aliases]\ncustomers = \"cu\"\n\n[format]\npreset = \"compact\"\n",
        );
        let base = load(&p).settings;
        let mut new = base.clone();
        let mut a = CustomAliases::default();
        for (k, v) in [
            ("orders", "o"),
            ("a\"b", "ab"),
            ("Order Details", "od"),
            ("İşlem", "İ"),
            ("x.y.z", "xyz"),
            ("'q'", "q"),
            ("\\", "bs"),
        ] {
            assert!(a.insert(AliasTable::new(k).unwrap(), AliasWord::new(v).unwrap()));
        }
        new.completion.custom_aliases = a.clone();
        assert_eq!(save_changes(&p, &base, &new).unwrap(), vec![]);
        let t = std::fs::read_to_string(&p).unwrap();
        let o = load(&p);
        assert_eq!(o.diags, vec![], "{t}");
        assert_eq!(o.settings, new, "{t}");
        assert_eq!(CustomAliases::parse(&a.to_text()), Ok(a));
    }

    // ## m5-t42 fix round 2 (M9)
    /// The hand-listed `Cf` table holds Unicode 15.1's 170 format characters: a Unicode bump that
    /// adds some fails here, so the list is looked at again.
    #[test]
    fn m5_t42_the_format_character_table_is_unicode_15_1() {
        let n = (0..=0x10FFFFu32)
            .filter_map(char::from_u32)
            .filter(|c| crate::schema::is_format_char(*c))
            .count();
        assert_eq!(n, 170);
    }

    // ## m5-t42 fix round 2 (M9)
    #[test]
    fn m5_t42_invisible_characters_are_refused_in_table_names_and_aliases() {
        use crate::schema::{AliasTable, AliasWord, is_invisible_char};
        let invisible = [
            '\u{034f}', '\u{fe00}', '\u{fe0f}', '\u{115f}', '\u{1160}', '\u{3164}', '\u{ffa0}',
            '\u{2800}',
        ];
        let n = (0..=0x10FFFFu32)
            .filter_map(char::from_u32)
            .filter(|c| is_invisible_char(*c))
            .count();
        assert_eq!(n, 22);
        for c in invisible {
            assert!(is_invisible_char(c), "{c:?}");
            assert_eq!(AliasTable::new(&format!("a{c}b")), None, "{c:?}");
            assert_eq!(AliasWord::new(&format!("a{c}")), None, "{c:?}");
        }
        // A Hangul filler is a letter to Unicode: refused even first.
        assert_eq!(AliasWord::new("\u{3164}"), None);
        assert!(AliasWord::new("ab").is_some());
    }
}
