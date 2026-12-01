//! ## m4b-demofix-9 (PO demo F28, 2026-11-30): the pane the commands act on is the pane the user
//! is in. A press anywhere in a pane (its editor's text, its tab strip) or the keyboard focus
//! moving into it makes it the focused pane, so the pane-scoped commands ("Pane: wider /
//! narrower / taller / shorter", "Close tab", "Split right", "Focus next pane", the tab moves),
//! from the palette or from their chords, act on it and not on the pane opened last. Every
//! gesture here is a real pointer or key event through the window.

mod support;

use gpui::{
    Bounds, Entity, Focusable as _, Modifiers, MouseButton, Pixels, TestAppContext,
    VisualTestContext, px, size,
};
use hacivat_app::commands::palette::open_palette_view;
use hacivat_app::commands::registry::PANE_STEP_PX;
use hacivat_app::console::Consoles;
use hacivat_ui::panes::{Axis, PaneId, PaneNode, TabId};
use hacivat_ui_editor::EditorView;
use support::*;

/// `cmd-<key>` on macOS, `ctrl-<key>` elsewhere.
fn primary(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("cmd-{key}")
    } else {
        format!("ctrl-{key}")
    }
}

/// A shell with `n` panes split along `axis` (`0 | (1 | 2)`, or stacked), each pane's active
/// tab a console with a real editor; the last pane is focused, as after the splits. The
/// editors, by pane.
fn panes(
    cx: &mut TestAppContext,
    n: u32,
    axis: Axis,
) -> (&'static mut VisualTestContext, Vec<Entity<EditorView>>) {
    let vcx = shell_with_connections(cx, "en");
    vcx.simulate_resize(size(px(1600.0), px(1500.0)));
    in_window(vcx, |window, _| window.activate_window());
    vcx.run_until_parked();
    if axis == Axis::Vertical {
        // Room for three stacked panes of 120 px or more: the editor tile taller.
        for _ in 0..20 {
            run(vcx, "workspace.results_smaller");
        }
    }
    let p = test_profile("orders-dev", None, "10.0.0.5");
    let profile = add_profile(vcx, p.clone());
    let mut editors = Vec::new();
    for i in 0..n {
        if i > 0 {
            with_ws(vcx, |w, win, cx| w.split_focused(axis, win, cx));
            vcx.run_until_parked();
        }
        let (session, _fake) = test_session(vcx, p.clone());
        let id = register_test_console(vcx, profile, session);
        editors.push(vcx.cx.read(|cx| {
            Consoles::get(cx, id)
                .and_then(|s| s.editor.clone())
                .expect("the console has an editor")
        }));
    }
    vcx.run_until_parked();
    let tree = layout(vcx).0;
    assert_eq!(tree.panes.len(), n as usize, "{n} panes");
    assert_eq!(
        tree.focused,
        PaneId(n - 1),
        "the last pane opened is focused"
    );
    (vcx, editors)
}

fn drawn(vcx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    vcx.debug_bounds(Box::leak(selector.to_string().into_boxed_str()))
        .unwrap_or_else(|| panic!("`{selector}` is drawn"))
}

fn width(vcx: &mut VisualTestContext, pane: u32) -> f32 {
    f32::from(drawn(vcx, &format!("pane-{pane}")).size.width)
}

fn height(vcx: &mut VisualTestContext, pane: u32) -> f32 {
    f32::from(drawn(vcx, &format!("pane-{pane}")).size.height)
}

/// A real left click on the body of `pane`'s editor (its text area, below the tab strip), which
/// the editor takes (it stops the press there). Asserts the editor took the keyboard focus.
fn click_editor(vcx: &mut VisualTestContext, pane: u32, editor: &Entity<EditorView>) {
    let at = drawn(vcx, &format!("pane-{pane}")).center();
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    let editor = editor.clone();
    assert!(
        in_window(vcx, |window, cx| editor
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)),
        "the click went to pane {pane}'s editor"
    );
}

/// Opens the palette with its chord, types `query`, checks that `id` is the first row and
/// confirms it.
fn from_palette(vcx: &mut VisualTestContext, query: &str, id: &str) {
    vcx.simulate_keystrokes(&primary("k"));
    vcx.run_until_parked();
    let palette = vcx.cx.read(open_palette_view).expect("the palette is open");
    vcx.simulate_input(query);
    vcx.run_until_parked();
    let first = vcx
        .cx
        .read(|cx| palette.read(cx).items().first().map(|i| i.id.to_string()));
    assert_eq!(
        first.as_deref(),
        Some(id),
        "the palette's first row for {query:?}"
    );
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert!(layer_ids(vcx).is_empty(), "the palette closed");
}

fn tabs_in(vcx: &VisualTestContext, pane: u32) -> Vec<TabId> {
    layout(vcx).0.panes[&PaneId(pane)].tabs.clone()
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.0
}

