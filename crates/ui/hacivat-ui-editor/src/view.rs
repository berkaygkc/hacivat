//! `EditorView` (UI-EDIT-01 view; Task 19): the model, the IME core, the language service and
//! its decoration sources, the module-owned state (P11), the shape cache, the scroll position,
//! the caret blink, the probe, and the public API the console host and the execution glue use.
//!
//! Every committed transaction notifies the service, the marks, the tier, the preview and the
//! input handler, and emits `EditorEvent::Changed` (or `SelectionChanged`). Task 19 adds to
//! that one fan-out ([`EditorView::apply_committed`]): the probe's input mark, the scroll
//! anchor's rebase (an edit above the view keeps the content still), the caret reveal (only
//! when the commit moved the main caret or edited at it), the longest line for the tier, and
//! the blink's restart. Edits that are not the IME's own (a click, every `commit`) go through
//! `ImeCore::dispatch`, which commits an open composition first, so they never join its undo
//! group (UI-EDIT-12 step 9); `set_text` and `select_range` wait for an open composition to
//! end instead (Task 27, R-M3-7). Transactions are stamped with the GPUI
//! executor's clock. The view is embeddable as `AnyView::cached(..)`: nothing outside it
//! re-renders when it is notified, and its layout, hit targets, cursor style, pointer
//! listeners and input handler survive frames where it is reused (`embeds_as_a_cached_view`).
//! **Its accessibility node does not:** the GPUI fork's `reuse_prepaint`/`reuse_paint` carry no
//! accessibility state, so on a frame where the cached editor is not prepainted again its node
//! would be missing from the tree. `a11y::embed` caches the editor only while no assistive
//! technology is attached (Task 29; Task 32 embeds the console's editor with it).
//!
//! Call points every module seam already has (review rounds 1 and 2, P11), so Tasks 25 and
//! 27–29 never edit this file: focus and blur (`ime::on_focus`/`on_blur`, `FocusedEditor`);
//! every `Committed`, whatever produced it ([`EditorView::apply_committed`]: a transaction, an
//! undo or redo, an IME mark or commit) → `marks::on_commit`, `LanguageService::change`,
//! `large_file::update`, `preview::on_update`, `ime::after_commit` and the events; a fresh
//! analysis (`LanguageService::on_update` → `preview::on_update`); a composition opening or
//! closing ([`EditorView::composition_changed`] → `preview::on_composition`); the banner
//! (`large_file::banner`) and the commands' overlay (`commands::overlay`); the accessibility
//! node, on the focusable column (`a11y::declare`, Task 29); each frame
//! (`element::EditorElement`: `prepaint_frame`, `paint_frame`); the commands' state
//! (`commands::CommandState`).

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use hacivat_text::{
    Annotations, Bias, ChangeSet, Committed, EditorModel, FoldSet, ImeCore, MapMode, ModelConfig,
    Origin, SelectionRange, SelectionSet, Snapshot, TextBuffer, Transaction, UserEvent,
};
use hacivat_ui::text::TextFn;
use hacivat_ui_core::gpui_surface::{
    App, Bounds, Context, EventEmitter, FocusHandle, Focusable, Global, InteractiveElement,
    IntoElement, ParentElement, Pixels, Point, Render, SharedString, Styled, Subscription, Task,
    WeakEntity, Window, div,
};
use smallvec::SmallVec;

use crate::a11y::{self, A11yFrame, A11yState};
use crate::clipboard::PasteState;
use crate::commands::{self, CommandState, command_by_id};
use crate::config::{DocContext, DocId, EditorConfig, Tier};
// ## m3b-t01b-seams
use crate::element::{EditorElement, FrameLayout};
use crate::find::{self, FindMatcher, FindState, FindStatus};
use crate::fold_gutter::{self, FoldState};
use crate::ime::{self, InputState};
use crate::large_file::{self, TierState};
use crate::layout_cache::{LayoutCache, LayoutStats};
use crate::marks::{self, ExecMarkState, MarkKey, MarkStore};
use crate::mouse::DragState;
use crate::paint::{BLINK_HALF, Blink};
use crate::preview::{self, BandState, Refresh};
use crate::probe::FrameProbe;
use crate::scroll::ScrollState;
use crate::service::{DecorationSource, LanguageService};

// ## m3c-narrow (F10)
/// The least room beside the gutter the placeholder takes on the first line; with less (a pane
/// at the split floor) it wraps under that line across the editor's width.
pub const PLACEHOLDER_MIN_PX: f32 = 120.0;

/// What the status bar's editor segment shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EditorStatus {
    /// 1-based.
    pub line: u32,
    /// 1-based, in graphemes.
    pub column: u32,
    /// Characters selected over every range (## m3c-t31-multi).
    pub selected_chars: u64,
    pub tier: Tier,
    pub composing: bool,
    // ## m3c-t31-multi (named exception): "3 carets" (NOTES surface 14).
    /// How many ranges the selection has (1: one caret or one selection).
    pub carets: u32,
    // ## m3c-t34-editor (named exception): the status bar's "Mixed line endings" (NOTES 17).
    /// The text's lines end in more than one way.
    pub mixed_line_endings: bool,
    // ## m5-t12b (named item): the soft-wrap segment (Task 41 draws it).
    /// Whether long lines wrap (`Suspended`: on, but Reduced mode turns it off).
    pub soft_wrap: crate::wrap::SoftWrap,
}

// ## m4b-t21-shots (named item, ADR 0007 `## m4b-t21`)
/// Answers whether the host draws the large-file banner itself now
/// ([`EditorView::set_host_banner`]).
pub type HostBanner = Rc<dyn Fn(&App) -> bool>;

/// What an editor tells its host.
#[derive(Debug, Clone)]
pub enum EditorEvent {
    Changed {
        version: u64,
    },
    SelectionChanged {
        version: u64,
    },
    /// Run, Run 2 or Run 3 (Task 25 emits it; the app resolves and runs it).
    ExecuteRequested(crate::service::ExecRequest),
    CompositionChanged(bool),
    StatusChanged,
    TierChanged(Tier),
    /// A paste would take the document past 20 MB (R-M3-49); ## m4b-t11-editor: past 100 MB
    /// when the host takes the question (`EditorConfig::confirm_large_paste`).
    PasteRefused {
        bytes: u64,
    },
    // ## m4b-t11-editor (named items; UI-EDIT-14 step 5, R-M4b-20)
    /// A paste of `bytes` would make the document `total` bytes: past 20 MB, within 100 MB
    /// (only with `EditorConfig::confirm_large_paste`). Nothing is pasted yet: the host asks
    /// (`clipboard::paste_confirm_dialog`) and answers with `EditorView::confirm_paste`.
    PasteNeedsConfirm {
        bytes: u64,
        total: u64,
    },
    /// The host answered "Paste as preview": the whole document as the paste would make it,
    /// for the host to show as a T2 preview. The editor's own text is unchanged.
    PasteAsPreview {
        text: crate::clipboard::PastedDocument,
    },
    /// A `replace_from_disk` finished (R-M4b-38). `Some(version)`: the text is the disk text
    /// at `version` (the host's new clean version; unchanged when the text already was).
    /// `None`: nothing was replaced, because an edit came first (a dirty tab never reloads,
    /// R-M4b-16: the host shows its "Changed on disk" bar) or the editor became a preview.
    Reloaded {
        version: Option<u64>,
    },
    /// The context menu opened (`editor.context_menu`, Shift+F10 at the caret, or a right click
    /// at the pointer; Task 25 emits it and draws the menu in `commands::overlay`). The host
    /// closes its own popovers (Task 32; nothing in Task 1b).
    ContextMenuOpened {
        at: Point<Pixels>,
    },
    // ## m3b-t01b-seams
    /// `editor.find` (Task 33 emits it): the host opens its find bar, seeded with the
    /// selection's text when it is on one line.
    FindRequested {
        seed: Option<String>,
    },
    /// The document's line endings changed between uniform and mixed (Task 34 emits it; the
    /// host's status bar offers `editor.normalize_line_endings`).
    LineEndingsChanged {
        mixed: bool,
    },
    // ## m3c-t33-find (named exception): the find status may have changed (a count batch, a
    // step, a new query, a commit while a query is set); the host's bar re-reads it.
    FindChanged,
    // ## m3c-t34-editor (named exception)
    /// `editor.history_prev` (`older`) or `_next` at the last line of an empty or recalled
    /// editor: the host recalls a statement from its history and answers with
    /// `EditorView::show_recalled`.
    HistoryRecall {
        older: bool,
    },
    // ## m3c-po (named exception; PO M3c-08)
    /// `editor.use_selection_for_find` (macOS ⌘E "Use Selection for Find"): the host takes the
    /// one-line selection as its find query (and its find pasteboard) without opening its bar.
    FindSeeded {
        seed: String,
    },
    // ## m5-t07-completion (named item)
    /// The completion popup's key contexts changed ([`EditorView::key_contexts`]): the host
    /// pushes them on the editor's focus (`CompletionOpen`, `CompletionSelected`).
    KeyContextsChanged,
    // ## m5-t08-hover (named item)
    /// The hover card's service action ran (`HoverTarget::Service`, "Reveal in explorer"): the
    /// host acts on it. The card has closed and the focus is back in the editor.
    HoverAction(u64),
    // ## m5-t12a (named exception)
    /// `editor.replace` (`all: false`): the host opens its find bar with the replace row,
    /// seeded as `FindRequested` is. `editor.replace_all` (`all: true`, `seed: None`): the host
    /// replaces every match with its replace text (`EditorView::replace_all_matches`), or
    /// opens the row when it is not shown.
    ReplaceRequested {
        seed: Option<String>,
        all: bool,
    },
    // ## m5-t40-format (named item)
    /// `editor.reformat`, `editor.reformat_file` or `editor.keyword_case` answered (Task 40):
    /// `applied` says whether its edits landed (one undo group). The host says what happened
    /// (the format toast, or "Already formatted"; NOTES surface 8).
    Formatted {
        outcome: crate::service::FormatOutcome,
        applied: bool,
    },
}

