//! The settings rows: which exist, their choices, how the current value is read from the
//! settings and how a choice is applied (and saved).

use std::rc::Rc;

use hacivat_l10n::{MsgRef, NoArgs, Status, Text, ids};
use hacivat_settings::{
    CaretBlinkPref, FindTolerancePref, KeymapPreset, LanguagePref, RefreshAfterDdl, Settings,
    TabSize, TextRenderingPref, ThemePref,
};
// ## m5-t42-settings
use hacivat_settings::ResolveModeSetting;
use hacivat_ui::toast::{Toast, ToastKind, ToastQueue};
use hacivat_ui_core::gpui_surface::{App, SharedString};
use hacivat_ui_core::keymap::{Collision, display_chord, parse_chord};
use hacivat_ui_editor::CaretBlink;

use crate::console::Consoles;
use crate::l10n_global::{L10nGlobal, switch_locale, tr};
use crate::shell::keymap_state::set_keymap_preset;
use crate::shell::workspace::{set_language, set_theme};
use crate::shell::{ActiveKeymap, AppState, update_settings};

/// The row keys (the TOML keys the rows edit).
pub const LANGUAGE: &str = "ui.language";
pub const REGIONAL_FORMAT: &str = "ui.regional_format";
pub const THEME: &str = "ui.theme";
pub const TEXT_RENDERING: &str = "ui.text_rendering";
pub const KEYMAP_PRESET: &str = "keymap.preset";
// ## m3b-t42-settings: the M3b settings (R-M3-44; NOTES surface 25).
pub const TAB_SIZE: &str = "editor.tab_size";
pub const INSERT_SPACES: &str = "editor.insert_spaces";
pub const COPY_LINE: &str = "editor.copy_line_without_selection";
pub const CARET_BLINK: &str = "editor.caret_blink";
pub const FIND_TOLERANT: &str = "editor.find_turkish_tolerant";
pub const CONFIRM_UNSAFE_WHERE: &str = "exec.confirm_unsafe_where";
pub const ERROR_POLICY_ASK: &str = "exec.error_policy_ask";
pub const MAX_VALUE_BYTES: &str = "results.max_value_bytes";
pub const RAW_DISPLAY: &str = "grid.raw_display";
pub const HISTORY_ENABLED: &str = "history.enabled";
// ## m4-t27-refresh-ui (named lines): Settings › Metadata (design/m4-explorer surface 13).
pub const REFRESH_AFTER_DDL: &str = "metadata.refresh_after_ddl";
pub const VALIDATE_INTERVAL: &str = "metadata.validate_interval_min";
pub const CACHE_PER_PROFILE: &str = "metadata.cache_mb_per_profile";
pub const CACHE_TOTAL: &str = "metadata.cache_mb_total";
/// "Clear cached metadata…" (a button, not a stored value).
pub const CLEAR_CACHE: &str = "metadata.clear_cache";
// ## m5-t42-settings: the Editor section's M5 rows (ADR 0007 `## m5-t12b`, D-055).
pub const SOFT_WRAP: &str = "editor.soft_wrap";
pub const RESOLVE_CONSOLE: &str = "editor.resolve_mode.console";
pub const RESOLVE_FILE: &str = "editor.resolve_mode.file";

/// The value of the choice that follows the operating system.
pub const SYSTEM: &str = "system";
// ## m3b-t42-settings
/// The values of an on/off row, and the Turkish-tolerant row's third choice.
pub const ON: &str = "on";
pub const OFF: &str = "off";
pub const AUTO: &str = "auto";

/// The tab sizes the Tab size row offers; a hand-edited other size shows as one more segment.
const TAB_SIZES: [u8; 3] = [2, 4, 8];

/// The page sections, in navigation order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    General,
    Appearance,
    Keyboard,
    // ## m3b-t42-settings (ruling M3c-37: four sections rather than one "M3b" section)
    Editor,
    Execution,
    Results,
    History,
    // ## m4-t27-refresh-ui (named lines)
    Metadata,
    // ## m4b-t16-attach (named line): Settings › Script libraries (its own content, no rows).
    Scripts,
    // ## m5-t42-settings (design/m5-language surface 7: after Script libraries)
    Completion,
    Formatting,
    Lint,
}

impl Section {
    // ## m4b-t16-attach (named line): 9 with Script libraries. ## m5-t42-settings: 12.
    pub const ALL: [Section; 12] = [
        Section::General,
        Section::Appearance,
        Section::Keyboard,
        // ## m3b-t42-settings
        Section::Editor,
        Section::Execution,
        Section::Results,
        Section::History,
        // ## m4-t27-refresh-ui (named lines)
        Section::Metadata,
        // ## m4b-t16-attach (named line)
        Section::Scripts,
        // ## m5-t42-settings
        Section::Completion,
        Section::Formatting,
        Section::Lint,
    ];