// ---- F28: the dividers -----------------------------------------------------------------------

/// The PO's steps: split right, click into the LEFT pane's editor, "Pane: wider" from the
/// palette: the left pane grows by a step (the right one gives it); "Pane: narrower" gives it
/// back.
#[gpui::test]
fn wider_and_narrower_act_on_the_clicked_left_pane(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    let (w0, w1) = (width(vcx, 0), width(vcx, 1));
    click_editor(vcx, 0, &editors[0]);
    assert_eq!(
        layout(vcx).0.focused,
        PaneId(0),
        "the click focused the pane"
    );
    from_palette(vcx, "pane: wider", "workspace.pane_wider");
    let (a, b) = (width(vcx, 0), width(vcx, 1));
    assert!(near(a, w0 + PANE_STEP_PX), "left {w0} -> {a}");
    assert!(near(b, w1 - PANE_STEP_PX), "right {w1} -> {b}");
    from_palette(vcx, "pane: narrower", "workspace.pane_narrower");
    assert!(near(width(vcx, 0), w0) && near(width(vcx, 1), w1));
}

/// Three panes side by side: from the middle one "wider" moves its right divider (the middle
/// grows, the left stays); from the first one "narrower" moves the first divider.
#[gpui::test]
fn wider_and_narrower_act_on_the_clicked_pane_of_three(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 3, Axis::Horizontal);
    let w: Vec<f32> = (0..3).map(|p| width(vcx, p)).collect();
    click_editor(vcx, 1, &editors[1]);
    from_palette(vcx, "pane: wider", "workspace.pane_wider");
    let now: Vec<f32> = (0..3).map(|p| width(vcx, p)).collect();
    assert!(near(now[0], w[0]), "the first stays: {w:?} -> {now:?}");
    assert!(
        near(now[1], w[1] + PANE_STEP_PX),
        "the middle grows: {w:?} -> {now:?}"
    );
    assert!(
        near(now[2], w[2] - PANE_STEP_PX),
        "the last gives: {w:?} -> {now:?}"
    );
    click_editor(vcx, 0, &editors[0]);
    from_palette(vcx, "pane: narrower", "workspace.pane_narrower");
    let after = width(vcx, 0);
    assert!(
        near(after, w[0] - PANE_STEP_PX),
        "the first shrinks: {} -> {after}",
        w[0]
    );
}

/// Three stacked panes: "taller" from the top one grows it; "shorter" from the middle one
/// shrinks it (its lower divider), the top one staying.
#[gpui::test]
fn taller_and_shorter_act_on_the_clicked_stacked_pane(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 3, Axis::Vertical);
    let h: Vec<f32> = (0..3).map(|p| height(vcx, p)).collect();
    click_editor(vcx, 0, &editors[0]);
    from_palette(vcx, "pane: taller", "workspace.pane_taller");
    let now: Vec<f32> = (0..3).map(|p| height(vcx, p)).collect();
    assert!(
        near(now[0], h[0] + PANE_STEP_PX),
        "the top grows: {h:?} -> {now:?}"
    );
    click_editor(vcx, 1, &editors[1]);
    from_palette(vcx, "pane: shorter", "workspace.pane_shorter");
    let after: Vec<f32> = (0..3).map(|p| height(vcx, p)).collect();
    assert!(
        near(after[0], now[0]),
        "the top stays: {now:?} -> {after:?}"
    );
    assert!(
        near(after[1], now[1] - PANE_STEP_PX),
        "the middle shrinks: {now:?} -> {after:?}"
    );
}

// ---- F28: the other pane-scoped commands ---------------------------------------------------

/// ⌘W after a click into the left pane's editor closes the left pane's active tab.
#[gpui::test]
fn close_tab_chord_closes_the_clicked_panes_tab(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    let (left, right) = (tabs_in(vcx, 0), tabs_in(vcx, 1));
    click_editor(vcx, 0, &editors[0]);
    vcx.simulate_keystrokes(&primary("w"));
    vcx.run_until_parked();
    assert_eq!(
        tabs_in(vcx, 0),
        left[..left.len() - 1],
        "the left pane's active tab closed"
    );
    assert_eq!(tabs_in(vcx, 1), right, "the right pane is untouched");
}

/// "Close tab" from the palette after the click: the same.
#[gpui::test]
fn close_tab_from_the_palette_closes_the_clicked_panes_tab(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    let (left, right) = (tabs_in(vcx, 0), tabs_in(vcx, 1));
    click_editor(vcx, 0, &editors[0]);
    from_palette(vcx, "close tab", "workspace.close_tab");
    assert_eq!(tabs_in(vcx, 0), left[..left.len() - 1]);
    assert_eq!(tabs_in(vcx, 1), right);
}

