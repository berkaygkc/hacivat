//! Popup menus. Named `PopupMenu` so it never collides with GPUI's application `Menu` (F22).
//!
//! A [`PopupMenu`] is a view the host (Task 13's `Layers`) places over the window. It takes
//! focus, navigates with arrows, Home and End, chooses with Enter or a click, dismisses with
//! Escape or a click outside, and on Windows and Linux chooses by access key. Labels and keys
//! are [`TextFn`]/[`KeyFn`] closures re-read on every render (F16).
//!
//! M2a: a menu can carry a check column (a `blue` check on the [`MenuItemSpec::checked`] row)
//! and per-row `text-2` hints, and a [`Select`](crate::select::Select) embeds one with
//! [`PopupMenu::embedded`] inside its own `deferred(anchored())` instead of a workspace layer
//! (P34), so both share this row anatomy.
//!
//! M2b (Task 24, T20 review M1b): a menu can show a title row (12 px `text-2`, padding 4/10,
//! not selectable; the mock's `.menu .mh`), and an item can draw its label in Fragment Mono
//! 11.5 (`mono`: host aliases, paths).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use hacivat_ui_core::gpui_surface::Entity;
use hacivat_ui_core::gpui_surface::{
    AnyElement, App, AppContext, Bounds, Context, ElementId, EventEmitter, FocusHandle, Focusable,
    Global, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels,
    Point, Render, Role, ScrollEvent, SharedString, StatefulInteractiveElement, Styled, Window,
    accesskit, div, px,
};
// ## xtb-t3-submenu
use hacivat_ui_core::gpui_surface::{
    MouseDownEvent, Subscription, Task, anchored, deferred, point,
};
use hacivat_ui_core::theme::{Theme, popover_surface};

use crate::accesskey::{AccessKey, AccessKeyAssigner, AccessKeyLocale, typed_matches};
use crate::button::key_label_from;
use crate::icon::{Icon, IconName, IconSize};
use crate::popover::{A11yDecl, A11yNode, Declare};
use crate::text::{KeyFn, Label, TextFn, TextRegistry, TextSource};

/// Minimum width of the menu surface.
pub const MENU_MIN_WIDTH_PX: f32 = 200.0;
/// Height of one row.
pub const MENU_ROW_PX: f32 = 24.0;
// ## m3a-f2-visual (named exception)
/// The key-hint footer: 24 px, plus the 4 px it keeps from the last row.
pub const MENU_FOOTER_PX: f32 = 28.0;

#[derive(Clone)]
pub struct MenuItemSpec {
    pub label: TextFn,
    /// The shortcut, generated from the keymap (`TextSource::Shortcut`).
    pub keys: Option<TextFn>,
    pub accesskey: Option<KeyFn>,
    pub disabled: bool,
    /// The machine action ID reported in [`PopupMenuEvent::Chosen`].
    pub action: SharedString,
    /// A separator line instead of an item (every other field is ignored).
    pub separator: bool,
    /// Shows the check in the menu's check column (a [`Select`](crate::select::Select)'s current
    /// option). A menu with any checked row draws the column on every row.
    pub checked: bool,
    /// A dimmer second text after the label (`text-2`).
    pub hint: Option<TextFn>,
    // ## m2a-t21-shots
    /// A destructive item (NOTES §8: "Delete… in red"): its label is drawn in `red` while it is
    /// enabled. Off by default.
    pub danger: bool,
    // ## m2b-t24-shots
    /// The label in Fragment Mono 11.5, as data (a host alias or a path). Off by default.
    pub mono: bool,
    /// Where the hint's text comes from: Fluent (default) or data (a resolved address).
    pub hint_source: TextSource,
    // ## m3b-t26-prod-unlock (named exception: the T22 review m12 carry)
    /// An informational note (the mock's `.mnote`: 12 px `text-2`), never selectable: not a
    /// disabled command, so the Raised Ink Rule's `text-2` applies, never disabled `text-3`.
    pub note: bool,
    // ## m3b-t29-shots (named exception; T29 review I1)
    /// An inert sentence that wraps inside the menu's width (the chooser's explanations,
    /// NOTES M3b ruling 19: "on its own wrapping line"): the row grows to its lines.
    pub wraps: bool,
    // ## m4-t33b-carries (named exception; T25 carry: the toolbar overflow's check marks)
    /// An on/off row (a toolbar checkbox moved into ⋯): its check shows its state, it is a
    /// menu checkbox to assistive technology, and the highlight never starts on it.
    pub toggle: bool,
    // ## xtb-t3-submenu
    /// The rows of the submenu this row opens (a "New ▸" row); `None` for a plain row.
    pub submenu: Option<Rc<Vec<MenuItemSpec>>>,
}

impl MenuItemSpec {
    pub fn new(label: TextFn, action: impl Into<SharedString>) -> Self {
        Self {
            label,
            keys: None,
            accesskey: None,
            disabled: false,
            action: action.into(),
            separator: false,
            checked: false,
            hint: None,
            danger: false,
            mono: false,
            hint_source: TextSource::Fluent,
            // ## m3b-t26-prod-unlock
            note: false,
            // ## m3b-t29-shots
            wraps: false,
            toggle: false,
            submenu: None,
        }
    }

    // ## xtb-t3-submenu
    /// A row that opens `items` as a submenu beside it (→, Enter, Space, a click or the
    /// pointer); it runs nothing itself, and it is disabled when no row of `items` can be
    /// chosen.
    pub fn submenu(label: TextFn, items: Vec<MenuItemSpec>) -> Self {
        let disabled = !items.iter().any(MenuItemSpec::selectable);
        // ## xtb-fr1 (m6): a disabled submenu row says why (its first row's reason).
        let hint = disabled
            .then(|| items.iter().find_map(|i| i.hint.clone()))
            .flatten();
        Self {
            submenu: Some(Rc::new(items)),
            hint,
            ..Self::new(label, "").disabled(disabled)
        }
    }

    pub fn separator() -> Self {
        Self {
            label: std::rc::Rc::new(|_| SharedString::default()),
            keys: None,
            accesskey: None,
            disabled: true,
            action: SharedString::default(),
            separator: true,
            checked: false,
            hint: None,
            danger: false,
            mono: false,
            hint_source: TextSource::Fluent,
            // ## m3b-t26-prod-unlock
            note: false,
            // ## m3b-t29-shots
            wraps: false,
            toggle: false,
            submenu: None,
        }
    }

    pub fn keys(mut self, keys: TextFn) -> Self {
        self.keys = Some(keys);
        self
    }