/// The focused editor, for the app's commands (`enabled` = an editor is focused).
#[derive(Debug, Clone, Default)]
pub struct FocusedEditor(pub Option<WeakEntity<EditorView>>);

impl Global for FocusedEditor {}

/// One editor.
pub struct EditorView {
    pub(crate) doc: DocId,
    pub(crate) model: EditorModel,
    pub(crate) ime: ImeCore,
    pub(crate) config: EditorConfig,
    pub(crate) service: Rc<dyn LanguageService>,
    pub(crate) a11y_label: TextFn,
    pub(crate) focus: FocusHandle,
    pub(crate) ctx: DocContext,
    pub(crate) marks: MarkStore,
    pub(crate) band: BandState,
    pub(crate) a11y: A11yState,
    pub(crate) tier: TierState,
    pub(crate) paste: PasteState,
    pub(crate) probe: Option<Rc<dyn FrameProbe>>,
    pub(crate) layout: Option<FrameLayout>,
    // ## m3c-t41 (named exception; design/m3b-safe surface 24): the placeholder an empty
    // document shows on its first line, and the text area it was last placed in.
    pub(crate) placeholder: Option<TextFn>,
    pub(crate) placeholder_at: Option<Bounds<Pixels>>,
    // ## m3c-narrow
    /// Whether the last render drew the banner's narrow form (`large_file::narrow`).
    pub(crate) banner_narrow: bool,
    // ## m4b-t21-shots (named item, ADR 0007 `## m4b-t21`)
    /// Whether the host draws the large-file banner itself now ([`EditorView::set_host_banner`]).
    pub(crate) host_banner: Option<HostBanner>,
    /// Fix round 1 (m7): whether the last render's width gave the banner its narrow form,
    /// wherever it is drawn (the column, or the host).
    pub(crate) banner_narrow_seen: bool,
    // ## m3a-t01b-seams (fix round 1): module-owned state of the input handler (Task 27) and
    // the commands (Task 25), and the focus subscriptions.
    pub(crate) input: InputState,
    pub(crate) commands: CommandState,
    // ## m3b-t01b-seams: module-owned state of find (Task 33) and folding (Task 32).
    pub(crate) find: FindState,
    pub(crate) fold: FoldState,
    // ## m5-t12a (named item): replace's state (`replace.rs`).
    pub(crate) replace: crate::replace::ReplaceState,
    // ## m3c-t33-find (named exception): the horizontal thumb's drag (`scrollbar.rs`).
    pub(crate) hthumb: crate::scrollbar::ThumbDrag,
    _subscriptions: Vec<Subscription>,
    // ## m3a-t01b-seams (round 2): the label as last evaluated, with the UI-text generation it
    // was evaluated at (re-read only when the language changes).
    a11y_label_cache: Option<(u64, SharedString)>,
    // ## m3a-f4-ime (EDIT-2): the waiting or running re-measure of the longest line
    // (`large_file::after_edit`); dropping it cancels it.
    pub(crate) remeasure: Option<Task<()>>,
    /// The text version the fan-out last saw: a `Committed` at the same version changed the
    /// selection only (Task 5's model does not bump the version for those).
    fanned_version: u64,
    // ## m3a-t19-editor-view: the element's state.
    /// The service's decoration sources (highlighting), queried per frame for the visible
    /// bytes only.
    pub(crate) sources: SmallVec<[Rc<dyn DecorationSource>; 2]>,
    pub(crate) cache: LayoutCache,
    pub(crate) scroll: ScrollState,
    pub(crate) blink: Blink,
    pub(crate) drag: Option<DragState>,
    // ## m3c-t34-editor (named exception): the drag's edge autoscroll (`mouse.rs`) and the
    // gutter's buttons (`gutter.rs`).
    pub(crate) autoscroll: Option<crate::mouse::Autoscroll>,
    pub(crate) gutter_ui: crate::gutter::GutterUi,
    // ## m4b-t17-secrets-ui (named item): the host's line marks (`line_marks.rs`).
    pub(crate) line_marks: crate::line_marks::LineMarks,
    /// The editor has the focus (the blink runs only then).
    has_focus: bool,
    /// The longest line seen, in bytes (the tier's long-line rule). Edits only grow it (a
    /// shortened longest line is not re-measured per keystroke, which would be O(document));
    /// `set_text` measures it again. ## m4b-t11-editor (named item): crate-visible, so a
    /// reload from disk sets it to the disk text's, measured off the UI thread.
    pub(crate) longest_line: u64,
    // ## m4b-t11-editor (named item)
    /// The reload from disk whose diff runs on the background executor (`reload.rs`);
    /// dropping it cancels it.
    pub(crate) reload: Option<Task<()>>,
    // ## m4b-t11-editor (fix round 1, I2, m1; named items)
    /// The commit being fanned out was measured off the UI thread (`longest_line` is already
    /// the new text's): the fan-out skips `longest_touched`.
    pub(crate) longest_measured: bool,
    /// Lines `longest_touched` measured on the UI thread since the editor was made
    /// ([`EditorView::ui_work`]).
    pub(crate) lines_measured: u64,
    /// The snapshot the fan-out last saw (the scroll rebase and the reveal rule read it).
    fanned: Snapshot,
    /// `commit` marked the probe's input before its dispatch; the fan-out does not mark again.
    input_marked: bool,
    /// The pointer of the right click whose `editor.context_menu` is running (`None` for the
    /// keyboard's Shift+F10 or the menu key): Task 25 opens the menu there, else at the caret.
    context_point: Option<Point<Pixels>>,
    // ## m3c-t31-multi: the selected count, keyed by the model's commit count.
    selected_cache: std::cell::Cell<Option<(u64, u64)>>,
    // ## m5-t07-completion (named item): the completion popup's state (`completion::state`).
    pub(crate) completion: crate::completion::CompletionState,
    // ## m5-t08-diagnostics (named items): the diagnostics field and the hover card.
    pub(crate) diagnostics: crate::diagnostics::DiagnosticsField,
    pub(crate) hover: crate::hover::HoverState,
    // ## m5-t12b (named item): soft wrap's state (`wrap.rs`).
    pub(crate) wrap: crate::wrap::WrapState,
}

impl std::fmt::Debug for EditorView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditorView")
            .field("doc", &self.doc)
            .field("model", &self.model)
            .field("config", &self.config)
            .field("ctx", &self.ctx)
            .field("marks", &self.marks)
            .field("band", &self.band)
            .field("a11y", &self.a11y)
            .field("tier", &self.tier)
            .field("paste", &self.paste)
            .field("input", &self.input)
            .field("commands", &self.commands)
            .finish_non_exhaustive()
    }
}

// ## m3a-f4-ime (EDIT-2)
impl EditorView {
    /// A re-measure of the longest line landed for the current version
    /// (`large_file::after_edit`): the tier follows it, as after an edit.
    pub(crate) fn remeasured(&mut self, longest: u64, cx: &mut Context<Self>) {
        self.longest_line = longest;
        let len = self.model.buffer().len_bytes() as u64;
        if let Some(tier) =
            large_file::update(&mut self.tier, len, self.longest_line, &self.config.tiers)
        {
            cx.emit(EditorEvent::TierChanged(tier));
            cx.notify();
        }
    }
}

/// The repaint hook a service calls when a fresh analysis of the editor's document lands.
fn analysis_landed(weak: WeakEntity<EditorView>) -> crate::service::InvalidateFn {
    Rc::new(move |cx: &mut App| {
        let _ = weak.update(cx, |v, cx| {
            // ## m3c-t32-fold (named exception, fix round 1 I1): the foldable ranges are asked
            // again.
            fold_gutter::on_analysis(v);
            preview::on_update(v, Refresh::AnalysisLanded, cx);
            cx.notify();
        });
    })
}

// ## m5-t24 (named exception)
/// The repaint hook a service calls when a fresh syntax of the editor's document lands (L2
/// highlighting, parser folds): the foldable ranges are asked again and the frame repaints. The
/// Run preview is not asked (R-DF-11): a tree never moves the band.
fn syntax_landed(weak: WeakEntity<EditorView>) -> crate::service::InvalidateFn {
    Rc::new(move |cx: &mut App| {
        let _ = weak.update(cx, |v, cx| {
            fold_gutter::on_analysis(v);
            cx.notify();
        });
    })
}

/// The longest line of `text`, in bytes (the tier's long-line rule).
fn longest_line(text: &str) -> u64 {
    text.split(['\n', '\r']).map(str::len).max().unwrap_or(0) as u64
}

