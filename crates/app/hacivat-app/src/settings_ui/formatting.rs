// ## m5-t42-settings
//! Settings › Formatting (M5 Task 42; `design/m5-language` surface 7): the preset (R-M5-19),
//! the `[format]` options, format on save (D-060) and the live preview.
//!
//! - **Options against the preset.** A row shows the value in effect: the user's, or the
//!   preset's (`hacivat_sql_editor::format_preview::format_options`). Choosing the preset's
//!   own value removes the option from the file (R-M5-46: "an option set back to the preset's is
//!   removed"); choosing a preset resets every option to it. While options differ from the
//!   preset the preset row says how many ("Custom").
//! - **The rows behind "N more options"** ([`ADVANCED`]) show after the button; a search finds
//!   them either way.
//! - **Line width** is a number field saved on Enter or when the focus leaves it, set to the
//!   nearest bound outside 20–1,000 (the row then says so).
//! - **The preview** formats a fixed PostgreSQL sample with the options in effect on the
//!   a big-stack thread (never on the UI thread, R-M5-25), each change asked for once
//!   (`FormatControls::follow`). Until the new text arrives the old one stays (no blank frame,
//!   no jump); the panel sits beside the options (below them under 1,600 px), so a preview that
//!   grows never moves an option (the Still Focus Rule, R-DF-8).
//! - **R-M5-70** is said under the preview: formatting changes only white space, line breaks
//!   and keyword case, and MySQL, MariaDB and SQLite name unaliased result columns after their
//!   text.

use hacivat_l10n::{ArgValue, NoArgs, ids};
use hacivat_settings::{
    BlankLines, CaseStyle, CommaStyle, FormatIndent, FormatPreset, FormatSettings, LineWidth,
    LogicalOperatorStyle,
};
use hacivat_sql_editor::format_preview::{Preview, PreviewClass, PreviewRunner, format_options};
use hacivat_ui::input::{InputEvent, TextInput};
use hacivat_ui::text::{Label, TextSource, paragraph};
use hacivat_ui_core::gpui_surface::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, SharedString, Styled as _,
    Subscription, Task, Window, div, px,
};
use hacivat_ui_core::theme::Theme;
use sql_fmt::{FormatOptions, Indent, KeywordCase};

use super::SettingsPage;
use super::rows::{Choice, ON, data, msg, on_off, on_off_choices};
use crate::l10n_global::{text_fn, tr};
use crate::shell::{AppState, update_settings};

pub const PRESET: &str = "format.preset";
pub const KEYWORD_CASE: &str = "format.keyword_case";
pub const IDENTIFIER_CASE: &str = "format.identifier_case";
pub const INDENT: &str = "format.indent";
pub const LINE_WIDTH: &str = "format.line_width";
pub const COMMA: &str = "format.comma";
pub const LOGICAL_OPERATOR: &str = "format.logical_operator";
pub const BLANK_LINES: &str = "format.blank_lines_between_statements";
pub const VALUES_MATRIX: &str = "format.values_matrix";
pub const ALIGN_ALIASES: &str = "format.align_aliases";
pub const ON_SAVE: &str = "format.on_save";
pub const TYPE_CASE: &str = "format.type_case";
pub const FUNCTION_CASE: &str = "format.function_case";
pub const LITERAL_CASE: &str = "format.literal_case";
pub const ALIGN_COLUMN_DEFS: &str = "format.align_column_defs";
pub const ALIGN_ASSIGNMENTS: &str = "format.align_assignments";
pub const SEMICOLON_NEWLINE: &str = "format.semicolon_newline";
pub const FINAL_NEWLINE: &str = "format.final_newline";

/// The rows behind "N more options", in page order.
pub const ADVANCED: [&str; 7] = [
    TYPE_CASE,
    FUNCTION_CASE,
    LITERAL_CASE,
    ALIGN_COLUMN_DEFS,
    ALIGN_ASSIGNMENTS,
    SEMICOLON_NEWLINE,
    FINAL_NEWLINE,
];

