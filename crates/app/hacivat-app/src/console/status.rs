//! The editor status segment entity (R-M3-11; Task 32): "Ln 14, Col 49", the selected
//! characters, "Reduced mode".
//!
//! An entity of its own, notified only by its editor (`EditorEvent::StatusChanged`,
//! `TierChanged`), and only when what it shows changed: typing re-renders this segment and the
//! editor, never the results or the grid. `console::editor_segment` hands it to the status bar
//! (Task 34 places it). Order, left to right (NOTES surface 6): Reduced mode · "186 selected" ·
//! "Ln 14, Col 49" (## m3c-t31-multi: "3 carets" before the selected count from two carets on).
//! The line and column are raw numbers like the gutter's; the selected count
//! uses the format locale. "Reduced mode" is a trust signal and never gives way (Task 34's row
//! decides the giving-way order; [`EditorSegment::reduced`] tells it).
//!
//! ## m3c-t41-chrome (F2 M8 = T34 M6; design/m3b-safe surface 24, M3c-35): the status bar
//! places each part in its own cell ([`SegmentCell`], one view per [`SegmentPart`], notified
//! with the segment), so each gives way by its own rank: Reduced mode never; the selected
//! count, the carets and "Mixed line endings" before the path; Ln/Col after it. The segment
//! refreshes the windows only when a part appears or leaves (typing re-renders the cells, not
//! the status bar).
//!
//! ## m5-t41 (D-055, R-M5-16; design/m5-language surface 5, ADR 0007 `## m5-t41`)
//! The right group reads `[catalog] [Reduced] [mode] [Wrap] [Ln, Col] [engine]`:
//! - **the catalog** ([`SegmentPart::Catalog`]) only while the console's catalog loads or after
//!   it failed (`hacivat_sql_editor::LangSegments::catalog`);
//! - **Reduced** also reads "Reduced analysis" when only the service's large-file rule applies
//!   (the editor's tier is full); both carry their explanation as a tooltip;
//! - **the resolve mode** ([`SegmentPart::Mode`]): "Playground" / "Script", a button that toggles
//!   the document's mode ([`toggle_resolve_mode`], also `console.toggle_resolve_mode`);
//! - **Wrap** ([`SegmentPart::Wrap`]): "Wrap: On" / "Wrap: Off", a button that turns the
//!   editor's soft wrap on or off; disabled in reduced mode, its tooltip says why.
//!
//! ## m5-t41-fr1 (I2): the language parts are read from the service when it says they may
//! have changed (`SqlLanguageService::on_status`: a mode, origin default, tier or binding
//! change, the catalog loading, publishing or failing, a diagnostics pass finding the file
//! large), never on typing ([`EditorSegment::refresh_lang`]). Catalog and Reduced never give
//! way; Wrap gives way right after the engine version, the mode after the editor's selected count
//! and carets, before "Mixed line endings" and the path (`connections::status::give_editor`).
//!
//! ## m5-t41-merge: only a *failed* catalog never gives way; "Loading catalog…" gives way after
//! the engine version and Wrap, before the editor's counts, the mode and "Mixed line endings"
//! (`connections::status::GIVE_CATALOG_LOADING`; ADR 0007 `## m5-t41-merge`).

use hacivat_l10n::{Count, NoArgs, ids};
use hacivat_ui::text::{Label, TextSource};
use hacivat_ui_core::gpui_surface::{
    Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div, px,
};
use hacivat_ui_core::theme::Theme;
use hacivat_ui_editor::{EditorEvent, EditorStatus, EditorView, Tier};
// ## m3c-t34-editor
use std::rc::Rc;

use hacivat_text::LineEnding;
use hacivat_ui::menu::{MenuItemSpec, PopupMenu, PopupMenuEvent};
use hacivat_ui::popover::{Declare as _, Tip};
use hacivat_ui::text::TextFn;
use hacivat_ui_core::gpui_surface::{
    AnyElement, App, Pixels, Point, Role, SharedString, StatefulInteractiveElement as _,
    WeakEntity, point,
};

use crate::l10n_global::tr;
// ## m5-t41
use std::rc::Weak;

