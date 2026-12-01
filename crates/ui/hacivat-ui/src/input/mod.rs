//! Single-line text input with IME composition.
//!
//! Plain typing and IME composition share one path: GPUI delivers all text to
//! [`EntityInputHandler::replace_text_in_range`] (and marked text to
//! `replace_and_mark_text_in_range`); the key handler never inserts printable characters itself.
//! It runs the commands the keymap's `TextInput` rows bind ([`keys`], inputnav-1: grapheme and
//! word moves, Shift selections, line ends, word and line deletes, the clipboard), and turns
//! Enter and Escape into `Submitted` and `Cancelled`. While a composition is in progress, every
//! key belongs to the IME. The mouse places the caret at a grapheme edge, drags and Shift-clicks
//! extend the selection, a double click selects a word and a triple click all. The model is
//! [`ime::ImeState`].
//!
//! A masked input (M2a, passwords) paints `•` per grapheme, never copies or cuts, and exposes an
//! empty accessible value; [`TextInput::value`] still returns the text. A paste reaches the app
//! only through [`TextInput::set_paste_filter`] (P16), which a masked input never calls.

pub mod ime;
// ## inputnav-1
pub mod keys;

use std::ops::Range;
use std::rc::Rc;

use hacivat_ui_core::fonts::font_for;
use hacivat_ui_core::gpui_surface::FluentBuilder as _;
use hacivat_ui_core::gpui_surface::{
    AnyWindowHandle, App, Bounds, ClipboardItem, ContentMask, Context, Element, ElementId,
    ElementInputHandler, Entity, EntityId, EntityInputHandler, EventEmitter, FocusHandle,
    Focusable, Global, GlobalElementId, InspectorElementId, InteractiveElement as _, IntoElement,
    KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement as _, Pixels, Point, Render, Role, ShapedLine, SharedString, Style, Styled as _,
    Subscription, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, div, fill, point, px,
    relative, size,
};
use hacivat_ui_core::theme::{Theme, ThemeMode, focus_outline};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::popover::A11yNode;
use crate::text::{RenderedText, TextFn, TextRegistry, TextSource, fitting_prefix};
use ime::{EditHistory, EditKind, ImeState};
use keys::InputCommand;

/// Events a `TextInput` emits (F15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputEvent {
    Changed,
    Submitted,
    Cancelled,
    /// `true` on the first mark of an IME composition, `false` when it commits or is cancelled.
    CompositionChanged(bool),
}

/// The focused text input and whether it is composing. Every `TextInput` keeps it current on
/// focus, blur, mark and unmark (Task 11); the key dispatcher reads `composing` (Task 16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FocusedInput {
    pub entity: Option<EntityId>,
    pub composing: bool,
}

impl Global for FocusedInput {}

// ## m5-t11 (fix round 1, I1; named exception): the discard an inactive window owes.
/// Windows whose platform may still hold an IME composition that an input ended locally while
/// the window was inactive (the focus left the input there, and GPUI ran no blur). The
/// platform heard `FocusLost` then, but an inactive window's input context may keep its copy,
/// and on return it belongs to the window, not to the input that ended it: the first text input
/// focused in the window once it is active again tells the platform to drop it, once
/// ([`pay_ime_discard`]), whoever that input is. A stale entry is harmless: a discard with no
/// composition open is a no-op on every platform.
#[derive(Debug, Default)]
pub struct OwedImeDiscards(std::collections::HashSet<AnyWindowHandle>);

impl Global for OwedImeDiscards {}

/// Records that `window`'s platform may still hold a composition an input ended locally.
pub fn owe_ime_discard(window: &Window, cx: &mut App) {
    cx.default_global::<OwedImeDiscards>()
        .0
        .insert(window.window_handle());
}

/// Whether `window` owes the platform a discard ([`owe_ime_discard`]).
pub fn ime_discard_owed(window: &Window, cx: &App) -> bool {
    cx.try_global::<OwedImeDiscards>()
        .is_some_and(|o| o.0.contains(&window.window_handle()))
}

/// From a text input's focus listener: when the window is active, `focus` is focused and the
/// window owes a discard, tells the platform to drop its composition
/// (`Window::discard_marked_text`, which reaches it because the draw running the listener has
/// just registered this input) and clears the debt. `true` when it sent one. An input that
/// accepts no text (a read-only editor) does not call it: the platform would ignore it.
pub fn pay_ime_discard(window: &mut Window, focus: &FocusHandle, cx: &mut App) -> bool {
    if !window.is_window_active() || !focus.is_focused(window) || !ime_discard_owed(window, cx) {
        return false;
    }
    let handle = window.window_handle();
    cx.default_global::<OwedImeDiscards>().0.remove(&handle);
    window.discard_marked_text(focus);
    true
}

/// What a masked input paints for each grapheme.
const MASK: char = '•';