/// The tab chords (next tab, move tab left) act on the clicked pane's strip.
#[gpui::test]
fn tab_chords_act_on_the_clicked_panes_strip(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    let (left, right) = (tabs_in(vcx, 0), tabs_in(vcx, 1));
    click_editor(vcx, 0, &editors[0]);
    vcx.simulate_keystrokes("ctrl-shift-pageup");
    vcx.run_until_parked();
    assert_eq!(
        tabs_in(vcx, 0),
        [left[1], left[0]],
        "the left pane's active tab moved left"
    );
    assert_eq!(tabs_in(vcx, 1), right);
    vcx.simulate_keystrokes("ctrl-tab");
    vcx.run_until_parked();
    let tree = layout(vcx).0;
    let p = &tree.panes[&PaneId(0)];
    assert_eq!(p.tabs[p.active], left[0], "next tab in the left pane");
    let r = &tree.panes[&PaneId(1)];
    assert_eq!(r.tabs[r.active], *right.last().unwrap());
}

/// "Focus next pane" and "Move tab to next pane" from the palette start at the clicked pane.
#[gpui::test]
fn focus_next_and_move_tab_start_at_the_clicked_pane(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 3, Axis::Horizontal);
    click_editor(vcx, 0, &editors[0]);
    from_palette(vcx, "focus next pane", "workspace.focus_next_pane");
    assert_eq!(
        layout(vcx).0.focused,
        PaneId(1),
        "the pane after the clicked one"
    );

    click_editor(vcx, 0, &editors[0]);
    let moved = *tabs_in(vcx, 0).last().unwrap();
    from_palette(
        vcx,
        "move tab to next pane",
        "workspace.move_tab_to_next_pane",
    );
    assert!(
        !tabs_in(vcx, 0).contains(&moved),
        "the clicked pane's tab left it"
    );
    assert!(tabs_in(vcx, 1).contains(&moved), "into the pane after it");
}

/// "Split right" and "New console tab" from the palette act on the clicked pane.
#[gpui::test]
fn split_and_new_tab_act_on_the_clicked_pane(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    let w1 = width(vcx, 1);
    click_editor(vcx, 0, &editors[0]);
    from_palette(vcx, "split right", "workspace.split_right");
    let tree = layout(vcx).0;
    assert!(
        matches!(tree.node_at(&[false]), Some(PaneNode::Split { .. })),
        "the clicked (left) pane was split: {:?}",
        tree.node_at(&[])
    );
    assert!(near(width(vcx, 1), w1), "the right pane keeps its width");

    click_editor(vcx, 0, &editors[0]);
    let before = (tabs_in(vcx, 0).len(), tabs_in(vcx, 1).len());
    from_palette(vcx, "new console tab", "workspace.new_console_tab");
    assert_eq!(
        (tabs_in(vcx, 0).len(), tabs_in(vcx, 1).len()),
        (before.0 + 1, before.1),
        "the new tab opened in the clicked pane"
    );
}

/// A click into a pane's tab strip, on its active tab, focuses that pane too.
#[gpui::test]
fn a_click_on_a_panes_strip_focuses_it(cx: &mut TestAppContext) {
    let (vcx, _editors) = panes(cx, 2, Axis::Horizontal);
    let active = *tabs_in(vcx, 0).last().unwrap();
    let at = drawn(vcx, &format!("tab-{}", active.0)).center();
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.focused, PaneId(0));
}

/// The keyboard focus moving into another pane's content (here set on its editor, as Tab, a
/// closing layer handing the focus back or a command would) makes that pane the focused one.
#[gpui::test]
fn the_focused_pane_follows_the_keyboard_focus(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 3, Axis::Horizontal);
    let editor = editors[0].clone();
    in_window(vcx, |window, cx| {
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.focused, PaneId(0));
    let w0 = width(vcx, 0);
    from_palette(vcx, "pane: wider", "workspace.pane_wider");
    assert!(near(width(vcx, 0), w0 + PANE_STEP_PX));
}

/// Tab content that takes every press and stops it, moving no focus (as an editor's scrollbar
/// thumb does).
struct Stopper;

impl gpui::Render for Stopper {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, Styled as _};
        gpui::div()
            .size_full()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }
}

/// A press the pane's content stops, without taking the keyboard focus, still focuses the pane.
#[gpui::test]
fn a_press_the_content_stops_still_focuses_the_pane(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    use hacivat_app::shell::{TabContent, TabContentRegistry};
    let vcx = shell(cx, "en");
    vcx.cx.update(|cx| {
        cx.default_global::<TabContentRegistry>().register(
            "stopper",
            TabContent {
                title: std::rc::Rc::new(|_: &gpui::App| gpui::SharedString::from("stopper")),
                build: std::rc::Rc::new(|_: &mut gpui::Window, cx: &mut gpui::App| {
                    cx.new(|_| Stopper).into()
                }),
                context: "Test",
            },
        );
    });
    with_ws(vcx, |w, win, cx| {
        w.open_registered_tab("stopper", win, cx);
        w.split_focused(Axis::Horizontal, win, cx);
    });
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.focused, PaneId(1));
    let focus = focused(vcx);
    let at = drawn(vcx, "pane-0").center();
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(focused(vcx), focus, "the content took no focus");
    assert_eq!(layout(vcx).0.focused, PaneId(0), "the pane is focused");
}