impl EditorView {
    /// An editor over `text` for document `doc`, opened with `service` (disconnected until the
    /// host sets the context).
    pub fn new(
        doc: DocId,
        text: &str,
        cfg: EditorConfig,
        service: Rc<dyn LanguageService>,
        a11y_label: TextFn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // ## m3a-t29-a11y-tiers: the tier state keeps the size and the longest line for the T1
        // banner.
        let tier_state = large_file::open(text.len() as u64, longest_line(text), &cfg.tiers);
        let tier = tier_state.tier;
        let ctx = DocContext {
            connected: false,
            tier,
        };
        let model = EditorModel::new(text, ModelConfig::default());
        let opened_version = model.snapshot().version;
        service.open(doc, &model.snapshot(), ctx, cx);
        let sources = service.decoration_sources(doc);
        let fanned = model.snapshot();
        // A fresh analysis lands: the preview may change, and the decorations repaint.
        // ## m5-t07-completion fix round 1 (named lines): the hook is shared with
        // `set_language_service`.
        service.on_update(doc, analysis_landed(cx.entity().downgrade()));
        // ## m5-t24 (named exception): a fresh syntax repaints without asking the preview.
        service.on_repaint(doc, syntax_landed(cx.entity().downgrade()));
        let focus = cx.focus_handle();
        let subscriptions = vec![
            // ## m4b-refresh-fix: focus listeners run while the window draws (a notify is
            // dropped): what they change is drawn in the next frame, asked for here.
            cx.on_focus(&focus, window, |v, window, cx| {
                v.focused(window, cx);
                hacivat_ui::frame::request_next_frame(window, cx.weak_entity());
            }),
            cx.on_blur(&focus, window, |v, window, cx| {
                v.blurred(window, cx);
                hacivat_ui::frame::request_next_frame(window, cx.weak_entity());
            }),
            // ## m5-t07-completion (named line): the window deactivating closes the popup
            // (UI-EDIT-16 step 10).
            cx.observe_window_activation(window, |v, window, cx| {
                if !window.is_window_active() {
                    crate::completion::state::close(v, cx);
                    // ## m5-t08-hover (named line): the hover card closes too.
                    crate::hover::close_in(v, window, cx);
                }
            }),
        ];
        // ## m3c-t34-editor (named exception): the line endings' state starts from the text.
        let mut view = EditorView {
            doc,
            model,
            ime: ImeCore::default(),
            config: cfg,
            service,
            a11y_label,
            focus,
            ctx,
            marks: MarkStore::default(),
            band: BandState::default(),
            a11y: A11yState::default(),
            tier: tier_state,
            paste: PasteState::default(),
            probe: None,
            layout: None,
            // ## m3c-t41
            placeholder: None,
            placeholder_at: None,
            // ## m3c-narrow
            banner_narrow: false,
            // ## m4b-t21-shots
            host_banner: None,
            banner_narrow_seen: false,
            input: InputState::default(),
            commands: CommandState::default(),
            find: FindState::default(),
            fold: FoldState::default(),
            // ## m5-t12a
            replace: crate::replace::ReplaceState::default(),
            // ## m3c-t33-find (named exception)
            hthumb: crate::scrollbar::ThumbDrag::default(),
            _subscriptions: subscriptions,
            a11y_label_cache: None,
            remeasure: None,
            fanned_version: opened_version,
            sources,
            cache: LayoutCache::default(),
            scroll: ScrollState::default(),
            blink: Blink::default(),
            drag: None,
            autoscroll: None,
            gutter_ui: crate::gutter::GutterUi::default(),
            // ## m4b-t17-secrets-ui (named item)
            line_marks: crate::line_marks::LineMarks::default(),
            has_focus: false,
            longest_line: longest_line(text),
            // ## m4b-t11-editor
            reload: None,
            longest_measured: false,
            lines_measured: 0,
            fanned,
            input_marked: false,
            context_point: None,
            selected_cache: std::cell::Cell::new(None),
            // ## m5-t07-completion
            completion: crate::completion::CompletionState::default(),
            // ## m5-t08-diagnostics
            diagnostics: crate::diagnostics::DiagnosticsField::default(),
            hover: crate::hover::HoverState::default(),
            // ## m5-t12b
            wrap: crate::wrap::WrapState::default(),
        };
        // ## m5-t12b (named line): the switch starts from the setting (D-071: off).
        view.wrap.on = view.config.soft_wrap;
        commands::lines_opened(&mut view);
        view
    }