/// DESIGN.md `palette-field` padding (`0 6px 0 9px`); fields share it (`TextInput`, `Select`).
pub(crate) const FIELD_PADDING_LEFT_PX: f32 = 9.0;
pub(crate) const FIELD_PADDING_RIGHT_PX: f32 = 6.0;
const CARET_WIDTH_PX: f32 = 1.0;
// ## m2b-t24-shots
/// What a cut-off placeholder ends with.
const PLACEHOLDER_ELLIPSIS: &str = "…";
/// The size of a mono field's value (mock `.in.mono input { font: 400 12px "Fragment Mono" }`).
const MONO_FIELD_PX: f32 = 12.0;
// ## m3c-t33-find
/// A frameless input's height (the find field's `input { height: 22px }`).
const FRAMELESS_HEIGHT_PX: f32 = 22.0;

/// The text line as last painted: what `bounds_for_range` and hit-testing measure against.
struct InputLayout {
    line: ShapedLine,
    /// Top-left of the line (scroll applied).
    origin: Point<Pixels>,
    line_height: Pixels,
    /// For a masked input: maps value offsets to and from the painted bullets.
    mask: Option<Mask>,
}

/// The grapheme boundaries of a masked value: grapheme `g` starts at `bounds[g]` in the value and
/// at `g * MASK.len_utf8()` in the painted bullets.
#[derive(Clone)]
struct Mask {
    bounds: Vec<usize>,
}

impl Mask {
    fn new(value: &str) -> Self {
        let mut bounds: Vec<usize> = value.grapheme_indices(true).map(|(i, _)| i).collect();
        bounds.push(value.len());
        Mask { bounds }
    }

    /// The bullets, one per grapheme.
    fn text(&self) -> String {
        std::iter::repeat_n(MASK, self.bounds.len() - 1).collect()
    }

    /// A value byte offset as a painted byte offset (inside a grapheme: its start).
    fn to_painted(&self, byte: usize) -> usize {
        let grapheme = self
            .bounds
            .partition_point(|&b| b <= byte)
            .saturating_sub(1);
        grapheme * MASK.len_utf8()
    }

    /// A painted byte offset as a value byte offset.
    fn to_value(&self, byte: usize) -> usize {
        let grapheme = (byte / MASK.len_utf8()).min(self.bounds.len() - 1);
        self.bounds[grapheme]
    }
}

/// A single-line text input, 26 px tall (DESIGN.md `field-height`).
pub struct TextInput {
    focus_handle: FocusHandle,
    ime: ImeState,
    placeholder: TextFn,
    layout: Option<InputLayout>,
    scroll_x: Pixels,
    /// The composition state last reported through `CompositionChanged`.
    reported_composing: bool,
    /// Focus and blur listeners, installed by the first render (they need the window).
    focus_subscriptions: Vec<Subscription>,
    masked: bool,
    /// Draws the field on its own well (`panel` / `ground`).
    well: bool,
    paste_filter: Option<PasteFilter>,
    /// The text of the line last painted (the bullets when masked, the placeholder when empty).
    painted: SharedString,
    // ## m2a-t17-dialog
    /// Where the placeholder text comes from: a Fluent message (default) or data, such as a
    /// suggested name or an example host.
    placeholder_source: TextSource,
    /// The value is drawn in Fragment Mono (machine text); the placeholder stays sans.
    mono: bool,
    /// Typing, pasting and cutting change nothing; selecting and copying still work.
    read_only: bool,
    /// The font family the value or placeholder was last shaped in.
    painted_family: SharedString,
    // ## m3c-t33-find (named exception): drawn inside another field's well (the find field).
    frameless: bool,
    // ## inputnav-1
    /// The left button went down on the field and is still held: a drag extends the selection
    /// by graphemes, or by words from the word a double click selected (fix round 1, m7).
    dragging: Option<DragUnit>,
    // ## inputnav-1 fix round 1 (m4)
    /// Undo and redo; a masked field records nothing.
    history: EditHistory,
    /// The text and selection before the composition in progress (one undo step at commit).
    composing_from: Option<ImeState>,
}

// ## inputnav-1 fix round 1 (m7)
/// What a drag extends the selection by.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DragUnit {
    Grapheme,
    /// By whole words, from the word the double click selected.
    Word(Range<usize>),
}

/// Sees a paste's clipboard text before a non-masked input inserts it; returning `true`
/// consumes the paste (nothing is inserted). A masked input never calls it (P16).
///
/// The filter runs while the input is being updated: it must not read or update this input (it
/// is leased); defer edits with `window.defer`.
pub type PasteFilter = Rc<dyn Fn(&str, &mut Window, &mut App) -> bool>;

impl EventEmitter<InputEvent> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextInput {
    /// An empty input. `placeholder` is re-read on every render (F16, F33).
    pub fn new(cx: &mut Context<Self>, placeholder: TextFn) -> Self {
        // An input dropped while focused (a closed palette) gets no blur: clear its entry so
        // the key dispatcher never waits on a composition that no longer exists.
        let me = Some(cx.entity_id());
        cx.on_release(move |_, cx| {
            let global = cx.default_global::<FocusedInput>();
            if global.entity == me {
                *global = FocusedInput::default();
            }
        })
        .detach();
        Self {
            focus_handle: cx.focus_handle(),
            ime: ImeState::new(""),
            placeholder,
            layout: None,
            scroll_x: px(0.0),
            reported_composing: false,
            focus_subscriptions: Vec::new(),
            masked: false,
            well: false,
            paste_filter: None,
            painted: SharedString::default(),
            placeholder_source: TextSource::Fluent,
            mono: false,
            read_only: false,
            painted_family: SharedString::default(),
            // ## m3c-t33-find
            frameless: false,
            // ## inputnav-1
            dragging: None,
            history: EditHistory::default(),
            composing_from: None,
        }
    }