    pub fn accesskey(mut self, key: KeyFn) -> Self {
        self.accesskey = Some(key);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    // ## m4-t33b-carries (named exception)
    /// An on/off row, `on` or off ([`MenuItemSpec::toggle`]).
    pub fn toggle(mut self, on: bool) -> Self {
        self.checked = on;
        self.toggle = true;
        self
    }

    pub fn hint(mut self, hint: TextFn) -> Self {
        self.hint = Some(hint);
        self
    }

    // ## m2b-t24-shots
    /// Draws the label in Fragment Mono 11.5, as data (`TextSource::Data`).
    pub fn mono(mut self, mono: bool) -> Self {
        self.mono = mono;
        self
    }

    /// Marks the hint's text as data (or Fluent, the default).
    pub fn hint_source(mut self, source: TextSource) -> Self {
        self.hint_source = source;
        self
    }

    // ## m3b-t26-prod-unlock (named exception: the T22 review m12 carry)
    /// Makes the row an informational note: 12 px `text-2` (the Raised Ink Rule), never
    /// selectable, never chosen.
    // ## m3b-t29-shots (named exception; T29 review I1)
    /// A sentence that wraps inside the menu (never actionable, as a note).
    pub fn wraps(mut self, wraps: bool) -> Self {
        self.wraps = wraps;
        self.disabled |= wraps;
        self
    }

    pub fn note(mut self, note: bool) -> Self {
        self.note = note;
        // Never actionable: every path that skips a disabled row skips a note.
        self.disabled |= note;
        self
    }

    // ## m2a-t21-shots
    /// Marks a destructive item (its label is `red` while enabled).
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    /// The label's ink: `text-disabled` when disabled, `red` for an enabled destructive item, else
    /// `text`.
    pub fn label_ink(
        &self,
        c: &hacivat_ui_core::theme::Colors,
    ) -> hacivat_ui_core::gpui_surface::Hsla {
        // ## m3b-t26-prod-unlock (named exception): a note is text, not a disabled command.
        if self.note {
            c.text_2
        } else if self.disabled {
            // ## m3c-t41 (M3c-38): the disabled ink, never remapped on the raised menu.
            c.text_disabled
        } else if self.danger {
            c.red
        } else {
            c.text
        }
        .to_hsla()
    }

    fn selectable(&self) -> bool {
        // ## m3b-t26-prod-unlock (named exception): a note is never selectable.
        !self.separator && !self.disabled && !self.note
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PopupMenuEvent {
    /// The user chose the item with this action ID.
    Chosen(SharedString),
    Dismissed,
}

pub struct PopupMenu {
    /// The top left in window coordinates; `None` for an embedded menu, which its host places
    /// (`deferred(anchored())`).
    anchor: Option<Point<Pixels>>,
    min_width: Pixels,
    // ## m3a-t35-shots (named exception): at most this wide (the chooser's 460 px, NOTES
    // surface 4); a row's data hint ellipsizes to fit.
    max_width: Option<Pixels>,
    items: Vec<MenuItemSpec>,
    selected: Option<usize>,
    focus: FocusHandle,
    label: Option<TextFn>,
    // ## m2b-t24-shots
    /// The visible title row, when set.
    title: Option<TextFn>,
    access_keys: bool,
    // ## m3a-f2-visual (named exception): the statement chooser's anatomy (NOTES surface 4).
    /// The highlighted row takes `blue-tint-strong` and its hint goes to `text`.
    active_tint: bool,
    /// A 24 px key-hint footer on `head`: `(chord, Fluent ID)` pairs.
    key_hints: Vec<(&'static str, &'static str)>,
    // ## m3a-f5-demo (follow-up; review m-2): a menu taller than the room the window gives it
    // shows a window of whole rows (separators included) above the status bar, from item
    // `first`; the keys and the wheel move it a row at a time.
    first: usize,
    /// Wheel travel not yet turned into rows.
    wheel: f32,
    // ## xtb-t3-submenu
    /// The open submenu.
    child: Option<ChildMenu>,
    /// This menu is a submenu: ← closes it (as Escape does).
    is_child: bool,
    /// Where each drawn row was last painted (window coordinates), by item index.
    row_bounds: RowBounds,
    // ## xtb-fr1 (I4): the pointer's pending opening of a submenu row, and the pending close
    // of an open submenu after the pointer left its row.
    hover_open: Option<(usize, Task<()>)>,
    close_later: Option<Task<()>>,
}

// ## xtb-t3-submenu
/// Where each drawn row of a menu was last painted, by item index.
type RowBounds = Rc<RefCell<Vec<(usize, Bounds<Pixels>)>>>;

/// An open submenu: the row it belongs to, the menu, where it was placed (its side is decided
/// once, when it opens: the Still Focus Rule) and where it was last drawn.
struct ChildMenu {
    row: usize,
    menu: Entity<PopupMenu>,
    /// The row's bounds when it opened (the submenu sits beside it).
    row_at: Bounds<Pixels>,
    /// Its side, decided once from its measured width (`None` until its first frame, drawn
    /// unseen).
    left: Option<bool>,
    /// It has the focus (opened by the keyboard or a click, not the pointer's rest).
    focused: bool,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    _events: Subscription,
}

impl EventEmitter<PopupMenuEvent> for PopupMenu {}

impl Focusable for PopupMenu {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PopupMenu {
    /// Opens at `anchor` (the menu's top left, in window coordinates) and takes the focus.
    pub fn new(
        anchor: Point<Pixels>,
        items: Vec<MenuItemSpec>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<PopupMenu> {
        Self::build(Some(anchor), items, window, cx)
    }

    /// A menu its host positions (a `Select`'s `deferred(anchored())`, P34); takes the focus.
    pub fn embedded(
        items: Vec<MenuItemSpec>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<PopupMenu> {
        Self::build(None, items, window, cx)
    }

    fn build(
        anchor: Option<Point<Pixels>>,
        items: Vec<MenuItemSpec>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<PopupMenu> {
        Self::build_with(anchor, items, true, window, cx)
    }

    // ## xtb-fr1 (I4): a submenu opened by the pointer does not take the focus.
    fn build_with(
        anchor: Option<Point<Pixels>>,
        items: Vec<MenuItemSpec>,
        take_focus: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<PopupMenu> {
        cx.new(|cx| {
            let focus = cx.focus_handle();
            if take_focus {
                window.focus(&focus, cx);
            }
            // The highlight starts on the checked row (a Select's current option).
            // ## m4b-explorer-2 (item 3): only in a menu the keyboard opened
            // (Shift+F10, a chord, Enter on a button). One the pointer opened (a right click,
            // a click on a button, the pointer's rest on a submenu row) highlights nothing
            // until the pointer moves over a row or an arrow key is pressed: the row under a
            // right click's pointer is not a choice yet.
            let selected = window
                .last_input_was_keyboard()
                .then(|| Self::start_row(&items))
                .flatten();
            PopupMenu {
                anchor,
                min_width: px(MENU_MIN_WIDTH_PX),
                max_width: None,
                selected,
                items,
                focus,
                label: None,
                title: None,
                access_keys: !cfg!(target_os = "macos"),
                // ## m3c-t41 (M3c-36): every menu's active row takes the selection tint.
                active_tint: true,
                key_hints: Vec::new(),
                first: 0,
                wheel: 0.0,
                child: None,
                is_child: false,
                row_bounds: Rc::default(),
                hover_open: None,
                close_later: None,
            }
        })
    }

    // ## m4b-explorer-2 (item 3)
    /// The row a keyboard-opened menu highlights first: the checked row (a Select's current
    /// option), else the first row that can be chosen.
    fn start_row(items: &[MenuItemSpec]) -> Option<usize> {
        items
            .iter()
            .position(|i| i.checked && !i.toggle && i.selectable())
            .or_else(|| items.iter().position(MenuItemSpec::selectable))
    }

    // ## xtb-t3-submenu; ## xtb-fr1 (I4, m5)

    /// The open submenu, if any (tests).
    pub fn child_menu(&self) -> Option<Entity<PopupMenu>> {
        self.child.as_ref().map(|c| c.menu.clone())
    }

    /// Whether the open submenu sits on this menu's left; `None` until its side is decided
    /// (from its measured width, on its first frame; it never changes after).
    pub fn child_on_left(&self) -> Option<bool> {
        self.child.as_ref().and_then(|c| c.left)
    }

    /// The menu's rows (tests).
    pub fn items(&self) -> &[MenuItemSpec] {
        &self.items
    }

    /// Opens row `row`'s submenu beside the row (nothing for a row without one, a disabled
    /// one, or a row not drawn yet). With `focus` the submenu takes the focus (→, Enter, Space,
    /// a click); the pointer's opening leaves it with this menu. A submenu already open for the
    /// row stays (and takes the focus when asked).
    pub fn open_child(
        &mut self,
        row: usize,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hover_open = None;
        let Some(items) = self
            .items
            .get(row)
            .filter(|i| i.selectable())
            .and_then(|i| i.submenu.clone())
        else {
            return;
        };
        if let Some(child) = self.child.as_mut().filter(|c| c.row == row) {
            self.close_later = None;
            if focus && !child.focused {
                child.focused = true;
                // ## m4b-explorer-2 (item 3): → into a submenu the pointer opened highlights
                // its first row, as a keyboard-opened one starts.
                let keyboard = window.last_input_was_keyboard();
                let handle = child.menu.update(cx, |m, cx| {
                    if keyboard && m.selected.is_none() {
                        m.selected = Self::start_row(&m.items);
                        cx.notify();
                    }
                    m.focus.clone()
                });
                window.focus(&handle, cx);
                cx.notify();
            }
            return;
        }
        // m5: never placed before its row is: the row's own bounds anchor it.
        let Some(row_at) = self
            .row_bounds
            .borrow()
            .iter()
            .find(|(i, _)| *i == row)
            .map(|(_, b)| *b)
        else {
            return;
        };
        self.close_child(false, window, cx);
        self.selected = Some(row);
        let menu = PopupMenu::build_with(None, (*items).clone(), focus, window, cx);
        menu.update(cx, |m, _| m.is_child = true);
        let events = cx.subscribe_in(
            &menu,
            window,
            |this, _, event: &PopupMenuEvent, window, cx| match event {
                PopupMenuEvent::Chosen(action) => {
                    let action = action.clone();
                    this.close_child(false, window, cx);
                    cx.emit(PopupMenuEvent::Chosen(action));
                }
                PopupMenuEvent::Dismissed => this.close_child(true, window, cx),
            },
        );
        self.child = Some(ChildMenu {
            row,
            menu,
            row_at,
            left: None,
            focused: focus,
            bounds: Rc::default(),
            _events: events,
        });
        cx.notify();
    }

    /// Closes the open submenu; with `refocus` (or when it had the focus) the focus returns to
    /// this menu, whose highlight stays on the submenu's row.
    fn close_child(&mut self, refocus: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_later = None;
        let Some(child) = self.child.take() else {
            return;
        };
        let had_focus = child.focused;
        // Dropped once this update is done: the event in flight still reaches its subscribers.
        cx.defer(move |_| drop(child));
        if refocus || had_focus {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// How long the pointer rests on a submenu row before it opens.
    pub const HOVER_OPEN: std::time::Duration = std::time::Duration::from_millis(150);
    /// How long an open submenu waits, once the pointer left its row for another, before it
    /// closes: a diagonal move into the submenu crosses the rows below in that time.
    pub const HOVER_CLOSE: std::time::Duration = std::time::Duration::from_millis(300);

    /// The pointer moved over row `row`: a submenu row opens its submenu after
    /// [`Self::HOVER_OPEN`]; another row closes an open submenu after [`Self::HOVER_CLOSE`]
    /// unless the pointer reaches it first.
    fn hovered(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let opens = self.items.get(row).is_some_and(|i| i.submenu.is_some());
        if self.child.as_ref().is_some_and(|c| c.row == row) {
            self.close_later = None;
            // ## xtb-fr2 (I1): back on the open submenu's row, a pending opening of another
            // row (crossed on the way) is dropped.
            self.hover_open = None;
            return;
        }
        if opens {
            if self.hover_open.as_ref().is_some_and(|(r, _)| *r == row) {
                return;
            }
            let task = cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(Self::HOVER_OPEN).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.hover_open = None;
                    // ## xtb-fr2 (I1): only while the pointer still rests on the row, and not
                    // on the open submenu (a diagonal move into it crossed this row).
                    let pointer = window.mouse_position();
                    let on_row = this
                        .row_bounds
                        .borrow()
                        .iter()
                        .any(|(i, b)| *i == row && b.contains(&pointer));
                    let in_child = this
                        .child
                        .as_ref()
                        .and_then(|c| c.bounds.get())
                        .is_some_and(|b| b.contains(&pointer));
                    if on_row && !in_child {
                        this.open_child(row, false, window, cx);
                    }
                });
            });
            self.hover_open = Some((row, task));
        } else {
            self.hover_open = None;
        }
        if self.child.is_some() && self.close_later.is_none() {
            let task = cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(Self::HOVER_CLOSE).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.close_later = None;
                    // The pointer reached the submenu (a diagonal move), or came back to its
                    // row: it stays.
                    let pointer = window.mouse_position();
                    let stays = this.child.as_ref().is_some_and(|c| {
                        this.selected == Some(c.row)
                            || c.bounds.get().is_some_and(|b| b.contains(&pointer))
                    });
                    if stays {
                        if let Some(row) = this.child.as_ref().map(|c| c.row) {
                            this.selected = Some(row);
                            cx.notify();
                        }
                    } else {
                        this.close_child(false, window, cx);
                    }
                });
            });
            self.close_later = Some(task);
        }
    }

    /// Widens the menu to at least `width` (never under [`MENU_MIN_WIDTH_PX`]).
    pub fn set_min_width(&mut self, width: Pixels) {
        self.min_width = width.max(px(MENU_MIN_WIDTH_PX));
    }

    // ## m3a-t35-shots (named exception)
    /// Keeps the menu at most `width` wide (never under its minimum width, whichever is set
    /// last: the two are resolved when the menu draws); a row's hint ellipsizes to fit, its
    /// label never. Fix round 1 (M7).
    pub fn set_max_width(&mut self, width: Pixels) {
        self.max_width = Some(width);
    }

    /// Names the menu for assistive technology.
    pub fn label(&mut self, label: TextFn) {
        self.label = Some(label);
    }

    // ## m2b-t24-shots
    /// Shows `title` as the menu's first row (12 px `text-2`, not selectable). It also names
    /// the menu for assistive technology unless [`PopupMenu::label`] does.
    pub fn title(&mut self, title: TextFn) {
        self.title = Some(title);
    }

    // ## m3a-f2-visual (named exception)
    /// The highlighted row reads as a selection, not a hover: `blue-tint-strong`, its hint in
    /// `text` (the chooser: Enter runs that row; NOTES ruling 18).
    pub fn set_active_tint(&mut self, on: bool) {
        self.active_tint = on;
    }

    // ## m3a-f2-visual (named exception)
    /// A 24 px footer on `head` listing the menu's keys: each a chord (drawn for the platform,
    /// as the palette's footer) and its Fluent ID, such as `("enter", "hui-palette-hint-run")`.
    pub fn set_key_hints(&mut self, hints: Vec<(&'static str, &'static str)>) {
        self.key_hints = hints;
    }

    /// Whether access keys are shown and accepted (default: Windows and Linux).
    pub fn set_access_keys(&mut self, on: bool) {
        self.access_keys = on;
    }

    /// The highlighted row.
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    // ## m3a-t33-exec-ui (named exception): the statement chooser opens on Run's preselected
    // candidate, which is not always the checked (remembered) row.
    /// Highlights row `index` when it can be chosen (else nothing changes).
    pub fn select(&mut self, index: usize) {
        if self.items.get(index).is_some_and(MenuItemSpec::selectable) {
            self.selected = Some(index);
        }
    }

    // ## m3b-t24-exec-ui (named exception): the chooser's "Run as one" row is never
    // preselected (R-M3-60, NOTES surface 9): Enter does nothing until ↓ highlights it.
    /// Highlights no row: Enter chooses nothing until an arrow key or the pointer highlights
    /// one.
    pub fn clear_selection(&mut self) {
        self.selected = None;
    }

    fn step(&mut self, forward: bool) {
        let n = self.items.len();
        if n == 0 {
            return;
        }
        // ## m4b-explorer-2 (item 3): from no highlight (a menu the pointer opened), an arrow
        // starts where the keyboard would have: on the checked row, if any.
        if self.selected.is_none()
            && let Some(checked) = self
                .items
                .iter()
                .position(|i| i.checked && !i.toggle && i.selectable())
        {
            self.selected = Some(checked);
            return;
        }
        let start = self.selected.unwrap_or(if forward { n - 1 } else { 0 });
        for k in 1..=n {
            let i = if forward {
                (start + k) % n
            } else {
                (start + n - k) % n
            };
            if self.items[i].selectable() {
                self.selected = Some(i);
                return;
            }
        }
    }

    fn edge(&mut self, last: bool) {
        let mut rows = (0..self.items.len()).filter(|&i| self.items[i].selectable());
        self.selected = if last { rows.next_back() } else { rows.next() };
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(index).filter(|i| i.selectable()) else {
            return;
        };
        // ## xtb-t3-submenu: a submenu row opens its submenu instead.
        if item.submenu.is_some() {
            self.open_child(index, true, window, cx);
            return;
        }
        cx.emit(PopupMenuEvent::Chosen(item.action.clone()));
    }

    /// The access key of each row: explicit keys from the catalog, then the first free letter.
    fn access_key_of_rows(&self, cx: &App) -> Vec<AccessKey> {
        let labels: Vec<(SharedString, Option<char>)> = self
            .items
            .iter()
            .map(|i| ((i.label)(cx), i.accesskey.as_ref().and_then(|k| k(cx))))
            .collect();
        let rows: Vec<(&str, Option<char>, Option<char>)> = labels
            .iter()
            .zip(&self.items)
            .map(|((label, key), item)| {
                if item.separator || item.disabled {
                    ("", None, None)
                } else {
                    (label.as_ref(), *key, None)
                }
            })
            .collect();
        AccessKeyAssigner::assign(&rows)
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // ## xtb-t3-submenu: while a submenu has the focus the keys are its own.
        // ## xtb-fr1 (I4): one the pointer opened leaves them with this menu.
        if self.child.as_ref().is_some_and(|c| c.focused) {
            return;
        }
        let stroke = &event.keystroke;
        let on_submenu = self
            .selected
            .and_then(|i| self.items.get(i))
            .is_some_and(|i| i.submenu.is_some());
        let moves = matches!(stroke.key.as_str(), "down" | "up" | "home" | "end");
        if moves {
            // The highlight leaves the row: its submenu (opened by the pointer) closes.
            self.hover_open = None;
            self.close_child(false, window, cx);
        }
        match stroke.key.as_str() {
            "down" => self.step(true),
            "up" => self.step(false),
            "home" => self.edge(false),
            "end" => self.edge(true),
            "enter" => {
                if let Some(i) = self.selected {
                    self.choose(i, window, cx);
                }
            }
            // ## xtb-t3-submenu: → and Space open the highlighted row's submenu; ← in a
            // submenu closes it (its parent's highlight stays on its row).
            "right" | "space" if on_submenu => {
                if let Some(i) = self.selected {
                    self.open_child(i, true, window, cx);
                }
            }
            "left" if self.is_child => cx.emit(PopupMenuEvent::Dismissed),
            "escape" => cx.emit(PopupMenuEvent::Dismissed),
            _ if self.access_keys && !stroke.modifiers.control && !stroke.modifiers.platform => {
                let Some(typed) = stroke
                    .key
                    .chars()
                    .next()
                    .filter(|_| stroke.key.chars().count() == 1)
                else {
                    return;
                };
                let turkic = AccessKeyLocale::turkic(cx);
                let keys = self.access_key_of_rows(cx);
                let label_char = |i: usize, key: &AccessKey, cx: &App| match key {
                    AccessKey::InLabel(at) => (self.items[i].label)(cx)[*at..].chars().next(),
                    AccessKey::Suffix(c) => Some(*c),
                    AccessKey::None => None,
                };
                let hit = keys
                    .iter()
                    .enumerate()
                    .find(|(i, k)| {
                        label_char(*i, k, cx).is_some_and(|c| typed_matches(c, typed, turkic))
                    })
                    .map(|(i, _)| i);
                if let Some(i) = hit {
                    self.choose(i, window, cx);
                }
            }
            _ => return,
        }
        // (A scrolling menu brings the highlighted row into its window when it draws.)
        cx.notify();
        cx.stop_propagation();
    }

    // ## m3a-f5-demo (follow-up)
    /// The height of `item` in the rows column: a row, or a separator with its margins.
    fn entry_height(item: &MenuItemSpec, xs: f32) -> f32 {
        if item.separator {
            1.0 + 2.0 * xs
        } else if item.wraps {
            // ## m3b-t29-shots: a wrapping sentence is budgeted two lines (its height is known
            // only once laid out; check (m) sees a menu that runs past its room).
            2.0 * MENU_ROW_PX
        } else {
            MENU_ROW_PX
        }
    }

    // ## m3a-f5-demo (review m-2)
    /// The end of the window of whole entries from `first` that fits in `room`.
    fn window_end(entries: &[f32], first: usize, room: f32) -> usize {
        let mut used = 0.0;
        let mut end = first;
        while end < entries.len() && used + entries[end] <= room {
            used += entries[end];
            end += 1;
        }
        end.max((first + 1).min(entries.len()))
    }

    /// The window of a scrolling menu: from `self.first`, clamped so the last item can be the
    /// last shown and moved so the highlighted row is in it.
    fn rows_window(&mut self, entries: &[f32], room: f32) -> std::ops::Range<usize> {
        let n = entries.len();
        // The last first item whose window reaches the end.
        let mut last_first = n.saturating_sub(1);
        while last_first > 0 && Self::window_end(entries, last_first - 1, room) == n {
            last_first -= 1;
        }
        let mut first = self.first.min(last_first);
        if let Some(sel) = self.selected {
            if sel < first {
                first = sel;
            }
            while Self::window_end(entries, first, room) <= sel && first < sel {
                first += 1;
            }
        }
        self.first = first;
        first..Self::window_end(entries, first, room)
    }

    /// The wheel over a scrolling menu: a row per row's height of travel.
    fn on_wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        self.wheel += f32::from(event.delta.pixel_delta(px(MENU_ROW_PX)).y);
        let mut moved = false;
        while self.wheel <= -MENU_ROW_PX {
            self.wheel += MENU_ROW_PX;
            self.first += 1;
            moved = true;
        }
        while self.wheel >= MENU_ROW_PX {
            self.wheel -= MENU_ROW_PX;
            self.first = self.first.saturating_sub(1);
            moved = true;
        }
        if moved {
            // The wheel moves the window, not the highlight: a highlight left outside it is
            // dropped rather than pulling the window back.
            self.selected = None;
            cx.notify();
        }
        cx.stop_propagation();
    }
}

// ## m3a-f5-demo (follow-up): where the last anchored menu drew, for the frame checks.

/// What the last anchored menu drew, recorded while the [`TextRegistry`] is enabled (tests
/// and the shots): its rows' column, each drawn row's item index and bounds (a scrolling menu
/// draws only its window), the window's height and the status bar's.
#[derive(Debug, Clone, Default)]
pub struct MenuLayout {
    pub viewport: Option<Bounds<Pixels>>,
    pub rows: Vec<(usize, Bounds<Pixels>)>,
    pub window_height: f32,
    pub statusbar_height: f32,
    // ## m3b-ci (controller fix)
    /// The window's width: a row must end inside it.
    pub window_width: f32,
}

impl Global for MenuLayout {}

impl MenuLayout {
    /// What is wrong with the last anchored menu: a row shown only in part (cut at its
    /// column's edge), or one drawn over the status bar or past the window's bottom, or
    /// (## m3b-ci) past the window's left or right side.
    pub fn violations(cx: &App) -> Vec<String> {
        let Some(layout) = cx.try_global::<MenuLayout>() else {
            return Vec::new();
        };
        let slack = 0.5;
        let floor = layout.window_height - layout.statusbar_height;
        let mut out = Vec::new();
        for (i, row) in &layout.rows {
            let (top, bottom) = (f32::from(row.top()), f32::from(row.bottom()));
            if let Some(v) = layout.viewport {
                let (vt, vb) = (f32::from(v.top()), f32::from(v.bottom()));
                if top < vt - slack || bottom > vb + slack {
                    out.push(format!(
                        "menu row {i} is cut at its column ({top}..{bottom})"
                    ));
                }
            }
            if bottom > floor + slack {
                out.push(format!(
                    "menu row {i} reaches the status bar or the window's bottom \
                     ({bottom} > {floor})"
                ));
            }
            // ## m3b-ci (controller fix): nothing clips a row at the window's sides but the
            // window itself, so its hint would be cut there (CI run 44051024805, Linux).
            let (left, right) = (f32::from(row.left()), f32::from(row.right()));
            if layout.window_width > 0.0 && (left < -slack || right > layout.window_width + slack) {
                out.push(format!(
                    "menu row {i} runs past the window's side ({left}..{right} in {})",
                    layout.window_width
                ));
            }
        }
        out
    }
}

/// Records the rows of the anchored menu just prepainted (`viewport`: its rows' column).
fn note_menu_rows(
    cx: &mut App,
    window: &Window,
    statusbar: f32,
    viewport: Option<Bounds<Pixels>>,
    rows: Vec<(usize, Bounds<Pixels>)>,
) {
    if !cx.try_global::<TextRegistry>().is_some_and(|r| r.enabled) {
        return;
    }
    cx.set_global(MenuLayout {
        viewport,
        rows,
        window_height: f32::from(window.viewport_size().height),
        statusbar_height: statusbar,
        window_width: f32::from(window.viewport_size().width),
    });
}

// ## m3c-shotfix F1 (fix round 1)
/// The widest an anchored menu may be in a window `width` wide: the window less `margin` on
/// each side.
pub fn window_room(width: Pixels, margin: f32) -> Pixels {
    (width - px(2.0 * margin)).max(px(0.0))
}

impl Render for PopupMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::get(cx);
        let t = theme.tokens;
        let c = &t.colors;
        let keys = if self.access_keys {
            self.access_key_of_rows(cx)
        } else {
            vec![AccessKey::None; self.items.len()]
        };