    /// The editor took the focus: it becomes the `FocusedEditor` the app's commands run on,
    /// and the input handler hears of it (`ime::on_focus`).
    fn focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity().downgrade();
        cx.set_global(FocusedEditor(Some(me)));
        self.has_focus = true;
        self.restart_blink(cx);
        ime::on_focus(self, window, cx);
    }

    /// The editor lost the focus: it stops being the `FocusedEditor` (unless another editor
    /// already took that), and the input handler hears of it (`ime::on_blur`).
    fn blurred(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity().downgrade();
        if cx
            .try_global::<FocusedEditor>()
            .and_then(|f| f.0.as_ref())
            .is_some_and(|f| *f == me)
        {
            cx.set_global(FocusedEditor(None));
        }
        self.has_focus = false;
        self.blink.stop();
        // ## m3c-t31-multi (fix round 1, M2): the press's gesture ends with the focus.
        crate::mouse::end_drag(self);
        // ## m5-t07-completion (named line): the popup closes with the focus (demofix-9).
        crate::completion::state::close(self, cx);
        // ## m5-t08-hover (named line): so does the hover card, unless the focus went into it
        // (the second `editor.show_info`).
        if !crate::hover::focus_inside(self, window) {
            crate::hover::close(self, cx);
        }
        ime::on_blur(self, window, cx);
    }

    /// The document's ID.
    pub fn doc(&self) -> DocId {
        self.doc
    }

    /// The current version, O(1).
    pub fn snapshot(&self) -> Snapshot {
        self.model.snapshot()
    }

    /// Replaces the whole text (`Origin::Program`, one undo group): a restored console. While a
    /// composition is open it waits until the composition ends (Task 27, R-M3-7).
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        // ## m4b-t11-editor (fix round 1, m1; named item): a T2 preview is the file's first
        // part; only the host's `reload_preview` replaces it.
        if self.tier.tier == Tier::Preview {
            return;
        }
        // ## m3a-t27-ime-clipboard (named exception, R-M3-7 corrected): held while composing.
        if ime::defer_while_composing(self, ime::AppEdit::SetText(text.to_string())) {
            return;
        }
        self.replace_all(text, cx);
    }

    // ## m4b-t11-editor (fix round 2, I-fr1-1; named item)
    /// The whole text replaced by `text` now (`set_text`'s body, never held): the caller has
    /// made sure no composition is open (`reload_preview` discards one first).
    pub(crate) fn replace_all(&mut self, text: &str, cx: &mut Context<Self>) {
        let len = self.model.snapshot().buffer.len_bytes();
        let Ok(changes) = ChangeSet::from_edits(len, [(0..len, Arc::from(text))]) else {
            return;
        };
        self.longest_line = longest_line(text);
        self.scroll.known_width = 0.0;
        let ann = self.annotations(UserEvent::Command("set_text"), Origin::Program, cx);
        self.commit(
            Transaction {
                changes,
                selection: Some(SelectionSet::cursor(0)),
                ann,
            },
            cx,
        );
    }

    pub fn set_config(&mut self, cfg: EditorConfig, cx: &mut Context<Self>) {
        // ## m5-t12b (named lines): a changed setting sets the switch (a toggled editor
        // follows the new setting); an unchanged one keeps what the command made of it.
        if cfg.soft_wrap != self.config.soft_wrap {
            crate::wrap::set_on(self, cfg.soft_wrap, cx);
        }
        self.config = cfg;
        // ## m4b-t11-editor (named item): a T2 preview stays read-only whatever the host's
        // configuration says (it is a cut of a larger file; an edit would be saved over it).
        self.config.read_only |= self.tier.tier == Tier::Preview;
        // ## m5-t07-completion (named line): a read-only editor shows no popup.
        if self.config.read_only {
            crate::completion::state::close(self, cx);
        }
        if self.has_focus {
            self.restart_blink(cx);
        }
        cx.notify();
    }

    /// The editor's configuration.
    pub fn config(&self) -> &EditorConfig {
        &self.config
    }

    /// The connection and tier the language service sees.
    pub fn set_doc_context(&mut self, ctx: DocContext, cx: &mut Context<Self>) {
        self.ctx = ctx;
        self.service.set_context(self.doc, ctx, cx);
        preview::on_update(self, Refresh::ContextChanged, cx);
        cx.notify();
    }

    /// The commands' state (Ctrl+M's tab-moves-focus mode, the open context menu; Task 25).
    pub fn command_state(&self) -> &CommandState {
        &self.commands
    }

    /// A polite announcement for assistive technology ("Run would execute lines 3–7", an
    /// execution status), read out by the next frame's live region (`a11y::announce`, Task 29).
    // ## m3a-t29-a11y-tiers: takes `cx` and asks for that frame, so the announcement is not
    // held back until an unrelated repaint (Task 1b re-review note).
    pub fn announce(&self, text: SharedString, cx: &mut Context<Self>) {
        a11y::announce(&self.a11y, text);
        cx.notify();
    }

    // ## m5-t39x-fr1 (I3)
    /// The last polite announcement this editor made ("Fix applied"), whether or not assistive
    /// technology was there to read it.
    pub fn last_announcement(&self) -> Option<SharedString> {
        self.a11y.nodes().last_said.clone()
    }

    /// What the editor's node declares this frame (## m3a-t29-a11y-tiers: called from
    /// `a11y::declare` in `render`, only while assistive technology is active). The label is
    /// evaluated again only when the UI-text generation changes (a language switch).
    pub(crate) fn a11y_frame(&mut self, focused: bool, cx: &App) -> A11yFrame {
        let generation = cx
            .try_global::<hacivat_ui::l10n::UiText>()
            .map_or(0, |t| t.0.generation());
        let label = match &self.a11y_label_cache {
            Some((at, label)) if *at == generation => label.clone(),
            _ => {
                let label = (self.a11y_label)(cx);
                self.a11y_label_cache = Some((generation, label.clone()));
                label
            }
        };
        A11yFrame {
            snapshot: self.model.snapshot(),
            label,
            config: self.config,
            tier: self.tier.tier,
            focused,
            // ## m3c-t32-fold (named exception): folded lines leave the runs; a folded
            // header says how many (fix round 1, M9).
            hidden: fold_gutter::hidden(self),
            fold_notes: fold_gutter::a11y_notes(self, cx),
        }
    }

    /// An IME composition opened or closed (Task 27 calls it on mark and unmark; `commit` when
    /// an edit ends one): the preview freezes while composing (`preview::on_composition`), and
    /// the host hears of it.
    pub(crate) fn composition_changed(&mut self, composing: bool, cx: &mut Context<Self>) {
        // ## m5-t07-completion (named line): a composition starting closes the popup
        // (UI-EDIT-16 step 10, UI-EDIT-12 step 16).
        if composing {
            crate::completion::state::close(self, cx);
            // ## m5-t08-hover (named line)
            crate::hover::close(self, cx);
        }
        preview::on_composition(&mut self.band, composing);
        // ## m3a-t27-ime-clipboard (named exception): `FocusedInput`, the platform's notify
        // owed when an app path ends a composition, the held app edits.
        ime::on_composition_changed(self, composing, cx);
        if !composing {
            preview::on_update(self, Refresh::SelectionMoved, cx);
        }
        cx.emit(EditorEvent::CompositionChanged(composing));
        cx.emit(EditorEvent::StatusChanged);
        cx.notify();
    }

    // ## m3b-t01b-seams: find (Task 33) and folding (Task 32), each one line into its module.

    /// Sets (or clears, `None`) the find query the next steps use.
    // ## m3c-t33-find (named exception): an `Arc`, so the count runs off the UI thread.
    pub fn set_find(&mut self, m: Option<Arc<dyn FindMatcher>>, cx: &mut Context<Self>) {
        // ## m5-t12a fix round 1 (named line): a new query drops a running replace job.
        crate::replace::on_query_changed(self);
        find::set_find(self, m, cx);
    }

    /// Selects the next (`back`: previous) match and answers it; `None` when there is none.
    pub fn find_step(&mut self, back: bool, cx: &mut Context<Self>) -> Option<Range<usize>> {
        find::find_step(self, back, cx)
    }

    /// Selects every match, at most `cap`; answers how many.
    pub fn select_all_matches(&mut self, cap: u32, cx: &mut Context<Self>) -> u32 {
        find::select_all_matches(self, cap, cx)
    }

    /// The find panel's status ("k of N").
    pub fn find_status(&self) -> FindStatus {
        find::status(self)
    }

    // ## m3c-t33-find (named exception, fix round 1 I1/I3): find as you type, off the UI thread.
    /// Selects the first match at or after `origin` (wrapping), else `origin`, as one
    /// selection change; `None` while it waits for the background.
    pub fn find_from(
        &mut self,
        origin: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        find::find_from(self, origin, cx)
    }

    /// The selection find made last (a step, find as you type), while the text is the same.
    pub fn find_made(&self) -> Option<Range<usize>> {
        find::made(self)
    }

    // ## m5-t12a (named items): replace, each one line into `replace.rs`.

    /// Replaces every match of the find query with `r`'s text, as one undo group, off the UI
    /// thread; refused in a read-only editor or without a query. (`replace_all` is the whole
    /// text's replacement, `set_text`'s body.)
    pub fn replace_all_matches(
        &mut self,
        r: Arc<dyn crate::replace::Replacer>,
        cx: &mut Context<Self>,
    ) -> Result<(), crate::replace::ReplaceRefused> {
        crate::replace::replace_all(self, r, cx)
    }

    /// Replaces the main selection when it is a match (its own undo group), then selects the
    /// next match; else only selects the next match. Off the UI thread; refused in a read-only
    /// editor or without a query.
    pub fn replace_next(
        &mut self,
        r: Arc<dyn crate::replace::Replacer>,
        cx: &mut Context<Self>,
    ) -> Result<(), crate::replace::ReplaceRefused> {
        crate::replace::replace_next(self, r, cx)
    }

    /// What the host's replace row shows ("Replaced 5", a replace running).
    pub fn replace_status(&self) -> crate::replace::ReplaceStatus {
        crate::replace::status(self)
    }

    /// The folded ranges.
    pub fn folds(&self) -> &FoldSet {
        fold_gutter::folds(self)
    }

    /// Folds or unfolds at `line` (0-based); `true` when anything changed.
    pub fn toggle_fold_at(&mut self, line: u32, cx: &mut Context<Self>) -> bool {
        fold_gutter::toggle_fold_at(self, line, cx)
    }

    // ## m5-t07-completion (named items)
    /// The key contexts the editor adds over `Editor` now: `CompletionOpen` while the popup is
    /// open, and `CompletionSelected` too while a row is selected (UI-EDIT-16 step 4). The host
    /// pushes them on the editor's focus when `EditorEvent::KeyContextsChanged` says so.
    pub fn key_contexts(&self) -> &'static [&'static str] {
        crate::completion::state::key_contexts(self)
    }

    /// Whether command `id` would act now: the popup's commands only while it is drawn
    /// (accept only with a selection and outside the accept guard, R-M5-61),
    /// `editor.complete` only in an editable editor; every other command, yes. The host's
    /// `enabled` reads it, so a key whose command is off falls through to the editor's
    /// (ADR 0007 `## m5-t01b` M1).
    pub fn command_enabled(&self, id: &str, cx: &App) -> bool {
        crate::completion::state::enabled(self, id, cx.background_executor().now()).unwrap_or(true)
    }

    // ## m5-t07-completion fix round 1 (named item; review m-7)
    /// Hands the document to another language service: the old one closes it, the new one
    /// opens it at the current text and context and takes the repaint hook; the popup closes.
    /// For a host that swaps its analysis (and the app's tests, which drive the completion
    /// popup through a fake service in a real console).
    pub fn set_language_service(
        &mut self,
        service: Rc<dyn LanguageService>,
        cx: &mut Context<Self>,
    ) {
        crate::completion::state::close(self, cx);
        // ## m5-t08-hover (named line)
        crate::hover::close(self, cx);
        self.service.close(self.doc);
        let snap = self.model.snapshot();
        service.open(self.doc, &snap, self.ctx, cx);
        service.on_update(self.doc, analysis_landed(cx.entity().downgrade()));
        // ## m5-t24 (named exception)
        service.on_repaint(self.doc, syntax_landed(cx.entity().downgrade()));
        self.sources = service.decoration_sources(self.doc);
        self.service = service;
        cx.notify();
    }

    /// What the open completion popup shows (`None` while closed).
    pub fn completion_popup(&self) -> Option<crate::completion::PopupView> {
        crate::completion::state::view(self)
    }

    /// The lowest y the completion popup may reach (the host's status bar top); `None`: the
    /// window's bottom. The popup never covers what lies below it.
    pub fn set_popup_bottom(&mut self, bottom: Option<crate::completion::PopupBottom>) {
        self.completion.bottom = bottom;
    }

    // ## m5-t08-diagnostics (named items; ADR 0007 `## m5-t08`)
    /// Replaces `push.source`'s diagnostics in `push.scope` (the whole document when `None`)
    /// with `push.items`, computed at `push.version` and rebased to the current text. Semantic
    /// and lint pushes wait 150 ms; a parse error in the caret's statement waits for the caret
    /// to leave it or a second of idle (R-M5-13).
    pub fn push_diagnostics(
        &mut self,
        push: crate::diagnostics::DiagnosticsPush,
        cx: &mut Context<Self>,
    ) {
        crate::diagnostics::push(self, push, cx);
    }

    /// The diagnostics drawn now (at most 1,000), at the current text, in text order.
    pub fn drawn_diagnostics(&self) -> Vec<crate::diagnostics::EditorDiagnostic> {
        crate::diagnostics::drawn_diagnostics(self)
    }

    // ## m5-t39x-fr1 (M3)
    /// Hands `f` the drawn items in text order without copying them (a host's lookup;
    /// [`Self::drawn_diagnostics`] copies).
    pub fn with_drawn_diagnostics<'v, R>(
        &'v self,
        f: impl FnOnce(&mut dyn Iterator<Item = &'v crate::diagnostics::EditorDiagnostic>) -> R,
    ) -> R {
        crate::diagnostics::with_drawn(self, f)
    }

    /// How many diagnostics the field holds, draws and holds back.
    pub fn diagnostics_summary(&self) -> crate::diagnostics::DiagnosticsSummary {
        crate::diagnostics::summary(self)
    }

    /// The rows the last frame drew a diagnostics glyph on (the gutter's column).
    pub fn diagnostic_rows(&self) -> &[u32] {
        &self.diagnostics.rows
    }

    // ## m5-t08-hover (named items)
    /// What the open hover card shows (`None` while closed).
    pub fn hover_card(&self) -> Option<crate::hover::HoverCardView> {
        crate::hover::view(self)
    }

    /// The keyboard focus is in the hover card (its button, or the card).
    pub fn hover_focused(&self, window: &Window) -> bool {
        crate::hover::focus_inside(self, window)
    }

    // ## m5-t39x (named item; ADR 0007 `## m5-t39x-integration`)
    /// Applies fix `fix` of a drawn diagnostic as the hover card's Apply fix does (the host's
    /// Apply fix, the Problems list's): the service verifies it at the editor's version and its
    /// edits land as one `input.apply_fix` undo group; a fix of another version, or one that
    /// does not verify, changes nothing and the editor says so. `RequestId::NONE` when the
    /// service declined.
    pub fn apply_fix(
        &mut self,
        fix: crate::diagnostics::FixId,
        cx: &mut Context<Self>,
    ) -> crate::service::RequestId {
        crate::hover::request_fix(self, fix, cx)
    }

    /// Runs the editor command `id`; `false` when there is no such command.
    pub fn run_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(command) = command_by_id(id) else {
            return false;
        };
        // ## m3a-t25-editor-commands (review round 1, named exception): never while composing.
        // A seal would split the composition's undo group, and Run refuses then; every other
        // sealing command ends the composition, whose bracket's end seals its group.
        if command.seals_history && !self.ime.is_composing() {
            self.model.seal_history();
        }
        (command.run)(self, window, cx);
        true
    }

    /// Selects the bytes `r` ("go to error"), each end clamped to the text and snapped back to
    /// a character boundary (a server's byte offset may fall inside a character).
    pub fn select_range(&mut self, r: Range<usize>, cx: &mut Context<Self>) {
        // ## m3a-t27-ime-clipboard (named exception, R-M3-7 corrected): held while composing.
        if ime::defer_while_composing(self, ime::AppEdit::SelectRange(r.clone())) {
            return;
        }
        let snap = self.model.snapshot();
        let len = snap.buffer.len_bytes();
        let start = snap
            .buffer
            .snap(r.start.min(len), hacivat_text::Bias::Before);
        let end = snap
            .buffer
            .snap(r.end.min(len), hacivat_text::Bias::Before)
            .max(start);
        let Ok(changes) = ChangeSet::from_edits(len, []) else {
            return;
        };
        let ann = self.annotations(UserEvent::Select, Origin::Program, cx);
        self.commit(
            Transaction {
                changes,
                selection: Some(SelectionSet::single(SelectionRange {
                    anchor: start,
                    head: end,
                    goal_x: None,
                    assoc: hacivat_text::Bias::After,
                })),
                ann,
            },
            cx,
        );
    }

    /// The main caret's bounds in window coordinates (the chooser's anchor): 2 px wide, the
    /// row's height less 2 px. `None` before the first painted frame, or when the last frame
    /// did not paint the caret's line at the current version.
    pub fn caret_bounds(&self) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let snap = self.model.snapshot();
        if layout.version() != snap.version {
            return None;
        }
        crate::paint::caret_rect(layout, snap.selection.main().head)
    }

    /// The caret is drawn in the next frame (focused, and in the visible half of its blink).
    pub fn caret_visible(&self) -> bool {
        self.has_focus && self.blink.visible()
    }

    /// The shape cache's counters (the layout-cache tests and the B3 bench read them).
    pub fn layout_stats(&self) -> LayoutStats {
        self.cache.stats()
    }

    // ## m4b-t11-editor (fix round 1, I2; named item)
    /// A proxy for the UI thread's share of this editor's commits since it was made, counting
    /// the two costs that grow with a change (not a time, and not the fan-out's other work;
    /// the perf gate times it): bytes edited in the rope in place, and lines measured for the
    /// long-line rule. A reload from disk adds neither (its text is built and measured off the
    /// UI thread), whatever its size.
    pub fn ui_work(&self) -> UiWork {
        UiWork {
            rope_edit_bytes: self.model.rope_edit_bytes(),
            lines_measured: self.lines_measured,
        }
    }

    /// The chooser's hover override of the preview band (`None` clears it).
    pub fn set_preview_override(
        &mut self,
        ranges: Option<SmallVec<[Range<usize>; 2]>>,
        cx: &mut Context<Self>,
    ) {
        preview::set_override(&mut self.band, ranges);
        cx.notify();
    }

    /// The status bar's editor segment.
    // ## m3c-t31-multi (named exception, ledger 207): the selected count covers every range
    // and is cached by the model's commit count, so a frame reads it in O(1).
    pub fn status(&self) -> EditorStatus {
        let buf = self.model.buffer();
        let sel = self.model.selection();
        let main = sel.main();
        let line = buf.byte_to_line(main.head);
        // Bounded on a long line (exact within its first 64 KB, Task 10).
        let column = hacivat_text::units::grapheme_column(buf, main.head);
        let key = self.model.commit_count();
        let selected = match self.selected_cache.get() {
            Some((at, n)) if at == key => n,
            _ => {
                let n = sel
                    .ranges()
                    .iter()
                    .map(|r| buf.char_count(r.range()) as u64)
                    .sum();
                self.selected_cache.set(Some((key, n)));
                n
            }
        };
        EditorStatus {
            line: u32::try_from(line + 1).unwrap_or(u32::MAX),
            column: u32::try_from(column + 1).unwrap_or(u32::MAX),
            selected_chars: selected,
            tier: self.tier.tier,
            composing: self.ime.is_composing(),
            carets: u32::try_from(sel.ranges().len()).unwrap_or(u32::MAX),
            // ## m3c-t34-editor (named exception): O(1), kept by the fan-out.
            mixed_line_endings: self.commands.lines.mixed,
            // ## m5-t12b (named item)
            soft_wrap: crate::wrap::status(self),
        }
    }

    // ## m5-t12b (named items)
    /// Whether long lines wrap in this editor (off, on, or on but suspended by Reduced mode).
    pub fn soft_wrap(&self) -> crate::wrap::SoftWrap {
        crate::wrap::status(self)
    }

    /// Turns soft wrap on or off for this editor (what `editor.toggle_soft_wrap` flips; a
    /// host's View menu calls it). The caret's row keeps its place on screen (R-DF-8).
    pub fn set_soft_wrap(&mut self, on: bool, cx: &mut Context<Self>) {
        crate::wrap::set_on(self, on, cx);
    }

    /// The B3 probe (`None` removes it).
    pub fn set_probe(&mut self, probe: Option<Rc<dyn FrameProbe>>) {
        self.probe = probe;
    }

    /// Adds execution marks over byte ranges of `version`.
    pub fn add_exec_marks(
        &mut self,
        version: u64,
        marks: Vec<(MarkKey, Range<usize>)>,
        cx: &mut Context<Self>,
    ) {
        let snap = self.model.snapshot();
        marks::add(
            &mut self.marks,
            version,
            marks,
            self.model.changelog(),
            &snap,
        );
        cx.notify();
    }

    /// Sets a mark's state, its gutter label and its end-of-line status.
    pub fn set_exec_state(
        &mut self,
        key: MarkKey,
        state: ExecMarkState,
        label: Option<TextFn>,
        eol: Option<TextFn>,
        cx: &mut Context<Self>,
    ) {
        marks::set_state(&mut self.marks, key, state, label, eol);
        cx.notify();
    }

    // ## m3a-t33-exec-ui (named exception)
    /// Sets a mark's short form, shown on a long line instead of its end-of-line status
    /// (`marks::set_short`).
    pub fn set_exec_short(&mut self, key: MarkKey, short: Option<TextFn>, cx: &mut Context<Self>) {
        marks::set_short(&mut self.marks, key, short);
        cx.notify();
    }

    pub fn clear_exec_marks(&mut self, cx: &mut Context<Self>) {
        marks::clear(&mut self.marks);
        cx.notify();
    }

    /// The marks (the gutter's state).
    pub fn marks(&self) -> &MarkStore {
        &self.marks
    }

    // ## m4b-t21-shots (named items, ADR 0007 `## m4b-t21`)
    /// Lets the host draw the large-file banner itself while `draws(cx)` answers `true` (the
    /// app's Run-as-script strip goes under the T2 banner, `design/m4b-scripts` surface 9, and
    /// outside the editor, so its buttons keep their Tab order before the code). While it
    /// does, the editor's column holds no banner; the host draws [`EditorView::banner_element`]
    /// and notifies the editor whenever the answer changes.
    pub fn set_host_banner(&mut self, draws: Option<HostBanner>, cx: &mut Context<Self>) {
        self.host_banner = draws;
        cx.notify();
    }

    /// Whether the editor's own column draws the banner now (no host draws it).
    pub(crate) fn banner_in_column(&self, cx: &App) -> bool {
        !self.host_banner.as_ref().is_some_and(|draws| draws(cx))
    }

    /// The large-file banner for a host that draws it itself, in its condensed form (fix
    /// round 1, m1: the narrow form at the editor's last width, whose body gives up its height
    /// first and whose well keeps its title, so the rows the host stacks around it leave the
    /// code its room); `None` in T0.
    pub fn banner_element(
        &self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<hacivat_ui_core::gpui_surface::AnyElement> {
        let width = self
            .layout
            .as_ref()
            .map(|l| l.bounds.size.width)
            .unwrap_or_else(|| window.viewport_size().width);
        large_file::banner(&self.tier, Some(width), window, cx)
    }

    // ## m4b-t21-shots fix round 1 (named item; m1)
    /// The height of one line of code (a host keeps the code area at least two lines tall).
    pub fn line_height(cx: &App) -> Pixels {
        crate::theme::EditorTheme::get(cx).line_height
    }

    // ## m4b-t21-shots fix round 2 (named item; m-a)
    /// The height that shows `lines` whole lines of code: the code's top inset and the lines.
    pub fn code_height(lines: usize, cx: &App) -> Pixels {
        hacivat_ui_core::gpui_surface::px(crate::scroll::TOP_PAD)
            + Self::line_height(cx) * lines as f32
    }

    // ## m4b-t17-secrets-ui (named items, ADR 0007 `## m4b-t17`)
    /// Replaces the host's line marks with `marks`, byte ranges of the text at `version`
    /// (rebased to the current text; `line_marks.rs`).
    pub fn set_line_marks(
        &mut self,
        version: u64,
        marks: Vec<crate::line_marks::LineMark>,
        cx: &mut Context<Self>,
    ) {
        let snap = self.model.snapshot();
        crate::line_marks::set(
            &mut self.line_marks,
            version,
            marks,
            self.model.changelog(),
            &snap,
        );
        cx.notify();
    }

    /// The lines (0-based, ascending) the host's line marks are on now.
    pub fn line_mark_lines(&self) -> Vec<u32> {
        crate::line_marks::lines(&self.line_marks, self.model.buffer())
    }

    // ## m4b-t17-secrets-ui fix round 1 (named item)
    /// The rows (0-based) whose line-mark glyph the last painted frame drew (a shown ▶ or an
    /// execution mark's glyph holds the others' slots).
    pub fn line_mark_rows(&self) -> &[u32] {
        &self.line_marks.painted
    }

    /// The last painted frame (Task 27's `bounds_for_range`, `character_index_for_point`).
    pub fn last_layout(&self) -> Option<&FrameLayout> {
        self.layout.as_ref()
    }

    // ## m3c-t41 (named exception)
    /// The sentence an empty document shows on its first line, in `text-3`, wrapping in the
    /// text area ("Write SQL here. ⌘↵ runs the statement at the caret."); `None`: none.
    pub fn set_placeholder(&mut self, text: Option<TextFn>, cx: &mut Context<Self>) {
        self.placeholder = text;
        cx.notify();
    }

    /// The placeholder over the first line of an empty document, placed by the last painted
    /// frame (a frame is asked for while it has none, or when the text area moved).
    /// ## m3c-narrow: in a narrow editor, under the first line (`PLACEHOLDER_MIN_PX`).
    fn placeholder_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<hacivat_ui_core::gpui_surface::AnyElement> {
        use hacivat_ui_core::gpui_surface::{IntoElement as _, anchored, point, px};
        let text = self.placeholder.as_ref()?;
        if self.model.snapshot().buffer.len_bytes() > 0 {
            self.placeholder_at = None;
            return None;
        }
        let Some(layout) = self.layout.as_ref() else {
            window.request_animation_frame();
            return None;
        };
        let rows = layout.rows();
        if self.placeholder_at != Some(rows.bounds) {
            self.placeholder_at = Some(rows.bounds);
            window.request_animation_frame();
        }
        let t = hacivat_ui_core::theme::Theme::get(cx).tokens;
        let x = layout.origin_x as f32;
        let width = (f32::from(rows.bounds.right()) - x - t.spacing.md).max(0.0);
        // ## m3c-narrow (F10; design/m3b-safe surface 24): where the text area leaves the
        // sentence less than `PLACEHOLDER_MIN_PX` (a pane at the split floor), it wraps under
        // the first line across the editor's whole width instead, so it never runs past the
        // pane's bottom.
        let (x, y, width) = if width < PLACEHOLDER_MIN_PX {
            let left = f32::from(layout.bounds.left()) + t.spacing.md;
            let right = f32::from(rows.bounds.right()) - t.spacing.md;
            (
                left,
                rows.first_y + rows.line_height,
                (right - left).max(0.0),
            )
        } else {
            (x, rows.first_y, width)
        };
        let style = hacivat_ui_core::theme::TypeStyle {
            line_height: f32::from(rows.line_height),
            ..t.type_ramp.body
        };
        Some(
            anchored()
                .position(point(px(x), y))
                .snap_to_window()
                .child(
                    div().w(px(width)).child(
                        hacivat_ui::text::paragraph(
                            text(cx),
                            hacivat_ui::text::TextSource::Fluent,
                            style,
                            t.colors.text_3.to_hsla(),
                        )
                        .id("editor-placeholder"),
                    ),
                )
                .into_any_element(),
        )
    }

    /// The editor's accessible label.
    pub fn a11y_label(&self, cx: &App) -> SharedString {
        (self.a11y_label)(cx)
    }

    /// Applies `tr`, an edit that is not the IME's own, through `ImeCore::dispatch` (an open
    /// composition is committed first, so the edit never joins its undo group: UI-EDIT-12
    /// step 9), then [`EditorView::apply_committed`] (Task 19 owns this path). A composition the
    /// dispatch ended is reported (`composition_changed`) even when the edit is vetoed.
    pub(crate) fn commit(&mut self, tr: Transaction, cx: &mut Context<Self>) -> Option<Committed> {
        let event = tr.ann.user_event;
        // The probe's input mark comes before the dispatch, so B3 counts it (a paste's apply
        // is not small).
        self.mark_input(cx);
        self.input_marked = true;
        let was_composing = self.ime.is_composing();
        let result = self.ime.dispatch(&mut self.model, tr);
        if was_composing && !self.ime.is_composing() {
            self.composition_changed(false, cx);
        }
        let Ok(committed) = result else {
            self.input_marked = false;
            return None;
        };
        Some(self.apply_committed(committed, event, cx))
    }

    // ## m4b-t11-editor (fix round 1, I2; named item)
    /// [`EditorView::commit`] with `after`, the text `tr` makes, built off the UI thread
    /// (`ImeCore::dispatch_prebuilt`): the reload from disk's landing.
    pub(crate) fn commit_prebuilt(
        &mut self,
        tr: Transaction,
        after: TextBuffer,
        cx: &mut Context<Self>,
    ) -> Option<Committed> {
        let event = tr.ann.user_event;
        self.mark_input(cx);
        self.input_marked = true;
        let was_composing = self.ime.is_composing();
        let result = self.ime.dispatch_prebuilt(&mut self.model, tr, after);
        if was_composing && !self.ime.is_composing() {
            self.composition_changed(false, cx);
        }
        let Ok(committed) = result else {
            self.input_marked = false;
            return None;
        };
        Some(self.apply_committed(committed, event, cx))
    }

    /// Runs `editor.context_menu` for a right click at `at` (window coordinates): the pointer
    /// is readable through [`EditorView::context_menu_point`] while the command runs, so the
    /// menu opens there even when the click fell inside the selection, far from the caret.
    pub(crate) fn open_context_menu_at(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_point = Some(at);
        self.run_command("editor.context_menu", window, cx);
        self.context_point = None;
    }

    /// Where the running `editor.context_menu` should open: the right click's pointer, or
    /// `None` when the keyboard asked (Task 25 then opens it at `caret_bounds()`).
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "Task 25's editor.context_menu reads it")
    )]
    pub(crate) fn context_menu_point(&self) -> Option<Point<Pixels>> {
        self.context_point
    }

    /// Annotations for an edit made now (the GPUI executor's clock, so a test on the fake
    /// clock drives the typing window).
    pub(crate) fn annotations(
        &self,
        user_event: UserEvent,
        origin: Origin,
        cx: &App,
    ) -> Annotations {
        Annotations {
            user_event,
            add_to_history: true,
            time: cx.background_executor().now(),
            origin,
        }
    }

    /// The probe's input mark: once per input (a committed transaction, a wheel step).
    pub(crate) fn mark_input(&self, cx: &App) {
        if let Some(probe) = &self.probe {
            probe.input(cx.background_executor().now());
        }
    }

    // ## m3a-t36-benches (fix round 1, named exception): the input handler marks at its entry.
    /// The input handler's entry (typed text, a composition update): marks the probe before
    /// the model edits, as `commit` does, so the fan-out does not mark again.
    pub(crate) fn mark_input_at_entry(&mut self, cx: &App) {
        self.mark_input(cx);
        self.input_marked = true;
    }

    /// The input handler's edit ended, applied or vetoed: the fan-out owes no mark.
    pub(crate) fn input_handled(&mut self) {
        self.input_marked = false;
    }
    // ## end m3a-t36-benches

    /// Scrolls by `dy` pixels with the last frame's metrics (nothing before the first frame).
    pub(crate) fn scroll_by(&mut self, dy: f64) {
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let rows = layout.rows();
        let lines = u32::try_from(self.model.buffer().len_lines()).unwrap_or(u32::MAX);
        // ## m3c-t32-fold (named exception): folded lines take no height.
        let lh = f64::from(f32::from(rows.line_height));
        let view_h = f64::from(f32::from(rows.bounds.size.height));
        let mut map = fold_gutter::height_map(self, lines, lh);
        // ## m5-t12b fix round 1 (C1; named lines): scrolling up with wrap on lands on lines
        // no frame has laid out, whose rows are estimates (low, for words that pack badly):
        // the rows the move passes are measured first, so the content moves by `dy` exactly.
        if dy < 0.0 && crate::wrap::current(self).is_some() && lh > 0.0 {
            let buf = self.model.buffer().clone();
            let line = self.scroll.anchor.line;
            crate::wrap::measure_line(self, &buf, line);
            let rows = (-dy / lh).ceil() as u32 + 1;
            crate::wrap::measure_above(self, &buf, &map, line, rows);
            map = fold_gutter::height_map(self, lines, lh);
        }
        self.scroll.scroll_by(&map, dy, view_h);
    }

    /// Restarts the caret blink after an input (or a focus, or a configuration change):
    /// solid now, blinking after a half-period of no input, solid and stopped after 10 s idle;
    /// never under reduced motion or with the blink off (NOTES open question 3).
    fn restart_blink(&mut self, cx: &mut Context<Self>) {
        let epoch = self.blink.restart(cx.background_executor().now());
        let blinks = self.has_focus
            && self.config.caret_blink == crate::config::CaretBlink::System
            && !self.config.reduced_motion
            && !cx.reduce_motion();
        if !blinks {
            self.blink.stop();
            return;
        }
        // The running timer (if any) belongs to an older epoch; a fresh one counts the
        // half-period from this input.
        self.blink.task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BLINK_HALF).await;
                let go = this
                    .update(cx, |v, cx| {
                        let now = cx.background_executor().now();
                        let go = v.blink.tick(epoch, now);
                        cx.notify();
                        go
                    })
                    .unwrap_or(false);
                if !go {
                    break;
                }
            }
        }));
    }

    /// The one entry for every `Committed`, whatever produced it (review round 2): a
    /// transaction (`commit`), `EditorModel::undo`/`redo` (Task 25: `UserEvent::Undo`/`Redo`),
    /// `ImeCore::mark`/`commit` (Task 27: `UserEvent::InputTypeCompose`/`InputType`). It lets
    /// the marks, the language service, the tier, the preview, the input handler and the host
    /// know, in that order.
    ///
    /// It reads `version`, `buffer_changed` and `desc` only (never a literal or an exhaustive
    /// destructure, so Task 5's extra fields compile here), and a `Committed` whose version did
    /// not move is selection-only whatever its other fields say.
    pub(crate) fn apply_committed(
        &mut self,
        committed: Committed,
        event: UserEvent,
        cx: &mut Context<Self>,
    ) -> Committed {
        // A commit that did not come through `commit` (undo, redo, an IME mark) marks here.
        if !std::mem::take(&mut self.input_marked) {
            self.mark_input(cx);
        }
        let snap = self.model.snapshot();
        let text_changed = committed.buffer_changed && committed.version != self.fanned_version;
        self.fanned_version = committed.version;
        let prev = std::mem::replace(&mut self.fanned, snap.clone());
        if text_changed {
            self.scroll
                .rebase(&prev.buffer, &snap.buffer, &committed.desc);
        }
        // ## m5-t12b (named line): the wrapped rows follow the text (only the touched lines are
        // estimated again).
        crate::wrap::on_commit(self, &prev, &snap, &committed.desc, text_changed);
        if reveals(&prev, &snap, &committed, text_changed) {
            self.scroll.reveal = true;
        }
        marks::on_commit(&mut self.marks, &committed, self.model.changelog(), &snap);
        // ## m4b-t17-secrets-ui (named line): the host's line marks follow the text.
        crate::line_marks::on_commit(&mut self.line_marks, &committed);
        // ## m3b-t01b-seams: folds follow the text; find matches go stale (Tasks 32, 33).
        // ## m3c-t32-fold (named exception, fix round 1 M2): only a text change maps them.
        fold_gutter::on_commit(self, &committed, text_changed);
        // ## m3c-t33-find (named exception): a text change recounts (it spawns the count).
        find::on_commit(self, &committed, text_changed, cx);
        // ## m3c-t34-editor (named exception): the host hears of mixed line endings.
        commands::lines_after_commit(self, text_changed, cx);
        if text_changed {
            self.service.change(self.doc, &snap, &committed.desc, cx);
            let text_len = snap.buffer.len_bytes() as u64;
            // Nothing per keystroke is O(document): the longest line grows with the lines an
            // edit touched (bounded by the edit, not the document).
            // ## m4b-t11-editor (fix round 1, I2): not for a text measured off the UI thread.
            if let Some(dirty) = &committed.dirty
                && !std::mem::take(&mut self.longest_measured)
            {
                let (longest, lines) = longest_touched(&snap.buffer, dirty.clone());
                self.lines_measured += lines;
                self.longest_line = self.longest_line.max(longest);
            }
            // ## m3a-f4-ime (EDIT-2): no line is longer than the document.
            self.longest_line = self.longest_line.min(text_len);
            if let Some(tier) = large_file::update(
                &mut self.tier,
                text_len,
                self.longest_line,
                &self.config.tiers,
            ) {
                cx.emit(EditorEvent::TierChanged(tier));
            }
            large_file::after_edit(self, cx);
            cx.emit(EditorEvent::Changed {
                version: committed.version,
            });
        } else {
            cx.emit(EditorEvent::SelectionChanged {
                version: committed.version,
            });
        }
        // ## m5-t07-completion (named line): the popup refilters, follows or closes (after the
        // service heard of the change, so a request it makes is for a version it knows).
        crate::completion::state::on_commit(self, &committed, event, text_changed, cx);
        // ## m5-t08-diagnostics (named lines): the diagnostics follow the text (an execution
        // error's statement edited goes stale; a held parse error shows once the caret left its
        // statement); typing closes the hover card.
        crate::diagnostics::on_commit(self, &committed, text_changed, cx);
        crate::hover::on_commit(self, text_changed, cx);
        let why = if text_changed {
            Refresh::Changed
        } else {
            Refresh::SelectionMoved
        };
        preview::on_update(self, why, cx);
        ime::after_commit(self, &committed, event, cx);
        // ## m3c-t31-multi (named exception): the Linux primary selection follows the main
        // selection (`clipboard::selection_changed`; nothing elsewhere).
        crate::clipboard::selection_changed(self, cx);
        if self.has_focus {
            self.restart_blink(cx);
        }
        cx.emit(EditorEvent::StatusChanged);
        cx.notify();
        committed
    }
}

