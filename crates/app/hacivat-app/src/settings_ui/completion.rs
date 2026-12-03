// ## m5-t42-settings
//! Settings › Completion (M5 Task 42; `design/m5-language` surface 7): when the list opens
//! (`completion.auto_popup`, `completion.after_relation_keyword`, D-071), aliases (R-M5-24 and the
//! user's own `completion.custom_aliases`), the suggestion scope, qualification
//! (SQL-COMPL-04), keyword case, the JOIN condition order (D-056), name heuristics (R-M5-11),
//! usage ranking (R-M5-15) and "Clear completion history".
//!
//! Every write goes through `shell::update_settings`, the one settings writer; the two opening
//! rows also reach the open editors (`EditorConfig.completion`, ADR 0007 `## m5-t07`). The other
//! keys are read where completion inserts (`sql_ide`'s `InsertConfig`, Task 38's mapping).
//!
//! **Your table aliases** is a text field: `table = alias` pairs separated by commas, saved on
//! Enter or when the focus leaves the field. Each pair is validated
//! (`hacivat_settings::CustomAliases::parse`); text that is not a list of valid pairs saves
//! nothing, keeps what was typed and says which pair is wrong.

use hacivat_l10n::{ArgValue, NoArgs, ids};
use hacivat_settings::{
    AliasMode, CompletionKeywordCase, CustomAliasError, CustomAliases, JoinOperandOrder,
    QualifyPolicy, Settings, SuggestScope,
};
use hacivat_ui::button::{Button, ButtonKind};
use hacivat_ui::dialog::{Dialog, DialogButton, DialogEvent, DialogSize, DialogSpec};
use hacivat_ui::input::{InputEvent, TextInput};
use hacivat_ui::text::TextFn;
use hacivat_ui::toast::{Toast, ToastKind, ToastQueue};
use hacivat_ui_core::gpui_surface::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, Styled as _, Subscription, Window, div, px,
};

use hacivat_ui_core::gpui_surface::{Global, WeakEntity};

use super::SettingsPage;
use super::rows::{Choice, OFF, ON, data, msg, on_off, on_off_choices};
use crate::history::clear::UsageCleared;
use crate::l10n_global::{text_fn, tr};
use crate::shell::{AppState, update_settings};

pub const AUTO_POPUP: &str = "completion.auto_popup";
pub const AFTER_KEYWORD: &str = "completion.after_relation_keyword";
pub const ALIASES: &str = "completion.aliases";
pub const CUSTOM_ALIASES: &str = "completion.custom_aliases";
pub const SUGGEST_SCOPE: &str = "completion.suggest_scope";
pub const QUALIFY_DATABASE: &str = "completion.qualify.database";
pub const QUALIFY_SCHEMA: &str = "completion.qualify.schema";
pub const QUALIFY_TABLE: &str = "completion.qualify.table";
pub const KEYWORD_CASE: &str = "completion.keyword_case";
pub const JOIN_ORDER: &str = "completion.join_operand_order";
pub const NAME_HEURISTICS: &str = "completion.name_heuristics";
pub const USAGE_RANKING: &str = "completion.usage_ranking";
/// "Clear completion history" (a button, not a stored value).
pub const CLEAR_HISTORY: &str = "completion.clear_history";

/// The custom-alias field's width (the row's control column).
const CUSTOM_FIELD_PX: f32 = 320.0;

/// The choices of a completion row (`None`: not a completion row with choices).
pub(super) fn choices(key: &str) -> Option<Vec<Choice>> {
    Some(match key {
        AUTO_POPUP | AFTER_KEYWORD | NAME_HEURISTICS | USAGE_RANKING => on_off_choices(),
        // The two alias forms are SQL, shown as written (R-M5-24's examples).
        ALIASES => vec![
            msg(OFF, ids::hv::SETTINGS_OFF),
            data("plain", "customers c"),
            data("with_as", "customers AS c"),
        ],
        SUGGEST_SCOPE => vec![
            msg("search_path", ids::hv::SETTINGS_COMPL_SCOPE_PATH),
            msg("all_schemas", ids::hv::SETTINGS_COMPL_SCOPE_ALL),
        ],
        QUALIFY_DATABASE | QUALIFY_SCHEMA | QUALIFY_TABLE => vec![
            msg("always", ids::hv::SETTINGS_COMPL_QUAL_ALWAYS),
            msg("on_collisions", ids::hv::SETTINGS_COMPL_QUAL_CLASH),
            msg("never", ids::hv::SETTINGS_COMPL_QUAL_NEVER),
        ],
        KEYWORD_CASE => vec![
            msg("as_typed", ids::hv::SETTINGS_COMPL_KWCASE_TYPED),
            msg("upper", ids::hv::SETTINGS_COMPL_KWCASE_UPPER),
            msg("lower", ids::hv::SETTINGS_COMPL_KWCASE_LOWER),
        ],
        // D-056: `FROM customers c JOIN orders o ON` — the table already in the query first,
        // or the one being joined.
        JOIN_ORDER => vec![
            data("existing_first", "c.id = o.customer_id"),
            data("new_first", "o.customer_id = c.id"),
        ],
        _ => return None,
    })
}

