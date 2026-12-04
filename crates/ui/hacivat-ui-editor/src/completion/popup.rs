// ## m5-t07-completion
//! The completion popup (DESIGN.md "Completion popup", design/m5-language NOTES surface 1): an
//! editor-owned overlay, never a workspace layer. The editor keeps the keyboard focus; the
//! popup occludes what lies under it (demofix-9 C1).
//!
//! - **Placement (R-DF-8).** Below the caret's line at the x where the names line up with the
//!   typed word (word start − 31 px), above it only when fewer than six rows fit below (the
//!   host's status bar top, [`crate::EditorView::set_popup_bottom`], or the window's bottom);
//!   "above" is clamped to the code area's top edge, so the title bar's capsule and the
//!   production hairline are never covered. The side is chosen once, in the first frame after
//!   the popup opens (it measures the caret's place and the room; nothing is drawn), which asks
//!   for the next frame through `frame::request_next_frame`; afterwards refiltering, the detail
//!   pane and new answers keep the edge that touches the line (below: the top; above: the
//!   bottom). A window resize places it again.
//! - **Anatomy.** `popover_surface` (raised, 1 px `seam_strong`, 6 px radius, the popover
//!   shadow); a 300 px list of 23 px rows in a `uniform_list` (≤ 12 visible, ≤ 200 items), the
//!   236 px detail pane after a 75 ms rest when it fits the window, and a 24 px footer on `head`
//!   with the key hints (Enter's meaning written down) and the count.
//! - **Accessibility.** A `ListBox` whose selected `ListBoxOption` is the active descendant
//!   (`palette.rs` roles); changes are announced politely by the state.

use std::ops::Range;
use std::rc::Rc;

use hacivat_ui::icon::{Icon, IconName, IconSize};
use hacivat_ui::l10n::UiArg;
use hacivat_ui::popover::{A11yDecl, Declare};
use hacivat_ui::text::{Label, TextSource};
use hacivat_ui_core::gpui_surface::{
    Anchor, AnyElement, App, Context, FluentBuilder, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, Point, Role, ScrollStrategy, SharedString, Size, Styled,
    UniformListScrollHandle, Window, anchored, deferred, div, point, px, uniform_list,
};
use hacivat_ui_core::theme::{Theme, popover_surface};

use super::matcher::Matched;
use super::{ItemKind, MatchTier, PopupSide, PopupView};
use crate::element::FrameLayout;
use crate::view::EditorView;

/// A row's height.
pub const ROW_PX: f32 = 23.0;
/// The list's width.
pub const LIST_PX: f32 = 300.0;
/// The detail pane's width.
pub const DETAIL_PX: f32 = 236.0;
/// The footer's height.
pub const FOOTER_PX: f32 = 24.0;
/// The list's padding (top and bottom).
const LIST_PAD_PX: f32 = 4.0;
/// Rows shown before the list scrolls.
pub const MAX_VISIBLE_ROWS: usize = 12;
/// Fewer rows than this below the line: the popup hangs above it (UI-EDIT-16 step 7).
pub const MIN_ROWS_BELOW: usize = 6;
/// From the list's left edge to the names' (1 border, 4 padding, 5 row padding, 14 icon, 7 gap).
pub const NAME_INSET_PX: f32 = 31.0;
/// The editor tile's least width that keeps the detail pane (NOTES: split panes drop it).
const DETAIL_MIN_EDITOR_PX: f32 = 560.0;
/// The type column's width.
const TYPE_PX: f32 = 104.0;
/// The frame's height besides the rows: two borders, the list's padding and the footer.
const CHROME_PX: f32 = 2.0 + 2.0 * LIST_PAD_PX + FOOTER_PX;

/// Where the popup hangs; decided in its first frame and kept (R-DF-8).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Placement {
    pub side: PopupSide,
    /// The list's left edge, at the line's bottom (below) or its top (above).
    pub anchor: Point<Pixels>,
    /// The rows that fit on that side (1–12).
    pub max_rows: usize,
    /// The window size it was decided for (a resize decides again).
    pub viewport: Size<Pixels>,
    /// The detail pane fits to the right of the list.
    pub detail_fits: bool,
}