/// Whether a commit from `prev` to `snap` reveals the main caret: it changed the main selection
/// (a selection-only commit), moved the caret beyond where mapping through the change puts it,
/// or edited at it. An edit elsewhere that leaves the caret where it was (an edit above the
/// view) keeps the scroll position.
fn reveals(prev: &Snapshot, snap: &Snapshot, committed: &Committed, text_changed: bool) -> bool {
    let head = snap.selection.main().head;
    let old = prev.selection.main().head;
    if !text_changed {
        return snap.selection.main().range() != prev.selection.main().range() || head != old;
    }
    if let Some(d) = &committed.dirty
        && d.start <= head
        && head <= d.end
    {
        return true;
    }
    let fits = committed.desc.len_old() == prev.buffer.len_bytes();
    let mapped = fits
        .then(|| committed.desc.map_pos(old, Bias::After, MapMode::Simple))
        .flatten();
    mapped != Some(head)
}

/// The longest line, in bytes, among the lines `dirty` touches (O(touched lines)).
/// ## m4b-t11-editor (fix round 1): with the number of lines it measured.
fn longest_touched(buf: &TextBuffer, dirty: Range<usize>) -> (u64, u64) {
    let first = buf.byte_to_line(dirty.start);
    let last = buf.byte_to_line(dirty.end);
    let longest = (first..=last)
        .map(|l| buf.line_range(l, false).len() as u64)
        .max()
        .unwrap_or(0);
    (longest, (last - first + 1) as u64)
}