fn qualify_value(p: QualifyPolicy) -> &'static str {
    match p {
        QualifyPolicy::Always => "always",
        QualifyPolicy::OnCollisions => "on_collisions",
        QualifyPolicy::Never => "never",
    }
}

fn qualify_of(value: &str) -> QualifyPolicy {
    match value {
        "always" => QualifyPolicy::Always,
        "never" => QualifyPolicy::Never,
        _ => QualifyPolicy::OnCollisions,
    }
}

/// The stored value of completion row `key` (`None`: not a completion row).
pub(super) fn current(settings: &Settings, key: &str) -> Option<String> {
    let c = &settings.completion;
    Some(match key {
        AUTO_POPUP => on_off(c.auto_popup),
        AFTER_KEYWORD => on_off(c.after_relation_keyword),
        NAME_HEURISTICS => on_off(c.name_heuristics),
        USAGE_RANKING => on_off(c.usage_ranking),
        ALIASES => match c.aliases {
            AliasMode::Off => OFF,
            AliasMode::Plain => "plain",
            AliasMode::WithAs => "with_as",
        }
        .to_string(),
        SUGGEST_SCOPE => match c.suggest_scope {
            SuggestScope::SearchPath => "search_path",
            SuggestScope::AllSchemas => "all_schemas",
        }
        .to_string(),
        QUALIFY_DATABASE => qualify_value(c.qualify.database).to_string(),
        QUALIFY_SCHEMA => qualify_value(c.qualify.schema).to_string(),
        QUALIFY_TABLE => qualify_value(c.qualify.table).to_string(),
        KEYWORD_CASE => match c.keyword_case {
            CompletionKeywordCase::AsTyped => "as_typed",
            CompletionKeywordCase::Upper => "upper",
            CompletionKeywordCase::Lower => "lower",
        }
        .to_string(),
        JOIN_ORDER => match c.join_operand_order {
            JoinOperandOrder::ExistingFirst => "existing_first",
            JoinOperandOrder::NewFirst => "new_first",
        }
        .to_string(),
        CUSTOM_ALIASES => c.custom_aliases.to_text(),
        _ => return None,
    })
}

/// Applies `value` to completion row `key`; `false` when `key` is not one.
pub(super) fn apply(cx: &mut App, key: &str, value: &str) -> bool {
    let on = value == ON;
    match key {
        AUTO_POPUP | AFTER_KEYWORD => {
            update_settings(cx, |s| {
                if key == AUTO_POPUP {
                    s.completion.auto_popup = on;
                } else {
                    s.completion.after_relation_keyword = on;
                }
            });
            super::rows::apply_editor_settings(cx);
        }
        NAME_HEURISTICS => {
            update_settings(cx, |s| s.completion.name_heuristics = on);
        }
        USAGE_RANKING => {
            update_settings(cx, |s| s.completion.usage_ranking = on);
        }
        ALIASES => {
            let mode = match value {
                OFF => AliasMode::Off,
                "with_as" => AliasMode::WithAs,
                _ => AliasMode::Plain,
            };
            update_settings(cx, |s| s.completion.aliases = mode);
        }
        SUGGEST_SCOPE => {
            let scope = if value == "all_schemas" {
                SuggestScope::AllSchemas
            } else {
                SuggestScope::SearchPath
            };
            update_settings(cx, |s| s.completion.suggest_scope = scope);
        }
        QUALIFY_DATABASE | QUALIFY_SCHEMA | QUALIFY_TABLE => {
            let p = qualify_of(value);
            update_settings(cx, |s| match key {
                QUALIFY_DATABASE => s.completion.qualify.database = p,
                QUALIFY_SCHEMA => s.completion.qualify.schema = p,
                _ => s.completion.qualify.table = p,
            });
        }
        KEYWORD_CASE => {
            let case = match value {
                "upper" => CompletionKeywordCase::Upper,
                "lower" => CompletionKeywordCase::Lower,
                _ => CompletionKeywordCase::AsTyped,
            };
            update_settings(cx, |s| s.completion.keyword_case = case);
        }
        JOIN_ORDER => {
            let order = if value == "new_first" {
                JoinOperandOrder::NewFirst
            } else {
                JoinOperandOrder::ExistingFirst
            };
            update_settings(cx, |s| s.completion.join_operand_order = order);
        }
        _ => return false,
    }
    true
}