    /// The navigation label (and the section a search result names).
    pub fn title(self) -> MsgRef<NoArgs> {
        match self {
            Section::General => ids::hv::SETTINGS_NAV_GENERAL,
            Section::Appearance => ids::hv::SETTINGS_NAV_APPEARANCE,
            Section::Keyboard => ids::hv::SETTINGS_NAV_KEYBOARD,
            // ## m3b-t42-settings
            Section::Editor => ids::hv::SETTINGS_NAV_EDITOR,
            Section::Execution => ids::hv::SETTINGS_NAV_EXECUTION,
            Section::Results => ids::hv::SETTINGS_NAV_RESULTS,
            Section::History => ids::hv::SETTINGS_NAV_HISTORY,
            // ## m4-t27-refresh-ui (named lines)
            Section::Metadata => ids::hv::SETTINGS_NAV_METADATA,
            // ## m4b-t16-attach (named line)
            Section::Scripts => ids::hv::SETTINGS_NAV_SCRIPTS,
            // ## m5-t42-settings
            Section::Completion => ids::hv::SETTINGS_NAV_COMPLETION,
            Section::Formatting => ids::hv::SETTINGS_NAV_FORMATTING,
            Section::Lint => ids::hv::SETTINGS_NAV_LINT,
        }
    }
}

impl Section {
    /// The page heading, pre-cased for small caps in Fluent.
    pub fn heading(self) -> MsgRef<NoArgs> {
        match self {
            Section::General => ids::hv::SETTINGS_SECTION_GENERAL,
            Section::Appearance => ids::hv::SETTINGS_SECTION_APPEARANCE,
            Section::Keyboard => ids::hv::SETTINGS_SECTION_KEYBOARD,
            // ## m3b-t42-settings
            Section::Editor => ids::hv::SETTINGS_SECTION_EDITOR,
            Section::Execution => ids::hv::SETTINGS_SECTION_EXECUTION,
            Section::Results => ids::hv::SETTINGS_SECTION_RESULTS,
            Section::History => ids::hv::SETTINGS_SECTION_HISTORY,
            // ## m4-t27-refresh-ui (named lines)
            Section::Metadata => ids::hv::SETTINGS_SECTION_METADATA,
            // ## m4b-t16-attach (named line)
            Section::Scripts => ids::hv::SETTINGS_SECTION_SCRIPTS,
            // ## m5-t42-settings
            Section::Completion => ids::hv::SETTINGS_SECTION_COMPLETION,
            Section::Formatting => ids::hv::SETTINGS_SECTION_FORMATTING,
            Section::Lint => ids::hv::SETTINGS_SECTION_LINT,
        }
    }
}

/// One searchable setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingRow {
    pub key: &'static str,
    pub title: MsgRef<NoArgs>,
    // ## m5-t42-settings: a lint rule's title is its message's `.title` attribute (T32 carry:
    // `lint-<id>.title`, in `hacivat-core.ftl`); `None`: the message itself.
    pub attr: Option<&'static str>,
}

// ## m3b-t42-settings
/// A row of the page: its section, its title, the note under its control, and the element IDs
/// its title and note are drawn with (the tests and the shots read them).
#[derive(Debug, Clone, Copy)]
struct RowSpec {
    section: Section,
    row: SettingRow,
    note: Option<MsgRef<NoArgs>>,
    title_id: &'static str,
    note_id: &'static str,
}

/// A [`RowSpec`] whose element IDs are made from its key at compile time (a `Paragraph`'s ID
/// is a `&'static str`).
macro_rules! row {
    ($section:ident, $key:literal, $title:expr) => {
        row!(@spec $section, $key, $title, None)
    };
    ($section:ident, $key:literal, $title:expr, $note:expr) => {
        row!(@spec $section, $key, $title, Some($note))
    };
    (@spec $section:ident, $key:literal, $title:expr, $note:expr) => {
        RowSpec {
            section: Section::$section,
            row: SettingRow {
                key: $key,
                title: $title,
                attr: None,
            },
            note: $note,
            title_id: concat!("settings-row-title-", $key),
            note_id: concat!("settings-row-note-", $key),
        }
    };
    // ## m5-t42-settings: a lint rule's row, titled by `lint-<id>.title`.
    (@rule $id:literal, $msg:literal) => {
        RowSpec {
            section: Section::Lint,
            row: SettingRow {
                key: concat!("lint.rules.", $id),
                title: MsgRef::new($msg),
                attr: Some("title"),
            },
            note: None,
            title_id: concat!("settings-row-title-lint.rules.", $id),
            note_id: concat!("settings-row-note-lint.rules.", $id),
        }
    };
}