/// The options a preset sets (every `[format]` key but the preset and format on save; the
/// identifier case has one value only).
const OPTIONS: [&str; 15] = [
    KEYWORD_CASE,
    INDENT,
    LINE_WIDTH,
    COMMA,
    LOGICAL_OPERATOR,
    BLANK_LINES,
    VALUES_MATRIX,
    ALIGN_ALIASES,
    TYPE_CASE,
    FUNCTION_CASE,
    LITERAL_CASE,
    ALIGN_COLUMN_DEFS,
    ALIGN_ASSIGNMENTS,
    SEMICOLON_NEWLINE,
    FINAL_NEWLINE,
];

/// The literal case's choice that follows the keywords (unset).
const LIKE_KEYWORDS: &str = "keywords";

/// The line width field (characters).
const WIDTH_FIELD_PX: f32 = 72.0;
/// The preview column beside the options, and the window width below which it goes under them.
/// NOTES surface 7 says 1,100 px; with the explorer (276 px), the settings navigation (176 px)
/// and the 200 px title column, the options' controls keep their room beside a 440 px preview
/// only from about 1,600 px (the Segmented rows of the 960 px check need some 260 px).
const PREVIEW_PX: f32 = 440.0;
const PREVIEW_BESIDE_MIN_PX: f32 = 1600.0;
/// The preview's least height in lines: the sample's Default layout fits, so the usual changes
/// never change the panel's height.
const PREVIEW_MIN_LINES: f32 = 14.0;

fn case_choices() -> Vec<Choice> {
    vec![
        msg("upper", ids::hv::SETTINGS_FMT_CASE_UPPER),
        msg("lower", ids::hv::SETTINGS_FMT_CASE_LOWER),
        msg("preserve", ids::hv::SETTINGS_FMT_CASE_PRESERVE),
    ]
}

/// The choices of a formatting row (`None`: not a formatting row with choices).
pub(super) fn choices(key: &str) -> Option<Vec<Choice>> {
    Some(match key {
        PRESET => vec![
            msg("default", ids::hv::SETTINGS_FMT_PRESET_DEFAULT),
            msg("compact", ids::hv::SETTINGS_FMT_PRESET_COMPACT),
            msg("aligned", ids::hv::SETTINGS_FMT_PRESET_ALIGNED),
        ],
        KEYWORD_CASE | TYPE_CASE | FUNCTION_CASE => case_choices(),
        LITERAL_CASE => {
            let mut out = vec![msg(LIKE_KEYWORDS, ids::hv::SETTINGS_FMT_CASE_KEYWORDS)];
            out.extend(case_choices());
            out
        }
        INDENT => vec![
            data("2", "2"),
            data("4", "4"),
            msg("tab", ids::hv::SETTINGS_FMT_INDENT_TAB),
        ],
        COMMA => vec![
            msg("trailing", ids::hv::SETTINGS_FMT_LINE_END),
            msg("leading", ids::hv::SETTINGS_FMT_LINE_START),
        ],
        LOGICAL_OPERATOR => vec![
            msg("before", ids::hv::SETTINGS_FMT_LINE_START),
            msg("after", ids::hv::SETTINGS_FMT_LINE_END),
        ],
        BLANK_LINES => vec![data("1", "1"), data("2", "2")],
        VALUES_MATRIX | ALIGN_ALIASES | ON_SAVE | ALIGN_COLUMN_DEFS | ALIGN_ASSIGNMENTS
        | SEMICOLON_NEWLINE | FINAL_NEWLINE => on_off_choices(),
        _ => return None,
    })
}

fn case_value(c: KeywordCase) -> &'static str {
    match c {
        KeywordCase::Upper => "upper",
        KeywordCase::Lower => "lower",
        KeywordCase::Preserve => "preserve",
    }
}