use hacivat_sql_editor::{CatalogSegment, LangSegments, ModeSegment, SqlLanguageService};
use hacivat_ui_editor::{DocId, SoftWrap};

/// The status bar's editor segment of one console.
pub struct EditorSegment {
    status: EditorStatus,
    renders: u64,
    _subscription: Subscription,
    // ## m3c-t34-editor (named exception): the editor the line endings menu normalises.
    editor: WeakEntity<EditorView>,
    // ## m3c-t41-chrome
    /// The parts it shows now (a change refreshes the status bar).
    parts: Vec<SegmentPart>,
    // ## m5-t41
    /// The document's language service and its id (`None`: no language segments).
    lang_of: Option<(Weak<SqlLanguageService>, DocId)>,
    /// The language parts the service asks for.
    lang: LangSegments,
}

// ## m3c-t41-chrome
/// A part of the editor segment, in the status bar's order (NOTES surface 6 and 17).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SegmentPart {
    // ## m5-t41
    /// "Loading catalog…" / "Catalog not loaded": never gives way.
    Catalog,
    /// "Reduced mode" (or "Reduced analysis"): a trust signal, never gives way.
    Reduced,
    // ## m5-t41
    /// "Playground" / "Script": the resolve mode's button (## m5-t41-fr1: it gives way after
    /// the selected count and the carets, before "Mixed line endings" and the path).
    Mode,
    /// "Wrap: On" / "Wrap: Off": the soft wrap button.
    Wrap,
    /// The "Mixed line endings" button.
    LineEndings,
    /// "3 carets".
    Carets,
    /// "186 selected".
    Selected,
    /// "Ln 14, Col 49".
    LnCol,
}

impl SegmentPart {
    /// Every part, left to right.
    pub const ALL: [SegmentPart; 8] = [
        // ## m5-t41
        SegmentPart::Catalog,
        SegmentPart::Reduced,
        SegmentPart::Mode,
        SegmentPart::Wrap,
        SegmentPart::LineEndings,
        SegmentPart::Carets,
        SegmentPart::Selected,
        SegmentPart::LnCol,
    ];
}

/// The parts `status` shows (`eol`: the editor is offered the line endings button; `lang`: the
/// language service's parts, ## m5-t41).
fn parts_of(status: EditorStatus, eol: bool, lang: &LangSegments) -> Vec<SegmentPart> {
    SegmentPart::ALL
        .into_iter()
        .filter(|p| match p {
            // ## m5-t41
            SegmentPart::Catalog => lang.catalog.is_some(),
            SegmentPart::Mode => lang.mode.is_some(),
            SegmentPart::Wrap => true,
            // ## m4b-t14-tabs (named exception, carries-w1 T14/T18): a T2 preview's
            // "Read-only preview" takes the same cell (a trust signal too).
            // ## m5-t41: or "Reduced analysis".
            SegmentPart::Reduced => {
                matches!(status.tier, Tier::Reduced | Tier::Preview) || lang.reduced_analysis
            }
            SegmentPart::LineEndings => status.mixed_line_endings && eol,
            SegmentPart::Carets => status.carets > 1,
            SegmentPart::Selected => status.selected_chars > 0,
            SegmentPart::LnCol => true,
        })
        .collect()
}

impl EditorSegment {
    /// A segment that follows `editor`; `service` (## m5-t41): the language service the
    /// editor's document is open in, whose segments it shows.
    pub fn new(
        editor: &Entity<EditorView>,
        service: Option<&Rc<SqlLanguageService>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let status = editor.read(cx).status();
        let subscription = cx.subscribe(editor, |this, editor, event: &EditorEvent, cx| {
            if matches!(
                event,
                EditorEvent::StatusChanged | EditorEvent::TierChanged(_)
            ) {
                let now = editor.read(cx).status();
                // ## m5-t41-fr1 (I2): the service's parts are not read here (they follow the
                // service's `on_status`), so typing never changes them.
                if now != this.status {
                    // ## m5-t41: the View menu's Soft wrap check follows.
                    if now.soft_wrap != this.status.soft_wrap {
                        cx.defer(crate::menus::rebuild);
                    }
                    this.status = now;
                    this.sync_parts(&editor, cx);
                    cx.notify();
                }
            }
        });
        // ## m5-t41
        let lang_of = service.map(|s| (Rc::downgrade(s), editor.read(cx).doc()));
        // ## m5-t41-fr1 (I2): the service says when its parts may have changed.
        if let Some((service, doc)) = service.zip(lang_of.as_ref().map(|(_, d)| *d)) {
            let me = cx.weak_entity();
            service.on_status(
                doc,
                Rc::new(move |cx: &mut App| {
                    let _ = me.update(cx, |s, cx| s.refresh_lang(cx));
                }),
            );
        }
        let mut segment = EditorSegment {
            status,
            renders: 0,
            _subscription: subscription,
            editor: editor.downgrade(),
            parts: Vec::new(),
            lang_of,
            lang: LangSegments::default(),
        };
        segment.lang = segment.read_lang();
        segment.parts = parts_of(status, eol_offered(editor, cx), &segment.lang);
        segment
    }