// ## m4b-t11-editor (fix round 1, I2)
/// What [`EditorView::ui_work`] counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UiWork {
    /// Bytes deleted plus inserted in the rope in place on the UI thread.
    pub rope_edit_bytes: u64,
    /// Lines the fan-out measured for the long-line rule.
    pub lines_measured: u64,
}

impl Focusable for EditorView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EventEmitter<EditorEvent> for EditorView {}

impl Render for EditorView {
    /// A focusable column with the large-file banner's slot, the editor element (the text area
    /// with its gutter, its input handler, every module seam) and the commands' overlay.
    /// ## m3a-t29-a11y-tiers: the column itself is the editor's accessibility node
    /// (`a11y::declare`).
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // ## m3c-narrow: the banner's form follows the width the last frame gave the editor
        // (`prepaint_frame` asks for one more frame when it crossed the narrow line).
        // ## m3c-narrow (fix round 1, M5): only while a banner shows.
        // ## m4b-t21-shots (named lines): none while the host draws it.
        let in_column = self.banner_in_column(cx);
        let narrow_seen = self
            .layout
            .as_ref()
            .map(|l| l.bounds.size.width)
            .filter(|w| large_file::shows_banner(&self.tier) && large_file::narrow(*w));
        self.banner_narrow_seen = narrow_seen.is_some();
        let narrow = narrow_seen.filter(|_| in_column);
        self.banner_narrow = narrow.is_some();
        let banner = if in_column {
            large_file::banner(&self.tier, narrow, window, cx)
        } else {
            None
        };
        let overlay = commands::overlay(self, window, cx);
        // ## m5-t07-completion (named line): the completion popup, an editor-owned overlay.
        let completion = crate::completion::popup::overlay(self, window, cx);
        // ## m5-t08-hover (named line): the hover card, an editor-owned overlay.
        let hover = crate::hover::overlay(self, window, cx);
        // ## m3c-t41
        let placeholder = self.placeholder_element(window, cx);
        let text = EditorElement::new(
            cx.entity(),
            self.focus.clone(),
            ("editor-text", self.doc.0).into(),
        );
        let column = div()
            .id(("editor", self.doc.0))
            // ## m3c-narrow (fix round 1, I1): the column's box, for the scene checks.
            .debug_selector(|| "editor-column".to_string())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col();
        // ## m3a-t29-a11y-tiers: the focusable column is the editor's accessibility node (built
        // only while assistive technology is active).
        a11y::declare(column, self, window, cx)
            .children(banner)
            .child(text)
            .children(overlay)
            // ## m5-t07-completion
            .children(completion)
            // ## m5-t08-hover
            .children(hover)
            // ## m3c-t41
            .children(placeholder)
    }
}

