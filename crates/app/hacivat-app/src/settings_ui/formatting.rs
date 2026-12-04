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
//!   no jump); the panel sits beside the options when the page has room for both (under them
//!   otherwise, the row flex-wraps; R-M5-91), so a preview that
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
    Subscription, Task, TextRun, Window, div, px,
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
/// ## m5-t42 fix round 1 (R-M5-91): the preview column (a 360 px box and the panel's 16 px
/// sides), and the least width of the options column beside it: its 16 px sides, the 200 px
/// title column, the 16 px gap and the 260 px the widest Segmented control needs (Turkish, the
/// 960 px check). The row holding both flex-wraps the preview under the options when the page
/// is narrower than both together (at 1,440 px with the explorer it is beside them).
const PREVIEW_PX: f32 = 392.0;
pub(super) const OPTIONS_MIN_PX: f32 = 520.0;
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
        // ## m5-t40-fr1 (ruling): `format.on_save` offers no choice yet ("Coming later").
        VALUES_MATRIX | ALIGN_ALIASES | ALIGN_COLUMN_DEFS | ALIGN_ASSIGNMENTS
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

// ## m5-t42 fix round 1 (M4)
/// Test hook: the next previews fail as a panicking job would (`fixtures::fail_previews`).
#[cfg(feature = "test-support")]
#[derive(Default)]
pub(super) struct PreviewFault(pub(super) bool);

