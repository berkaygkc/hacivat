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
    let (vcx, _editors) = panes(cx, 2, Axis::Horizontal);
    let pane = drawn(vcx, "pane-0");
    // The 8 px track at the code area's right edge, clear of the divider's band.
    let at = gpui::point(pane.right() - px(6.0), pane.center().y);
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.focused, PaneId(0));
}