    // ## m5-t41
    /// The language service's parts for the document now.
    fn read_lang(&self) -> LangSegments {
        self.lang_of
            .as_ref()
            .and_then(|(service, doc)| Some(service.upgrade()?.lang_segments(*doc)))
            .unwrap_or_default()
    }

    // ## m3c-t41-chrome: a part that appears or leaves changes the status bar's cells.
    fn sync_parts(&mut self, editor: &Entity<EditorView>, cx: &mut Context<Self>) {
        let parts = parts_of(self.status, eol_offered(editor, cx), &self.lang);
        if parts != self.parts {
            self.parts = parts;
            cx.refresh_windows();
        }
    }

    // ## m5-t41
    /// Reads the language service's parts again (the mode was toggled, the catalog moved).
    pub fn refresh_lang(&mut self, cx: &mut Context<Self>) {
        let lang = self.read_lang();
        if lang == self.lang {
            return;
        }
        // ## m5-t41-merge: loading and failed give way differently (`give_editor`): the bar
        // lays its cells out again when the catalog cell changes its kind, not only when a part
        // appears or leaves.
        let catalog_kind = lang.catalog != self.lang.catalog;
        self.lang = lang;
        if let Some(editor) = self.editor.upgrade() {
            self.sync_parts(&editor, cx);
        }
        if catalog_kind {
            cx.refresh_windows();
        }
        cx.notify();
    }

    /// The language parts it shows (## m5-t41).
    pub fn lang(&self) -> LangSegments {
        self.lang
    }

    /// The document's language service and id, when it has one (## m5-t41).
    pub fn language(&self) -> Option<(Rc<SqlLanguageService>, DocId)> {
        let (service, doc) = self.lang_of.as_ref()?;
        Some((service.upgrade()?, *doc))
    }

    // ## m3c-t41-chrome
    /// The parts it shows, left to right.
    pub fn parts(&self) -> &[SegmentPart] {
        &self.parts
    }

    /// What the segment shows.
    pub fn status(&self) -> EditorStatus {
        self.status
    }

    /// The editor is in reduced mode: the segment's "Reduced mode" cell never gives way.
    pub fn reduced(&self) -> bool {
        // ## m4b-t14-tabs (named exception)
        matches!(self.status.tier, Tier::Reduced | Tier::Preview)
    }

    /// How often it rendered (tests: typing re-renders it, an unrelated change does not).
    pub fn renders(&self) -> u64 {
        self.renders
    }
}

impl Render for EditorSegment {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let t = Theme::get(cx).tokens;
        // The status bar's cell gives it its padding and seam and lets it give way (Task 34's
        // row): the segment itself shrinks, clipping, and adds neither.
        // ## m3c-t41-chrome: the status bar shows the parts in cells of their own
        // ([`SegmentCell`]); the whole segment draws them side by side.
        let mut row = div()
            .id("editor-segment")
            .flex()
            .flex_row()
            .items_center()
            .min_w(px(0.0))
            .overflow_hidden()
            .gap(px(t.spacing.md));
        let segment = cx.entity().downgrade();
        for part in self.parts.clone() {
            let at = PartCtx {
                status: self.status,
                lang: self.lang,
                editor: &self.editor,
                segment: &segment,
            };
            if let Some(element) = part_element(part, at, cx) {
                row = row.child(element);
            }
        }
        row
    }
}