/// A press on a divider's band where it lies over a pane's edge is the divider's: the pane
/// focus stays where it was.
#[gpui::test]
fn a_press_on_a_dividers_band_over_a_pane_moves_no_focus(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    click_editor(vcx, 0, &editors[0]);
    assert_eq!(layout(vcx).0.focused, PaneId(0));
    // The band's right edge, over the right pane's left edge (its gutter).
    let band = drawn(vcx, "seam-grab-pane-root");
    let at = gpui::point(band.right() - px(1.0), band.center().y);
    assert!(drawn(vcx, "pane-1").contains(&at), "over the right pane");
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.focused, PaneId(0), "the divider's press");
}

/// A press on the scrollbar track of another pane's editor (the track blocks the pointer to the
/// text under it, and to the pane, except for the wheel; it takes no focus) focuses that pane.
#[gpui::test]
fn a_press_on_an_editors_scrollbar_track_focuses_its_pane(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    // Long lines under the track: a press on the text there would move the caret.
    let text = "SELECT 1 AS a_rather_long_column_name_that_runs_under_the_track;\n".repeat(80);
    let editor = editors[0].clone();
    in_window(vcx, |_, cx| {
        editor.update(cx, |v, cx| {
            v.set_text(&text, cx);
            v.select_range(0..0, cx);
        })
    });
    vcx.run_until_parked();
    let pane = drawn(vcx, "pane-0");
    // The 8 px track at the code area's right edge, clear of the divider's band.
    let at = gpui::point(pane.right() - px(6.0), pane.center().y);
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(
        caret(vcx, &editor),
        0..0,
        "the press hit the track, not the text"
    );
    assert_eq!(layout(vcx).0.focused, PaneId(0));
    // The track took no focus: the pane's default (its editor) has the keyboard.
    assert!(editor_focused(vcx, &editor));
}

fn caret(vcx: &VisualTestContext, editor: &Entity<EditorView>) -> std::ops::Range<usize> {
    vcx.cx
        .read(|cx| editor.read(cx).snapshot().selection.main().range())
}

fn editor_focused(vcx: &VisualTestContext, editor: &Entity<EditorView>) -> bool {
    in_window(vcx, |window, cx| {
        editor.read(cx).focus_handle(cx).is_focused(window)
    })
}

/// The console of the active tab of `pane`.
fn console_in(vcx: &VisualTestContext, pane: u32) -> hacivat_app::console::ConsoleId {
    let tab = *tabs_in(vcx, pane).last().expect("a tab");
    vcx.cx
        .read(|cx| Consoles::by_tab(cx, tab))
        .expect("a console")
}

fn reactivate(vcx: &mut VisualTestContext) {
    vcx.deactivate_window();
    vcx.run_until_parked();
    in_window(vcx, |window, _| window.activate_window());
    vcx.run_until_parked();
}

// ---- fix round 1 -------------------------------------------------------------------------------

/// C1: a click on a palette row lying over the other pane runs the command on the pane the
/// palette was opened from.
#[gpui::test]
fn a_palette_row_over_another_pane_acts_on_the_focused_pane(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    let (w0, w1) = (width(vcx, 0), width(vcx, 1));
    click_editor(vcx, 0, &editors[0]);
    vcx.simulate_keystrokes(&primary("k"));
    vcx.simulate_input("pane: wider");
    vcx.run_until_parked();
    let palette = vcx.cx.read(open_palette_view).expect("the palette is open");
    let first = vcx
        .cx
        .read(|cx| palette.read(cx).items().first().map(|i| i.id.to_string()));
    assert_eq!(first.as_deref(), Some("workspace.pane_wider"));
    let row = drawn(vcx, "palette-row-0");
    let right = drawn(vcx, "pane-1");
    let at = gpui::point(right.left() + px(40.0), row.center().y);
    assert!(
        row.contains(&at) && right.contains(&at),
        "the row lies over the right pane: {row:?} {right:?}"
    );
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert!(
        layer_ids(vcx).is_empty(),
        "the row ran and the palette closed"
    );
    assert_eq!(layout(vcx).0.focused, PaneId(0));
    assert!(near(width(vcx, 0), w0 + PANE_STEP_PX), "the left pane grew");
    assert!(near(width(vcx, 1), w1 - PANE_STEP_PX));
}

/// A popover's card (an anchored layer's view).
struct Card;

impl gpui::Render for Card {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, Styled as _};
        gpui::div()
            .debug_selector(|| "test-card".to_string())
            .w(px(160.0))
            .h(px(80.0))
    }
}

