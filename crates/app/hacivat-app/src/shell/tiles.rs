//! The tiled workspace (DESIGN.md Layout): a 276 px explorer over a 205 px connection panel on
//! the left; a 322 px editor area over the results pane in the centre. Tiles are separated by a
//! 1 px gap that shows the seam colour beneath, and the seams can be dragged.

use hacivat_l10n::ids;
use hacivat_ui::icon::{Icon, IconName, IconSize};
use hacivat_ui::text::{Label, TextSource};
use hacivat_ui_core::gpui_surface::{
    App, Div, InteractiveElement, ParentElement, Pixels, Point, SharedString, Styled, div, px,
};
use hacivat_ui_core::theme::{Theme, ThemeMode};
use serde::{Deserialize, Serialize};

use crate::l10n_global::tr;
use crate::shell::keymap_state::shortcut_label;

/// The sizes of the fixed tiles, in logical pixels. Saved in `workspace.json`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TileLayout {
    pub explorer_w: f32,
    pub conn_panel_h: f32,
    pub editor_h: f32,
    pub inspector_w: f32,
    pub explorer_visible: bool,
    // ## m3c-t38 (named exception, additive): the record inspector (HV-GRID-12; NOTES surface
    // 21) is open. Closed by default; a `workspace.json` written before it reads `false`.
    #[serde(default)]
    pub inspector_visible: bool,
}

impl Default for TileLayout {
    fn default() -> Self {
        Self {
            explorer_w: 276.0,
            conn_panel_h: 205.0,
            editor_h: 322.0,
            inspector_w: 252.0,
            explorer_visible: true,
            // ## m3c-t38
            inspector_visible: false,
        }
    }
}

/// The smallest a tile gets by dragging a seam.
pub const MIN_TILE_PX: f32 = 120.0;
/// The widest the explorer gets.
pub const MAX_EXPLORER_PX: f32 = 560.0;
/// The widest the inspector gets.
pub const MAX_INSPECTOR_PX: f32 = 560.0;
/// The grab area around a 1 px seam. ## demofix-1 (PO demo F7): 6 to 8 px.
pub const SEAM_GRAB_PX: f32 = 8.0;
/// ## demofix-1 (PO demo F7): the grip on a seam's middle, so the seam can be found: a
/// `text-3` bar this long, on the seam's axis. Hovered or dragged, the seam shows as a
/// `SEAM_HOT_PX` `blue` line. Fix round 1 (m5): both are exactly the 1 px seam gap, so they
/// never draw over a tile's content (the last code line of a small editor tile).
pub const GRIP_LONG_PX: f32 = 32.0;
pub const GRIP_SHORT_PX: f32 = 1.0;
pub const SEAM_HOT_PX: f32 = 1.0;
/// DESIGN.md `components.tree-filter.height` (no spacing token carries it).
const TREE_FILTER_HEIGHT_PX: f32 = 28.0;
/// The action whose key hint the explorer filter shows (bound by a later task; no hint until
/// then).
pub const EXPLORER_FILTER_ACTION: &str = "explorer.focus_filter";

/// A draggable seam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seam {
    /// Between the left column and the centre column (sets `explorer_w`).
    Explorer,
    /// Between the explorer and the connection panel (sets `conn_panel_h`).
    Connection,
    /// Between the editor area and the results pane (sets `editor_h`).
    Editor,
}

/// Where the tiles live: the window size, and the bars above and below them (logical px).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileBounds {
    pub window: (f32, f32),
    pub top: f32,
    pub bottom: f32,
}

impl TileBounds {
    fn tiles_h(&self) -> f32 {
        (self.window.1 - self.top - self.bottom).max(0.0)
    }

    fn max_explorer(&self) -> f32 {
        MAX_EXPLORER_PX
            .min(self.window.0 - MIN_TILE_PX)
            .max(MIN_TILE_PX)
    }

    /// The tallest the editor area or the connection panel gets.
    fn max_tall(&self) -> f32 {
        (self.tiles_h() - MIN_TILE_PX).max(MIN_TILE_PX)
    }
}

impl TileLayout {
    /// Moves `seam` to the pointer at `pos` (coordinates of the window content) in a window of
    /// `size`, with the tiles starting `top` px down and ending `bottom` px above its bottom edge.
    pub fn drag(
        &mut self,
        seam: Seam,
        pos: Point<Pixels>,
        window: (f32, f32),
        top: f32,
        bottom: f32,
    ) {
        let b = TileBounds {
            window,
            top,
            bottom,
        };
        let (x, y) = (f32::from(pos.x), f32::from(pos.y));
        match seam {
            Seam::Explorer => self.explorer_w = x.clamp(MIN_TILE_PX, b.max_explorer()),
            Seam::Connection => {
                self.conn_panel_h = (window.1 - bottom - y).clamp(MIN_TILE_PX, b.max_tall())
            }
            Seam::Editor => self.editor_h = (y - top).clamp(MIN_TILE_PX, b.max_tall()),
        }
    }