/// The value `key` has under `o` (the options in effect), as its choices store it.
fn value_in(o: &FormatOptions, key: &str) -> Option<String> {
    Some(match key {
        KEYWORD_CASE => case_value(o.keyword_case).to_string(),
        TYPE_CASE => case_value(o.type_case).to_string(),
        FUNCTION_CASE => case_value(o.function_case).to_string(),
        LITERAL_CASE => o.literal_case.map_or(LIKE_KEYWORDS, case_value).to_string(),
        INDENT => match o.indent {
            Indent::Spaces(n) => n.to_string(),
            Indent::Tab => "tab".to_string(),
        },
        LINE_WIDTH => o.line_width.to_string(),
        COMMA => match o.comma {
            sql_fmt::CommaStyle::Trailing => "trailing",
            sql_fmt::CommaStyle::Leading => "leading",
        }
        .to_string(),
        LOGICAL_OPERATOR => match o.logical_operator {
            sql_fmt::LogicalOperatorStyle::Before => "before",
            sql_fmt::LogicalOperatorStyle::After => "after",
        }
        .to_string(),
        BLANK_LINES => o.blank_lines_between_statements.to_string(),
        VALUES_MATRIX => on_off(o.values_matrix),
        ALIGN_ALIASES => on_off(o.align_aliases),
        ALIGN_COLUMN_DEFS => on_off(o.align_column_defs),
        ALIGN_ASSIGNMENTS => on_off(o.align_assignments),
        SEMICOLON_NEWLINE => on_off(o.semicolon_newline),
        FINAL_NEWLINE => on_off(o.final_newline),
        _ => return None,
    })
}

fn preset_value(p: FormatPreset) -> &'static str {
    match p {
        FormatPreset::Default => "default",
        FormatPreset::Compact => "compact",
        FormatPreset::Aligned => "aligned",
    }
}

/// The options of `f`'s preset alone.
fn preset_options(f: &FormatSettings) -> FormatOptions {
    format_options(&FormatSettings {
        preset: f.preset,
        ..FormatSettings::default()
    })
}

/// The stored (in effect) value of formatting row `key` (`None`: not a formatting row).
pub(super) fn current(settings: &hacivat_settings::Settings, key: &str) -> Option<String> {
    let f = &settings.format;
    match key {
        PRESET => Some(preset_value(f.preset).to_string()),
        ON_SAVE => Some(on_off(f.on_save)),
        IDENTIFIER_CASE => Some("preserve".to_string()),
        _ => value_in(&format_options(f), key),
    }
}

/// How many options differ from the preset's.
pub fn custom_count(f: &FormatSettings) -> usize {
    let (now, preset) = (format_options(f), preset_options(f));
    OPTIONS
        .iter()
        .filter(|k| value_in(&now, k) != value_in(&preset, k))
        .count()
}

fn case_of(value: &str) -> CaseStyle {
    match value {
        "lower" => CaseStyle::Lower,
        "preserve" => CaseStyle::Preserve,
        _ => CaseStyle::Upper,
    }
}

/// Sets option `key` to `value` in `f`: unset when it is the preset's value.
fn set_option(f: &mut FormatSettings, key: &str, value: &str) {
    let same = value_in(&preset_options(f), key).as_deref() == Some(value);
    let on = value == ON;
    fn keep<T>(same: bool, v: T) -> Option<T> {
        (!same).then_some(v)
    }
    match key {
        KEYWORD_CASE => f.keyword_case = keep(same, case_of(value)),
        TYPE_CASE => f.type_case = keep(same, case_of(value)),
        FUNCTION_CASE => f.function_case = keep(same, case_of(value)),
        LITERAL_CASE => {
            f.literal_case = (value != LIKE_KEYWORDS && !same).then(|| case_of(value));
        }
        INDENT => {
            f.indent = if same {
                None
            } else if value == "tab" {
                Some(FormatIndent::Tab)
            } else {
                value.parse().ok().and_then(FormatIndent::spaces)
            };
        }
        LINE_WIDTH => {
            f.line_width = if same {
                None
            } else {
                value.parse().ok().and_then(LineWidth::new)
            };
        }
        COMMA => {
            f.comma = keep(
                same,
                if value == "leading" {
                    CommaStyle::Leading
                } else {
                    CommaStyle::Trailing
                },
            );
        }
        LOGICAL_OPERATOR => {
            f.logical_operator = keep(
                same,
                if value == "after" {
                    LogicalOperatorStyle::After
                } else {
                    LogicalOperatorStyle::Before
                },
            );
        }
        BLANK_LINES => {
            f.blank_lines_between_statements = if same {
                None
            } else {
                value.parse().ok().and_then(BlankLines::new)
            };
        }
        VALUES_MATRIX => f.values_matrix = keep(same, on),
        ALIGN_ALIASES => f.align_aliases = keep(same, on),
        ALIGN_COLUMN_DEFS => f.align_column_defs = keep(same, on),
        ALIGN_ASSIGNMENTS => f.align_assignments = keep(same, on),
        SEMICOLON_NEWLINE => f.semicolon_newline = keep(same, on),
        FINAL_NEWLINE => f.final_newline = keep(same, on),
        _ => {}
    }
}