    /// Draws the value in Fragment Mono at 12 px (machine text: hosts, URLs, paths; the mock's
    /// `.in.mono`); the placeholder stays in the sans body face.
    pub fn set_mono(&mut self, mono: bool) {
        self.mono = mono;
    }

    // ## m4b-t16-attach (named exception; R-T33-1, R-M4b-43)
    /// Makes the field a Tab stop of the window (GPUI's `focus_next`), in document order with
    /// the buttons around it: the M4b dialogs list their fields and buttons in one order. Off
    /// by default (every existing form traps Tab with its own order). GPUI reads the flag from
    /// the tracked handle, so it is set on the handle itself.
    pub fn set_tab_stop(&mut self, on: bool) {
        self.focus_handle = self.focus_handle.clone().tab_stop(on);
    }
    // ## m4b-t16-attach

    /// Refuses edits (typing, IME, paste, cut, Backspace); the text can still be selected and
    /// copied (a form whose changes cannot be saved).
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// The font family the last painted line was shaped in (the value's or the placeholder's).
    pub fn painted_family(&self) -> &SharedString {
        &self.painted_family
    }

    // ## m2a-t17-dialog
    /// Marks the placeholder as data (`TextSource::Data`): a suggestion or an example, not a
    /// message (pseudo-locales leave it alone).
    pub fn set_placeholder_source(&mut self, source: TextSource) {
        self.placeholder_source = source;
    }

    /// Paints `•` per grapheme, refuses copy and cut, is announced as a password field with an
    /// empty value, and hands the platform text services (IME, dictation) only bullets;
    /// `value()` is unchanged. Call it inside an `update` and `cx.notify()` to repaint.
    ///
    /// Secure event input (macOS `EnableSecureEventInput`, which hides keystrokes from other
    /// processes while the field is focused) is not enabled yet: deferred to a later security
    /// pass by controller ruling (M2a T6 fix round 1).
    pub fn set_masked(&mut self, masked: bool) {
        self.masked = masked;
        // ## inputnav-1 fix round 1 (m4): a masked field keeps no undo history.
        if masked {
            self.history.clear();
            self.composing_from = None;
        }
    }

    /// Draws the field on its own well (`panel` in dark, `ground` in light), so its text-3
    /// placeholder never sits on a raised surface (DESIGN.md Raised Ink Rule, NOTES cross-cutting
    /// #4). Inputs inside a dialog or any other raised surface must enable it.
    pub fn set_well(&mut self, well: bool) {
        self.well = well;
    }

    pub fn is_masked(&self) -> bool {
        self.masked
    }

    /// Installs (or removes) the paste filter (P16), called on every paste into a non-masked
    /// input.
    pub fn set_paste_filter(&mut self, filter: Option<PasteFilter>) {
        self.paste_filter = filter;
    }

    /// The text of the line last painted: the value, its bullets when masked, or the
    /// placeholder when empty (its whole text, also when it is drawn cut with an ellipsis).
    pub fn painted_text(&self) -> &SharedString {
        &self.painted
    }

    pub fn value(&self) -> &str {
        self.ime.text()
    }

    // ## inputnav-1
    /// The selection in bytes of the value (empty: the caret), and whether its head is its
    /// start (it was extended leftwards).
    pub fn selection(&self) -> (Range<usize>, bool) {
        (self.ime.selection(), self.ime.is_reversed())
    }

    /// Replaces the value and puts the caret at its end; emits nothing. Call it inside an
    /// `update` and `cx.notify()` to repaint. A composition in progress ends; the next render
    /// reports `CompositionChanged(false)`.
    pub fn set_value(&mut self, s: impl Into<SharedString>) {
        self.ime.set_text(&s.into());
        // ## inputnav-1 fix round 1 (m4): a value the app sets starts a new history.
        self.history.clear();
        self.composing_from = None;
    }

    // ## inputnav-1 fix round 1 (m4)
    /// The number of undo and redo steps the field holds (tests: a masked field holds none).
    pub fn history_depth(&self) -> (usize, usize) {
        self.history.depth()
    }

    /// Records an edit that turned `before` into the current state (never in a masked field).
    fn record(&mut self, kind: EditKind, before: &ImeState) {
        if !self.masked {
            self.history.record(kind, before, &self.ime);
        }
    }

    /// A composition that started from `composing_from` was committed: one undo step.
    fn record_commit(&mut self) {
        if let Some(from) = self.composing_from.take() {
            self.record(EditKind::Other, &from);
        }
    }

    /// Inserts text from the platform (typing, an IME commit) or a paste, and records it: a
    /// commit as the composition's one step, the rest as `kind`.
    fn insert(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        kind: EditKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = sanitize(text) else { return };
        if self.read_only {
            return;
        }
        let before = self.ime.snapshot();
        let committing = self.ime.is_composing();
        self.ime.replace(range, &text);
        if committing {
            self.record_commit();
        } else {
            self.record(kind, &before);
        }
        self.edited(before.text(), window, cx);
    }