// ## m3c-t41-chrome
/// One part of the segment as the status bar draws it in its own cell.
pub struct SegmentCell {
    segment: Entity<EditorSegment>,
    part: SegmentPart,
    _observe: Subscription,
}

impl SegmentCell {
    /// The cell of `segment`'s `part`; it repaints with the segment.
    pub fn new(segment: &Entity<EditorSegment>, part: SegmentPart, cx: &mut Context<Self>) -> Self {
        SegmentCell {
            segment: segment.clone(),
            part,
            _observe: cx.observe(segment, |_, _, cx| cx.notify()),
        }
    }

    /// The part it shows.
    pub fn part(&self) -> SegmentPart {
        self.part
    }
}

impl Render for SegmentCell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (status, editor, lang) = {
            let s = self.segment.read(cx);
            (s.status, s.editor.clone(), s.lang)
        };
        let segment = self.segment.downgrade();
        let selector = match self.part {
            // ## m5-t41
            SegmentPart::Catalog => "status-cell-catalog",
            SegmentPart::Mode => "status-cell-mode",
            SegmentPart::Wrap => "status-cell-wrap",
            SegmentPart::Reduced => "status-cell-reduced",
            SegmentPart::LineEndings => "status-cell-eol",
            SegmentPart::Carets => "status-cell-carets",
            SegmentPart::Selected => "status-cell-selected",
            SegmentPart::LnCol => "status-cell-lncol",
        };
        div()
            .debug_selector(move || selector.to_string())
            .flex()
            .flex_row()
            .items_center()
            .min_w(px(0.0))
            .children(part_element(
                self.part,
                PartCtx {
                    status,
                    lang,
                    editor: &editor,
                    segment: &segment,
                },
                cx,
            ))
    }
}

// ## m5-t41
/// What a part is drawn from: the editor's status, the language parts, the editor and the
/// segment (its buttons act through them).
#[derive(Clone, Copy)]
struct PartCtx<'a> {
    status: EditorStatus,
    lang: LangSegments,
    editor: &'a WeakEntity<EditorView>,
    segment: &'a WeakEntity<EditorSegment>,
}