/// Applies `value` to formatting row `key`; `false` when `key` is not one.
pub(super) fn apply(cx: &mut App, key: &str, value: &str) -> bool {
    match key {
        PRESET => {
            let preset = match value {
                "compact" => FormatPreset::Compact,
                "aligned" => FormatPreset::Aligned,
                _ => FormatPreset::Default,
            };
            // A preset brings its own options: the ones set over the old preset go.
            update_settings(cx, |s| {
                s.format = FormatSettings {
                    preset,
                    on_save: s.format.on_save,
                    ..FormatSettings::default()
                };
            });
        }
        ON_SAVE => {
            update_settings(cx, |s| s.format.on_save = value == ON);
        }
        k if OPTIONS.contains(&k) => {
            let (key, value) = (k.to_string(), value.to_string());
            update_settings(cx, move |s| set_option(&mut s.format, &key, &value));
        }
        _ => return false,
    }
    true
}

/// How many options differ from the preset, said in the preview panel (never under the preset
/// row: a note appearing there would move every option below it, the Still Focus Rule).
fn custom_note(f: &FormatSettings, cx: &App) -> Option<SharedString> {
    let n = custom_count(f);
    (n > 0).then(|| {
        crate::explorer::live::text(
            cx,
            "hv-settings-fmt-custom",
            vec![("n", ArgValue::Count(n as u64))],
        )
    })
}

// ---- the page's controls --------------------------------------------------------------------

/// The Formatting section's own controls, owned by the settings page.
pub struct FormatControls {
    width: Entity<TextInput>,
    /// The width the field shows and the text it was given.
    width_shown: Option<(u16, String)>,
    /// The width saved after a typed one outside 20–1,000.
    width_clamped: Option<u16>,
    /// Whether the rows behind "N more options" show.
    pub(super) more: bool,
    /// The "N more options" button's focus (it takes the focus when the rows hide).
    pub(super) more_focus: FocusHandle,
    /// The preview shown, and the `[format]` settings it (or the request on its way) is for.
    preview: Option<Preview>,
    asked: Option<FormatSettings>,
    pending: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl FormatControls {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsPage>) -> Self {
        let width = cx.new(|cx| {
            let mut input = TextInput::new(cx, text_fn(ids::hv::SETTINGS_FMT_WIDTH));
            input.set_mono(true);
            input
        });
        let events = cx.subscribe(&width, |page, _, event: &InputEvent, cx| match event {
            InputEvent::Submitted => page.format.commit_width(cx),
            InputEvent::Cancelled => page.format.restore_width(cx),
            InputEvent::Changed | InputEvent::CompositionChanged(_) => {}
        });
        let focus = width.focus_handle(cx);
        // ## m4b-refresh-fix: drawn in the next frame, asked for here.
        let blur = cx.on_focus_out(&focus, window, |page, _, window, cx| {
            page.format.commit_width(cx);
            hacivat_ui::frame::request_next_frame(window, cx.weak_entity());
        });
        Self {
            width,
            width_shown: None,
            width_clamped: None,
            more: false,
            more_focus: cx.focus_handle(),
            preview: None,
            asked: None,
            pending: None,
            _subscriptions: vec![events, blur],
        }
    }

    /// The preview's text (tests and the shots read it).
    pub fn preview_text(&self) -> Option<&str> {
        self.preview.as_ref().map(|p| p.text.as_str())
    }

    fn saved_width(cx: &App) -> u16 {
        cx.try_global::<AppState>()
            .map_or(100, |s| format_options(&s.settings.format).line_width)
    }

    fn width_typed(&self, cx: &App) -> bool {
        self.width_shown
            .as_ref()
            .is_some_and(|(_, t)| *self.width.read(cx).value() != **t)
    }

    fn show_width(&mut self, w: u16, cx: &mut App) {
        let text = w.to_string();
        self.width.update(cx, |input, cx| {
            if input.value() != text {
                input.set_value(text.clone());
                cx.notify();
            }
        });
        self.width_shown = Some((w, text));
    }