        // Keep the menu inside the window: flip to the other side of the anchor when it would
        // overflow. An embedded menu is placed by its host's `anchored()`.
        // ## m3a-f5-demo (follow-up): the room ends above the status bar. A menu that fits on
        // neither side of its anchor but fits the room moves up until it does (review m-3); one
        // taller than the room stays under its anchor and shows a window of whole rows.
        let entries: Vec<f32> = self
            .items
            .iter()
            .map(|item| Self::entry_height(item, t.spacing.xs))
            .collect();
        let rows_height: f32 = entries.iter().sum();
        let mut room: Option<f32> = None;
        let position = self.anchor.map(|anchor| {
            let viewport = window.viewport_size();
            let chrome = 2.0 * t.spacing.xs
                + 2.0
                // ## m2b-t24-shots: the title row.
                + if self.title.is_some() {
                    t.type_ramp.caption.line_height + 2.0 * t.spacing.xs
                } else {
                    0.0
                }
                // ## m3a-f2-visual: the key-hint footer.
                + if self.key_hints.is_empty() {
                    0.0
                } else {
                    MENU_FOOTER_PX
                };
            let height = chrome + rows_height;
            let floor = f32::from(viewport.height) - t.spacing.statusbar_height - t.spacing.xs;
            let left = if anchor.x + self.min_width > viewport.width {
                (viewport.width - self.min_width).max(px(0.0))
            } else {
                anchor.x
            };
            let below = f32::from(anchor.y) + height <= floor;
            let above = f32::from(anchor.y) - height >= 0.0;
            let top = if below {
                anchor.y
            } else if above {
                anchor.y - px(height)
            } else if height <= floor {
                px((floor - height).max(0.0))
            } else {
                room = Some((floor - f32::from(anchor.y) - chrome).max(MENU_ROW_PX));
                anchor.y
            };
            (left, top)
        });
        let shown = match room {
            Some(room) => self.rows_window(&entries, room),
            None => 0..self.items.len(),
        };
        // ## m4-t33b-carries: an on/off row keeps the column even while it is off.
        let check_column = self
            .items
            .iter()
            .any(|i| (i.checked || i.toggle) && !i.separator);
        // A Select's options (a checked row that is not an on/off one) are radio items.
        let radio = self
            .items
            .iter()
            .any(|i| i.checked && !i.toggle && !i.separator);