/// Every row with its section, in page order. The text rendering row exists on macOS only (the
/// other platforms have no such setting to change).
// ## m5-t42-settings: a slice (no count to keep in step).
const ALL_ROWS: &[RowSpec] = &[
    row!(General, "ui.language", ids::hv::SETTINGS_LANGUAGE),
    row!(
        General,
        "ui.regional_format",
        ids::hv::SETTINGS_REGIONAL_FORMAT
    ),
    // ## m4-t32-shots (named exception; PO R-W5-14 a): a Select (`time_zone.rs`).
    row!(
        General,
        "ui.time_zone",
        ids::hv::SETTINGS_TIME_ZONE,
        ids::hv::SETTINGS_TIME_ZONE_NOTE
    ),
    row!(Appearance, "ui.theme", ids::hv::SETTINGS_THEME),
    row!(
        Appearance,
        "ui.text_rendering",
        ids::hv::SETTINGS_TEXT_RENDERING
    ),
    row!(Keyboard, "keymap.preset", ids::hv::SETTINGS_KEYMAP),
    // ## m3b-t42-settings (NOTES surface 25)
    row!(Editor, "editor.tab_size", ids::hv::SETTINGS_TAB_SIZE),
    row!(
        Editor,
        "editor.insert_spaces",
        ids::hv::SETTINGS_INSERT_SPACES
    ),
    row!(
        Editor,
        "editor.copy_line_without_selection",
        ids::hv::SETTINGS_COPY_LINE
    ),
    row!(Editor, "editor.caret_blink", ids::hv::SETTINGS_CARET_BLINK),
    row!(
        Editor,
        "editor.find_turkish_tolerant",
        ids::hv::SETTINGS_FIND_TOLERANT,
        ids::hv::SETTINGS_FIND_TOLERANT_NOTE
    ),
    // ## m5-t42-settings (ADR 0007 `## m5-t12b`, D-055)
    row!(
        Editor,
        "editor.soft_wrap",
        ids::hv::SETTINGS_SOFT_WRAP,
        ids::hv::SETTINGS_SOFT_WRAP_NOTE
    ),
    row!(
        Editor,
        "editor.resolve_mode.console",
        ids::hv::SETTINGS_RESOLVE_CONSOLE
    ),
    row!(
        Editor,
        "editor.resolve_mode.file",
        ids::hv::SETTINGS_RESOLVE_FILE,
        ids::hv::SETTINGS_RESOLVE_NOTE
    ),
    row!(
        Execution,
        "exec.confirm_unsafe_where",
        ids::hv::SETTINGS_CONFIRM_UNSAFE_WHERE,
        ids::hv::SETTINGS_CONFIRM_UNSAFE_WHERE_NOTE
    ),
    row!(
        Execution,
        "exec.error_policy_ask",
        ids::hv::SETTINGS_ERROR_POLICY,
        ids::hv::SETTINGS_ERROR_POLICY_NOTE
    ),
    row!(
        Results,
        "results.max_value_bytes",
        ids::hv::SETTINGS_MAX_VALUE,
        ids::hv::SETTINGS_MAX_VALUE_NOTE
    ),
    row!(
        Results,
        "grid.raw_display",
        ids::hv::SETTINGS_RAW_DISPLAY,
        ids::hv::SETTINGS_RAW_DISPLAY_NOTE
    ),
    row!(
        History,
        "history.enabled",
        ids::hv::SETTINGS_HISTORY,
        ids::hv::SETTINGS_HISTORY_NOTE
    ),
    // ## m4-t27-refresh-ui (named lines; NOTES M4 surface 13)
    row!(
        Metadata,
        "metadata.refresh_after_ddl",
        ids::hv::METADATA_SET_REFRESH,
        ids::hv::METADATA_SET_REFRESH_NOTE
    ),
    row!(
        Metadata,
        "metadata.validate_interval_min",
        ids::hv::METADATA_SET_CHECK,
        ids::hv::METADATA_SET_CHECK_NOTE
    ),
    row!(
        Metadata,
        "metadata.cache_mb_per_profile",
        ids::hv::METADATA_SET_CACHE_CONN
    ),
    row!(
        Metadata,
        "metadata.cache_mb_total",
        ids::hv::METADATA_SET_CACHE_TOTAL,
        ids::hv::METADATA_SET_CACHE_NOTE
    ),
    row!(
        Metadata,
        "metadata.clear_cache",
        ids::hv::METADATA_SET_CLEAR
    ),
    // ## m5-t42-settings: Settings › Completion (design/m5-language surface 7).
    row!(
        Completion,
        "completion.auto_popup",
        ids::hv::SETTINGS_COMPL_AUTO
    ),
    row!(
        Completion,
        "completion.after_relation_keyword",
        ids::hv::SETTINGS_COMPL_AFTER,
        ids::hv::SETTINGS_COMPL_AFTER_NOTE
    ),
    row!(
        Completion,
        "completion.aliases",
        ids::hv::SETTINGS_COMPL_ALIAS,
        ids::hv::SETTINGS_COMPL_ALIAS_NOTE
    ),
    row!(
        Completion,
        "completion.custom_aliases",
        ids::hv::SETTINGS_COMPL_CUSTOM,
        ids::hv::SETTINGS_COMPL_CUSTOM_NOTE
    ),
    row!(
        Completion,
        "completion.suggest_scope",
        ids::hv::SETTINGS_COMPL_SCOPE
    ),
    row!(
        Completion,
        "completion.qualify.database",
        ids::hv::SETTINGS_COMPL_QUAL_DB
    ),
    row!(
        Completion,
        "completion.qualify.schema",
        ids::hv::SETTINGS_COMPL_QUAL_SCHEMA
    ),
    row!(
        Completion,
        "completion.qualify.table",
        ids::hv::SETTINGS_COMPL_QUAL_TABLE,
        ids::hv::SETTINGS_COMPL_QUAL_NOTE
    ),
    row!(
        Completion,
        "completion.keyword_case",
        ids::hv::SETTINGS_COMPL_KWCASE
    ),
    row!(
        Completion,
        "completion.join_operand_order",
        ids::hv::SETTINGS_COMPL_JOIN_ORDER,
        ids::hv::SETTINGS_COMPL_JOIN_ORDER_NOTE
    ),
    row!(
        Completion,
        "completion.name_heuristics",
        ids::hv::SETTINGS_COMPL_HEUR,
        ids::hv::SETTINGS_COMPL_HEUR_NOTE
    ),
    row!(
        Completion,
        "completion.usage_ranking",
        ids::hv::SETTINGS_COMPL_USAGE,
        ids::hv::SETTINGS_COMPL_USAGE_NOTE
    ),
    row!(
        Completion,
        "completion.clear_history",
        ids::hv::SETTINGS_COMPL_HISTORY
    ),
    // ## m5-t42-settings: Settings › Formatting; the rows from `format.type_case` on are behind
    // the "N more options" button (`formatting::ADVANCED`).
    row!(Formatting, "format.preset", ids::hv::SETTINGS_FMT_PRESET),
    row!(
        Formatting,
        "format.keyword_case",
        ids::hv::SETTINGS_FMT_KWCASE
    ),
    row!(
        Formatting,
        "format.identifier_case",
        ids::hv::SETTINGS_FMT_NAMES
    ),
    row!(Formatting, "format.indent", ids::hv::SETTINGS_FMT_INDENT),
    row!(Formatting, "format.line_width", ids::hv::SETTINGS_FMT_WIDTH),
    row!(Formatting, "format.comma", ids::hv::SETTINGS_FMT_COMMAS),
    row!(
        Formatting,
        "format.logical_operator",
        ids::hv::SETTINGS_FMT_ANDOR
    ),
    row!(
        Formatting,
        "format.blank_lines_between_statements",
        ids::hv::SETTINGS_FMT_BLANK
    ),
    row!(
        Formatting,
        "format.values_matrix",
        ids::hv::SETTINGS_FMT_VALUES,
        ids::hv::SETTINGS_FMT_VALUES_NOTE
    ),
    row!(
        Formatting,
        "format.align_aliases",
        ids::hv::SETTINGS_FMT_ALIASES
    ),
    row!(
        Formatting,
        "format.on_save",
        ids::hv::SETTINGS_FMT_ON_SAVE,
        ids::hv::SETTINGS_FMT_ON_SAVE_NOTE
    ),
    row!(
        Formatting,
        "format.type_case",
        ids::hv::SETTINGS_FMT_TYPE_CASE,
        ids::hv::SETTINGS_FMT_TYPE_CASE_NOTE
    ),
    row!(
        Formatting,
        "format.function_case",
        ids::hv::SETTINGS_FMT_FUNCTION_CASE,
        ids::hv::SETTINGS_FMT_FUNCTION_CASE_NOTE
    ),
    row!(
        Formatting,
        "format.literal_case",
        ids::hv::SETTINGS_FMT_LITERAL_CASE
    ),
    row!(
        Formatting,
        "format.align_column_defs",
        ids::hv::SETTINGS_FMT_COLDEFS
    ),
    row!(
        Formatting,
        "format.align_assignments",
        ids::hv::SETTINGS_FMT_ASSIGNMENTS
    ),
    row!(
        Formatting,
        "format.semicolon_newline",
        ids::hv::SETTINGS_FMT_SEMICOLON
    ),
    row!(
        Formatting,
        "format.final_newline",
        ids::hv::SETTINGS_FMT_FINAL_NEWLINE
    ),
    // ## m5-t42-settings: Settings › Lint, the rule table (`sql_lint::rules::registry()` order,
    // which `hacivat_settings::LINT_RULE_IDS` repeats; a test keeps the three in step).
    row!(@rule "correctness.unknown-relation", "lint-correctness-unknown-relation"),
    row!(@rule "correctness.unknown-column", "lint-correctness-unknown-column"),
    row!(@rule "correctness.ambiguous-column", "lint-correctness-ambiguous-column"),
    row!(@rule "correctness.null-comparison", "lint-correctness-null-comparison"),
    row!(@rule "correctness.insert-values-count", "lint-correctness-insert-values-count"),
    row!(@rule "correctness.null-into-not-null", "lint-correctness-null-into-not-null"),
    row!(@rule "correctness.insert-into-generated", "lint-correctness-insert-into-generated"),
    row!(@rule "correctness.missing-group-by", "lint-correctness-missing-group-by"),
    row!(
        Lint,
        "lint.missing_group_by_on_sqlite",
        ids::hv::SETTINGS_LINT_SQLITE,
        ids::hv::SETTINGS_LINT_SQLITE_NOTE
    ),
    row!(@rule "correctness.derived-table-alias", "lint-correctness-derived-table-alias"),
    row!(@rule "correctness.set-op-column-count", "lint-correctness-set-op-column-count"),
    row!(@rule "correctness.alias-in-where", "lint-correctness-alias-in-where"),
    row!(@rule "correctness.identifier-too-long", "lint-correctness-identifier-too-long"),
    row!(@rule "destructive.delete-without-where", "lint-destructive-delete-without-where"),
    row!(@rule "destructive.update-without-where", "lint-destructive-update-without-where"),
    row!(@rule "destructive.always-true-where", "lint-destructive-always-true-where"),
    row!(@rule "destructive.join-without-on", "lint-destructive-join-without-on"),
    row!(@rule "suspicious.read-only-side-effect", "lint-suspicious-read-only-side-effect"),
    row!(@rule "suspicious.unused-cte", "lint-suspicious-unused-cte"),
    row!(@rule "suspicious.implicit-cross-join", "lint-suspicious-implicit-cross-join"),
    row!(@rule "style.identifier-needs-quoting", "lint-style-identifier-needs-quoting"),
];