    pub fn is_composing(&self) -> bool {
        self.ime.is_composing()
    }

    // ## m3c-t33-find (named exception)
    /// Draws only the text, selection and caret: no border, padding, well or focus ring, 22 px
    /// tall. The field around it draws those (the find field's well with its glyph and toggles).
    pub fn set_frameless(&mut self, frameless: bool) {
        self.frameless = frameless;
    }

    /// Selects the whole value (the find field, opened again over its last query). Call it
    /// inside an `update` and `cx.notify()` to repaint.
    pub fn select_all(&mut self) {
        self.ime.select_all();
    }

    fn install_focus_listeners(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.on_focus(&self.focus_handle, window, |this, window, cx| {
            let current = FocusedInput {
                entity: Some(cx.entity_id()),
                composing: this.ime.is_composing(),
            };
            *cx.default_global::<FocusedInput>() = current;
            // ## m5-t11 (fix round 1, I1): the first input focused in the window on its return
            // pays the discard an input owed while the window was inactive.
            pay_ime_discard(window, &this.focus_handle, cx);
            // ## m4b-refresh-fix: a focus listener runs while the window draws (a notify is dropped).
            crate::frame::request_next_frame(window, cx.weak_entity());
        });
        // Focus loss mid-composition: a focus move inside the active window commits; an app
        // switch leaves the composition to the platform (`ImeState::blur`). No
        // `notify_text_input_changed` here: the handle is no longer focused at blur time.
        let blur = cx.on_blur(&self.focus_handle, window, |this, window, cx| {
            if this.ime.blur(window.is_window_active()) {
                // ## inputnav-1 fix round 1 (m4)
                this.record_commit();
            }
            this.report_composition(cx);
            let me = Some(cx.entity_id());
            let global = cx.default_global::<FocusedInput>();
            if global.entity == me {
                *global = FocusedInput::default();
            }
            // ## m4b-refresh-fix: a focus listener runs while the window draws (a notify is dropped).
            crate::frame::request_next_frame(window, cx.weak_entity());
        });
        self.focus_subscriptions = vec![focus, blur];
    }

    /// Emits `CompositionChanged` when the composition started or ended since the last report
    /// and mirrors it into `FocusedInput` while this input is the focused one.
    fn report_composition(&mut self, cx: &mut Context<Self>) {
        let composing = self.ime.is_composing();
        if composing != self.reported_composing {
            self.reported_composing = composing;
            cx.emit(InputEvent::CompositionChanged(composing));
        }
        let me = Some(cx.entity_id());
        let global = cx.default_global::<FocusedInput>();
        if global.entity == me {
            global.composing = composing;
        }
    }

    /// After any edit: `Changed` if the text changed, composition reporting, platform update.
    fn edited(&mut self, before: &str, window: &mut Window, cx: &mut Context<Self>) {
        if before != self.ime.text() {
            cx.emit(InputEvent::Changed);
        }
        self.report_composition(cx);
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // While composing, every key belongs to the IME (the platform sends it there first;
        // this guards the platforms that do not).
        if self.ime.is_composing() {
            return;
        }
        let keystroke = &event.keystroke;
        // ## inputnav-1: moves, selections, deletes and the clipboard come from the keymap's
        // `TextInput` rows (`keys`), so a preset or a user keymap remaps them.
        if let Some(command) = keys::command_for(keystroke, cx) {
            cx.stop_propagation();
            self.run_command(command, window, cx);
            return;
        }
        let m = &keystroke.modifiers;
        // Other chords are commands (or AltGr text, which arrives through the input handler).
        if m.platform || m.control || m.function {
            return;
        }
        match keystroke.key.as_str() {
            "enter" => cx.emit(InputEvent::Submitted),
            "escape" => cx.emit(InputEvent::Cancelled),
            // Printable text is left to the platform, which delivers it (through the IME when
            // one is active) to `replace_text_in_range`; other keys go on to the parents.
            _ => return,
        }
        cx.stop_propagation();
    }