        let rows: Vec<AnyElement> = self
            .items
            .iter()
            .enumerate()
            .filter(|(i, _)| shown.contains(i))
            .map(|(i, item)| {
                if item.separator {
                    return div()
                        .h(px(1.0))
                        .flex_none()
                        .my(px(t.spacing.xs))
                        .bg(c.seam.to_hsla())
                        .into_any_element();
                }
                let selected = self.selected == Some(i);
                // ## m3c-t41 (M3c-36): the active row's label, hint and keys take `text` (a
                // destructive row keeps its red: Hue Is Meaning).
                let active = selected && self.active_tint && !item.disabled && !item.note;
                let ink = if active && !item.danger {
                    c.text.to_hsla()
                } else {
                    item.label_ink(c)
                };
                let text = (item.label)(cx);
                // ## m3b-t29-shots (named exception; T29 review I1): a wrapping sentence takes the
                // menu's width and as many lines as it needs, inside the card.
                if item.wraps {
                    let row = div()
                        .id(("menu-item", i))
                        .debug_selector(move || format!("menu-item-{i}"))
                        .w_full()
                        .min_h(px(MENU_ROW_PX))
                        .py(px(t.spacing.xs))
                        .px(px(t.spacing.lg))
                        .child(
                            crate::text::paragraph(
                                text.clone(),
                                TextSource::Fluent,
                                t.type_ramp.body,
                                ink,
                            )
                            .id("menu-item-text"),
                        );
                    return A11yNode::new(("menu-item-node", i), Role::MenuItem, text, false, row)
                        .disabled(true)
                        .into_any_element();
                }
                // The check column (12 px, `blue` check) sits before the label on every row of a
                // menu that has one.
                // ## m3a-t35-shots (named exception): the label never gives way to the hint.
                let mut lead = div()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .gap(px(t.spacing.xl));
                if check_column {
                    let mut column = div().flex().flex_none().w(px(IconSize::Chrome.px()));
                    if item.checked {
                        column = column.child(
                            div()
                                .debug_selector(move || format!("menu-item-check-{i}"))
                                .child(
                                    Icon::new(IconName::Check)
                                        .size(IconSize::Chrome)
                                        .color(c.blue.to_hsla()),
                                ),
                        );
                    }
                    lead = lead.child(column);
                }
                // ## m2b-t24-shots: a mono label is data (a host alias, a path).
                let (style, source) = if item.mono {
                    (t.type_ramp.mono_data, TextSource::Data)
                } else if item.note {
                    // ## m3b-t26-prod-unlock (named exception): the note's 12 px caption.
                    (t.type_ramp.caption, TextSource::Fluent)
                } else {
                    (t.type_ramp.body, TextSource::Fluent)
                };
                // ## m3b-t29-shots (named exception; T29 review I4): the row's label says it is a
                // menu row (`#menu-item-label`), which no button outside a menu draws.
                lead = lead.child(key_label_from(
                    &text,
                    source,
                    Some(keys[i]),
                    style,
                    ink,
                    Some(&ElementId::from("menu-item-label")),
                ));
                let mut row = div()
                    .id(("menu-item", i))
                    .debug_selector(move || format!("menu-item-{i}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(t.spacing.xl))
                    .h(px(MENU_ROW_PX))
                    .flex_none()
                    .px(px(t.spacing.lg))
                    .rounded(px(t.radii.xs))
                    .child(lead);
                if item.hint.is_some() || item.keys.is_some() {
                    // NOTES: the hint and the keys sit right, 16 px from the label at least.
                    let mut trail = div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(t.spacing.xl))
                        .pl(px(t.spacing.xs))
                        // ## m3a-t35-shots (named exception): the hint gives way to the label.
                        .min_w(px(0.0));
                    if let Some(hint) = &item.hint {
                        // ## m3a-f2-visual: the active row's hint goes to `text` (chooser).
                        let hint_ink = if active {
                            c.text.to_hsla()
                        } else {
                            c.text_2.to_hsla()
                        };
                        // Raised Ink Rule: the hint on the raised menu uses text-2.
                        // ## m3a-t35-shots (named exception): a hint wider than the menu leaves
                        // it ellipsizes (the chooser's SQL label, data, NOTES surface 4), the
                        // whole text in its tooltip; one that fits draws as before.
                        trail = trail.child(
                            Label::new(hint(cx), item.hint_source, t.type_ramp.caption, hint_ink)
                                .truncate(true)
                                // ## m3b-t29-shots (named exception)
                                .id("menu-item-hint"),
                        );
                    }
                    if let Some(shortcut) = &item.keys {
                        // ## m3c-t41 (M3c-36, M3c-38): `text` on the active row, the disabled
                        // ink on a disabled one.
                        let key_ink = if active {
                            c.text
                        } else if item.disabled {
                            c.text_disabled
                        } else {
                            c.text_2
                        };
                        trail = trail.child(Label::new(
                            shortcut(cx),
                            TextSource::Shortcut,
                            t.type_ramp.mono_kbd,
                            // Raised Ink Rule: key hints on the raised menu use text-2.
                            key_ink.to_hsla(),
                        ));
                    }
                    row = row.child(trail);
                }
                // ## xtb-t3-submenu: a submenu row ends in a 12 px chevron (in the keys column).
                if item.submenu.is_some() {
                    let ink = if item.disabled {
                        c.text_disabled
                    } else if active {
                        c.text
                    } else {
                        c.text_2
                    };
                    row = row.child(
                        div()
                            .debug_selector(move || format!("menu-item-submenu-{i}"))
                            .flex_none()
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size(IconSize::Chrome)
                                    .color(ink.to_hsla()),
                            ),
                    );
                }
                if !item.disabled {
                    let action_index = i;
                    row = row
                        .cursor_pointer()
                        .on_mouse_move(cx.listener(move |this, _, window, cx| {
                            // ## xtb-t3-submenu; ## xtb-fr1 (I4): hover intent: a submenu
                            // row opens its submenu after a short rest (without the focus);
                            // another row closes it after a delay a diagonal move outruns.
                            this.hovered(action_index, window, cx);
                            if this.selected != Some(action_index) {
                                this.selected = Some(action_index);
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose(action_index, window, cx)
                        }));
                    if selected {
                        // ## m3a-f2-visual: `blue-tint-strong` where the row reads as a
                        // selection (the chooser), else the hover fill.
                        row = row.bg(if self.active_tint {
                            c.blue_tint_strong.to_hsla()
                        } else {
                            c.hover.to_hsla()
                        });
                        // ## m3c-t41 (M3c-36): and a 1 px blue left edge, the non-text cue.
                        if active {
                            row = row.relative().child(
                                div()
                                    .debug_selector(move || format!("menu-item-edge-{i}"))
                                    .absolute()
                                    .left_0()
                                    .top_0()
                                    .h_full()
                                    .w(px(1.0))
                                    .bg(c.blue.to_hsla()),
                            );
                        }
                    }
                }
                if item.disabled {
                    return A11yNode::new(("menu-item-node", i), Role::MenuItem, text, false, row)
                        .disabled(true)
                        .into_any_element();
                }
                // ## m4-t33b-carries: an on/off row is a menu checkbox.
                let role = if item.toggle {
                    Role::MenuItemCheckBox
                } else if radio {
                    Role::MenuItemRadio
                } else {
                    Role::MenuItem
                };
                let mut decl = A11yDecl::new(role, text);
                if selected {
                    decl = decl.active_descendant();
                }
                if item.toggle {
                    decl = decl.toggled(item.checked);
                }
                // ## xtb-t3-submenu: a submenu row says whether its submenu is open.
                if item.submenu.is_some() {
                    decl = decl.expanded(self.child.as_ref().is_some_and(|c| c.row == i));
                }
                let row = row.declare_full(decl);
                if radio && !item.toggle {
                    row.aria_toggled(accesskit::Toggled::from(item.checked))
                        .into_any_element()
                } else {
                    row.into_any_element()
                }
            })
            .collect();

        let menu_name = self
            .label
            .as_ref()
            .or(self.title.as_ref())
            .map(|l| l(cx))
            .unwrap_or_default();
        // ## m3a-f5-demo (follow-up): the rows' column records where each row drew; an anchored
        // menu then records it with the column's bounds ([`MenuLayout`]).
        let drawn_rows: std::rc::Rc<std::cell::RefCell<Vec<Bounds<Pixels>>>> = Default::default();
        let has_title = self.title.is_some();
        let statusbar = t.spacing.statusbar_height;
        // ## m3b-t29-shots (named exception; T29 review I1): the menu is a card: text that runs
        // past its sides is recorded so (`RenderedText::outside_card`), as a dialog's is. Its
        // scope's canvas is the surface's first child, so the rows' column comes one later.
        let surface = popover_surface(&theme);
        let surface = if self.anchor.is_some() {
            let drawn_rows = drawn_rows.clone();
            let first = shown.start;
            crate::text::card_scope_then(surface, move |bounds, window, cx| {
                let column = bounds.get(1 + usize::from(has_title)).copied();
                let rows = drawn_rows
                    .borrow()
                    .iter()
                    .enumerate()
                    .map(|(k, b)| (first + k, *b))
                    .collect();
                note_menu_rows(cx, window, statusbar, column, rows);
            })
        } else {
            crate::text::card_scope(surface)
        };
        let menu = surface
            .id("popup-menu")
            .debug_selector(|| "popup-menu".to_string())
            .track_focus(&self.focus)
            .declare(Role::Menu, menu_name.clone(), None);
        // ## m3c-t41-chrome (fix round 1, m5): an anchored menu is placed by GPUI's `anchored`,
        // which measures it before it paints: one wider than its minimum near the window's right
        // edge moves inside the window on its first frame (below).
        let mut menu = menu.min_w(self.min_width);
        // ## m3a-t35-shots (named exception)
        let mut max = self.max_width.map(|max| max.max(self.min_width));
        // ## m3c-shotfix F1 (fix round 1, controller ruling): an anchored menu is never wider
        // than the window less its 4 px margins; past that its hints ellipsize (they give way,
        // `menu-item-hint`), the label never.
        if self.anchor.is_some() {
            let cap = window_room(window.viewport_size().width, t.spacing.xs);
            max = Some(max.map_or(cap, |max| max.min(cap)));
        }
        if let Some(max) = max {
            menu = menu.max_w(max);
        }
        let menu =
            menu.py(px(t.spacing.xs))
                .px(px(t.spacing.xs))
                .flex()
                .flex_col()
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.on_key(event, window, cx)
                }))
                // ## xtb-t3-submenu: a press in the open submenu is not outside this menu.
                .on_mouse_down_out(cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    let in_child = this
                        .child
                        .as_ref()
                        .and_then(|c| c.bounds.get())
                        .is_some_and(|b| b.contains(&e.position));
                    if !in_child {
                        cx.emit(PopupMenuEvent::Dismissed);
                    }
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                // ## m4b-demofix-9 (PO demo F28): what is under the menu does not see the pointer
                // either (a pane under an embedded menu focuses on a press in the capture phase).
                .occlude();
        // ## m2b-t24-shots: the title row (the mock's `.menu .mh`: padding 4/10, 12 px text-2;
        // Raised Ink Rule).
        let title = self.title.as_ref().map(|title| {
            div()
                .debug_selector(|| "popup-menu-title".to_string())
                .py(px(t.spacing.xs))
                .px(px(t.spacing.lg))
                .child(
                    Label::new(
                        title(cx),
                        TextSource::Fluent,
                        t.type_ramp.caption,
                        c.text_2.to_hsla(),
                    )
                    .id("popup-menu-title"),
                )
        });
        // ## m3a-f2-visual: the key-hint footer (the mock's `.menu .mfoot`: 24 px on `head`, a
        // `seam` top edge, edge to edge under the rows; chords in mono 11, words 11.5, both
        // `text-2` on the raised menu).
        let footer = (!self.key_hints.is_empty()).then(|| {
            let hint = |(chord, id): &(&'static str, &'static str)| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    // ## m3c-t41-chrome (F2 review M9)
                    .gap(px(crate::metrics::MENU_FOOTER_GAP_PX))
                    .child(Label::new(
                        crate::palette::key_label(chord),
                        TextSource::Shortcut,
                        t.type_ramp.mono_kbd,
                        c.text_2.to_hsla(),
                    ))
                    .child(Label::new(
                        crate::l10n::ui_text(cx, id),
                        TextSource::Fluent,
                        t.type_ramp.micro,
                        c.text_2.to_hsla(),
                    ))
            };
            div()
                .debug_selector(|| "popup-menu-footer".to_string())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(t.spacing.xl))
                .h(px(MENU_FOOTER_PX - t.spacing.xs))
                .mt(px(t.spacing.xs))
                .mx(px(-t.spacing.xs))
                .mb(px(-t.spacing.xs))
                .px(px(t.spacing.lg))
                .border_t_1()
                .border_color(c.seam.to_hsla())
                .bg(c.head.to_hsla())
                .rounded_bl(px(t.radii.md))
                .rounded_br(px(t.radii.md))
                .children(self.key_hints.iter().map(hint))
        });
        // ## m3a-f5-demo (follow-up): the rows in their own column, which scrolls when the menu
        // has less room than its rows (`rows_window`, whole rows); an anchored menu records
        // where its rows drew for the frame checks ([`MenuLayout`]).
        // ## xtb-t3-submenu: and every menu keeps its rows' bounds (a submenu opens beside one).
        let row_bounds = self.row_bounds.clone();
        let first_shown = shown.start;
        let column = div()
            .on_children_prepainted(move |bounds, _, _| {
                *row_bounds.borrow_mut() = bounds
                    .iter()
                    .enumerate()
                    .map(|(k, b)| (first_shown + k, *b))
                    .collect();
                *drawn_rows.borrow_mut() = bounds;
            })
            .id("popup-menu-rows")
            .flex()
            .flex_col()
            .flex_none();
        // A window of whole rows: the wheel moves it a row at a time (review m-2).
        let column = if room.is_some() {
            column.on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| this.on_wheel(e, cx)))
        } else {
            column
        };
        let column = column.children(rows);
        let menu = menu.children(title).child(column).children(footer);
        // ## xtb-t3-submenu: the open submenu, beside its row, over everything; it records
        // where it drew (a press there is not outside this menu).
        // ## xtb-fr1 (m5): its side is decided once, from its width as measured on its first
        // frame (drawn unseen, beside the row on the right): it flips to the left when the
        // window lacks room; the pointer reaching it cancels a pending close (I4).
        let viewport_w = window.viewport_size().width;
        if let Some(child) = self.child.as_mut()
            && child.left.is_none()
            && let Some(b) = child.bounds.get()
        {
            let right_edge = child.row_at.right() + px(t.spacing.xs - 2.0) + b.size.width;
            child.left = Some(right_edge > viewport_w - px(t.spacing.xs));
        }
        let menu = match &self.child {
            Some(child) => {
                let bounds = child.bounds.clone();
                let decided = child.left.is_some();
                let at = match child.left {
                    Some(true) => point(
                        (child.row_at.left() - px(t.spacing.xs) + px(2.0)
                            - child
                                .bounds
                                .get()
                                .map_or(px(MENU_MIN_WIDTH_PX), |b| b.size.width))
                        .max(px(0.0)),
                        child.row_at.top() - px(t.spacing.xs),
                    ),
                    _ => point(
                        child.row_at.right() + px(t.spacing.xs - 2.0),
                        child.row_at.top() - px(t.spacing.xs),
                    ),
                };
                let me = cx.weak_entity();
                let wrapper = div()
                    .on_children_prepainted(move |b, window, _| {
                        let first = bounds.get().is_none();
                        bounds.set(b.first().copied());
                        if first && !decided {
                            // Its width is known now: the next frame decides its side.
                            // ## m4b-explorer-2 (item 3): asked for from the next frame.
                            // `window.refresh()` here, while the window draws, does nothing
                            // (GPUI drops it), so in the app the submenu stayed unseen until
                            // something else drew a frame (the pointer moving to another row).
                            crate::frame::request_next_frame(window, me.clone());
                        }
                    })
                    .opacity(if decided { 1.0 } else { 0.0 })
                    .child(child.menu.clone());
                menu.child(
                    deferred(
                        anchored()
                            .position(at)
                            .snap_to_window_with_margin(px(t.spacing.xs))
                            .child(wrapper),
                    )
                    .with_priority(2),
                )
            }
            None => menu,
        };
        // ## m3c-t41-chrome (fix round 1, m5)
        // ## m3c-shotfix F1 (fix round 1, controller ruling): snapped inside the window with a
        // 4 px margin on every side.
        match position {
            Some((left, top)) => hacivat_ui_core::gpui_surface::anchored()
                .position(hacivat_ui_core::gpui_surface::point(left, top))
                .snap_to_window_with_margin(px(t.spacing.xs))
                .child(menu)
                .into_any_element(),
            None => menu.into_any_element(),
        }
    }
}