fn spec(key: &str) -> Option<&'static RowSpec> {
    ALL_ROWS.iter().find(|r| r.row.key == key)
}

/// Whether `key` is a setting on this platform.
fn available(key: &str) -> bool {
    key != TEXT_RENDERING || cfg!(target_os = "macos")
}

/// The settings on this platform, in page order.
pub fn settings_rows() -> Vec<SettingRow> {
    ALL_ROWS
        .iter()
        .filter(|r| available(r.row.key))
        .map(|r| r.row)
        .collect()
}

/// The section of `key`.
pub fn row_section(key: &str) -> Option<Section> {
    spec(key).map(|r| r.section)
}

// ## m3b-t42-settings
/// The note under row `key`'s control, if it has one.
pub fn row_note(key: &str) -> Option<MsgRef<NoArgs>> {
    spec(key).and_then(|r| r.note)
}

/// The element IDs of row `key`'s title and note.
pub fn row_ids(key: &str) -> Option<(&'static str, &'static str)> {
    spec(key).map(|r| (r.title_id, r.note_id))
}

/// Whether row `key` shows its choices in the monospace face (the tab sizes, NOTES surface 25;
/// ## m5-t42-settings: the JOIN condition orders, which are SQL).
pub fn is_mono(key: &str) -> bool {
    key == TAB_SIZE || key == super::completion::JOIN_ORDER
}