/// The word's start on screen: its x and its line's top and bottom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AnchorAt {
    x: Pixels,
    top: Pixels,
    bottom: Pixels,
}

/// The place of byte `start` in the frame (`None` off the painted rows).
pub(crate) fn anchor_of(layout: &FrameLayout, start: usize) -> Option<AnchorAt> {
    if start > layout.buffer.len_bytes() {
        return None;
    }
    // ## m5-t12b (named lines): the visual row of `start` (a wrapped line's continuation row).
    let p = layout.point_for_offset(start)?;
    let (top, x) = (p.y, p.x);
    let lh = layout.rows().line_height;
    let area = layout.rows().bounds;
    // A line scrolled out of the text area is not painted for the eye either.
    if top + lh <= area.top() || top >= area.bottom() {
        return None;
    }
    Some(AnchorAt {
        x,
        top,
        bottom: top + lh,
    })
}

/// The rows of `room` pixels hold.
fn rows_in(room: Pixels) -> usize {
    let rows = ((f32::from(room) - CHROME_PX) / ROW_PX).floor();
    if rows <= 0.0 { 0 } else { rows as usize }
}

/// Places the popup for `anchor`: the side of `prev` when it was decided for this window size
/// (R-DF-8), else below unless fewer than six rows fit there and more fit above.
pub(crate) fn place(
    prev: Option<&Placement>,
    anchor: AnchorAt,
    code_top: Pixels,
    limit: Pixels,
    viewport: Size<Pixels>,
    editor_w: Pixels,
) -> Option<Placement> {
    let below = rows_in(limit - anchor.bottom);
    let above = rows_in(anchor.top - code_top);
    let side = match prev {
        Some(p) if p.viewport == viewport => p.side,
        _ if below >= MIN_ROWS_BELOW || below >= above => PopupSide::Below,
        _ => PopupSide::Above,
    };
    let fit = match side {
        PopupSide::Below => below,
        PopupSide::Above => above,
    };
    // m-2: not one row fits on that side: no place (the caller closes it), never a popup over
    // the status bar or above the code area.
    if fit == 0 {
        return None;
    }
    let max_x = (viewport.width - px(LIST_PX)).max(px(0.0));
    let left = (anchor.x - px(NAME_INSET_PX)).max(px(0.0)).min(max_x);
    let y = match side {
        PopupSide::Below => anchor.bottom,
        PopupSide::Above => anchor.top,
    };
    Some(Placement {
        side,
        anchor: point(left, y),
        max_rows: fit.min(MAX_VISIBLE_ROWS),
        viewport,
        detail_fits: left + px(LIST_PX + DETAIL_PX) <= viewport.width
            && editor_w >= px(DETAIL_MIN_EDITOR_PX),
    })
}

/// The list's scroll, kept while the popup is open (a background answer keeps it too).
#[derive(Debug, Clone, Default)]
pub(crate) struct ListScroll(UniformListScrollHandle);

impl ListScroll {
    /// Scrolls row `row` into view by the least amount.
    pub(crate) fn reveal(&self, row: usize) {
        self.0.scroll_to_item(row, ScrollStrategy::Nearest);
    }
}

/// One drawn row: an item (its index in the matches) or the tolerant tier's caption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKind {
    Item(usize),
    Separator,
}

/// The drawn rows: the matches, with the "Similar spellings" caption before the first tolerant
/// match when exact-script matches come before it (NOTES: never mixed into the exact tier).
fn rows(matches: &[Matched]) -> Vec<RowKind> {
    let mut out = Vec::with_capacity(matches.len() + 1);
    for (i, m) in matches.iter().enumerate() {
        if m.tier == MatchTier::Tolerant && i > 0 && matches[i - 1].tier != MatchTier::Tolerant {
            out.push(RowKind::Separator);
        }
        out.push(RowKind::Item(i));
    }
    out
}