// ## m3a-t19-editor-view: tests of the view's crate-private paths (an edit with a mapped
// selection, the IME core's state).
#[cfg(test)]
mod t19_tests {
    use std::cell::RefCell;

    use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, div, px};

    use super::*;
    use crate::service::FailClosedService;

    struct Host {
        editor: Entity<EditorView>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(800.0)).h(px(600.0)).child(self.editor.clone())
        }
    }

    fn open(cx: &mut TestAppContext, text: String) -> (Entity<EditorView>, &mut VisualTestContext) {
        let slot: Rc<RefCell<Option<Entity<EditorView>>>> = Rc::default();
        let out = slot.clone();
        let (_, vcx) = cx.add_window_view(move |window, cx| {
            let editor = cx.new(|cx| {
                EditorView::new(
                    DocId(5),
                    &text,
                    EditorConfig::default(),
                    Rc::new(FailClosedService),
                    Rc::new(|_: &App| "Console 1".into()),
                    window,
                    cx,
                )
            });
            *out.borrow_mut() = Some(editor.clone());
            Host { editor }
        });
        let editor = slot.borrow().clone().unwrap();
        draw(vcx);
        (editor, vcx)
    }

    fn draw(vcx: &mut VisualTestContext) {
        vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
        vcx.run_until_parked();
    }

    /// The first painted line and its text.
    fn first_row(e: &Entity<EditorView>, vcx: &VisualTestContext) -> (u32, String) {
        vcx.read(|cx| {
            let v = e.read(cx);
            let line = v.last_layout().unwrap().rows().first_line;
            let buf = v.snapshot().buffer;
            let r = buf.line_range(line as usize, false);
            (line, buf.slice(r).into_owned())
        })
    }

    #[gpui::test]
    fn scroll_keeps_the_anchor_across_edits_above(cx: &mut TestAppContext) {
        let text: String = (0..200).map(|i| format!("line {i}\n")).collect();
        let (e, vcx) = open(cx, text);
        // Go to line 120: the view scrolls just enough to show it.
        let at = vcx.read(|cx| e.read(cx).snapshot().buffer.line_to_byte(120));
        e.update(vcx, |v, cx| v.select_range(at..at, cx));
        draw(vcx);
        let (line, shown) = first_row(&e, vcx);
        assert!(line > 80, "scrolled to line 120: first {line}");
        // Three lines inserted at the top, the caret mapped: the content stays still.
        e.update(vcx, |v, cx| {
            let len = v.model.buffer().len_bytes();
            let ann = v.annotations(UserEvent::InputPaste, Origin::User, cx);
            v.commit(
                Transaction {
                    changes: ChangeSet::from_edits(len, [(0..0, Arc::from("a\nb\nc\n"))]).unwrap(),
                    selection: None,
                    ann,
                },
                cx,
            );
        });
        draw(vcx);
        let (moved, still) = first_row(&e, vcx);
        assert_eq!((moved, still.as_str()), (line + 3, shown.as_str()));
        // Typing at a caret scrolled out of view brings it back.
        e.update(vcx, |v, _| {
            v.scroll = ScrollState::default();
        });
        draw(vcx);
        assert_eq!(first_row(&e, vcx).0, 0);
        e.update_in(vcx, |v, window, cx| {
            hacivat_ui_core::gpui_surface::EntityInputHandler::replace_text_in_range(
                v, None, "x", window, cx,
            );
        });
        draw(vcx);
        let caret_line = vcx.read(|cx| {
            let v = e.read(cx);
            let s = v.snapshot();
            s.buffer.byte_to_line(s.selection.main().head) as u32
        });
        let rows = vcx.read(|cx| *e.read(cx).last_layout().unwrap().rows());
        assert!(
            rows.first_line <= caret_line && caret_line <= rows.last_line,
            "{caret_line} in {rows:?}"
        );
    }

    // ## m3a-t27-ime-clipboard (named exception: R-M3-7's corrected ruling replaces "commit
    // the composition first" for these two; GPUI cannot discard the platform's composition).
    /// `set_text` and `select_range` are not the IME's edits: while a composition is open they
    /// wait, and apply once it ends, so neither joins its undo group (UI-EDIT-12 step 9) and
    /// the platform's copy never lands beside them.
    #[gpui::test]
    fn programmatic_edits_wait_for_the_composition_to_end(cx: &mut TestAppContext) {
        let (e, vcx) = open(cx, "SELECT ".to_string());
        let events: Rc<RefCell<Vec<String>>> = Rc::default();
        let seen = events.clone();
        vcx.update(|_, cx| {
            cx.subscribe(&e, move |_, ev: &EditorEvent, _| {
                seen.borrow_mut().push(format!("{ev:?}"));
            })
            .detach();
        });
        let mark = |e: &Entity<EditorView>, vcx: &mut VisualTestContext| {
            e.update(vcx, |v, cx| {
                let now = cx.background_executor().now();
                let c = v
                    .ime
                    .mark(&mut v.model, None, "ş", None, now)
                    .expect("the mark applies");
                v.apply_committed(c, UserEvent::InputTypeCompose, cx);
                assert!(v.ime.is_composing());
            });
        };
        let unmark = |e: &Entity<EditorView>, vcx: &mut VisualTestContext| {
            e.update_in(vcx, |v, window, cx| {
                hacivat_ui_core::gpui_surface::EntityInputHandler::unmark_text(v, window, cx);
            });
            vcx.run_until_parked();
        };
        mark(&e, vcx);
        e.update(vcx, |v, cx| v.set_text("SELECT 2", cx));
        assert_eq!(
            vcx.read(|cx| e.read(cx).snapshot().buffer.to_string()),
            "şSELECT "
        );
        unmark(&e, vcx);
        vcx.read(|cx| {
            let v = e.read(cx);
            assert!(!v.ime.is_composing());
            assert_eq!(v.snapshot().buffer.to_string(), "SELECT 2");
            assert_eq!(
                v.model.undo_depth(),
                2,
                "the composition and set_text: two groups"
            );
        });
        assert!(
            events
                .borrow()
                .iter()
                .any(|e| e == "CompositionChanged(false)"),
            "{:?}",
            events.borrow()
        );
        mark(&e, vcx);
        e.update(vcx, |v, cx| v.select_range(0..6, cx));
        assert_ne!(
            vcx.read(|cx| e.read(cx).snapshot().selection.main().range()),
            0..6
        );
        unmark(&e, vcx);
        vcx.read(|cx| {
            let v = e.read(cx);
            assert!(!v.ime.is_composing());
            assert_eq!(v.snapshot().selection.main().range(), 0..6);
            assert_eq!(v.model.undo_depth(), 3);
        });
    }

    // ## m3a-t19-editor-view (review round 1)

    /// Counts the probe's input marks.
    #[derive(Default)]
    struct Inputs(std::cell::Cell<u32>);

    impl FrameProbe for Inputs {
        fn input(&self, _: std::time::Instant) {
            self.0.set(self.0.get() + 1);
        }
        fn painted(&self, _: &mut App) {}
    }

    /// The input mark comes before the dispatch: a vetoed edit still counts as an input, a
    /// commit through `commit` counts once, and a `Committed` made elsewhere (undo, an IME
    /// mark) is marked by the fan-out.
    #[gpui::test]
    fn the_probe_marks_input_before_the_dispatch(cx: &mut TestAppContext) {
        let (e, vcx) = open(cx, "SELECT 1".to_string());
        let probe = Rc::new(Inputs::default());
        let p: Rc<dyn FrameProbe> = probe.clone();
        e.update(vcx, |v, cx| {
            v.set_probe(Some(p));
            let ann = v.annotations(UserEvent::InputType, Origin::User, cx);
            // A change built for another text length: vetoed by the model.
            let stale = Transaction {
                changes: ChangeSet::from_edits(3, [(0..0, Arc::from("x"))]).unwrap(),
                selection: None,
                ann,
            };
            assert!(v.commit(stale, cx).is_none());
            assert_eq!(probe.0.get(), 1, "the attempt was an input");
            let ok = Transaction {
                changes: ChangeSet::from_edits(8, [(8..8, Arc::from(";"))]).unwrap(),
                selection: None,
                ann,
            };
            assert!(v.commit(ok, cx).is_some());
            assert_eq!(probe.0.get(), 2, "once per commit");
            let now = cx.background_executor().now();
            let c = v
                .ime
                .mark(&mut v.model, None, "ş", None, now)
                .expect("the mark applies");
            v.apply_committed(c, UserEvent::InputTypeCompose, cx);
            assert_eq!(probe.0.get(), 3, "a Committed made outside `commit`");
        });
    }

    // ## m3a-t36-benches (fix round 1, named exception): typed text marks at handler entry.

    /// What happened, in order: the probe's input mark and the model's edit.
    #[derive(Default)]
    struct Order(RefCell<Vec<&'static str>>);

    struct OrderProbe(Rc<Order>);

    impl FrameProbe for OrderProbe {
        fn input(&self, _: std::time::Instant) {
            self.0.0.borrow_mut().push("input");
        }
        fn painted(&self, _: &mut App) {}
    }

    /// Logs each edit as the model applies it (a filter runs inside the dispatch).
    struct OrderFilter(Rc<Order>);

    impl hacivat_text::TransactionFilter for OrderFilter {
        fn filter(
            &self,
            _: &hacivat_text::EditorModel,
            tr: Transaction,
        ) -> Result<Transaction, hacivat_text::Veto> {
            self.0.0.borrow_mut().push("edit");
            Ok(tr)
        }
    }

    /// Typed text and composition updates come through the input handler, not `commit`: the
    /// probe is marked at the handler's entry, before the model edits (B3's probe point, M0
    /// addendum finding 6), and once per input.
    #[gpui::test]
    fn typed_text_marks_the_probe_before_the_edit(cx: &mut TestAppContext) {
        use hacivat_ui_core::gpui_surface::EntityInputHandler as _;
        let (e, vcx) = open(cx, "SELECT 1".to_string());
        let order = Rc::new(Order::default());
        e.update_in(vcx, |v, window, cx| {
            v.set_probe(Some(Rc::new(OrderProbe(order.clone()))));
            v.model.add_filter(Box::new(OrderFilter(order.clone())));
            v.replace_text_in_range(None, "x", window, cx);
            assert_eq!(*order.0.borrow(), ["input", "edit"], "a typed character");
            order.0.borrow_mut().clear();
            v.replace_and_mark_text_in_range(None, "ş", None, window, cx);
            assert_eq!(*order.0.borrow(), ["input", "edit"], "a composition update");
            order.0.borrow_mut().clear();
            v.replace_text_in_range(None, "ş", window, cx);
            assert_eq!(
                *order.0.borrow(),
                ["input", "edit"],
                "the composition's commit"
            );
        });
    }

    /// A composition is underlined 1 px in `text` ink under its whole range, and its active
    /// clause (the selection inside it) 2 px, on one baseline.
    #[gpui::test]
    fn the_composition_is_underlined_and_its_clause_thicker(cx: &mut TestAppContext) {
        let (e, vcx) = open(cx, "SELECT ".to_string());
        e.update(vcx, |v, cx| {
            let len = v.model.buffer().len_bytes();
            v.select_range(len..len, cx);
            let now = cx.background_executor().now();
            let c = v
                .ime
                .mark(&mut v.model, None, "nihao", Some(0..2), now)
                .expect("the mark applies");
            v.apply_committed(c, UserEvent::InputTypeCompose, cx);
        });
        draw(vcx);
        let ink = vcx.read(|cx| crate::theme::EditorTheme::get(cx).ime_underline);
        let (x, quads) = vcx.update(|window, cx| {
            let v = e.read(cx);
            let l = v.last_layout().unwrap();
            let x = |b: usize| f32::from(l.x_for_offset(b).unwrap());
            let scale = window.scale_factor();
            let quads: Vec<(f32, f32, f32, f32)> = window
                .painted_quads()
                .iter()
                .filter(|q| q.background.as_solid() == Some(ink))
                .map(|q| {
                    let b = q.bounds;
                    (
                        b.origin.x.0 / scale,
                        b.origin.y.0 / scale,
                        b.size.width.0 / scale,
                        b.size.height.0 / scale,
                    )
                })
                .collect();
            ((x(7), x(9), x(12)), quads)
        });
        let close = |a: f32, b: f32| (a - b).abs() < 0.05;
        let whole = quads
            .iter()
            .find(|q| close(q.3, 1.0))
            .expect("the 1 px underline");
        let clause = quads
            .iter()
            .find(|q| close(q.3, 2.0))
            .expect("the 2 px clause");
        assert!(
            close(whole.0, x.0) && close(whole.2, x.2 - x.0),
            "{quads:?}"
        );
        assert!(
            close(clause.0, x.0) && close(clause.2, x.1 - x.0),
            "{quads:?}"
        );
        assert!(close(whole.1, clause.1), "one baseline");
        // 3 px under GPUI's own baseline, so below the row's middle (the test text system's
        // metrics put the baseline near the row's bottom).
        assert!(whole.1 > 6.0 + 9.0, "under the text: {whole:?}");
    }

    /// The right click's pointer is readable only while its `editor.context_menu` runs, so a
    /// later Shift+F10 opens at the caret, never at an old pointer.
    #[gpui::test]
    fn the_context_menu_pointer_is_scoped_to_the_right_click(cx: &mut TestAppContext) {
        let (e, vcx) = open(cx, "SELECT 1".to_string());
        e.update_in(vcx, |v, window, cx| {
            assert_eq!(v.context_menu_point(), None);
            v.open_context_menu_at(gpui::point(px(120.0), px(14.0)), window, cx);
            assert_eq!(v.context_menu_point(), None);
        });
    }
}