// ## m5-t42-settings
/// Row `row`'s title as drawn: its Fluent message, or the message's attribute (a lint rule's
/// `.title`); the key when no localization is installed.
pub fn title_of(cx: &App, row: &SettingRow) -> SharedString {
    match row.attr {
        None => tr(cx, row.title, NoArgs),
        Some(attr) => cx
            .try_global::<L10nGlobal>()
            .and_then(|g| g.l10n.t_attr(row.title, attr, NoArgs))
            .map_or_else(|| SharedString::new_static(row.key), SharedString::from),
    }
}

/// The title of row `key` as drawn (tests read it).
pub fn row_title_text(cx: &App, key: &str) -> Option<SharedString> {
    spec(key).map(|r| title_of(cx, &r.row))
}

// ## m3c-t42 fix round 1 (review I1)
/// Whether row `key` turns a safety guard off: its arrows only move the focus (Enter, Space and
/// a click choose), so a stray arrow key never turns the guard off.
pub fn is_guard(key: &str) -> bool {
    // ## m5-t42 fix round 1 (M5): the formatter preset too: choosing one resets every option
    // the user set, so a stray arrow key must not.
    matches!(
        key,
        CONFIRM_UNSAFE_WHERE | ERROR_POLICY_ASK | HISTORY_ENABLED | super::formatting::PRESET
    )
}

/// What a choice shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceLabel {
    /// A Fluent message.
    Msg(MsgRef<NoArgs>),
    /// Data shown as is: a language's native name, a locale tag, a product name.
    Data(SharedString),
}

/// One choice of a row, shown as one segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// What is stored in `settings.toml` (`system` for following the OS).
    pub value: String,
    pub label: ChoiceLabel,
}

pub(super) fn msg(value: &str, id: MsgRef<NoArgs>) -> Choice {
    Choice {
        value: value.to_string(),
        label: ChoiceLabel::Msg(id),
    }
}

pub(super) fn data(value: &str, label: &str) -> Choice {
    Choice {
        value: value.to_string(),
        label: ChoiceLabel::Data(label.to_string().into()),
    }
}

/// Regional formats the page offers.
const REGIONAL_FORMATS: [&str; 2] = ["en-US", "tr-TR"];