#[cfg(feature = "test-support")]
impl hacivat_ui_core::gpui_surface::Global for PreviewFault {}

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
    /// ## m5-t42 fix round 1 (M4): the settings whose preview failed (the job panicked or its
    /// thread could not start): not asked again until the options change; the box says the
    /// preview is unavailable.
    failed: Option<FormatSettings>,
    pending: Option<Task<()>>,
    /// ## m5-t42 fix round 2 (I3): the preview font's advance, by font size.
    advance: std::cell::Cell<Option<(u32, f32)>>,
    /// The rows the preview drew last and its budget in characters (tests read them).
    drawn: std::cell::Cell<Option<(usize, usize)>>,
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
            failed: None,
            pending: None,
            advance: std::cell::Cell::new(None),
            drawn: std::cell::Cell::new(None),
            _subscriptions: vec![events, blur],
        }
    }

    /// The preview's text (tests and the shots read it).
    pub fn preview_text(&self) -> Option<&str> {
        self.preview.as_ref().map(|p| p.text.as_str())
    }

    /// Whether the preview for the options in effect failed.
    pub fn preview_failed(&self) -> bool {
        self.failed.is_some()
    }

    // ## m5-t42 fix round 2 (I3)
    /// The rows the preview drew last and the box's width in characters.
    pub fn drawn_rows(&self) -> Option<(usize, usize)> {
        self.drawn.get()
    }

    /// The preview font's advance (one `0` of 64), measured once per size, as the editor does.
    fn advance(&self, window: &Window, style: &hacivat_ui_core::theme::TypeStyle) -> f32 {
        let bits = style.size_px.to_bits();
        if let Some((at, adv)) = self.advance.get()
            && at == bits
        {
            return adv;
        }
        let probe = "0".repeat(64);
        let run = TextRun {
            len: probe.len(),
            font: hacivat_ui_core::fonts::font_for(style),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let width = window
            .text_system()
            .shape_line(probe.into(), px(style.size_px), &[run], None)
            .width();
        let adv = (f32::from(width) / 64.0).max(1.0);
        self.advance.set(Some((bits, adv)));
        adv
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
        if !preview_shown
            || self.asked.as_ref() == Some(&settings.format)
            || self.failed.as_ref() == Some(&settings.format)
        {
            return;
        }
        self.failed = None;
        self.asked = Some(settings.format);
        let opts = format_options(&settings.format);
        #[cfg(feature = "test-support")]
        let fault = cx.try_global::<PreviewFault>().is_some_and(|f| f.0);
        #[cfg(not(feature = "test-support"))]
        let fault = false;
        let answer = if fault {
            PreviewRunner::new().run(|| panic!("an injected preview failure"))
        } else {
            PreviewRunner::new().format(opts)
        };
        let asked = settings.format;
        // The task replaces the one on its way: only the newest answer is shown.
        self.pending = Some(cx.spawn(async move |page, cx| {
            let answer = answer.await;
            let _ = page.update(cx, |page, cx| {
                let f = &mut page.format;
                if f.asked.as_ref() != Some(&asked) {
                    return;
                }
                match answer {
                    Ok(preview) => f.preview = Some(preview),
                    // ## m5-t42 fix round 1 (M4): no answer will come for these options; the
                    // old text was for others, so it goes too.
                    Err(_) => {
                        f.asked = None;
                        f.failed = Some(asked);
                        f.preview = None;
                    }
                }
                f.pending = None;
                cx.notify();
            });
        }));
    }

    /// The controls of row `key` when it is one of this section's own (not a Segmented).
    pub(super) fn control(&self, key: &str, theme: &Theme, cx: &App) -> Option<AnyElement> {
        let t = theme.tokens;
        let ink = t.colors.text_2.to_hsla();
        match key {
            // ## m5-t42 fix round 1 (M1): the range (or what a typed width was set to) sits
            // beside the field, always, one caption line in the field's height: showing the
            // clamp never moves a row (Still Focus).
            LINE_WIDTH => {
                let note = match self.width_clamped {
                    Some(w) => crate::explorer::live::text(
                        cx,
                        "hv-settings-fmt-width-clamped",
                        vec![("width", ArgValue::Count(u64::from(w)))],
                    ),
                    None => tr(cx, ids::hv::SETTINGS_FMT_WIDTH_RANGE, NoArgs),
                };
                Some(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(t.spacing.md))
                        .child(
                            div()
                                .debug_selector(|| "settings-fmt-width-field".to_string())
                                .flex_none()
                                .w(px(WIDTH_FIELD_PX))
                                .child(self.width.clone()),
                        )
                        .child(
                            div().flex_1().min_w_0().child(
                                paragraph(note, TextSource::Fluent, t.type_ramp.caption, ink)
                                    .id("settings-fmt-width-note"),
                            ),
                        )
                        .into_any_element(),
                )
            }
            // ## m5-t42 fix round 1 (I1): a wrapping paragraph (the Turkish value was cut).
            IDENTIFIER_CASE => Some(
                div()
                    .w_full()
                    .child(
                        paragraph(
                            tr(cx, ids::hv::SETTINGS_FMT_NAMES_VALUE, NoArgs),
                            TextSource::Fluent,
                            t.type_ramp.body,
                            ink,
                        )
                        .id("settings-fmt-names-value"),
                    )
                    .into_any_element(),
            ),
            // ## m5-t40-fr1 (ruling): nothing formats on save yet, so the row offers no choice:
            // it says "Coming later" (its value stays in the file, off by default, D-060).
            ON_SAVE => Some(
                div()
                    .w_full()
                    .child(
                        paragraph(
                            crate::explorer::live::text(
                                cx,
                                "hv-settings-fmt-on-save-later",
                                Vec::new(),
                            ),
                            TextSource::Fluent,
                            t.type_ramp.body,
                            ink,
                        )
                        .id("settings-fmt-on-save-later"),
                    )
                    .into_any_element(),
            ),
            _ => None,
        }
    }

    /// The preview panel: its title and note, the formatted sample in the syntax colours, how
    /// many options differ from the preset ("Custom"), and R-M5-70's note.
    ///
    /// ## m5-t42 fix round 1 (R-M5-91): [`PREVIEW_PX`] wide; it sits beside the options when
    /// the page has room for both (the row flex-wraps it under them otherwise, see
    /// `SettingsPage::render`). A sample line wider than the box wraps at a word, never cut (no
    /// Hacivat surface scrolls sideways: the frame checks count a sideways cut as clipped).
    pub(super) fn preview_panel(
        &self,
        format: &FormatSettings,
        theme: &Theme,
        window: &Window,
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
            .rounded(px(t.radii.md));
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
            // ## m5-t42 fix round 2 (I3, R-M5-91 amended): rows cut at the box's character
            // budget, measured with the real font; the formatter's own lines are numbered in a
            // gutter, a continuation row has no number and starts one step past its line's
            // indent (the editor's soft-wrap convention).
            let adv = self.advance(window, &mono);
            let lines = p.text.lines().count().max(1);
            let gutter_cols = lines.to_string().len().max(2) as f32;
            let gutter_px = gutter_cols * adv + t.spacing.md;
            let inner = PREVIEW_PX - 2.0 * t.spacing.xl - 2.0 * t.spacing.md - 2.0;
            let budget = ((inner - gutter_px) / adv).floor().max(8.0) as usize;
            let mut piece = 0usize;
            let rows = preview_rows(p, budget);
            self.drawn.set(Some((rows.len(), budget)));
            for (i, row) in rows.into_iter().enumerate() {
                let gutter = div()
                    .flex_none()
                    .w(px(gutter_px))
                    .pr(px(t.spacing.md))
                    .flex()
                    .flex_row()
                    .justify_end()
                    .children(row.number.map(|n| {
                        Label::new(
                            SharedString::from(n.to_string()),
                            TextSource::Data,
                            mono,
                            c.text_3.to_hsla(),
                        )
                        .id(("settings-fmt-preview-number", n))
                    }));
                let mut text = div().flex().flex_row().whitespace_nowrap();
                for (piece_text, class) in row.pieces {
                    text = text.child(
                        Label::new(piece_text, TextSource::Data, mono, ink(class))
                            .id(("settings-fmt-preview-piece", piece)),
                    );
                    piece += 1;
                }
                code = code.child(
                    div()
                        .id(("settings-fmt-preview-row", i))
                        .flex()
                        .flex_row()
                        .h(px(mono.line_height))
                        .child(gutter)
                        .child(text),
                );
            }
        } else if self.failed.is_some() {
            code = code.child(
                paragraph(
                    tr(cx, ids::hv::SETTINGS_FMT_PREVIEW_UNAVAILABLE, NoArgs),
                    TextSource::Fluent,
                    t.type_ramp.caption,
                    c.text_2.to_hsla(),
                )
                .id("settings-fmt-preview-unavailable"),
            );
        }
        div()
            .id("settings-fmt-preview-panel")
            .debug_selector(|| "settings-fmt-preview-panel".to_string())
            .flex()
            .flex_col()
            .flex_none()
            .w(px(PREVIEW_PX))
            .gap(px(t.spacing.sm))
            .pt(px(t.spacing.md))
            .pb(px(t.spacing.lg))
            .px(px(t.spacing.xl))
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