/// The element of `part` for `at.status`; `None` when the part shows nothing.
fn part_element(part: SegmentPart, at: PartCtx<'_>, cx: &App) -> Option<AnyElement> {
    let s = at.status;
    let editor = at.editor;
    let theme = *Theme::get(cx);
    let t = theme.tokens;
    let ink = t.colors.text_2.to_hsla();
    let style = t.type_ramp.caption;
    match part {
        // ## m5-t41
        SegmentPart::Catalog => at.lang.catalog.map(|c| catalog_part(c, cx)),
        SegmentPart::Mode => at.lang.mode.map(|m| mode_button(m, at.segment.clone(), cx)),
        SegmentPart::Wrap => Some(wrap_button(s, editor.clone(), cx)),
        // ## m5-t41: with its explanation as a tooltip.
        SegmentPart::Reduced if s.tier == Tier::Reduced => Some(reduced_part(
            tr(cx, ids::hv::EDITOR_REDUCED, NoArgs),
            tr(cx, ids::hv::STATUS_REDUCED_TIP, NoArgs),
            "editor-segment-reduced",
            cx,
        )),
        // ## m4b-t14-tabs (named exception, carries-w1 T14/T18): "Read-only preview".
        SegmentPart::Reduced if s.tier == Tier::Preview => Some(
            Label::new(
                crate::scripts::tabs::msg(cx, "hv-scripts-preview-segment", Vec::new()),
                TextSource::Fluent,
                style,
                t.colors.text.to_hsla(),
            )
            .id("editor-segment-preview")
            .into_any_element(),
        ),
        // ## m5-t41: only the service's large-file rule applies.
        SegmentPart::Reduced if at.lang.reduced_analysis => Some(reduced_part(
            tr(cx, ids::hv::STATUS_REDUCED_ANALYSIS, NoArgs),
            tr(cx, ids::hv::STATUS_REDUCED_ANALYSIS_TIP, NoArgs),
            "editor-segment-reduced-analysis",
            cx,
        )),
        // ## m3c-t34-editor (named exception, NOTES 17 and M3c-16): "Mixed line endings", after
        // Reduced mode; its menu normalises to one ending (never automatic).
        // ## fix round 1 (M3): not on a read-only editor.
        SegmentPart::LineEndings
            if s.mixed_line_endings && editor.upgrade().is_some_and(|e| eol_offered(&e, cx)) =>
        {
            Some(eol_button(editor.clone(), cx))
        }
        // ## m3c-t31-multi (named exception, NOTES surface 14): "3 carets" before the selected
        // count, from two carets on; it gives way with it.
        SegmentPart::Carets if s.carets > 1 => Some(
            Label::new(
                tr(
                    cx,
                    ids::hv::EDITOR_CARETS,
                    ids::hv::HvEditorCarets {
                        n: Count(u64::from(s.carets)),
                    },
                ),
                TextSource::Fluent,
                style,
                ink,
            )
            .truncate(true)
            .id("editor-segment-carets")
            .into_any_element(),
        ),
        SegmentPart::Selected if s.selected_chars > 0 => Some(
            Label::new(
                tr(
                    cx,
                    ids::hv::EDITOR_SELECTED,
                    ids::hv::HvEditorSelected {
                        n: Count(s.selected_chars),
                    },
                ),
                TextSource::Fluent,
                style,
                ink,
            )
            // ## m3a-t35-shots (named exception): ellipsized when the bar gives way, never
            // cut mid-glyph (the 960 px Turkish shots).
            .truncate(true)
            .id("editor-segment-selected")
            .into_any_element(),
        ),
        SegmentPart::LnCol => Some(
            Label::new(
                tr(
                    cx,
                    ids::hv::EDITOR_LNCOL,
                    ids::hv::HvEditorLncol {
                        line: Count(u64::from(s.line)),
                        col: Count(u64::from(s.column)),
                    },
                ),
                TextSource::Fluent,
                style,
                ink,
            )
            // ## m3a-t35-shots (named exception): as the selected count.
            .truncate(true)
            .id("editor-segment-lncol")
            .into_any_element(),
        ),
        _ => None,
    }
}

// ## m5-t41 -------------------------------------------------------------------------------------

/// "Reduced mode" / "Reduced analysis" (a trust signal, `text` ink) with its explanation as a
/// tooltip (R-M5-16).
fn reduced_part(label: SharedString, tip: SharedString, id: &'static str, cx: &App) -> AnyElement {
    let t = Theme::get(cx).tokens;
    div()
        .id("editor-segment-reduced-tip")
        .flex_none()
        .child(
            Label::new(
                label,
                TextSource::Fluent,
                t.type_ramp.caption,
                t.colors.text.to_hsla(),
            )
            .id(id),
        )
        .tooltip(move |_, cx| Tip::view(tip.clone(), cx))
        .into_any_element()
}

/// "Loading catalog…" (a static amber marker) or "Catalog not loaded" (`circle-alert`), with
/// what it means for completion as a tooltip.
fn catalog_part(c: CatalogSegment, cx: &App) -> AnyElement {
    use hacivat_ui::icon::{Icon, IconName, IconSize};
    let t = Theme::get(cx).tokens;
    let (label, tip, marker) = match c {
        CatalogSegment::Loading => (
            tr(cx, ids::hv::STATUS_CATALOG_LOADING, NoArgs),
            tr(cx, ids::hv::STATUS_CATALOG_LOADING_TIP, NoArgs),
            div()
                .flex_none()
                .size(px(6.0))
                .rounded_full()
                .bg(t.colors.amber.to_hsla())
                .into_any_element(),
        ),
        CatalogSegment::Failed => (
            tr(cx, ids::hv::STATUS_CATALOG_FAILED, NoArgs),
            tr(cx, ids::hv::STATUS_CATALOG_FAILED_TIP, NoArgs),
            Icon::new(IconName::CircleAlert)
                .size(IconSize::Chrome)
                .color(t.colors.text.to_hsla())
                .into_any_element(),
        ),
    };
    div()
        .id("editor-segment-catalog")
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(t.spacing.xs))
        .child(marker)
        .child(
            Label::new(
                label,
                TextSource::Fluent,
                t.type_ramp.caption,
                t.colors.text_2.to_hsla(),
            )
            .id("editor-segment-catalog-label"),
        )
        .tooltip(move |_, cx| Tip::view(tip.clone(), cx))
        .into_any_element()
}