/// The drawn row of match `sel`.
pub(crate) fn row_of(matches: &[Matched], sel: usize) -> usize {
    rows(matches)
        .iter()
        .position(|r| *r == RowKind::Item(sel))
        .unwrap_or(sel)
}

/// One option of the listbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionNode {
    pub role: Role,
    pub label: SharedString,
    pub selected: bool,
    /// Reported as the focused node while the editor holds the focus (aria-activedescendant).
    pub active_descendant: bool,
}

/// The popup's accessibility: the listbox and its options, as the overlay declares them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListBoxNodes {
    pub role: Role,
    pub options: Vec<OptionNode>,
}

/// The listbox the overlay declares for `view`.
pub fn option_nodes(view: &PopupView) -> ListBoxNodes {
    ListBoxNodes {
        role: Role::ListBox,
        options: view
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| OptionNode {
                role: Role::ListBoxOption,
                label: r.label.clone(),
                selected: view.selected == Some(i),
                active_descendant: view.selected == Some(i),
            })
            .collect(),
    }
}

/// The glyph of an item's kind (the explorer's object icons; ADR 0007 `## m5-t07`).
fn kind_icon(kind: ItemKind) -> IconName {
    match kind {
        ItemKind::Keyword => IconName::Type,
        ItemKind::Namespace => IconName::FolderTree,
        ItemKind::Record => IconName::Table2,
        ItemKind::Field => IconName::Columns3,
        ItemKind::Function => IconName::SquareFunction,
        ItemKind::Variable => IconName::ListTree,
        ItemKind::Snippet => IconName::Link,
        ItemKind::Text => IconName::AlignLeft,
    }
}

/// What a drawn item row needs (the `uniform_list` callback outlives this frame's borrows).
struct RowData {
    label: SharedString,
    kind: ItemKind,
    ranges: Vec<Range<usize>>,
    detail: Option<SharedString>,
    tolerant: bool,
    selected: bool,
}

/// The chord of command `id`, as the host's keymap shows it.
fn hint(cx: &App, id: &str) -> Option<SharedString> {
    cx.try_global::<crate::commands::ShortcutHints>()
        .and_then(|h| (h.0)(cx, id))
}