/// The preview's lines, each as its painted pieces, one word per piece (with the blanks after
/// it), so a line wider than the box wraps at a word; a tab shows as four spaces (the preview
/// is no editor: its tab stops would be the label's).
fn preview_lines(p: &Preview) -> Vec<Vec<(SharedString, PreviewClass)>> {
    let mut lines: Vec<Vec<(SharedString, PreviewClass)>> = vec![Vec::new()];
    for (range, class) in &p.spans {
        let text = p.text.get(range.clone()).unwrap_or_default();
        for (i, part) in text.split('\n').enumerate() {
            if i > 0 {
                lines.push(Vec::new());
            }
            let shown = part.replace('\t', "    ");
            let Some(line) = lines.last_mut() else {
                continue;
            };
            for word in words(&shown) {
                line.push((SharedString::from(word.to_string()), *class));
            }
        }
    }
    if lines.last().is_some_and(Vec::is_empty) && lines.len() > 1 {
        lines.pop();
    }
    lines
}

// ## m5-t42 fix round 2 (I3, R-M5-91 amended)
/// How far past its line's indent a continuation row starts (columns).
pub const CONTINUATION_STEP: usize = 4;

/// One drawn row of the preview: the formatter's line number on its line's first row (`None`
/// on a continuation row), and its pieces (a continuation's first piece is its indent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewRow {
    pub number: Option<usize>,
    pub pieces: Vec<(SharedString, PreviewClass)>,
}