/// The resolve-mode button ("Playground" / "Script", D-055): a click toggles the document's
/// mode; the tooltip explains the current one.
fn mode_button(m: ModeSegment, segment: WeakEntity<EditorSegment>, cx: &App) -> AnyElement {
    let t = Theme::get(cx).tokens;
    let label = crate::l10n_global::tr_id(cx, m.label);
    let tip = crate::l10n_global::tr_id(cx, m.tip);
    div()
        .id("editor-segment-mode")
        .flex_none()
        .cursor_pointer()
        // The editor keeps the focus (the workspace root would take it on a click).
        .on_mouse_down(
            hacivat_ui_core::gpui_surface::MouseButton::Left,
            |_, window, _| window.prevent_default(),
        )
        .child(
            Label::new(
                label.clone(),
                TextSource::Fluent,
                t.type_ramp.caption,
                t.colors.text_2.to_hsla(),
            )
            .id("editor-segment-mode-label"),
        )
        .on_click(move |_, _, cx| {
            if let Some(segment) = segment.upgrade() {
                toggle_resolve_mode(&segment, cx);
            }
        })
        .tooltip(move |_, cx| Tip::view(tip.clone(), cx))
        .declare(Role::Button, label, None)
        .into_any_element()
}

/// The soft-wrap button ("Wrap: On" / "Wrap: Off"): a click turns the editor's soft wrap on or
/// off (as `editor.toggle_soft_wrap` does); disabled in reduced mode, where nothing wraps.
fn wrap_button(s: EditorStatus, editor: WeakEntity<EditorView>, cx: &App) -> AnyElement {
    let t = Theme::get(cx).tokens;
    let enabled = s.tier == Tier::Full;
    let label = match s.soft_wrap {
        SoftWrap::On => tr(cx, ids::hv::STATUS_WRAP_ON, NoArgs),
        SoftWrap::Off | SoftWrap::Suspended => tr(cx, ids::hv::STATUS_WRAP_OFF, NoArgs),
    };
    // ## m5-t41-fr1: the read-only preview says its own reason.
    let tip = if s.tier == Tier::Preview {
        tr(cx, ids::hv::STATUS_WRAP_PREVIEW, NoArgs)
    } else if !enabled {
        tr(cx, ids::hv::STATUS_WRAP_REDUCED, NoArgs)
    } else {
        match crate::shell::keymap_state::shortcut_label(cx, "editor.toggle_soft_wrap") {
            Some(key) => tr(
                cx,
                ids::hv::STATUS_WRAP_TIP,
                ids::hv::HvStatusWrapTip {
                    key: hacivat_l10n::Text(key),
                },
            ),
            None => tr(cx, ids::hv::STATUS_WRAP_TIP_NO_KEY, NoArgs),
        }
    };
    let ink = if enabled {
        t.colors.text_2
    } else {
        t.colors.text_disabled
    };
    let button = div()
        .id("editor-segment-wrap")
        .flex_none()
        .child(
            Label::new(
                label.clone(),
                TextSource::Fluent,
                t.type_ramp.caption,
                ink.to_hsla(),
            )
            .id("editor-segment-wrap-label"),
        )
        .tooltip(move |_, cx| Tip::view(tip.clone(), cx))
        .declare(Role::Button, label, None);
    if !enabled {
        return button.into_any_element();
    }
    button
        .cursor_pointer()
        // The editor keeps the focus (the workspace root would take it on a click).
        .on_mouse_down(
            hacivat_ui_core::gpui_surface::MouseButton::Left,
            |_, window, _| window.prevent_default(),
        )
        .on_click(move |_, _, cx| {
            if let Some(editor) = editor.upgrade() {
                editor.update(cx, |e, cx| {
                    let on = e.soft_wrap() == SoftWrap::On;
                    e.set_soft_wrap(!on, cx);
                });
            }
        })
        .into_any_element()
}