/// The choices of row `key` (none for the largest-value row, a field with a unit).
pub fn choices(cx: &App, key: &str) -> Vec<Choice> {
    match key {
        LANGUAGE => {
            let mut out = vec![msg(SYSTEM, ids::hv::SETTINGS_SYSTEM)];
            if let Some(global) = cx.try_global::<L10nGlobal>() {
                out.extend(
                    global
                        .catalogs
                        .locales()
                        .iter()
                        .filter(|l| l.status != Status::Experimental)
                        .map(|l| data(&l.tag.to_string(), &l.native_name)),
                );
            }
            out
        }
        REGIONAL_FORMAT => {
            let mut out = vec![msg(SYSTEM, ids::hv::SETTINGS_SYSTEM)];
            out.extend(REGIONAL_FORMATS.iter().map(|tag| data(tag, tag)));
            out
        }
        THEME => vec![
            msg("dark", ids::hv::THEME_DARK),
            msg("light", ids::hv::THEME_LIGHT),
            msg(SYSTEM, ids::hv::SETTINGS_SYSTEM),
        ],
        TEXT_RENDERING => vec![
            msg("crisp", ids::hv::SETTINGS_TEXT_RENDERING_CRISP),
            msg("standard", ids::hv::SETTINGS_TEXT_RENDERING_STANDARD),
        ],
        KEYMAP_PRESET => vec![
            msg("hacivat", ids::hv::SETTINGS_KEYMAP_HACIVAT),
            msg("datagrip", ids::hv::SETTINGS_KEYMAP_DATAGRIP),
        ],
        // ## m3b-t42-settings
        TAB_SIZE => {
            let current = cx
                .try_global::<AppState>()
                .map_or_else(TabSize::default, |s| s.settings.editor.tab_size)
                .get();
            let mut sizes = TAB_SIZES.to_vec();
            if !sizes.contains(&current) {
                sizes.push(current);
                sizes.sort_unstable();
            }
            sizes
                .into_iter()
                .map(|n| data(&n.to_string(), &n.to_string()))
                .collect()
        }
        FIND_TOLERANT => vec![
            msg(AUTO, ids::hv::SETTINGS_AUTO),
            msg(ON, ids::hv::SETTINGS_ON),
            msg(OFF, ids::hv::SETTINGS_OFF),
        ],
        // ## m4-t27-refresh-ui (named lines)
        REFRESH_AFTER_DDL => vec![
            msg("always", ids::hv::METADATA_SET_ALWAYS),
            msg("ask", ids::hv::METADATA_SET_ASK),
            msg("never", ids::hv::METADATA_SET_NEVER),
        ],
        INSERT_SPACES | COPY_LINE | CARET_BLINK | CONFIRM_UNSAFE_WHERE | ERROR_POLICY_ASK
        | RAW_DISPLAY | HISTORY_ENABLED => vec![
            msg(ON, ids::hv::SETTINGS_ON),
            msg(OFF, ids::hv::SETTINGS_OFF),
        ],
        // ## m5-t42-settings
        SOFT_WRAP => on_off_choices(),
        RESOLVE_CONSOLE | RESOLVE_FILE => vec![
            msg(PLAYGROUND, ids::hv::SETTINGS_RESOLVE_PLAYGROUND),
            msg(SCRIPT, ids::hv::SETTINGS_RESOLVE_SCRIPT),
        ],
        _ => super::completion::choices(key)
            .or_else(|| super::formatting::choices(key))
            .or_else(|| super::lint::choices(cx, key))
            .unwrap_or_default(),
    }
}

// ## m5-t42-settings
/// The two values of `editor.resolve_mode.*` (D-055).
const PLAYGROUND: &str = "playground";
const SCRIPT: &str = "script";

/// On and Off, in that order.
pub(super) fn on_off_choices() -> Vec<Choice> {
    vec![
        msg(ON, ids::hv::SETTINGS_ON),
        msg(OFF, ids::hv::SETTINGS_OFF),
    ]
}

fn resolve_value(m: ResolveModeSetting) -> String {
    match m {
        ResolveModeSetting::Playground => PLAYGROUND,
        ResolveModeSetting::Script => SCRIPT,
    }
    .to_string()
}

fn pref_value(pref: &LanguagePref) -> String {
    match pref {
        LanguagePref::System => SYSTEM.to_string(),
        LanguagePref::Tag(tag) => tag.clone(),
    }
}

// ## m3b-t42-settings
pub(super) fn on_off(on: bool) -> String {
    if on { ON } else { OFF }.to_string()
}

/// The stored value of row `key` in `settings`.
pub fn current_value(settings: &Settings, key: &str) -> String {
    match key {
        LANGUAGE => pref_value(&settings.ui.language),
        REGIONAL_FORMAT => pref_value(&settings.ui.regional_format),
        THEME => match settings.ui.theme {
            ThemePref::Dark => "dark",
            ThemePref::Light => "light",
            ThemePref::System => SYSTEM,
        }
        .to_string(),
        TEXT_RENDERING => match settings.ui.text_rendering {
            TextRenderingPref::Crisp => "crisp",
            TextRenderingPref::Standard => "standard",
        }
        .to_string(),
        KEYMAP_PRESET => match settings.keymap.preset {
            KeymapPreset::Hacivat => "hacivat",
            KeymapPreset::Datagrip => "datagrip",
        }
        .to_string(),
        // ## m3b-t42-settings
        TAB_SIZE => settings.editor.tab_size.get().to_string(),
        INSERT_SPACES => on_off(settings.editor.insert_spaces),
        COPY_LINE => on_off(settings.editor.copy_line_without_selection),
        CARET_BLINK => on_off(settings.editor.caret_blink == CaretBlinkPref::System),
        FIND_TOLERANT => match settings.editor.find_turkish_tolerant {
            FindTolerancePref::Auto => AUTO,
            FindTolerancePref::On => ON,
            FindTolerancePref::Off => OFF,
        }
        .to_string(),
        CONFIRM_UNSAFE_WHERE => on_off(settings.exec.confirm_unsafe_where),
        ERROR_POLICY_ASK => on_off(settings.exec.error_policy_ask),
        MAX_VALUE_BYTES => settings.results.max_value_bytes.get().to_string(),
        RAW_DISPLAY => on_off(settings.grid.raw_display),
        HISTORY_ENABLED => on_off(settings.history.enabled),
        // ## m4-t27-refresh-ui (named lines)
        REFRESH_AFTER_DDL => match settings.metadata.refresh_after_ddl {
            RefreshAfterDdl::Always => "always",
            RefreshAfterDdl::Ask => "ask",
            RefreshAfterDdl::Never => "never",
        }
        .to_string(),
        VALIDATE_INTERVAL => {
            super::metadata::interval_value(settings.metadata.validate_interval_min)
        }
        CACHE_PER_PROFILE => settings.metadata.cache_mb_per_profile.get().to_string(),
        CACHE_TOTAL => settings.metadata.cache_mb_total.get().to_string(),
        // ## m4-t32-shots (named exception; PO R-W5-14 a)
        super::time_zone::TIME_ZONE => super::time_zone::value(&settings.ui.time_zone),
        // ## m5-t42-settings
        SOFT_WRAP => on_off(settings.editor.soft_wrap),
        RESOLVE_CONSOLE => resolve_value(settings.editor.resolve_mode.console),
        RESOLVE_FILE => resolve_value(settings.editor.resolve_mode.file),
        _ => super::completion::current(settings, key)
            .or_else(|| super::formatting::current(settings, key))
            .or_else(|| super::lint::current(settings, key))
            .unwrap_or_default(),
    }
}