/// C1: a press on a popover (an anchored layer) over another pane moves no pane focus.
#[gpui::test]
fn a_press_on_a_popover_over_another_pane_moves_no_focus(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    click_editor(vcx, 0, &editors[0]);
    let over = drawn(vcx, "pane-1").center();
    with_ws(vcx, |w, window, cx| {
        let view = cx.new(|_| Card).into();
        w.open_anchored("test-popover", over, view, window, cx);
    });
    vcx.run_until_parked();
    let card = drawn(vcx, "test-card");
    assert!(drawn(vcx, "pane-1").contains(&card.center()));
    vcx.simulate_mouse_down(card.center(), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(card.center(), MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.focused, PaneId(0));
}

/// I1 (a): a right click into the other pane's editor focuses that pane and leaves the
/// keyboard on the context menu it opened.
#[gpui::test]
fn a_right_click_in_another_panes_editor_keeps_its_menu_focused(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    let at = drawn(vcx, "pane-0").center();
    vcx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.focused, PaneId(0));
    let editor = editors[0].clone();
    assert!(
        in_window(vcx, |window, cx| editor
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)),
        "the keyboard is in the left editor's menu"
    );
    assert!(
        !editor_focused(vcx, &editor),
        "the menu, not the text, has the keyboard"
    );
}

/// I1 (b): a click into the other pane's find field focuses that pane and leaves the keyboard
/// in the field.
#[gpui::test]
fn a_click_into_another_panes_find_field_keeps_the_field_focused(cx: &mut TestAppContext) {
    use hacivat_app::console::find_bar;
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    let left = console_in(vcx, 0);
    click_editor(vcx, 0, &editors[0]);
    vcx.simulate_keystrokes(&primary("f"));
    vcx.run_until_parked();
    assert!(
        vcx.cx.read(|cx| find_bar::is_open(left, cx)),
        "the left bar is open"
    );
    let field = vcx
        .cx
        .read(|cx| find_bar::focus_order(left, cx))
        .first()
        .cloned()
        .expect("the find field");
    click_editor(vcx, 1, &editors[1]);
    assert_eq!(layout(vcx).0.focused, PaneId(1));
    // ## m5-t12a (named exception): the replace chevron leads the find row now, so the click
    // keeps its place in the field (28 px into its well, where 40 px into the bar was).
    let bar = drawn(vcx, "find-field");
    let at = gpui::point(bar.left() + px(28.0), bar.center().y);
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.focused, PaneId(0));
    assert_eq!(focused(vcx), Some(field), "the field keeps the keyboard");
}

/// I1: a press on another pane's tab strip (it takes no focus) gives the keyboard to that
/// pane's default.
#[gpui::test]
fn a_press_on_another_panes_strip_gives_it_the_keyboard(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    let active = *tabs_in(vcx, 0).last().unwrap();
    let at = drawn(vcx, &format!("tab-{}", active.0)).center();
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.focused, PaneId(0));
    assert!(editor_focused(vcx, &editors[0]));
}

/// M4: a tab dragged from a pane that is not focused into the focused one moves there, and
/// that pane has the focus and the keyboard.
#[gpui::test]
fn a_tab_dragged_from_another_pane_lands_with_the_focus(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    let moved = *tabs_in(vcx, 0).last().unwrap();
    let from = drawn(vcx, &format!("tab-{}", moved.0)).center();
    let to = drawn(vcx, "pane-1").center();
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    for step in 1..=8 {
        let f = step as f32 / 8.0;
        let at = gpui::point(from.x + (to.x - from.x) * f, from.y + (to.y - from.y) * f);
        vcx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
    }
    vcx.run_until_parked();
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert!(tabs_in(vcx, 1).contains(&moved), "the tab moved");
    assert_eq!(layout(vcx).0.focused, PaneId(1));
    assert!(
        editor_focused(vcx, &editors[0]),
        "the moved console's editor has the keyboard"
    );
}

/// I2: "Focus next pane" from the palette into a pane whose tab is no console sticks: the
/// keyboard goes to that pane's default, so the palette handing the focus back to where it
/// was opened does not take the pane focus back; nor does the window's re-activation.
#[gpui::test]
fn focus_next_pane_into_a_non_console_pane_sticks(cx: &mut TestAppContext) {
    let vcx = shell_with_connections(cx, "en");
    vcx.simulate_resize(size(px(1600.0), px(1100.0)));
    in_window(vcx, |window, _| window.activate_window());
    vcx.run_until_parked();
    // Pane 0's active tab: a registered test tab, its default a text input.
    let input = focus_test_input(vcx);
    // A Tab stop, so it is its pane's default.
    let field = test_input(vcx, &input);
    vcx.cx
        .update(|cx| field.update(cx, |f, _| f.set_tab_stop(true)));
    let input = vcx.cx.read(|cx| field.focus_handle(cx));
    vcx.run_until_parked();
    let p = test_profile("orders-dev", None, "10.0.0.5");
    let profile = add_profile(vcx, p.clone());
    with_ws(vcx, |w, win, cx| w.split_focused(Axis::Horizontal, win, cx));
    vcx.run_until_parked();
    let (session, _fake) = test_session(vcx, p);
    let id = register_test_console(vcx, profile, session);
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("an editor")
    });
    click_editor(vcx, 1, &editor);
    assert_eq!(layout(vcx).0.focused, PaneId(1));
    from_palette(vcx, "focus next pane", "workspace.focus_next_pane");
    assert_eq!(layout(vcx).0.focused, PaneId(0), "the test pane is focused");
    assert!(
        in_window(vcx, |window, _| input.is_focused(window)),
        "the keyboard went to the test pane's default"
    );
    reactivate(vcx);
    assert_eq!(layout(vcx).0.focused, PaneId(0), "re-activation keeps it");
}