    /// The layout made safe for `bounds`: a non-finite size takes its default, and every size is
    /// clamped to what dragging allows in that window (restored state may come from a larger
    /// window, or be hand-edited).
    pub fn sanitized(self, bounds: TileBounds) -> TileLayout {
        let d = TileLayout::default();
        let finite = |v: f32, default: f32| if v.is_finite() { v } else { default };
        TileLayout {
            explorer_w: finite(self.explorer_w, d.explorer_w)
                .clamp(MIN_TILE_PX, bounds.max_explorer()),
            conn_panel_h: finite(self.conn_panel_h, d.conn_panel_h)
                .clamp(MIN_TILE_PX, bounds.max_tall()),
            editor_h: finite(self.editor_h, d.editor_h).clamp(MIN_TILE_PX, bounds.max_tall()),
            inspector_w: finite(self.inspector_w, d.inspector_w)
                .clamp(MIN_TILE_PX, MAX_INSPECTOR_PX),
            explorer_visible: self.explorer_visible,
            // ## m3c-t38
            inspector_visible: self.inspector_visible,
        }
    }
}

/// A 30 px panel header on `head` with a bottom seam (DESIGN.md: every panel opens with one).
pub fn panel_header(theme: &Theme) -> Div {
    let t = theme.tokens;
    let c = &t.colors;
    div()
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .h(px(t.spacing.panel_header_height))
        .flex_none()
        .pl(px(t.spacing.xl))
        .pr(px(t.spacing.lg))
        .gap(px(t.spacing.lg))
        .border_b_1()
        .border_color(c.seam.to_hsla())
        .bg(c.head.to_hsla())
}

/// A small-caps panel title (pre-cased by Fluent) with element ID `id`.
pub fn panel_title(theme: &Theme, text: SharedString, id: &'static str) -> Label {
    let t = theme.tokens;
    Label::new(
        text,
        TextSource::Fluent,
        t.type_ramp.panel_title,
        t.colors.text_2.to_hsla(),
    )
    .id(id)
}

/// A centred empty-state line at `text_3`.
pub fn empty_state(theme: &Theme, text: SharedString, id: &'static str) -> Div {
    let t = theme.tokens;
    div()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .px(px(t.spacing.xl))
        .child(
            Label::new(
                text,
                TextSource::Fluent,
                t.type_ramp.body,
                t.colors.text_3.to_hsla(),
            )
            .id(id),
        )
}

// ## m2a-t21-shots
/// [`empty_state`] whose line wraps, centred, where the tile is narrow (the M2a connection
/// sheet). M1's tiles keep the one-line label their approved baselines show.
pub fn empty_state_wrapping(theme: &Theme, text: SharedString, id: &'static str) -> Div {
    let t = theme.tokens;
    div()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .px(px(t.spacing.xl))
        .child(
            hacivat_ui::text::paragraph(
                text,
                TextSource::Fluent,
                t.type_ramp.body,
                t.colors.text_3.to_hsla(),
            )
            .id(id)
            .centered(),
        )
}

/// The explorer: header, filter field and the empty state (no connections in M1).
pub fn explorer(theme: &Theme, cx: &App) -> Div {
    let t = theme.tokens;
    let c = &t.colors;
    // DESIGN.md `tree-filter`: 28 px, `body-sm`, text-3, radius sm, padding `0 6px 0 8px`;
    // filled with `panel` in the light theme (transparent on the dark sidebar).
    let mut filter = div()
        .flex()
        .flex_row()
        .items_center()
        .h(px(TREE_FILTER_HEIGHT_PX))
        .flex_none()
        .mx(px(t.spacing.md))
        .mt(px(t.spacing.md))
        .mb(px(t.spacing.xs))
        .pl(px(t.spacing.md))
        .pr(px(t.spacing.sm))
        .gap(px(t.spacing.sm))
        .border_1()
        .border_color(c.seam.to_hsla())
        .rounded(px(t.radii.sm))
        .child(
            Icon::new(IconName::Search)
                .size(IconSize::Chrome)
                .color(c.text_3.to_hsla()),
        )
        .child(
            div().flex_1().min_w(px(0.0)).child(
                Label::new(
                    tr(cx, ids::hv::EXPLORER_FILTER, hacivat_l10n::NoArgs),
                    TextSource::Fluent,
                    t.type_ramp.body_sm,
                    c.text_3.to_hsla(),
                )
                // ## m3b-ci (controller fix): the placeholder ellipsizes, as the live filter
                // field's does (`hacivat-ui/src/input`): with wider fonts (Linux, CI run
                // 44051024805) the pseudo-locale text overran the field and was clipped.
                .truncate(true)
                .id("explorer-filter"),
            ),
        );
    if theme.mode == ThemeMode::Light {
        filter = filter.bg(c.panel.to_hsla());
    }
    if let Some(keys) = shortcut_label(cx, EXPLORER_FILTER_ACTION) {
        filter = filter.child(
            Label::new(
                keys,
                TextSource::Shortcut,
                t.type_ramp.mono_kbd,
                c.text_3.to_hsla(),
            )
            .id("explorer-filter-keys"),
        );
    }
    div()
        .flex()
        .flex_col()
        .size_full()
        .bg(c.side.to_hsla())
        .child(panel_header(theme).child(panel_title(
            theme,
            tr(cx, ids::hv::PANEL_EXPLORER, hacivat_l10n::NoArgs),
            "panel-explorer-title",
        )))
        .child(filter)
        .child(empty_state(
            theme,
            tr(cx, ids::hv::EXPLORER_EMPTY, hacivat_l10n::NoArgs),
            "explorer-empty",
        ))
}