/// Whether `choice` is the one `current` stands for. A language tag matches by its language
/// subtag (`tr-TR` in the file selects the `tr` catalog's segment).
pub fn is_selected(key: &str, choice: &Choice, current: &str) -> bool {
    if choice.value == current {
        return true;
    }
    key == LANGUAGE
        && choice.value != SYSTEM
        && current != SYSTEM
        && choice.value.split('-').next() == current.split('-').next()
}

/// Applies `value` to row `key`: the change takes effect now (except text rendering, which waits
/// for a restart) and is saved to `settings.toml` through the ordered writer.
pub fn apply_choice(cx: &mut App, key: &str, value: &str) {
    // Choosing what is already chosen changes nothing: no rewrite, no repeated warning.
    let unchanged = cx
        .try_global::<AppState>()
        .is_some_and(|s| current_value(&s.settings, key) == value);
    if unchanged {
        return;
    }
    match key {
        LANGUAGE => match value {
            SYSTEM => {
                let settings = update_settings(cx, |s| s.ui.language = LanguagePref::System);
                switch_locale(cx, &settings).detach();
            }
            tag => set_language(cx, tag),
        },
        REGIONAL_FORMAT => {
            let pref = if value == SYSTEM {
                LanguagePref::System
            } else {
                LanguagePref::Tag(value.to_string())
            };
            let settings = update_settings(cx, |s| s.ui.regional_format = pref);
            switch_locale(cx, &settings).detach();
        }
        THEME => set_theme(
            cx,
            match value {
                "light" => ThemePref::Light,
                SYSTEM => ThemePref::System,
                _ => ThemePref::Dark,
            },
        ),
        TEXT_RENDERING => {
            // Saved only: GPUI reads the preference on the first glyph, so the running process
            // keeps its rendering (R11) and the next start applies the saved one.
            let pref = if value == "standard" {
                TextRenderingPref::Standard
            } else {
                TextRenderingPref::Crisp
            };
            update_settings(cx, |s| s.ui.text_rendering = pref);
        }
        KEYMAP_PRESET => {
            let preset = if value == "datagrip" {
                KeymapPreset::Datagrip
            } else {
                KeymapPreset::Hacivat
            };
            update_settings(cx, |s| s.keymap.preset = preset);
            let collisions = set_keymap_preset(cx, preset);
            warn_about_collisions(cx, &collisions);
        }
        // ## m3b-t42-settings: each through the one writer; the editor rows also reach the
        // open editors (a console reads `[editor]` only when it makes its editor).
        TAB_SIZE => {
            if let Some(size) = value.parse().ok().and_then(TabSize::new) {
                update_settings(cx, |s| s.editor.tab_size = size);
                apply_editor_settings(cx);
            }
        }
        INSERT_SPACES => {
            update_settings(cx, |s| s.editor.insert_spaces = value == ON);
            apply_editor_settings(cx);
        }
        COPY_LINE => {
            update_settings(cx, |s| s.editor.copy_line_without_selection = value == ON);
            apply_editor_settings(cx);
        }
        CARET_BLINK => {
            let blink = if value == ON {
                CaretBlinkPref::System
            } else {
                CaretBlinkPref::Off
            };
            update_settings(cx, |s| s.editor.caret_blink = blink);
            apply_editor_settings(cx);
        }
        FIND_TOLERANT => {
            // `auto` is the default, which the store does not write (T33).
            let pref = match value {
                ON => FindTolerancePref::On,
                OFF => FindTolerancePref::Off,
                _ => FindTolerancePref::Auto,
            };
            update_settings(cx, |s| s.editor.find_turkish_tolerant = pref);
        }
        CONFIRM_UNSAFE_WHERE => {
            update_settings(cx, |s| s.exec.confirm_unsafe_where = value == ON);
        }
        ERROR_POLICY_ASK => {
            update_settings(cx, |s| s.exec.error_policy_ask = value == ON);
        }
        RAW_DISPLAY => {
            update_settings(cx, |s| s.grid.raw_display = value == ON);
        }
        HISTORY_ENABLED => {
            let on = value == ON;
            update_settings(cx, |s| s.history.enabled = on);
            // ## m3c-t42 fix round 1 (review I2): history off at boot opened no store; turning
            // it on opens it now (on the core runtime, as boot does), not at the next start.
            if on && crate::history::store(cx).is_none() {
                crate::exec_ui::orchestrator::open_history(cx);
            }
        }
        // ## m4-t27-refresh-ui (named lines): through the one writer; every refresh coordinator
        // follows at once.
        REFRESH_AFTER_DDL => {
            let pref = match value {
                "ask" => RefreshAfterDdl::Ask,
                "never" => RefreshAfterDdl::Never,
                _ => RefreshAfterDdl::Always,
            };
            update_settings(cx, |s| s.metadata.refresh_after_ddl = pref);
            crate::explorer::refresh_prompt::preference_changed(cx);
        }
        VALIDATE_INTERVAL => super::metadata::apply_interval(value, cx),
        // ## m4-t32-shots (named exception; PO R-W5-14 a)
        super::time_zone::TIME_ZONE => super::time_zone::apply(value, cx),
        // ## m5-t42-settings: soft wrap reaches the open editors (ADR 0007 `## m5-t12b`); a
        // resolve mode is where new documents start (D-055: the status bar switches one).
        SOFT_WRAP => {
            update_settings(cx, |s| s.editor.soft_wrap = value == ON);
            apply_editor_settings(cx);
        }
        RESOLVE_CONSOLE | RESOLVE_FILE => {
            let mode = if value == SCRIPT {
                ResolveModeSetting::Script
            } else {
                ResolveModeSetting::Playground
            };
            update_settings(cx, |s| {
                if key == RESOLVE_CONSOLE {
                    s.editor.resolve_mode.console = mode;
                } else {
                    s.editor.resolve_mode.file = mode;
                }
            });
        }
        _ => {
            let _ = super::completion::apply(cx, key, value)
                || super::formatting::apply(cx, key, value)
                || super::lint::apply(cx, key, value);
        }
    }
}