/// I2: after the in-view check moved the focus off a clipped pane (whose editor had the
/// keyboard) to a pane with no focusable content, re-activating the window neither moves the
/// focus back nor toasts again.
#[gpui::test]
fn reactivation_after_a_clipped_pane_does_not_toast_again(cx: &mut TestAppContext) {
    let vcx = shell_with_connections(cx, "en");
    vcx.simulate_resize(size(px(1600.0), px(1100.0)));
    in_window(vcx, |window, _| window.activate_window());
    vcx.run_until_parked();
    // Eight panes side by side, each split from the widest (a press focuses it).
    for _ in 0..7 {
        let ids = layout(vcx).0.leaves();
        let widest = ids
            .iter()
            .copied()
            .max_by(|a, b| width(vcx, a.0).total_cmp(&width(vcx, b.0)))
            .unwrap();
        let at = drawn(vcx, &format!("pane-{}", widest.0)).center();
        vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        with_ws(vcx, |w, win, cx| w.split_focused(Axis::Horizontal, win, cx));
        vcx.run_until_parked();
    }
    assert_eq!(layout(vcx).0.panes.len(), 8);
    // The rightmost pane gets a console with an editor.
    let last = *layout(vcx).0.leaves().last().unwrap();
    let at = drawn(vcx, &format!("pane-{}", last.0)).center();
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    let p = test_profile("orders-dev", None, "10.0.0.5");
    let profile = add_profile(vcx, p.clone());
    let (session, _fake) = test_session(vcx, p);
    let id = register_test_console(vcx, profile, session);
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("an editor")
    });
    click_editor(vcx, last.0, &editor);
    assert!(toast_texts(vcx).is_empty());
    vcx.simulate_resize(size(px(960.0), px(600.0)));
    vcx.run_until_parked();
    let moved_to = layout(vcx).0.focused;
    assert_ne!(moved_to, last, "the focus left the clipped pane");
    assert_eq!(toast_texts(vcx).len(), 1, "{:?}", toast_texts(vcx));
    assert!(!editor_focused(vcx, &editor), "the keyboard left it too");
    reactivate(vcx);
    assert_eq!(layout(vcx).0.focused, moved_to);
    assert_eq!(
        toast_texts(vcx).len(),
        1,
        "no second toast: {:?}",
        toast_texts(vcx)
    );
}

/// M3: "wider" from a pane whose nearest divider cannot move (the other side at 120 px) moves
/// the next divider out, and the pane takes the whole step.
#[gpui::test]
fn wider_falls_back_to_the_next_divider_out(cx: &mut TestAppContext) {
    use hacivat_ui::panes::MIN_PANE_PX;
    let (vcx, editors) = panes(cx, 3, Axis::Horizontal);
    // 0 | (1 | 2): the last pane widened until the middle one is at the floor.
    click_editor(vcx, 2, &editors[2]);
    for _ in 0..12 {
        from_palette(vcx, "pane: wider", "workspace.pane_wider");
    }
    assert!(
        near(width(vcx, 1), MIN_PANE_PX),
        "the middle pane at the floor: {}",
        width(vcx, 1)
    );
    let w: Vec<f32> = (0..3).map(|p| width(vcx, p)).collect();
    from_palette(vcx, "pane: wider", "workspace.pane_wider");
    let now: Vec<f32> = (0..3).map(|p| width(vcx, p)).collect();
    assert!(
        near(now[0], w[0] - PANE_STEP_PX),
        "the first gives: {w:?} -> {now:?}"
    );
    assert!(
        near(now[1], w[1]),
        "the middle stays at the floor: {w:?} -> {now:?}"
    );
    assert!(
        near(now[2], w[2] + PANE_STEP_PX),
        "the last grows: {w:?} -> {now:?}"
    );
}