/// Whether the followed console's editor wraps its long lines now (View > Soft wrap's check).
pub fn followed_soft_wrap(cx: &App) -> bool {
    crate::connections::status::followed_console(cx)
        .and_then(|console| crate::console::Consoles::get(cx, console)?.editor.clone())
        .is_some_and(|editor| editor.read(cx).soft_wrap() == SoftWrap::On)
}

/// Toggles the resolve mode of `segment`'s document (D-055) and shows the new one; `false`
/// when the segment has no language service.
pub fn toggle_resolve_mode(segment: &Entity<EditorSegment>, cx: &mut App) -> bool {
    let Some((service, doc)) = segment.read(cx).language() else {
        return false;
    };
    if service.toggle_resolve_mode(doc, cx).is_none() {
        return false;
    }
    segment.update(cx, |s, cx| s.refresh_lang(cx));
    true
}

/// The segment of the console the status bar follows, when it shows a resolve mode.
fn followed_mode_segment(cx: &App) -> Option<Entity<EditorSegment>> {
    let console = crate::connections::status::followed_console(cx)?;
    let segment = crate::console::view::segment_of(console, cx)?;
    segment.read(cx).lang.mode.is_some().then_some(segment)
}

/// Registers `console.toggle_resolve_mode` (palette): the followed console's document switches
/// mode, as its status segment's click does. Registered before Task 1b's disabled stub
/// (`results::problems::register`), which a duplicate then leaves out.
pub(crate) fn register_lang_commands(cx: &mut App) {
    use hacivat_ui::actions::{ActionDef, ActionRegistry};
    let reg = cx.default_global::<ActionRegistry>();
    let _ = reg.register(ActionDef {
        id: crate::results::problems::TOGGLE_RESOLVE_MODE,
        title_id: ids::hv::CMD_CONSOLE_TOGGLE_RESOLVE_MODE.id,
        context: "Workspace",
        run: Rc::new(|_, cx| {
            if let Some(segment) = followed_mode_segment(cx) {
                toggle_resolve_mode(&segment, cx);
            }
        }),
        enabled: |cx| followed_mode_segment(cx).is_some(),
    });
}

// ## m3c-t34-editor
/// Whether `editor` is offered the "Mixed line endings" button: its lines end in more than one
/// way and it is editable (## fix round 1, M3: a read-only editor's rows would do nothing).
pub fn eol_offered(editor: &Entity<EditorView>, cx: &App) -> bool {
    let e = editor.read(cx);
    e.status().mixed_line_endings && !e.config().read_only
}

/// The endings `editor`'s text has, as their names (data), in LF, CRLF, CR order.
fn endings_present(editor: &Entity<EditorView>, cx: &App) -> Vec<&'static str> {
    let s = editor.read(cx).line_endings();
    [("LF", s.lf), ("CRLF", s.crlf), ("CR", s.cr)]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .map(|(name, _)| name)
        .collect()
}

/// The button's tooltip, naming the actual mix (## fix round 1, M3).
pub fn eol_tip(editor: &Entity<EditorView>, cx: &App) -> SharedString {
    let mix = endings_present(editor, cx).join(", ");
    tr(
        cx,
        ids::hv::EOL_MIXED_TIP,
        ids::hv::HvEolMixedTip {
            mix: hacivat_l10n::Text(mix),
        },
    )
}

/// The status bar's "Mixed line endings" button (`text` ink): its menu opens above it.
fn eol_button(editor: WeakEntity<EditorView>, cx: &App) -> AnyElement {
    let theme = *Theme::get(cx);
    let t = theme.tokens;
    let label = tr(cx, ids::hv::EOL_MIXED, NoArgs);
    let tip = editor
        .upgrade()
        .map_or_else(SharedString::default, |e| eol_tip(&e, cx));
    div()
        .id("editor-segment-eol")
        .flex_none()
        .cursor_pointer()
        .child(
            Label::new(
                label.clone(),
                TextSource::Fluent,
                t.type_ramp.caption,
                t.colors.text.to_hsla(),
            )
            .id("editor-segment-eol-label"),
        )
        .on_click(move |ev, window, cx| {
            let at = ev.position();
            open_eol_menu(editor.clone(), point(at.x, at.y - px(4.0)), window, cx);
        })
        .tooltip(move |_, cx| Tip::view(tip.clone(), cx))
        .declare(Role::Button, label, None)
        .into_any_element()
}