// ## m3b-t42-settings
/// Hands the `[editor]` settings to every open console's editor, keeping what the console set
/// itself (read-only, the tiers, the screen-reader window).
// ## m5-t42-settings: also `completion.auto_popup` and `completion.after_relation_keyword`
// (ADR 0007 `## m5-t07`: `EditorConfig.completion`).
pub(super) fn apply_editor_settings(cx: &mut App) {
    let Some((editor, completion)) = cx.try_global::<AppState>().map(|s| {
        (
            s.settings.editor,
            crate::console::view::completion_config(&s.settings),
        )
    }) else {
        return;
    };
    let views: Vec<_> = Consoles::ids(cx)
        .into_iter()
        .filter_map(|id| Consoles::get(cx, id).and_then(|c| c.editor.clone()))
        .collect();
    for view in views {
        view.update(cx, |view, cx| {
            let mut cfg = *view.config();
            cfg.tab_size = editor.tab_size.get();
            cfg.insert_spaces = editor.insert_spaces;
            cfg.copy_line_without_selection = editor.copy_line_without_selection;
            cfg.caret_blink = match editor.caret_blink {
                CaretBlinkPref::System => CaretBlink::System,
                CaretBlinkPref::Off => CaretBlink::Off,
            };
            // ## m5-t12b (named line): a changed `editor.soft_wrap` sets every editor's switch.
            cfg.soft_wrap = editor.soft_wrap;
            // ## m5-t42-settings (named line)
            cfg.completion = completion;
            view.set_config(cfg, cx);
        });
    }
    // ## m5-t12b fix round 1 (named lines): the DDL viewers' read-only editors take the soft
    // wrap setting only (they keep their own configuration otherwise).
    for view in crate::ddl_view::editors(cx) {
        view.update(cx, |view, cx| {
            let mut cfg = *view.config();
            cfg.soft_wrap = editor.soft_wrap;
            view.set_config(cfg, cx);
        });
    }
}

/// (chord as the platform shows it, character typed) for each collision.
fn collision_pairs(cx: &App, collisions: &[Collision]) -> Vec<(String, String)> {
    let platform = cx
        .try_global::<ActiveKeymap>()
        .map_or_else(crate::shell::keymap_state::current_platform, |a| a.platform);
    collisions
        .iter()
        .map(|c| {
            let chord = parse_chord(&c.chord).map_or_else(
                |_| c.chord.clone(),
                |presses| display_chord(&presses, platform),
            );
            (chord, c.produces.to_string())
        })
        .collect()
}

/// A warning toast listing the shortcuts that type a character on this keyboard layout (F11).
/// `ToastKind` has no warning variant: `Error` is the closest (assertive, with the triangle).
fn warn_about_collisions(cx: &mut App, collisions: &[Collision]) {
    if collisions.is_empty() {
        return;
    }
    let pairs = collision_pairs(cx, collisions);
    // Each item goes through its own message, re-read on every render (follows a language switch).
    let text = Rc::new(move |cx: &App| {
        let chords = pairs
            .iter()
            .map(|(chord, produced)| {
                tr(
                    cx,
                    ids::hv::SETTINGS_KEYMAP_COLLISION,
                    ids::hv::HvSettingsKeymapCollision {
                        chord: Text(chord.clone()),
                        char: Text(produced.clone()),
                    },
                )
                .to_string()
            })
            .collect();
        tr(
            cx,
            ids::hv::SETTINGS_KEYMAP_COLLISIONS,
            ids::hv::HvSettingsKeymapCollisions { chords },
        )
    });
    ToastQueue::push(cx, Toast::new(ToastKind::Error, text));
}