/// The connection panel with no connection.
pub fn connection_panel(theme: &Theme, cx: &App) -> Div {
    let c = &theme.tokens.colors;
    div()
        .flex()
        .flex_col()
        .size_full()
        .bg(c.side.to_hsla())
        .child(panel_header(theme).child(panel_title(
            theme,
            tr(cx, ids::hv::PANEL_CONNECTION, hacivat_l10n::NoArgs),
            "panel-connection-title",
        )))
        .child(empty_state(
            theme,
            tr(cx, ids::hv::CAPSULE_NO_CONNECTION, hacivat_l10n::NoArgs),
            "connection-empty",
        ))
}

/// The results pane before a query has run.
pub fn results(theme: &Theme, cx: &App) -> Div {
    let c = &theme.tokens.colors;
    div()
        .flex()
        .flex_col()
        .size_full()
        .bg(c.panel.to_hsla())
        .child(empty_state(
            theme,
            tr(cx, ids::hv::RESULTS_EMPTY, hacivat_l10n::NoArgs),
            "results-empty",
        ))
}

/// The grab areas of the visible seams, positioned inside the tiles row (which is `relative`).
/// Each is an 8 px band centred on its 1 px seam; the caller adds the drag handlers.
///
/// ## demofix-1 (PO demo F7): a seam is visible and says it can be dragged. Each band draws a
/// grip on its middle (`text-3`, [`GRIP_LONG_PX`] by [`GRIP_SHORT_PX`], 3:1 or more against
/// the tiles as WCAG 1.4.11 asks of a control), and, while the pointer is on it or `active`
/// (being dragged), a [`SEAM_HOT_PX`] `blue` line over the seam with the grip in `blue`. The
/// pointer is the resize cursor on the whole band.
pub fn seam_grabs(l: &TileLayout, active: Option<Seam>, theme: &Theme) -> Vec<(Seam, Div)> {
    let half = SEAM_GRAB_PX / 2.0;
    let mut grabs = Vec::new();
    let centre_left = if l.explorer_visible {
        // The vertical seam is the 1 px gap right of the explorer.
        grabs.push((
            Seam::Explorer,
            seam_marks(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(l.explorer_w + 0.5 - half))
                    .w(px(SEAM_GRAB_PX))
                    .cursor_col_resize(),
                Seam::Explorer,
                active,
                theme,
            ),
        ));
        grabs.push((
            Seam::Connection,
            seam_marks(
                div()
                    .absolute()
                    .left_0()
                    .w(px(l.explorer_w))
                    .bottom(px(l.conn_panel_h + 0.5 - half))
                    .h(px(SEAM_GRAB_PX))
                    .cursor_row_resize(),
                Seam::Connection,
                active,
                theme,
            ),
        ));
        l.explorer_w + 1.0
    } else {
        0.0
    };
    grabs.push((
        Seam::Editor,
        seam_marks(
            div()
                .absolute()
                .left(px(centre_left))
                .right_0()
                .top(px(l.editor_h + 0.5 - half))
                .h(px(SEAM_GRAB_PX))
                .cursor_row_resize(),
            Seam::Editor,
            active,
            theme,
        ),
    ));
    grabs
}

/// The name of `seam` in debug selectors and hover groups.
pub fn seam_name(seam: Seam) -> &'static str {
    match seam {
        Seam::Explorer => "explorer",
        Seam::Connection => "connection",
        Seam::Editor => "editor",
    }
}