/// The line endings menu (NOTES 17): "Line endings: LF 214, CRLF 12", then the dominant ending
/// first with "most lines", then the others; a row rewrites every ending as one undo group.
pub fn open_eol_menu(
    editor: WeakEntity<EditorView>,
    anchor: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(e) = editor.upgrade() else {
        return;
    };
    if !eol_offered(&e, cx) {
        return;
    }
    let items = eol_menu_items(&e, cx);
    let Some(ws) = window
        .root::<crate::shell::workspace::Workspace>()
        .flatten()
    else {
        return;
    };
    let menu = ws.update(cx, |ws, cx| ws.open_popup_menu(anchor, items, window, cx));
    menu.update(cx, |m: &mut PopupMenu, _| m.set_access_keys(false));
    cx.subscribe(&menu, move |_, event: &PopupMenuEvent, cx| {
        if let PopupMenuEvent::Chosen(action) = event {
            let Some(to) = ending_of(action.as_ref()) else {
                return;
            };
            if let Some(e) = editor.upgrade() {
                e.update(cx, |e, cx| {
                    e.normalize_line_endings_to(to, cx);
                });
            }
        }
    })
    .detach();
}

/// The menu's row actions, by ending.
const EOL_ROWS: [(&str, &str, LineEnding); 3] = [
    ("LF", "eol.lf", LineEnding::Lf),
    ("CRLF", "eol.crlf", LineEnding::CrLf),
    ("CR", "eol.cr", LineEnding::Cr),
];

fn ending_of(action: &str) -> Option<LineEnding> {
    EOL_ROWS
        .iter()
        .find(|(_, a, _)| *a == action)
        .map(|(_, _, e)| *e)
}

/// The line endings menu's rows for `editor`: the counts (CR only when some line ends so),
/// the dominant ending (the editor's own rule) first with "most lines", then LF and CRLF, and
/// CR when the text has any (## fix round 1, M3).
pub fn eol_menu_items(editor: &Entity<EditorView>, cx: &App) -> Vec<MenuItemSpec> {
    let s = editor.read(cx).line_endings();
    let dominant = editor.read(cx).snapshot().buffer.dominant_line_ending();
    let (lf, crlf, cr) = (u64::from(s.lf), u64::from(s.crlf), u64::from(s.cr));
    let counts: TextFn = if cr > 0 {
        Rc::new(move |cx: &App| {
            tr(
                cx,
                ids::hv::EOL_COUNTS_CR,
                ids::hv::HvEolCountsCr {
                    lf: Count(lf),
                    crlf: Count(crlf),
                    cr: Count(cr),
                },
            )
        })
    } else {
        Rc::new(move |cx: &App| {
            tr(
                cx,
                ids::hv::EOL_COUNTS,
                ids::hv::HvEolCounts {
                    lf: Count(lf),
                    crlf: Count(crlf),
                },
            )
        })
    };
    let row = |name: &'static str, action: &'static str| {
        MenuItemSpec::new(
            Rc::new(move |cx: &App| {
                tr(
                    cx,
                    ids::hv::EOL_TO,
                    ids::hv::HvEolTo {
                        ending: hacivat_l10n::Text(name.to_string()),
                    },
                )
            }),
            action,
        )
    };
    let most: TextFn = Rc::new(|cx: &App| tr(cx, ids::hv::EOL_MOST, NoArgs));
    let mut items = vec![MenuItemSpec::new(counts, "eol.counts").note(true)];
    if let Some((name, action, _)) = EOL_ROWS.iter().find(|(_, _, e)| *e == dominant) {
        items.push(row(name, action).hint(most));
    }
    for (name, action, ending) in EOL_ROWS {
        if ending != dominant && (ending != LineEnding::Cr || cr > 0) {
            items.push(row(name, action));
        }
    }
    items
}