/// The preview's rows in a box `budget` characters wide: each of the formatter's lines is one
/// numbered row, and where it is longer than the box it goes on in unnumbered continuation rows,
/// cut at a word (a word longer than a row at a character), each starting `CONTINUATION_STEP`
/// columns past the line's indent (at most half the box). Nothing is cut off.
pub fn preview_rows(p: &Preview, budget: usize) -> Vec<PreviewRow> {
    let budget = budget.max(8);
    let mut out = Vec::new();
    for (n, line) in preview_lines(p).into_iter().enumerate() {
        let lead = leading_blanks(&line);
        let cont = (lead + CONTINUATION_STEP).min(budget / 2);
        let mut row = PreviewRow {
            number: Some(n + 1),
            pieces: Vec::new(),
        };
        let (mut cols, mut has_word) = (0usize, false);
        for (text, class) in line {
            let mut rest = text.to_string();
            while !rest.is_empty() {
                let shown = rest.trim_end_matches(' ').chars().count();
                if cols + shown <= budget {
                    cols += rest.chars().count();
                    has_word |= shown > 0;
                    row.pieces.push((SharedString::from(rest), class));
                    break;
                }
                if has_word {
                    let next = PreviewRow {
                        number: None,
                        pieces: vec![(SharedString::from(" ".repeat(cont)), PreviewClass::Plain)],
                    };
                    out.push(std::mem::replace(&mut row, next));
                    (cols, has_word) = (cont, false);
                    continue;
                }
                // A word wider than a whole row: cut at the row's end, the rest goes on below.
                let room = budget.saturating_sub(cols).max(1);
                let head: String = rest.chars().take(room).collect();
                rest = rest.chars().skip(room).collect();
                row.pieces.push((SharedString::from(head), class));
                (cols, has_word) = (cols + room, true);
            }
        }
        out.push(row);
    }
    out
}

/// The blanks a line starts with (columns).
fn leading_blanks(line: &[(SharedString, PreviewClass)]) -> usize {
    let mut n = 0;
    for (text, _) in line {
        let blanks = text.chars().take_while(|c| *c == ' ').count();
        n += blanks;
        if blanks < text.chars().count() {
            break;
        }
    }
    n
}

/// `text` cut after each run of blanks (a leading indent stays one piece): `"  a b  c"` →
/// `"  "`, `"a "`, `"b  "`, `"c"`.
fn words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_blank = false;
    for (i, ch) in text.char_indices() {
        let blank = ch == ' ';
        if in_blank && !blank && i > start {
            out.push(&text[start..i]);
            start = i;
        }
        in_blank = blank;
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Preview {
        Preview {
            text: text.to_owned(),
            spans: vec![(0..text.len(), PreviewClass::Plain)],
            skipped: 0,
        }
    }

    fn row_text(r: &PreviewRow) -> String {
        r.pieces.iter().map(|(t, _)| t.to_string()).collect()
    }

    /// I3: a line longer than the box is one numbered row and unnumbered continuations, each
    /// one step past the line's indent; nothing is lost.
    #[test]
    fn a_long_line_is_one_numbered_row_and_indented_continuations() {
        let line = "    AND o.created_at > now() - INTERVAL '30 days' AND c.city = 'Izmir'";
        let rows = preview_rows(&plain(line), 30);
        assert!(rows.len() >= 3, "{rows:?}");
        assert_eq!(rows[0].number, Some(1));
        assert!(rows[1..].iter().all(|r| r.number.is_none()), "{rows:?}");
        for r in &rows[1..] {
            assert!(row_text(r).starts_with(&" ".repeat(8)), "{:?}", row_text(r));
        }
        for r in &rows {
            assert!(
                row_text(r).trim_end().chars().count() <= 30,
                "{:?}",
                row_text(r)
            );
        }
        let words: Vec<String> = rows
            .iter()
            .flat_map(|r| {
                row_text(r)
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(
            words.join(" "),
            line.split_whitespace().collect::<Vec<_>>().join(" ")
        );
    }

    /// I3: the formatter's line breaks are numbered rows, never continuations.
    #[test]
    fn two_real_lines_are_two_numbered_rows() {
        let rows = preview_rows(&plain("SELECT a,\n    b\nFROM t;"), 40);
        let numbers: Vec<Option<usize>> = rows.iter().map(|r| r.number).collect();
        assert_eq!(numbers, [Some(1), Some(2), Some(3)]);
        assert_eq!(row_text(&rows[1]), "    b");
    }

    /// A word wider than the box is cut at a character, never dropped.
    #[test]
    fn a_word_wider_than_the_box_goes_on_below() {
        let word = "x".repeat(25);
        let rows = preview_rows(&plain(&word), 10);
        assert_eq!(rows[0].number, Some(1));
        let all: String = rows
            .iter()
            .map(row_text)
            .collect::<String>()
            .replace(' ', "");
        assert_eq!(all, word);
    }
}