    // ## inputnav-1
    /// Runs a text-field command. A read-only field moves and selects but never edits; a masked
    /// one treats its whole value as one word (as macOS secure fields do: a word move or delete
    /// never reveals where the words are), never copies or cuts, and keeps no undo history.
    pub fn run_command(
        &mut self,
        command: InputCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.is_composing() {
            return;
        }
        if command.edits() && self.read_only {
            return;
        }
        let before = self.ime.snapshot();
        let masked = self.masked;
        // ## inputnav-1 fix round 1 (m4): what the edit was, for the undo history.
        let mut kind = EditKind::Other;
        let ime = &mut self.ime;
        match command {
            InputCommand::MoveLeft => ime.move_left(),
            InputCommand::MoveRight => ime.move_right(),
            InputCommand::SelectLeft => ime.select_left(),
            InputCommand::SelectRight => ime.select_right(),
            InputCommand::MoveWordLeft if masked => ime.move_line_start(),
            InputCommand::MoveWordLeft => ime.move_word_left(),
            InputCommand::MoveWordRight | InputCommand::MoveNextWordStart if masked => {
                ime.move_line_end()
            }
            InputCommand::MoveWordRight => ime.move_word_right(),
            InputCommand::MoveNextWordStart => ime.move_next_word_start(),
            InputCommand::SelectWordLeft if masked => ime.select_line_start(),
            InputCommand::SelectWordLeft => ime.select_word_left(),
            InputCommand::SelectWordRight | InputCommand::SelectNextWordStart if masked => {
                ime.select_line_end()
            }
            InputCommand::SelectWordRight => ime.select_word_right(),
            InputCommand::SelectNextWordStart => ime.select_next_word_start(),
            InputCommand::MoveLineStart => ime.move_line_start(),
            InputCommand::MoveLineEnd => ime.move_line_end(),
            InputCommand::SelectLineStart => ime.select_line_start(),
            InputCommand::SelectLineEnd => ime.select_line_end(),
            InputCommand::DeleteBackward => {
                kind = EditKind::DeleteBackward;
                ime.backspace();
            }
            InputCommand::DeleteForward => {
                kind = EditKind::DeleteForward;
                ime.delete_forward();
            }
            InputCommand::DeleteWordBackward if masked => {
                ime.delete_to_line_start();
            }
            InputCommand::DeleteWordBackward => {
                ime.delete_word_backward();
            }
            InputCommand::DeleteWordForward | InputCommand::DeleteToNextWordStart if masked => {
                ime.delete_to_line_end();
            }
            InputCommand::DeleteWordForward => {
                ime.delete_word_forward();
            }
            InputCommand::DeleteToNextWordStart => {
                ime.delete_to_next_word_start();
            }
            InputCommand::DeleteToLineStart => {
                ime.delete_to_line_start();
            }
            InputCommand::DeleteToLineEnd => {
                ime.delete_to_line_end();
            }
            InputCommand::SelectAll => ime.select_all(),
            // A masked input never puts its value on the clipboard.
            InputCommand::Copy | InputCommand::Cut if masked => {}
            InputCommand::Copy | InputCommand::Cut => {
                let selection = ime.selection();
                if !selection.is_empty() {
                    let text = ime.text()[selection].to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    if command == InputCommand::Cut {
                        self.ime.backspace();
                    }
                }
            }
            InputCommand::Paste => {
                if let Some(item) = cx.read_from_clipboard() {
                    self.paste(item, window, cx);
                }
                return;
            }
            // ## inputnav-1 fix round 1 (m4)
            InputCommand::Undo | InputCommand::Redo => {
                let done = if command == InputCommand::Undo {
                    self.history.undo(&mut self.ime)
                } else {
                    self.history.redo(&mut self.ime)
                };
                if done {
                    self.edited(before.text(), window, cx);
                }
                return;
            }
        }
        if before.text() != self.ime.text() {
            self.record(kind, &before);
            self.edited(before.text(), window, cx);
        } else {
            // A caret move ends a typing or deleting run.
            self.history.break_run();
            window.notify_text_selection_changed(&self.focus_handle);
            cx.notify();
        }
    }

    // ## inputnav-1 fix round 1 (I3)
    /// The value byte and painted x of the caret edge nearest window x `x`, and the start of
    /// the grapheme under `x` (the one whose box holds it; past the text's end: the end).
    fn hit(&self, x: Pixels) -> Option<(usize, usize)> {
        let layout = self.layout.as_ref()?;
        let local = x - layout.origin.x;
        let painted = layout.line.closest_index_for_x(local);
        let edge = layout
            .mask
            .as_ref()
            .map_or(painted, |m| m.to_value(painted));
        let edge = self.grapheme_edge(edge);
        let text = self.ime.text();
        // Left of the nearest edge, the pointer is over the grapheme that ends there.
        let edge_x = layout
            .line
            .x_for_index(layout.mask.as_ref().map_or(edge, |m| m.to_painted(edge)));
        let under = if local < edge_x && edge > 0 {
            text[..edge]
                .grapheme_indices(true)
                .next_back()
                .map_or(0, |(start, _)| start)
        } else {
            edge
        };
        Some((edge, under))
    }

    /// The grapheme edge nearest `byte` (a hit inside a cluster, such as `i̇` or a ZWJ emoji,
    /// lands on one of its edges).
    fn grapheme_edge(&self, byte: usize) -> usize {
        let text = self.ime.text();
        let mut at = 0;
        for (start, g) in text.grapheme_indices(true) {
            let end = start + g.len();
            if byte < end {
                return if byte - start <= end - byte {
                    start
                } else {
                    end
                };
            }
            at = end;
        }
        at
    }