/// Fix round 2 (M-3): a step the nearest divider can take only part of (the pane beside it
/// reaches 120 px) carries the rest to the next divider out: the pane still grows by a step.
#[gpui::test]
fn a_partial_step_carries_to_the_next_divider_out(cx: &mut TestAppContext) {
    use hacivat_ui::panes::MIN_PANE_PX;
    let (vcx, editors) = panes(cx, 3, Axis::Horizontal);
    // 0 | (1 | 2): the middle pane narrowed to 10 px over the floor.
    click_editor(vcx, 1, &editors[1]);
    while width(vcx, 1) - PANE_STEP_PX >= MIN_PANE_PX {
        from_palette(vcx, "pane: narrower", "workspace.pane_narrower");
    }
    let spare = width(vcx, 1) - MIN_PANE_PX;
    assert!(spare > 0.5 && spare < PANE_STEP_PX, "{spare}");
    click_editor(vcx, 2, &editors[2]);
    let w: Vec<f32> = (0..3).map(|p| width(vcx, p)).collect();
    from_palette(vcx, "pane: wider", "workspace.pane_wider");
    let now: Vec<f32> = (0..3).map(|p| width(vcx, p)).collect();
    assert!(
        near(now[2], w[2] + PANE_STEP_PX),
        "the last grows by a whole step: {w:?} -> {now:?}"
    );
    assert!(
        near(now[1], MIN_PANE_PX),
        "the middle at the floor: {now:?}"
    );
    assert!(
        near(now[0], w[0] - (PANE_STEP_PX - spare)),
        "the first gives the rest: {w:?} -> {now:?}"
    );
}

/// Fix round 2 (I-A): a command's keyboard move still on its way loses to the user's own move
/// (a press into a third pane before the next frame), and nothing is left waiting: the keyboard
/// focus entering a fourth pane afterwards makes that one the focused pane.
#[gpui::test]
fn a_press_overrides_a_pending_keyboard_move_and_nothing_sticks(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 4, Axis::Horizontal);
    click_editor(vcx, 0, &editors[0]);
    // "Focus next pane" (to pane 1), and in the same turn, before any frame, a press into
    // pane 2's editor.
    let at = drawn(vcx, "pane-2").center();
    let ws = workspace(vcx);
    in_window(vcx, |window, cx| {
        use gpui::InputEvent as _;
        ws.update(cx, |w, cx| w.focus_next_pane(window, cx));
        let press = gpui::MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        };
        window.dispatch_event(press.to_platform_input(), cx);
    });
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.focused, PaneId(2), "the press won");
    assert!(editor_focused(vcx, &editors[2]));
    let editor = editors[3].clone();
    in_window(vcx, |window, cx| {
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        layout(vcx).0.focused,
        PaneId(3),
        "the keyboard focus is followed"
    );
}

/// Fix round 2 (I-B): a non-modal layer left open (it has not the keyboard) does not stop the
/// keyboard following the pane focus: "Focus next pane" moves it to the next pane's editor.
#[gpui::test]
fn the_keyboard_follows_the_pane_focus_beside_an_open_layer(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    push_test_layer(vcx, "test-layer", "Test");
    assert_eq!(layer_ids(vcx), ["test-layer"]);
    click_editor(vcx, 0, &editors[0]);
    assert_eq!(layout(vcx).0.focused, PaneId(0));
    assert_eq!(layer_ids(vcx), ["test-layer"], "the layer is still open");
    assert!(run(vcx, "workspace.focus_next_pane"));
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.focused, PaneId(1));
    assert!(
        editor_focused(vcx, &editors[1]),
        "the keyboard went with the pane focus"
    );
}

/// Fix round 2 (I-B): with a non-modal layer open, a press on another pane's scrollbar track
/// (beside the layer's surface) focuses that pane.
#[gpui::test]
fn a_track_press_beside_an_open_layer_focuses_the_pane(cx: &mut TestAppContext) {
    let (vcx, editors) = panes(cx, 2, Axis::Horizontal);
    click_editor(vcx, 1, &editors[1]);
    push_test_layer(vcx, "test-layer", "Test");
    let pane = drawn(vcx, "pane-0");
    let at = gpui::point(pane.right() - px(6.0), pane.center().y);
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.focused, PaneId(0));
}

// ## m4b-demofix-11 (PO demo F30) ----------------------------------------------------------------

/// Whether the keyboard focus is on an element the last frame drew inside the workspace.
fn keyboard_in_workspace(vcx: &VisualTestContext) -> bool {
    let ws = workspace(vcx);
    in_window(vcx, |window, cx| {
        ws.read(cx).focus_handle(cx).contains_focused(window, cx)
    })
}