/// The note under "Open suggestions while typing": the shortcut that always opens them (the
/// command's title when it has none).
pub(super) fn auto_popup_note(cx: &App) -> SharedString {
    let keys = crate::shell::keymap_state::shortcut_label(cx, "editor.complete")
        .map_or_else(|| tr(cx, ids::hv::CMD_EDITOR_COMPLETE, NoArgs), Into::into);
    crate::explorer::live::text(
        cx,
        "hv-settings-compl-auto-note",
        vec![("keys", ArgValue::Text(keys.to_string()))],
    )
}

// ---- the page's controls --------------------------------------------------------------------

/// The Completion section's own controls, owned by the settings page.
pub struct CompletionControls {
    custom: Entity<TextInput>,
    /// The saved aliases the field shows, as text.
    shown: Option<String>,
    /// Why the typed text was not saved.
    error: Option<CustomAliasError>,
    _subscriptions: Vec<Subscription>,
}

impl CompletionControls {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsPage>) -> Self {
        let custom = cx.new(|cx| {
            let mut input = TextInput::new(cx, text_fn(ids::hv::SETTINGS_COMPL_CUSTOM));
            input.set_mono(true);
            input
        });
        let events = cx.subscribe(&custom, |page, _, event: &InputEvent, cx| match event {
            InputEvent::Submitted => page.completion.commit(cx),
            InputEvent::Cancelled => page.completion.restore(cx),
            InputEvent::Changed | InputEvent::CompositionChanged(_) => {}
        });
        let focus = custom.focus_handle(cx);
        // ## m4b-refresh-fix: a focus listener runs while the window draws; what it changes is
        // drawn in the next frame, asked for here.
        let blur = cx.on_focus_out(&focus, window, |page, _, window, cx| {
            page.completion.commit(cx);
            hacivat_ui::frame::request_next_frame(window, cx.weak_entity());
        });
        Self {
            custom,
            shown: None,
            error: None,
            _subscriptions: vec![events, blur],
        }
    }

    fn saved(cx: &App) -> CustomAliases {
        cx.try_global::<AppState>()
            .map(|s| s.settings.completion.custom_aliases.clone())
            .unwrap_or_default()
    }

    fn typed(&self, cx: &App) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|t| *self.custom.read(cx).value() != **t)
    }

    fn show(&mut self, text: String, cx: &mut App) {
        self.custom.update(cx, |input, cx| {
            if input.value() != text {
                input.set_value(text.clone());
                cx.notify();
            }
        });
        self.shown = Some(text);
    }

    /// Saves the typed aliases when every pair is valid; else keeps the text and says why.
    fn commit(&mut self, cx: &mut Context<SettingsPage>) {
        if !self.typed(cx) {
            return;
        }
        let text = self.custom.read(cx).value().to_string();
        match CustomAliases::parse(&text) {
            Ok(aliases) => {
                self.error = None;
                if aliases != Self::saved(cx) {
                    let a = aliases.clone();
                    update_settings(cx, move |s| s.completion.custom_aliases = a);
                }
                self.show(aliases.to_text(), cx);
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// Escape: the saved aliases again.
    fn restore(&mut self, cx: &mut Context<SettingsPage>) {
        self.error = None;
        let text = Self::saved(cx).to_text();
        self.show(text, cx);
        cx.notify();
    }

    /// Before a frame: the field follows the saved aliases unless it holds typed text.
    pub(super) fn follow(&mut self, settings: &Settings, cx: &mut App) {
        if self.typed(cx) {
            return;
        }
        let text = settings.completion.custom_aliases.to_text();
        if self.shown.as_deref() != Some(text.as_str()) {
            self.error = None;
            self.show(text, cx);
        }
    }

    /// The controls of row `key` when it is one of this section's own (not a Segmented).
    pub(super) fn control(&self, key: &str, cx: &mut Context<SettingsPage>) -> Option<AnyElement> {
        match key {
            CUSTOM_ALIASES => Some(
                // ## m5-t42 fix round 1 (I1): the column's width, at most 320 px (at 960 px a
                // fixed 320 ran past the page).
                div()
                    .debug_selector(|| "settings-compl-custom-field".to_string())
                    .w_full()
                    .max_w(px(CUSTOM_FIELD_PX))
                    .child(self.custom.clone())
                    .into_any_element(),
            ),
            CLEAR_HISTORY => {
                let label = tr(cx, ids::hv::SETTINGS_COMPL_CLEAR, NoArgs);
                Some(
                    div()
                        .debug_selector(|| "settings-compl-clear".to_string())
                        .flex_none()
                        .child(
                            Button::new("settings-compl-clear", label)
                                .on_click(|_, _, cx| ask_clear_history(cx)),
                        )
                        .into_any_element(),
                )
            }
            _ => None,
        }
    }

    /// Why the typed aliases were not saved, if they were not.
    pub(super) fn error_text(&self, cx: &App) -> Option<SharedString> {
        let live = crate::explorer::live::text;
        self.error.as_ref().map(|e| match e {
            CustomAliasError::Pair(pair) => live(
                cx,
                "hv-settings-compl-custom-error",
                vec![("pair", ArgValue::Text(pair.clone()))],
            ),
            CustomAliasError::TooMany => live(
                cx,
                "hv-settings-compl-custom-too-many",
                vec![(
                    "max",
                    ArgValue::Count(u64::try_from(CustomAliases::MAX_ENTRIES).unwrap_or(0)),
                )],
            ),
        })
    }
}

// ## m5-t42 fix round 1 (M3, ruling R-M5-90): asked first, as "Clear query history" is.
/// The question's buttons: Clear history, then Cancel, the default (Enter and Escape cancel).
const CLEAR: usize = 0;
const CANCEL: usize = 1;

/// The open question (tests read it).
struct OpenClearQuestion(WeakEntity<Dialog>);

impl Global for OpenClearQuestion {}

/// Whether the "Clear completion history" question is open.
pub fn clear_question_open(cx: &App) -> bool {
    cx.try_global::<OpenClearQuestion>()
        .is_some_and(|q| q.0.upgrade().is_some())
}

/// "Clear completion history": asks first (Cancel focused and the default, R-M5-90), then
/// clears every profile's usage counts (R-M5-15) and toasts what happened.
fn ask_clear_history(cx: &mut App) {
    if clear_question_open(cx) {
        return;
    }
    let button = |label, kind| DialogButton {
        label,
        kind,
        accesskey: None,
        english_accesskey: None,
    };
    let spec = DialogSpec {
        title: text_fn(ids::hv::SETTINGS_COMPL_CLEAR_TITLE),
        body: text_fn(ids::hv::SETTINGS_COMPL_CLEAR_BODY),
        buttons: vec![
            button(
                text_fn(ids::hv::SETTINGS_COMPL_CLEAR_BTN),
                ButtonKind::Danger,
            ),
            button(text_fn(ids::hv::CONN_DLG_CANCEL), ButtonKind::Primary),
        ],
        cancel: CANCEL,
        primary: CANCEL,
        size: DialogSize::Standard,
    };
    crate::exec_ui::in_workspace_window(cx, move |ws, window, cx| {
        let dialog = ws.update(cx, |ws, cx| ws.open_dialog(spec, window, cx));
        cx.set_global(OpenClearQuestion(dialog.downgrade()));
        // The workspace holds the layer and keeps the dialog alive until its event reached
        // every subscriber (as `history::clear`'s question).
        cx.subscribe(&dialog, |_, event: &DialogEvent, cx| {
            if *event == DialogEvent::Pressed(CLEAR) {
                clear_history(cx);
            }
        })
        .detach();
    });
}

/// Clears every profile's usage counts (R-M5-15), then a toast. ## m5-t42 fix round 1 (M2): a
/// history file found damaged (set aside, M4 RR-2) is never reported as cleared.
fn clear_history(cx: &mut App) {
    let task = crate::history::clear::clear_completion_usage(None, cx);
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let (kind, text): (ToastKind, TextFn) = match result {
                Ok(UsageCleared::Done(n)) => (
                    ToastKind::Info,
                    std::rc::Rc::new(move |cx: &App| {
                        crate::explorer::live::text(
                            cx,
                            "hv-settings-compl-cleared",
                            vec![("count", ArgValue::Count(n))],
                        )
                    }),
                ),
                Ok(UsageCleared::Damaged) => (
                    ToastKind::Error,
                    text_fn(ids::hv::SETTINGS_COMPL_CLEAR_DAMAGED),
                ),
                Err(_) => (
                    ToastKind::Error,
                    text_fn(ids::hv::SETTINGS_COMPL_CLEAR_FAILED),
                ),
            };
            ToastQueue::push(cx, Toast::new(kind, text));
            cx.refresh_windows();
        })
    })
    .detach();
}