    /// A press places the caret at the clicked grapheme edge (with Shift: extends the
    /// selection), a double click selects the word under the pointer (a masked value: all of
    /// it), a triple click selects all; a drag from the press extends the selection, by words
    /// after a double click.
    ///
    /// ## inputnav-1 fix round 1 (m2): public, so a well drawn around a frameless field (the Go
    /// to row field) sends the presses on its padding here. The press stops there: a parent
    /// that also forwards it would place the caret twice.
    pub fn press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        window.focus(&self.focus_handle, cx);
        if self.ime.is_composing() {
            return;
        }
        let Some((edge, under)) = self.hit(event.position.x) else {
            return;
        };
        self.history.break_run();
        self.dragging = None;
        match event.click_count {
            0 | 1 => {
                if event.modifiers.shift {
                    self.ime.extend_to(edge);
                } else {
                    self.ime.set_caret(edge);
                }
                self.dragging = Some(DragUnit::Grapheme);
            }
            2 if !self.masked => {
                let word = ime::word_at(self.ime.text(), under);
                self.ime.select_range(word.clone());
                self.dragging = Some(DragUnit::Word(word));
            }
            _ => self.ime.select_all(),
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    /// While the press that started on the field is held, the pointer drags the head: to the
    /// nearest grapheme edge, or after a double click to the far edge of the word under it,
    /// with the first word always selected.
    fn on_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(unit) = self.dragging.clone() else {
            return;
        };
        if self.ime.is_composing() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging = None;
            return;
        }
        let Some((edge, under)) = self.hit(event.position.x) else {
            return;
        };
        let before = (self.ime.selection(), self.ime.is_reversed());
        match unit {
            DragUnit::Grapheme => self.ime.extend_to(edge),
            DragUnit::Word(first) => {
                let word = ime::word_at(self.ime.text(), under);
                if word.start < first.start {
                    // The anchor is the first word's end; the head leads leftwards.
                    self.ime.select_range(first.end..first.end);
                    self.ime.extend_to(word.start);
                } else {
                    self.ime.select_range(first.start..first.start);
                    self.ime.extend_to(word.end.max(first.end));
                }
            }
        }
        if before != (self.ime.selection(), self.ime.is_reversed()) {
            window.notify_text_selection_changed(&self.focus_handle);
            cx.notify();
        }
    }

    /// Bounds of a byte range (of the value) on the painted line.
    fn byte_bounds(&self, range: Range<usize>) -> Option<Bounds<Pixels>> {
        let l = self.layout.as_ref()?;
        let painted = |byte| l.mask.as_ref().map_or(byte, |m| m.to_painted(byte));
        let x0 = l.line.x_for_index(painted(range.start));
        let x1 = l.line.x_for_index(painted(range.end)).max(x0);
        Some(Bounds::new(
            point(l.origin.x + x0, l.origin.y),
            size(x1 - x0, l.line_height),
        ))
    }
}

