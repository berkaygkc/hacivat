// ## m5-t42-settings
//! The M5 rows whose choices are a Select, not a Segmented: the ones whose labels are too long
//! for a Segmented in the control column at the 960 px minimum (Turkish, the pseudo locales):
//! the three qualification rows, the alias form, the JOIN condition order, the literal case and
//! every lint rule's severity (NOTES surface 7 draws the rule table's severity as a Select).
//!
//! A row's choices, current value and apply are the Segmented rows' (`rows::choices`,
//! `rows::current_value`, `rows::apply_choice`); the Select follows the saved value before every
//! frame (a value saved elsewhere, a language switch) and its options are rebuilt when the
//! choices change (a lint rule's Hint shows only while the file holds `weak_warning`).

use std::rc::Rc;

use hacivat_settings::Settings;
use hacivat_ui::select::{Select, SelectEvent, SelectOption};
use hacivat_ui::text::TextFn;
use hacivat_ui_core::gpui_surface::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Styled as _, Subscription, div, px,
};

use super::SettingsPage;
use super::rows::{self, Choice, ChoiceLabel};
use crate::l10n_global::text_fn;

/// A Select row's width: its longest label (Turkish "Anahtar sözcükler gibi") without
/// truncation, inside the 960 px control column (## m5-t42 fix round 2: 200 px ellipsized it).
const SELECT_PX: f32 = 236.0;

/// Whether row `key`'s choices are a Select.
pub fn is_select(key: &str) -> bool {
    matches!(
        key,
        super::completion::ALIASES
            | super::completion::QUALIFY_DATABASE
            | super::completion::QUALIFY_SCHEMA
            | super::completion::QUALIFY_TABLE
            | super::completion::JOIN_ORDER
            | super::formatting::LITERAL_CASE
    ) || super::lint::rule_id(key).is_some()
}

fn options(choices: &[Choice]) -> Vec<SelectOption> {
    choices
        .iter()
        .map(|c| SelectOption {
            label: match &c.label {
                ChoiceLabel::Msg(id) => text_fn(*id),
                ChoiceLabel::Data(text) => {
                    let text = text.clone();
                    Rc::new(move |_: &App| text.clone())
                }
            },
            hint: None,
            disabled: false,
        })
        .collect()
}

/// One Select row: its select and the stored values of its options, in order.
struct SelectRow {
    key: &'static str,
    select: Entity<Select>,
    values: Vec<String>,
}

/// The Select rows of the page.
pub struct SelectRows {
    rows: Vec<SelectRow>,
    _subscriptions: Vec<Subscription>,
}

impl SelectRows {
    pub fn new(cx: &mut Context<SettingsPage>) -> Self {
        let settings = cx
            .try_global::<crate::AppState>()
            .map(|s| s.settings.clone())
            .unwrap_or_default();
        let mut rows = Vec::new();
        let mut subs = Vec::new();
        for row in super::settings_rows() {
            let key = row.key;
            if !is_select(key) {
                continue;
            }
            let choices = rows::choices(cx, key);
            let values: Vec<String> = choices.iter().map(|c| c.value.clone()).collect();
            let current = rows::current_value(&settings, key);
            let selected = values.iter().position(|v| *v == current).unwrap_or(0);
            let title: TextFn = Rc::new(move |cx: &App| {
                rows::row_title_text(cx, key).unwrap_or_else(|| SharedString::new_static(key))
            });
            let select = cx.new(|cx| {
                let mut s = Select::new(options(&choices), selected, cx);
                s.set_label(title);
                s
            });
            subs.push(
                cx.subscribe(&select, move |page, _, event: &SelectEvent, cx| {
                    let SelectEvent::Changed(i) = *event;
                    let value = page
                        .selects
                        .rows
                        .iter()
                        .find(|r| r.key == key)
                        .and_then(|r| r.values.get(i).cloned());
                    if let Some(value) = value {
                        rows::apply_choice(cx, key, &value);
                        cx.notify();
                    }
                }),
            );
            rows.push(SelectRow {
                key,
                select,
                values,
            });
        }
        Self {
            rows,
            _subscriptions: subs,
        }
    }

    /// Before a frame: every Select shows the saved value; its options follow its choices.
    pub(super) fn follow(&mut self, settings: &Settings, cx: &mut App) {
        for row in &mut self.rows {
            let choices = rows::choices(cx, row.key);
            let values: Vec<String> = choices.iter().map(|c| c.value.clone()).collect();
            if values != row.values {
                row.select
                    .update(cx, |s, cx| s.set_options(options(&choices), cx));
                row.values = values;
            }
            let current = rows::current_value(settings, row.key);
            if let Some(i) = row.values.iter().position(|v| *v == current)
                && row.select.read(cx).selected() != i
            {
                row.select.update(cx, |s, cx| s.set_selected(i, cx));
            }
        }
    }

    /// The Select of row `key`, when it is a Select row.
    pub(super) fn control(&self, key: &str) -> Option<AnyElement> {
        let row = self.rows.iter().find(|r| r.key == key)?;
        let name = format!("settings-select-{key}");
        Some(
            div()
                .debug_selector(move || name.clone())
                .flex_none()
                .w(px(SELECT_PX))
                .child(row.select.clone())
                .into_any_element(),
        )
    }

    /// The label row `key`'s Select shows (tests read it).
    pub fn shown(&self, key: &str, cx: &App) -> Option<SharedString> {
        let row = self.rows.iter().find(|r| r.key == key)?;
        let s = row.select.read(cx);
        s.options().get(s.selected()).map(|o| (o.label)(cx))
    }
}