// ## m2a-t21-shots
#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use hacivat_ui_core::gpui_surface::{App, SharedString};
    use hacivat_ui_core::theme::{DARK, LIGHT};

    use super::MenuItemSpec;

    fn item() -> MenuItemSpec {
        MenuItemSpec::new(Rc::new(|_: &App| SharedString::from("Delete…")), "x.delete")
    }

    #[test]
    fn a_danger_item_is_red_until_it_is_disabled() {
        for c in [&DARK.colors, &LIGHT.colors] {
            assert!(!item().danger, "off by default");
            assert_eq!(item().label_ink(c), c.text.to_hsla());
            assert_eq!(item().danger(true).label_ink(c), c.red.to_hsla());
            assert_eq!(
                item().danger(true).disabled(true).label_ink(c),
                c.text_disabled.to_hsla()
            );
        }
    }

    // ## m3b-t26-prod-unlock (named exception: the T22 review m12 carry)
    /// A note is `text-2` on the raised menu (the Raised Ink Rule), never disabled `text-3`,
    /// and never selectable or chosen.
    #[test]
    fn a_note_is_text_2_and_never_selectable() {
        for c in [&DARK.colors, &LIGHT.colors] {
            let note = item().note(true);
            assert_eq!(note.label_ink(c), c.text_2.to_hsla());
            assert!(!note.selectable());
            assert!(
                note.disabled,
                "every path that skips a disabled row skips it"
            );
            assert!(item().selectable() && !item().note);
        }
    }
}