/// Single-line input: line breaks and tabs from a paste become spaces; a text that is only
/// control characters (Tab, Return reaching the handler) inserts nothing.
fn sanitize(text: &str) -> Option<String> {
    if !text.is_empty() && text.chars().all(char::is_control) {
        return None;
    }
    Some(
        text.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect(),
    )
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let text = self.ime.text_for_range_utf16(range, adjusted_range);
        if self.masked {
            // Platform text services get one bullet per UTF-16 unit: the same length, so the
            // IME's range arithmetic holds, and never the password.
            return Some(std::iter::repeat_n(MASK, text.encode_utf16().count()).collect());
        }
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.ime.selection_utf16(),
            // ## inputnav-1: a Shift move leftwards leads with the selection's start.
            reversed: self.ime.is_reversed(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.ime.marked_utf16()
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ime.unmark();
        // ## inputnav-1 fix round 1 (m4): the committed composition is one undo step.
        self.record_commit();
        let text = self.ime.text().to_string();
        self.edited(&text, window, cx);
    }

    /// Every paste (the clipboard chord and the platform's paste) comes through here: a
    /// non-masked input lets its filter consume it first (P16).
    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = item.text() else { return };
        if self.read_only {
            return;
        }
        if !self.masked
            && let Some(filter) = self.paste_filter.clone()
            && filter(&text, window, cx)
        {
            return;
        }
        // ## inputnav-1 fix round 1 (m4): a paste is an undo step of its own.
        self.insert(None, &text, EditKind::Other, window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // ## inputnav-1 fix round 1 (m4): typing coalesces into runs.
        self.insert(range, text, EditKind::Typing, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = sanitize(new_text) else {
            return;
        };
        if self.read_only {
            return;
        }
        // ## inputnav-1 fix round 1 (m4): the state before a composition is its undo step,
        // recorded once it commits.
        if !self.ime.is_composing() {
            self.composing_from = Some(self.ime.snapshot());
        }
        let before = self.ime.text().to_string();
        self.ime.replace_and_mark(range, &text, new_selected_range);
        if !self.ime.is_composing() {
            // An empty mark cancelled the composition: nothing to undo.
            self.composing_from = None;
        }
        self.edited(&before, window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let start = self.ime.utf16_to_byte_at(range_utf16.start);
        let end = self.ime.utf16_to_byte_at(range_utf16.end);
        self.byte_bounds(start..end)
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        let byte = layout.line.index_for_x(point.x - layout.origin.x)?;
        let byte = layout.mask.as_ref().map_or(byte, |m| m.to_value(byte));
        Some(self.ime.byte_to_utf16(byte))
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ime.set_selection_utf16(range_utf16);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.ime.len_utf16())
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_subscriptions.is_empty() {
            self.install_focus_listeners(window, cx);
        }
        // A `set_value` during a composition ended it without a context to report through.
        if self.reported_composing != self.ime.is_composing() {
            self.report_composition(cx);
        }
        let theme = *Theme::get(cx);
        let t = theme.tokens;
        let focused = self.focus_handle.is_focused(window);
        // Focus given before the first render (before the listeners existed) is published here.
        // Not while the window is inactive: then the blur listener has cleared the entry on
        // purpose (app switch), and a background re-render must not bring it back.
        let me = Some(cx.entity_id());
        if focused && window.is_window_active() && cx.default_global::<FocusedInput>().entity != me
        {
            *cx.default_global::<FocusedInput>() = FocusedInput {
                entity: me,
                composing: self.ime.is_composing(),
            };
        }
        let placeholder = (self.placeholder)(cx);
        // A masked input exposes no value to assistive technology.
        let value: SharedString = if self.masked {
            SharedString::default()
        } else {
            self.ime.text().to_string().into()
        };
        let field = div()
            .id(("text-input", cx.entity_id()))
            .track_focus(&self.focus_handle)
            // ## m2b-t24-shots (fix round 1, I2): a following scroll container keeps it in view.
            .relative()
            .child(crate::follow::focus_probe(self.focus_handle.clone()))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .flex()
            .items_center()
            .h(px(t.spacing.field_height))
            .pl(px(FIELD_PADDING_LEFT_PX))
            .pr(px(FIELD_PADDING_RIGHT_PX))
            .rounded(px(t.radii.sm))
            .border_1()
            .border_color(t.colors.seam_strong.to_hsla())
            .cursor_text()
            .when(self.well, |field| {
                let fill = match theme.mode {
                    ThemeMode::Dark => t.colors.panel,
                    ThemeMode::Light => t.colors.ground,
                };
                field.bg(fill.to_hsla())
            })
            // ## m3c-t33-find (named exception): the frame is the enclosing field's.
            .when(self.frameless, |field| {
                field
                    .h(px(FRAMELESS_HEIGHT_PX))
                    .pl(px(0.0))
                    .pr(px(0.0))
                    .border_0()
            })
            .child(InputText { input: cx.entity() });
        let role = if self.masked {
            Role::PasswordInput
        } else {
            Role::TextInput
        };
        // ## m3c-t33-find (named exception): a frameless input's ring is its field's.
        let field = if self.frameless {
            field
        } else {
            focus_outline(field, &theme, focused)
        };
        A11yNode::new(
            ("text-input-node", cx.entity_id()),
            role,
            placeholder,
            false,
            field,
        )
        .value(value)
    }
}

/// The text line, selection and caret of a [`TextInput`]; registers the input handler.
struct InputText {
    input: Entity<TextInput>,
}

struct InputPaint {
    line: ShapedLine,
    origin: Point<Pixels>,
    selection: Option<Bounds<Pixels>>,
    caret: Option<Bounds<Pixels>>,
}

impl Element for InputText {
    type RequestLayoutState = ();
    type PrepaintState = InputPaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let line_height = Theme::get(cx).tokens.type_ramp.body.line_height;
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = px(line_height).into();
        style.min_size.width = px(0.0).into();
        style.flex_grow = 1.0;
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> InputPaint {
        let t = Theme::get(cx).tokens;
        let style = t.type_ramp.body;
        let line_height = px(style.line_height);
        let input = self.input.read(cx);
        // m2a-t17-dialog: a mono field shapes its value in Fragment Mono (never a mask).
        let mono = input.mono && !input.masked;
        let (value_font, value_size) = if mono {
            (font_for(&t.type_ramp.mono_data), px(MONO_FIELD_PX))
        } else {
            (font_for(&style), px(style.size_px))
        };
        let font = font_for(&style);
        let font_size = px(style.size_px);
        // A masked input shapes only its bullets; offsets are mapped through the mask.
        let mask = input.masked.then(|| Mask::new(input.ime.text()));
        let value = match &mask {
            Some(mask) => SharedString::from(mask.text()),
            None => SharedString::from(input.ime.text().to_string()),
        };
        let painted = |byte: usize| mask.as_ref().map_or(byte, |m| m.to_painted(byte));
        let selection = input.ime.selection();
        let selection = painted(selection.start)..painted(selection.end);
        // ## inputnav-1: the head (the end a Shift move or a drag moves) stays in view.
        let head = painted(input.ime.head());
        let marked = input.ime.marked().map(|m| painted(m.start)..painted(m.end));
        let focused = input.focus_handle.is_focused(window);
        // ## m2b-t24-shots (fix round 1, M2): an empty placeholder is no placeholder (nothing is
        // drawn or recorded for it).
        let placeholder = value
            .is_empty()
            .then(|| (input.placeholder)(cx))
            .filter(|p| !p.is_empty());
        let placeholder_source = input.placeholder_source;
        let mut scroll_x = input.scroll_x;

        let (ink, placeholder_ink) = (t.colors.text.to_hsla(), t.colors.text_3.to_hsla());
        let run = |len, color, underline| TextRun {
            len,
            font: value_font.clone(),
            color,
            background_color: None,
            underline,
            strikethrough: None,
        };
        let underline = Some(UnderlineStyle {
            thickness: px(1.0),
            color: Some(t.colors.text.to_hsla()),
            wavy: false,
        });
        let mut runs = Vec::new();
        match &marked {
            Some(m) => {
                if m.start > 0 {
                    runs.push(run(m.start, ink, None));
                }
                runs.push(run(m.end - m.start, ink, underline));
                if value.len() > m.end {
                    runs.push(run(value.len() - m.end, ink, None));
                }
            }
            None => runs.push(run(value.len(), ink, None)),
        }
        let line = window
            .text_system()
            .shape_line(value.clone(), value_size, &runs, None);

        // Keep the caret in view.
        let width = bounds.size.width;
        let caret_x = line.x_for_index(head);
        if caret_x < scroll_x {
            scroll_x = caret_x;
        } else if caret_x + px(CARET_WIDTH_PX) > scroll_x + width {
            scroll_x = caret_x + px(CARET_WIDTH_PX) - width;
        }
        scroll_x = scroll_x.min((line.width + px(CARET_WIDTH_PX) - width).max(px(0.0)));
        let origin = point(
            bounds.origin.x - scroll_x,
            bounds.origin.y + (bounds.size.height - line_height) / 2.0,
        );

        // ## m2b-t24-shots: a placeholder wider than the field ends in an ellipsis (DESIGN.md
        // long-locale rule: one-line values ellipsize) instead of running under its edge.
        let mut placeholder_cut = false;
        let shown = match &placeholder {
            Some(p) => {
                let shape = |text: SharedString, window: &mut Window| {
                    let runs = [TextRun {
                        len: text.len(),
                        font: font.clone(),
                        color: placeholder_ink,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }];
                    window
                        .text_system()
                        .shape_line(text, font_size, &runs, None)
                };
                let full = shape(p.clone(), window);
                if full.width > width + px(0.5) {
                    placeholder_cut = true;
                    let ellipsis = shape(PLACEHOLDER_ELLIPSIS.into(), window).width;
                    let end = fitting_prefix(p, width, ellipsis, |b| full.x_for_index(b));
                    shape(
                        format!("{}{PLACEHOLDER_ELLIPSIS}", &p[..end]).into(),
                        window,
                    )
                } else {
                    full
                }
            }
            None => line.clone(),
        };
        let x = |byte| origin.x + line.x_for_index(byte);
        let selection_bounds = (!selection.is_empty()).then(|| {
            Bounds::new(
                point(x(selection.start), origin.y),
                size(x(selection.end) - x(selection.start), line_height),
            )
        });
        let caret = (focused && selection.is_empty()).then(|| {
            Bounds::new(
                point(x(selection.end), origin.y),
                size(px(CARET_WIDTH_PX), line_height),
            )
        });

        if let Some(p) = &placeholder {
            // ## m2b-t24-shots (fix round 1)
            let visible = crate::text::shows_in(bounds, window.content_mask().bounds);
            let outside_card =
                crate::text::outside_card(cx, bounds.left(), bounds.left() + shown.width);
            TextRegistry::record(cx, || RenderedText {
                text: p.clone(),
                source: placeholder_source,
                size_px: style.size_px,
                painted_px: f32::from(shown.width),
                clipped: shown.width > width + px(0.5),
                truncated: placeholder_cut,
                path: "hacivat-ui/src/input/mod.rs#placeholder".into(),
                visible,
                outside_card,
                folded: false,
            });
        }

        // ## m2b-t24-shots: a placeholder cut with an ellipsis still reports its whole text.
        let shown_text = match &placeholder {
            Some(p) if placeholder_cut => p.clone(),
            _ => shown.text.clone(),
        };
        let family: SharedString = if placeholder.is_some() || !mono {
            font.family.clone()
        } else {
            value_font.family.clone()
        };
        self.input.update(cx, |input, _| {
            input.scroll_x = scroll_x;
            input.painted = shown_text;
            input.painted_family = family;
            input.layout = Some(InputLayout {
                line,
                origin,
                line_height,
                mask,
            });
        });
        InputPaint {
            line: shown,
            origin,
            selection: selection_bounds,
            caret,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        frame: &mut InputPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        // ## inputnav-1: a drag that started on the field follows the pointer anywhere in the
        // window until the button comes up.
        if self.input.read(cx).dragging.is_some() {
            let input = self.input.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                if phase.bubble() {
                    input.update(cx, |i, cx| i.on_drag_move(e, window, cx));
                }
            });
            let input = self.input.clone();
            window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                if phase.capture() && e.button == MouseButton::Left {
                    input.update(cx, |i, _| i.dragging = None);
                }
            });
        }
        let t = Theme::get(cx).tokens;
        let line_height = px(t.type_ramp.body.line_height);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if let Some(sel) = frame.selection {
                window.paint_quad(fill(sel, t.colors.blue_tint_strong.to_hsla()));
            }
            // Painting only fails when the glyph atlas cannot take a glyph (one frame).
            let _ = frame
                .line
                .paint(frame.origin, line_height, TextAlign::Left, None, window, cx);
            if let Some(caret) = frame.caret {
                window.paint_quad(fill(caret, t.colors.blue.to_hsla()));
            }
        });
    }
}