/// The popup's overlay: nothing until its first frame placed it.
pub(crate) fn overlay(
    v: &EditorView,
    _: &mut Window,
    cx: &mut Context<EditorView>,
) -> Option<AnyElement> {
    let (anchor, side, max_rows, detail_fits) = super::state::placed(v)?;
    let view = super::state::view(v)?;
    let o = v.completion.open()?;
    let theme = *Theme::get(cx);
    let t = theme.tokens;
    let c = t.colors;
    let ty = t.type_ramp;
    // ## m5-t38-completion: a notice ("Loading suggestions…", "No suggestions", …) is one row
    // in the list's width, at the list's place; no footer (there is nothing to choose).
    if let Some(notice) = view.notice {
        let text = crate::commands::message(cx, notice.message_id(), &[]);
        let row = div()
            .id("completion-notice")
            .debug_selector(|| "completion-notice".to_string())
            .h(px(ROW_PX))
            .px(px(8.0))
            .flex()
            .items_center()
            .child(
                Label::new(text, TextSource::Fluent, ty.caption, c.text_2.to_hsla()).truncate(true),
            );
        let surface = popover_surface(&theme)
            .id("completion-popup")
            .w(px(LIST_PX + 2.0))
            .debug_selector(|| "completion-popup".to_string())
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .overflow_hidden()
            .py(px(LIST_PAD_PX))
            .px(px(LIST_PAD_PX))
            .child(row);
        let corner = match side {
            PopupSide::Below => Anchor::TopLeft,
            PopupSide::Above => Anchor::BottomLeft,
        };
        let placed = anchored()
            .position(anchor)
            .anchor(corner)
            .snap_to_window()
            .child(surface);
        return Some(deferred(placed).with_priority(1).into_any_element());
    }
    let kinds = rows(&o.matches);
    let data: Rc<Vec<Option<RowData>>> = Rc::new(
        kinds
            .iter()
            .map(|k| match k {
                RowKind::Separator => None,
                RowKind::Item(i) => {
                    let r = &view.rows[*i];
                    Some(RowData {
                        label: r.label.clone(),
                        kind: r.kind,
                        ranges: r.ranges.clone(),
                        detail: r.detail.clone(),
                        tolerant: r.tier == MatchTier::Tolerant,
                        selected: view.selected == Some(*i),
                    })
                }
            })
            .collect(),
    );
    let index_of: Rc<Vec<Option<usize>>> = Rc::new(
        kinds
            .iter()
            .map(|k| match k {
                RowKind::Item(i) => Some(*i),
                RowKind::Separator => None,
            })
            .collect(),
    );
    let count = view.rows.len();
    let visible = kinds.len().min(max_rows);
    let weak = cx.entity().downgrade();
    let tolerant_caption = crate::commands::message(cx, "hv-compl-tier-tolerant", &[]);
    let list = uniform_list("completion-list", kinds.len(), {
        let data = data.clone();
        move |range, _window, _cx| {
            range
                .map(|ix| {
                    let Some(row) = data[ix].as_ref() else {
                        // The tolerant tier's caption.
                        return div()
                            .id(("completion-row", ix))
                            .h(px(ROW_PX))
                            .px(px(5.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(Label::new(
                                tolerant_caption.clone(),
                                TextSource::Fluent,
                                ty.micro,
                                c.text_2.to_hsla(),
                            ))
                            .child(div().flex_1().h(px(1.0)).bg(c.seam.to_hsla()))
                            .into_any_element();
                    };
                    let item = index_of[ix].unwrap_or(0);
                    let weak = weak.clone();
                    div()
                        .id(("completion-row", ix))
                        .debug_selector(move || format!("completion-row-{ix}"))
                        // Through `Declare`, so the drawn roles are recorded for tests.
                        .declare_full({
                            let d = A11yDecl::new(Role::ListBoxOption, row.label.clone())
                                .selected(Some(row.selected));
                            if row.selected {
                                d.active_descendant()
                            } else {
                                d
                            }
                        })
                        .h(px(ROW_PX))
                        .pl(px(5.0))
                        .pr(px(7.0))
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .rounded(px(3.0))
                        .border_l_1()
                        .border_color(if row.selected {
                            c.blue.to_hsla()
                        } else {
                            gpui_transparent()
                        })
                        .when(row.selected, |d| d.bg(c.blue_tint_strong.to_hsla()))
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = weak.update(cx, |v, cx| super::state::accept_row(v, item, cx));
                        })
                        .child(
                            Icon::new(kind_icon(row.kind))
                                .size(IconSize::Default)
                                .color(c.text_2.to_hsla()),
                        )
                        .child(
                            div().flex_1().min_w(px(0.0)).flex().child(
                                Label::new(
                                    row.label.clone(),
                                    TextSource::Catalog,
                                    ty.code,
                                    c.text.to_hsla(),
                                )
                                .truncate(true)
                                .highlight(row.ranges.clone(), c.blue.to_hsla()),
                            ),
                        )
                        .when_some(row.detail.clone(), |d, detail| {
                            d.child(
                                div().w(px(TYPE_PX)).flex().justify_end().child(
                                    Label::new(
                                        detail,
                                        TextSource::Catalog,
                                        ty.caption,
                                        c.text_2.to_hsla(),
                                    )
                                    .italic(row.tolerant)
                                    .truncate(true),
                                ),
                            )
                        })
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        }
    })
    .track_scroll(&o.list.0)
    .h(px(visible as f32 * ROW_PX));
    // m-6: a stable name ("Suggestions"); the count and the selection are announced instead.
    let listbox = div()
        .id("completion-listbox")
        .declare(
            Role::ListBox,
            crate::commands::message(cx, "hv-compl-list", &[]),
            None,
        )
        .w(px(LIST_PX))
        .py(px(LIST_PAD_PX))
        .px(px(LIST_PAD_PX))
        .child(list);
    // I-1: once on screen the pane stays while the popup is open (no width jump); its content
    // is the selected row's, empty when nothing is selected.
    let detail = (view.pane && detail_fits).then(|| {
        let mut name = ty.code;
        name.weight = 600;
        let row = view.detail.and_then(|i| view.rows.get(i));
        // As tall as the list: the pane grows the popup to the right only (NOTES).
        div()
            .w(px(DETAIL_PX))
            .h(px(visible as f32 * ROW_PX + 2.0 * LIST_PAD_PX))
            .overflow_hidden()
            .p(px(8.0))
            .border_l_1()
            .border_color(c.seam.to_hsla())
            .flex()
            .flex_col()
            .gap(px(4.0))
            .children(
                row.map(|r| {
                    Label::new(r.label.clone(), TextSource::Catalog, name, c.text.to_hsla())
                }),
            )
            .children(
                row.and_then(|r| r.detail.clone())
                    .map(|d| Label::new(d, TextSource::Catalog, ty.caption, c.text_2.to_hsla())),
            )
    });
    let selected = view.selected.is_some();
    let key = |chord: Option<SharedString>, word: &'static str, cx: &App| {
        div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .children(
                chord.map(|k| Label::new(k, TextSource::Shortcut, ty.mono_kbd, c.text_2.to_hsla())),
            )
            .child(Label::new(
                crate::commands::message(cx, word, &[]),
                TextSource::Fluent,
                ty.caption,
                c.text_2.to_hsla(),
            ))
    };
    let hints = if selected {
        vec![
            key(
                hint(cx, "editor.complete_accept"),
                "hv-compl-key-insert",
                cx,
            ),
            key(
                hint(cx, "editor.complete_accept_replace"),
                "hv-compl-key-replace",
                cx,
            ),
            key(
                hint(cx, "editor.complete_dismiss"),
                "hv-compl-key-close",
                cx,
            ),
        ]
    } else {
        vec![
            key(
                hint(cx, "editor.complete_select_next"),
                "hv-compl-key-choose",
                cx,
            ),
            key(hint(cx, "editor.newline"), "hv-compl-key-newline", cx),
            key(
                hint(cx, "editor.complete_dismiss"),
                "hv-compl-key-close",
                cx,
            ),
        ]
    };
    let footer = div()
        .h(px(FOOTER_PX))
        .overflow_hidden()
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .bg(c.head.to_hsla())
        .border_t_1()
        .border_color(c.seam.to_hsla())
        .children(hints)
        .child(div().flex_1())
        .child(Label::new(
            crate::commands::message(cx, "hv-compl-count", &[("n", UiArg::Count(count as u64))]),
            TextSource::Fluent,
            ty.mono_kbd,
            c.text_2.to_hsla(),
        ));
    // The width is the columns' (300, or 536 with the detail pane; plus the borders), never
    // the footer's text: the list's left edge and width hold while its content changes.
    let width = LIST_PX + if detail.is_some() { DETAIL_PX } else { 0.0 } + 2.0;
    let surface = popover_surface(&theme)
        .id("completion-popup")
        .w(px(width))
        .debug_selector(|| "completion-popup".to_string())
        // demofix-9 C1: a press on the popup never falls through to the pane under it.
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(div().flex().flex_row().child(listbox).children(detail))
        .child(footer);
    let corner = match side {
        PopupSide::Below => Anchor::TopLeft,
        PopupSide::Above => Anchor::BottomLeft,
    };
    let placed = anchored()
        .position(anchor)
        .anchor(corner)
        .snap_to_window()
        .child(surface);
    Some(deferred(placed).with_priority(1).into_any_element())
}

/// No border ink (the unselected row keeps its 1 px left edge, so the text never shifts).
fn gpui_transparent() -> hacivat_ui_core::gpui_surface::Hsla {
    hacivat_ui_core::gpui_surface::hsla(0.0, 0.0, 0.0, 0.0)
}

#[cfg(test)]
mod tests {
    use hacivat_ui_core::gpui_surface::size;

    use super::*;

    fn at(top: f32) -> AnchorAt {
        AnchorAt {
            x: px(200.0),
            top: px(top),
            bottom: px(top + 18.0),
        }
    }

    /// `super::place` where a row fits.
    fn place(
        prev: Option<&Placement>,
        anchor: AnchorAt,
        code_top: Pixels,
        limit: Pixels,
        viewport: Size<Pixels>,
        editor_w: Pixels,
    ) -> Placement {
        super::place(prev, anchor, code_top, limit, viewport, editor_w).expect("a row fits")
    }

    /// m-2: when the kept side holds no row, there is no place (the popup closes), never one
    /// over the status bar or above the code area.
    #[test]
    fn no_place_when_no_row_fits_on_the_kept_side() {
        let vp = size(px(1200.0), px(800.0));
        let p = place(None, at(100.0), px(40.0), px(800.0), vp, px(1000.0));
        assert_eq!(p.side, PopupSide::Below);
        // The line scrolled to the very bottom: below holds nothing, and the side is kept.
        let low = at(800.0 - 18.0);
        assert_eq!(
            super::place(Some(&p), low, px(40.0), px(800.0), vp, px(1000.0)),
            None
        );
        // Neither side holds a row (a tiny window).
        let tiny = size(px(1200.0), px(60.0));
        assert_eq!(
            super::place(None, at(20.0), px(10.0), px(60.0), tiny, px(1000.0)),
            None
        );
    }

    #[test]
    fn below_unless_fewer_than_six_rows_fit_and_the_side_is_kept() {
        let vp = size(px(1200.0), px(800.0));
        let p = place(None, at(100.0), px(40.0), px(800.0), vp, px(1000.0));
        assert_eq!(p.side, PopupSide::Below);
        assert_eq!(p.anchor, point(px(200.0 - NAME_INSET_PX), px(118.0)));
        assert_eq!(p.max_rows, MAX_VISIBLE_ROWS);
        // Five rows below, many above: above, its bottom at the line's top.
        let low = 800.0 - 18.0 - CHROME_PX - 5.5 * ROW_PX;
        let p2 = place(None, at(low), px(40.0), px(800.0), vp, px(1000.0));
        assert_eq!(p2.side, PopupSide::Above);
        assert_eq!(p2.anchor.y, px(low));
        // Decided once: the same window keeps the first side wherever the line goes.
        let kept = place(Some(&p), at(low), px(40.0), px(800.0), vp, px(1000.0));
        assert_eq!(kept.side, PopupSide::Below);
        assert_eq!(kept.max_rows, 5);
        // A resize decides again.
        let resized = place(
            Some(&p),
            at(low),
            px(40.0),
            px(800.0),
            size(px(1201.0), px(800.0)),
            px(1000.0),
        );
        assert_eq!(resized.side, PopupSide::Above);
    }

    #[test]
    fn above_is_clamped_to_the_code_area_top() {
        let vp = size(px(1200.0), px(800.0));
        // Three rows above the line within the code area, two below.
        let top = 40.0 + CHROME_PX + 3.0 * ROW_PX;
        let limit = top + 18.0 + CHROME_PX + 2.0 * ROW_PX;
        let p = place(None, at(top), px(40.0), px(limit), vp, px(1000.0));
        assert_eq!(p.side, PopupSide::Above);
        assert_eq!(p.max_rows, 3);
    }

    #[test]
    fn the_detail_pane_needs_room_to_the_right() {
        // 200 − 31 + 300 + 236 = 705.
        let vp = size(px(705.0), px(800.0));
        let p = place(None, at(100.0), px(40.0), px(800.0), vp, px(1000.0));
        assert!(p.detail_fits, "{p:?}");
        let narrow = place(None, at(100.0), px(40.0), px(800.0), vp, px(500.0));
        assert!(!narrow.detail_fits, "a split pane drops it");
        let right = AnchorAt {
            x: px(600.0),
            ..at(100.0)
        };
        let r = place(None, right, px(40.0), px(800.0), vp, px(1000.0));
        assert_eq!(r.anchor.x, px(405.0), "clamped to the window");
        assert!(!r.detail_fits);
    }
}