    /// Saves the typed width, set to the nearest bound outside 20–1,000; what is not a whole
    /// number puts the saved width back.
    fn commit_width(&mut self, cx: &mut Context<SettingsPage>) {
        if !self.width_typed(cx) {
            return;
        }
        let text = self.width.read(cx).value().trim().to_string();
        let parsed = (!text.is_empty() && text.chars().all(|c| c.is_ascii_digit()))
            .then(|| text.parse::<u64>().unwrap_or(u64::MAX));
        let Some(n) = parsed else {
            self.restore_width(cx);
            return;
        };
        let w = n.clamp(u64::from(LineWidth::MIN), u64::from(LineWidth::MAX)) as u16;
        self.width_clamped = (u64::from(w) != n).then_some(w);
        if w != Self::saved_width(cx) {
            let value = w.to_string();
            update_settings(cx, move |s| set_option(&mut s.format, LINE_WIDTH, &value));
        }
        self.show_width(w, cx);
        cx.notify();
    }

    fn restore_width(&mut self, cx: &mut Context<SettingsPage>) {
        let w = Self::saved_width(cx);
        self.show_width(w, cx);
        cx.notify();
    }

    /// Before a frame: the width field follows the saved width (unless it holds typed text),
    /// and the preview is asked for the settings in effect when they changed and it shows.
    pub(super) fn follow(
        &mut self,
        settings: &hacivat_settings::Settings,
        preview_shown: bool,
        cx: &mut Context<SettingsPage>,
    ) {
        if !self.width_typed(cx) {
            let w = format_options(&settings.format).line_width;
            if self.width_shown.as_ref().map(|(n, _)| *n) != Some(w) {
                if self.width_clamped != Some(w) {
                    self.width_clamped = None;
                }
                self.show_width(w, cx);
            }
        }
        if !preview_shown || self.asked.as_ref() == Some(&settings.format) {
            return;
        }
        self.asked = Some(settings.format);
        let answer = PreviewRunner::new().format(format_options(&settings.format));
        let asked = settings.format;
        // The task replaces the one on its way: only the newest answer is shown.
        self.pending = Some(cx.spawn(async move |page, cx| {
            let Ok(preview) = answer.await else {
                return;
            };
            let _ = page.update(cx, |page, cx| {
                if page.format.asked.as_ref() == Some(&asked) {
                    page.format.preview = Some(preview);
                    page.format.pending = None;
                    cx.notify();
                }
            });
        }));
    }

    /// The controls of row `key` when it is one of this section's own (not a Segmented).
    pub(super) fn control(&self, key: &str, theme: &Theme, cx: &App) -> Option<AnyElement> {
        let t = theme.tokens;
        match key {
            LINE_WIDTH => Some(
                div()
                    .debug_selector(|| "settings-fmt-width-field".to_string())
                    .flex_none()
                    .w(px(WIDTH_FIELD_PX))
                    .child(self.width.clone())
                    .into_any_element(),
            ),
            IDENTIFIER_CASE => Some(
                Label::new(
                    tr(cx, ids::hv::SETTINGS_FMT_NAMES_VALUE, NoArgs),
                    TextSource::Fluent,
                    t.type_ramp.body,
                    t.colors.text_2.to_hsla(),
                )
                .id("settings-fmt-names-value")
                .into_any_element(),
            ),
            _ => None,
        }
    }

    /// The note under the line width field after a typed width was set to a bound.
    pub(super) fn width_note(&self, cx: &App) -> Option<SharedString> {
        self.width_clamped.map(|w| {
            crate::explorer::live::text(
                cx,
                "hv-settings-fmt-width-clamped",
                vec![("width", ArgValue::Count(u64::from(w)))],
            )
        })
    }

    /// Whether the preview goes beside the options (else under them).
    pub(super) fn beside(window: &Window) -> bool {
        window.viewport_size().width >= px(PREVIEW_BESIDE_MIN_PX)
    }

