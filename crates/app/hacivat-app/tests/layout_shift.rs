//! ## m4b-demofix-7 (F23, PO ruling R-DF-8: focus-anchored resizing)
//!
//! A surface that changes size while the user navigates with the keyboard or types grows and
//! shrinks away from the focus and never moves it: the command palette keeps its top while ↑/↓
//! move through its rows and typing changes how many there are (its row window scrolls only
//! when the active row leaves it), and a popover at an anchor keeps the place its first frame
//! was drawn at while its content grows (never moved up by the window's snapping) until a
//! window resize places it again. The history dialog's own tests are in `history_ui.rs`, the
//! layer host's in `shell/layers.rs`.

#![allow(
    clippy::disallowed_methods,
    reason = "tests force a frame (a change frame or a read) with `Window::refresh`; the app asks through `hacivat_ui::frame` (m4b-refresh-fix)"
)]

mod support;

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AppContext as _, Bounds, Context, InteractiveElement as _, IntoElement, Pixels, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use support::*;

fn bounds(vcx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    vcx.run_until_parked();
    vcx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("`{selector}` is drawn"))
}

fn row(vcx: &mut VisualTestContext, ix: usize) -> Option<Bounds<Pixels>> {
    let id: &'static str = Box::leak(format!("palette-row-{ix}").into_boxed_str());
    vcx.debug_bounds(id)
}

fn active(vcx: &VisualTestContext) -> usize {
    let p = vcx
        .cx
        .read(hacivat_app::commands::palette::open_palette_view)
        .expect("the palette is open");
    vcx.cx.read(|cx| p.read(cx).active())
}

/// R-DF-8: ↑/↓ never move the palette, its query field or its list; a row stays where it was
/// drawn while it is in the row window, and the window moves (one row) only when the active row
/// leaves it. Typing changes how many rows there are: the palette keeps its top and grows and
/// shrinks downward.
#[gpui::test]
fn the_palette_keeps_its_place_under_the_arrows_and_typing(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    vcx.simulate_resize(size(px(1280.0), px(800.0)));
    assert!(run(vcx, "workspace.command_palette"));
    vcx.run_until_parked();
    let surface = bounds(vcx, "palette-surface");
    let list = bounds(vcx, "palette-list");
    let rows: Vec<Bounds<Pixels>> = (0..hacivat_ui::palette::VISIBLE_ROWS)
        .map(|i| row(vcx, i).expect("a full row window"))
        .collect();
    // Down through the window: nothing moves.
    for at in 1..hacivat_ui::palette::VISIBLE_ROWS {
        vcx.simulate_keystrokes("down");
        assert_eq!(active(vcx), at);
        assert_eq!(bounds(vcx, "palette-surface"), surface, "down to {at}");
        assert_eq!(bounds(vcx, "palette-list"), list, "down to {at}");
        for (i, b) in rows.iter().enumerate() {
            assert_eq!(row(vcx, i).as_ref(), Some(b), "row {i} after down to {at}");
        }
    }
    // One more: the active row leaves the window, which moves one row.
    vcx.simulate_keystrokes("down");
    let last = hacivat_ui::palette::VISIBLE_ROWS;
    assert_eq!(active(vcx), last);
    assert_eq!(bounds(vcx, "palette-surface"), surface);
    assert_eq!(row(vcx, 0), None, "the first row scrolled out");
    assert_eq!(
        row(vcx, last),
        Some(rows[last - 1]),
        "the new row takes the last place"
    );
    assert_eq!(row(vcx, 1), Some(rows[0]));
    // Back up inside the window: nothing moves.
    vcx.simulate_keystrokes("up");
    assert_eq!(row(vcx, 1), Some(rows[0]));
    assert_eq!(bounds(vcx, "palette-surface").origin, surface.origin);
    // Typing narrows the rows and widens them again: the top stays, the list starts where it
    // did, and the palette grows and shrinks downward.
    let mut heights = vec![surface.size.height];
    for text in ["s", "et", "zzzz-no-such-command"] {
        vcx.simulate_input(text);
        let now = bounds(vcx, "palette-surface");
        assert_eq!(now.origin, surface.origin, "after typing {text:?}");
        assert_eq!(bounds(vcx, "palette-list").origin, list.origin, "{text:?}");
        heights.push(now.size.height);
    }
    heights.dedup();
    assert!(heights.len() > 1, "the row count changed: {heights:?}");
}

/// A popover whose height the test sets.
struct Growing {
    height: Rc<Cell<f32>>,
}

impl Render for Growing {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "growing-popover".to_string())
            .w(px(180.0))
            .h(px(self.height.get()))
    }
}

fn grow(vcx: &mut VisualTestContext, height: &Cell<f32>, h: f32) -> Bounds<Pixels> {
    height.set(h);
    in_window(vcx, |window, _| window.refresh());
    bounds(vcx, "growing-popover")
}

/// R-DF-8: a popover opened at an anchor near the window's bottom is placed by the window's
/// snapping on its first frame (moved up until it fits); while it is open its content grows
/// and shrinks from that place: it is never moved up again (what grows past the window's bottom
/// is cut there) and never flips. A window resize places it again.
#[gpui::test]
fn an_anchored_popover_keeps_its_first_place_while_it_grows(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    vcx.simulate_resize(size(px(1280.0), px(800.0)));
    vcx.run_until_parked();
    let height = Rc::new(Cell::new(100.0));
    let shared = height.clone();
    with_ws(vcx, move |ws, window, cx| {
        let view = cx.new(|_| Growing { height: shared });
        ws.open_anchored(
            "growing",
            point(px(300.0), px(750.0)),
            view.into(),
            window,
            cx,
        );
    });
    let first = bounds(vcx, "growing-popover");
    assert_eq!(
        first.origin,
        point(px(300.0), px(700.0)),
        "snapped up to fit"
    );
    for h in [240.0, 40.0, 600.0, 100.0] {
        let b = grow(vcx, &height, h);
        assert_eq!(b.origin, first.origin, "{h} px: the place is kept");
        assert_eq!(b.size.height, px(h), "{h} px: it grows downward");
    }
    // A taller window: placed again from the anchor (it fits under it now).
    vcx.simulate_resize(size(px(1280.0), px(1000.0)));
    let b = grow(vcx, &height, 100.0);
    assert_eq!(
        b.origin,
        point(px(300.0), px(750.0)),
        "placed again at its anchor"
    );
    assert_eq!(grow(vcx, &height, 400.0).origin, b.origin, "and held there");
}