/// F30: a key that comes while the focus rests on a handle no frame draws (GPUI sends it to
/// the window's root node only, above the workspace's listeners) still reaches the keymap:
/// the quit chord quits, the palette chord opens the palette and Esc closes it. The keyboard
/// goes home on the frame after the one that lost it, also when the palette hands the focus
/// back to the handle it was opened from, which no frame draws.
#[gpui::test]
fn a_key_while_the_focus_is_lost_still_reaches_the_keymap(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    let lose = |vcx: &mut VisualTestContext| {
        assert!(keyboard_in_workspace(vcx), "from a drawn focus");
        let nowhere = vcx.cx.update(|cx| cx.focus_handle());
        in_window(vcx, |window, cx| window.focus(&nowhere, cx));
        nowhere
    };
    let _nowhere = lose(vcx);
    let quits = vcx.cx.read(hacivat_app::commands::quit_requests);
    vcx.simulate_keystrokes(&primary("q"));
    if !cfg!(target_os = "windows") {
        assert_eq!(
            vcx.cx.read(hacivat_app::commands::quit_requests),
            quits + 1,
            "the quit chord quits"
        );
    }
    vcx.run_until_parked();
    assert!(keyboard_in_workspace(vcx), "the keyboard went home");
    let _nowhere = lose(vcx);
    vcx.simulate_keystrokes(&primary("k"));
    assert_eq!(layer_ids(vcx), ["palette"], "the palette chord answers");
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(layer_ids(vcx).is_empty(), "Esc closes the palette");
    assert!(keyboard_in_workspace(vcx), "the keyboard went home again");
}

/// F30: with no focus at all (a blur), the keyboard goes home after the next frame, and the
/// Workspace chords answer.
#[gpui::test]
fn a_blur_sends_the_keyboard_home(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    in_window(vcx, |window, cx| window.blur(cx));
    vcx.run_until_parked();
    assert!(keyboard_in_workspace(vcx));
    vcx.simulate_keystrokes(&primary("k"));
    assert_eq!(layer_ids(vcx), ["palette"]);
}

/// F30: while a layer is open, a lost focus is the layer's to recover: nothing moves the
/// keyboard under it.
#[gpui::test]
fn a_lost_focus_under_a_layer_stays_with_the_layer(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    vcx.simulate_keystrokes(&primary("k"));
    assert_eq!(layer_ids(vcx), ["palette"]);
    in_window(vcx, |window, cx| window.blur(cx));
    vcx.run_until_parked();
    assert_eq!(focused(vcx), None, "nothing moved under the palette");
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(layer_ids(vcx).is_empty(), "Esc still closes the palette");
}

/// Whether the app thinks an IME composition is open in the focused input.
fn composing(vcx: &VisualTestContext) -> bool {
    vcx.cx.read(|cx| {
        cx.try_global::<hacivat_ui::input::FocusedInput>()
            .is_some_and(|f| f.composing)
    })
}

/// F30 review I2 (hypothesis): an editor whose tab closes while it composes (a middle click on
/// the tab, which needs no key) must not leave `FocusedInput.composing` set, or every chord
/// and every menu command is refused as if typed into an IME. Checked: the composition ends
/// with its editor and the chords answer.
#[gpui::test]
fn a_tab_closed_while_its_editor_composes_leaves_no_composition(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    let (vcx, editors) = panes(cx, 1, Axis::Horizontal);
    let editor = editors[0].clone();
    click_editor(vcx, 0, &editor);
    in_window(vcx, |window, cx| {
        editor.update(cx, |e, cx| {
            e.replace_and_mark_text_in_range(None, "\u{b4}", None, window, cx)
        })
    });
    vcx.run_until_parked();
    assert!(composing(vcx), "a composition is open");
    let tab = with_ws(vcx, |w, _, _| w.active_tab()).expect("the console's tab");
    let at = drawn(vcx, &format!("tab-{}", tab.0)).center();
    vcx.simulate_mouse_down(at, MouseButton::Middle, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Middle, Modifiers::none());
    vcx.run_until_parked();
    assert_ne!(
        with_ws(vcx, |w, _, _| w.active_tab()),
        Some(tab),
        "the middle click closed the tab"
    );
    drop(editor);
    drop(editors);
    vcx.run_until_parked();
    assert!(!composing(vcx), "no composition is left open");
    assert!(keyboard_in_workspace(vcx));
    vcx.simulate_keystrokes(&primary("k"));
    assert_eq!(layer_ids(vcx), ["palette"], "the palette chord answers");
}

/// Review M2: the focus moved from one handle no frame draws to another (GPUI reports no
/// focus lost for that) still goes home after the next frame.
#[gpui::test]
fn a_focus_moved_between_undrawn_handles_goes_home(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    let first = vcx.cx.update(|cx| cx.focus_handle());
    in_window(vcx, |window, cx| window.focus(&first, cx));
    vcx.run_until_parked();
    assert!(keyboard_in_workspace(vcx), "the first went home");
    // Lost (the update draws a frame, which arms the second look), then moved to a second
    // undrawn handle before that look runs.
    let second = vcx.cx.update(|cx| cx.focus_handle());
    in_window(vcx, |window, cx| window.focus(&first, cx));
    in_window(vcx, |window, cx| window.focus(&second, cx));
    vcx.run_until_parked();
    assert!(keyboard_in_workspace(vcx), "the second went home too");
}