    /// The preview panel: its title and note, the formatted sample in the syntax colours, how
    /// many options differ from the preset ("Custom"), and R-M5-70's note.
    pub(super) fn preview_panel(
        &self,
        format: &FormatSettings,
        theme: &Theme,
        beside: bool,
        cx: &App,
    ) -> AnyElement {
        let t = theme.tokens;
        let c = &t.colors;
        let mono = t.type_ramp.mono_data;
        let mut code = div()
            .debug_selector(|| "settings-fmt-preview".to_string())
            .flex()
            .flex_col()
            .w_full()
            .min_h(px(mono.line_height * PREVIEW_MIN_LINES + 2.0 * t.spacing.md))
            .p(px(t.spacing.md))
            .bg(c.ground.to_hsla())
            .border_1()
            .border_color(c.seam.to_hsla())
            .rounded(px(t.radii.md))
            .overflow_hidden();
        if let Some(p) = &self.preview {
            let ink = |class: PreviewClass| -> Hsla {
                match class {
                    PreviewClass::Keyword => c.syn_keyword,
                    PreviewClass::String => c.syn_string,
                    PreviewClass::Number => c.syn_number,
                    PreviewClass::Comment => c.syn_comment,
                    PreviewClass::Plain => c.text,
                }
                .to_hsla()
            };
            let mut piece = 0usize;
            for (n, line) in preview_lines(p).into_iter().enumerate() {
                let mut row = div()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .h(px(mono.line_height))
                    .whitespace_nowrap();
                for (text, class) in line {
                    row = row.child(
                        Label::new(text, TextSource::Data, mono, ink(class))
                            .id(("settings-fmt-preview-piece", piece)),
                    );
                    piece += 1;
                }
                code = code.child(row.id(("settings-fmt-preview-line", n)));
            }
        }
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(t.spacing.sm))
            .pt(px(t.spacing.md))
            .pb(px(t.spacing.lg))
            .px(px(t.spacing.xl));
        panel = if beside {
            panel.flex_none().w(px(PREVIEW_PX))
        } else {
            panel.w_full()
        };
        panel
            .child(
                Label::new(
                    tr(cx, ids::hv::SETTINGS_FMT_PREVIEW, NoArgs),
                    TextSource::Fluent,
                    t.type_ramp.body,
                    c.text.to_hsla(),
                )
                .id("settings-fmt-preview-title"),
            )
            .child(
                paragraph(
                    tr(cx, ids::hv::SETTINGS_FMT_PREVIEW_NOTE, NoArgs),
                    TextSource::Fluent,
                    t.type_ramp.caption,
                    c.text_2.to_hsla(),
                )
                .id("settings-fmt-preview-note"),
            )
            .child(code)
            // Under the sample, so the sample never moves when the first option changes.
            .children(custom_note(format, cx).map(|note| {
                paragraph(
                    note,
                    TextSource::Fluent,
                    t.type_ramp.caption,
                    c.text_2.to_hsla(),
                )
                .id("settings-fmt-custom")
            }))
            .child(
                paragraph(
                    tr(cx, ids::hv::SETTINGS_FMT_RESULT_NAMES, NoArgs),
                    TextSource::Fluent,
                    t.type_ramp.caption,
                    c.text_2.to_hsla(),
                )
                .id("settings-fmt-result-names"),
            )
            .into_any_element()
    }
}

/// The preview's lines, each as its painted pieces; a tab shows as four spaces (the preview is
/// no editor: its tab stops would be the label's).
fn preview_lines(p: &Preview) -> Vec<Vec<(SharedString, PreviewClass)>> {
    let mut lines: Vec<Vec<(SharedString, PreviewClass)>> = vec![Vec::new()];
    for (range, class) in &p.spans {
        let text = p.text.get(range.clone()).unwrap_or_default();
        for (i, part) in text.split('\n').enumerate() {
            if i > 0 {
                lines.push(Vec::new());
            }
            if !part.is_empty() {
                let shown = part.replace('\t', "    ");
                if let Some(line) = lines.last_mut() {
                    line.push((SharedString::from(shown), *class));
                }
            }
        }
    }
    if lines.last().is_some_and(Vec::is_empty) && lines.len() > 1 {
        lines.pop();
    }
    lines
}

/// The "N more options" / "Fewer options" button's label.
pub(super) fn more_label(more: bool, cx: &App) -> SharedString {
    if more {
        tr(cx, ids::hv::SETTINGS_FMT_FEWER, NoArgs)
    } else {
        crate::explorer::live::text(
            cx,
            "hv-settings-fmt-more",
            vec![("n", ArgValue::Count(ADVANCED.len() as u64))],
        )
    }
}