// ## demofix-1 (PO demo F7)
/// `band` with `seam`'s grip and its hover / drag line.
fn seam_marks(band: Div, seam: Seam, active: Option<Seam>, theme: &Theme) -> Div {
    seam_band(
        band,
        seam_name(seam).into(),
        seam == Seam::Explorer,
        active == Some(seam),
        theme,
    )
}

// ## m4b-demofix-5 (F21): the tile seams' marks, shared with the pane splits' dividers.
/// `band` (an [`SEAM_GRAB_PX`] band centred on a 1 px seam) with the grip on its middle and
/// the [`SEAM_HOT_PX`] `blue` line shown while it is hovered or `hot` (dragged). `vertical`:
/// the seam runs top to bottom. Its parts are `seam-grab-<name>`, `seam-grip-<name>` and
/// `seam-line-<name>` in debug selectors.
pub fn seam_band(band: Div, name: SharedString, vertical: bool, hot: bool, theme: &Theme) -> Div {
    let c = &theme.tokens.colors;
    let group: SharedString = format!("seam-{name}").into();
    let (blue, grip_ink) = (c.blue.to_hsla(), c.text_3.to_hsla());
    let off = (SEAM_GRAB_PX - SEAM_HOT_PX) / 2.0;
    let grip_off = (SEAM_GRAB_PX - GRIP_SHORT_PX) / 2.0;
    // The line over the seam, shown while hovered or dragged.
    let line_name = name.clone();
    let mut line = div()
        .debug_selector(move || format!("seam-line-{line_name}"))
        .absolute();
    line = if vertical {
        line.top_0().bottom_0().left(px(off)).w(px(SEAM_HOT_PX))
    } else {
        line.left_0().right_0().top(px(off)).h(px(SEAM_HOT_PX))
    };
    line = if hot {
        line.bg(blue)
    } else {
        line.group_hover(group.clone(), move |s| s.bg(blue))
    };
    // The grip on the band's middle.
    let grip_name = name.clone();
    let mut grip = div()
        .debug_selector(move || format!("seam-grip-{grip_name}"))
        .flex_none();
    grip = if vertical {
        grip.w(px(GRIP_SHORT_PX)).h(px(GRIP_LONG_PX))
    } else {
        grip.w(px(GRIP_LONG_PX)).h(px(GRIP_SHORT_PX))
    };
    grip = if hot {
        grip.bg(blue)
    } else {
        grip.bg(grip_ink)
            .group_hover(group.clone(), move |s| s.bg(blue))
    };
    let mut centre = div().absolute().flex().items_center().justify_center();
    centre = if vertical {
        centre
            .top_0()
            .bottom_0()
            .left(px(grip_off))
            .w(px(GRIP_SHORT_PX))
    } else {
        centre
            .left_0()
            .right_0()
            .top(px(grip_off))
            .h(px(GRIP_SHORT_PX))
    };
    band.group(group)
        // ## m4b-demofix-9 (PO demo F28): the band alone takes the pointer, not the tile or pane
        // under its edge (a pane focuses on any press in it, in the capture phase).
        .occlude()
        .debug_selector(move || format!("seam-grab-{name}"))
        .child(line)
        .child(centre.child(grip))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hacivat_ui_core::gpui_surface::{point, px};

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    #[test]
    fn default_layout_matches_design_md() {
        let l = TileLayout::default();
        assert_eq!(
            (
                l.explorer_w,
                l.conn_panel_h,
                l.editor_h,
                l.inspector_w,
                l.explorer_visible
            ),
            (276.0, 205.0, 322.0, 252.0, true)
        );
    }

    #[test]
    fn dragging_a_seam_moves_it_within_bounds() {
        let mut l = TileLayout::default();
        l.drag(Seam::Explorer, at(300.0, 0.0), (1440.0, 900.0), 40.0, 24.0);
        assert_eq!(l.explorer_w, 300.0);
        l.drag(Seam::Explorer, at(10.0, 0.0), (1440.0, 900.0), 40.0, 24.0);
        assert_eq!(l.explorer_w, MIN_TILE_PX);
        l.drag(Seam::Editor, at(0.0, 440.0), (1440.0, 900.0), 40.0, 24.0);
        assert_eq!(l.editor_h, 400.0);
        l.drag(
            Seam::Connection,
            at(0.0, 576.0),
            (1440.0, 900.0),
            40.0,
            24.0,
        );
        assert_eq!(l.conn_panel_h, 300.0);
        l.drag(Seam::Editor, at(0.0, 899.0), (1440.0, 900.0), 40.0, 24.0);
        assert_eq!(l.editor_h, 900.0 - 40.0 - 24.0 - MIN_TILE_PX);
    }
}
