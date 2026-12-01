// ## m5-t00a
//! M5 Task 0a: the M4b UI residuals routed to the M5 pre-flight, and the shared chord helpers.
//!
//! - PF-2: an Output sentence cut to fit its row shows its whole text as a tooltip.
//! - PF-3: a `VirtualList` notes its own bounds as its scroll viewport, so a row an ancestor's
//!   clip cuts is clipped, not "scrolled" (the tree's half is in `hacivat-ui`'s `tree.rs`).
//! - PF-4 m1: the macOS Edit menu's ⌘F label follows the focus between a console's find field
//!   and a surface whose ⌘F is another command's.
//! - PF-5: `support::press_command` presses the active keymap's chord on every platform.
//! - PF-6: with an unknown SQL context the band draws nothing where Run refuses because the
//!   mode readings disagree (through the real language service).
//! - PF-15: a lost control under a non-modal layer goes to the active pane's default.
//! - PF-16: the history-clear question is one per profile.
//!
//! PF-1 (the split floor under a Run-as-script strip) is in `cross_surface_m4b.rs` and the DDL
//! view's reading order in `ddl_view.rs`, beside the rigs they share.

mod support;

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, px, size,
};
use hacivat_app::console::{ConsoleId, ConsoleState, Consoles};
use hacivat_app::exec_ui::context::SqlContext;
use hacivat_app::results::ConsoleResults;
use hacivat_driver::fake::{FakeDriver, FakeExec, FakeTypedCall};
use hacivat_exec::{LogArg, LogMsg, SessionLog};
use hacivat_proto::{DbmsKind, EnvTag};
use hacivat_session::session::{ClientId, SessionHandle};
use hacivat_ui::text::{Label, RenderedText, TextRegistry, TextSource};
use hacivat_ui::toast::{Toast, ToastKind, ToastQueue};
use hacivat_ui_core::theme::{Theme, ThemeMode};
use hacivat_ui_editor::{EditorView, preview};
use hacivat_ui_grid::{RowRenderer, VirtualList};
use support::*;

// ---- PF-5: the chord helpers ----------------------------------------------------------------

/// `press_command` reads the active keymap: the default palette chord carries this platform's
/// secondary modifier, and a user row that rebinds the palette is the chord pressed from then
/// on (the old one no longer opens it).
#[gpui::test]
fn press_command_uses_the_active_keymap_on_every_platform(cx: &mut TestAppContext) {
    let platform = hacivat_app::shell::keymap_state::current_platform();
    let vcx = shell(cx, "en");
    assert_eq!(
        chord_of(vcx, "workspace.command_palette"),
        Some(secondary("k")),
        "the default palette chord is the secondary modifier's"
    );
    press_command(vcx, "workspace.command_palette");
    assert_eq!(layer_ids(vcx), ["palette"]);
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(layer_ids(vcx).is_empty());
    // A user row moves the palette to F7 (unbound in every default keymap's Workspace).
    let user =
        "[[binding]]\nchord=\"f7\"\ncommand=\"workspace.command_palette\"\ncontext=\"Workspace\"";
    vcx.cx.update(|cx| {
        hacivat_app::shell::install_keymap_with(
            cx,
            platform,
            hacivat_ui_core::keymap::KeyboardLayoutId("us".to_string()),
            Some(user.to_string()),
        )
    });
    vcx.run_until_parked();
    assert_eq!(
        chord_of(vcx, "workspace.command_palette").as_deref(),
        Some("f7")
    );
    vcx.simulate_keystrokes(&secondary("k"));
    vcx.run_until_parked();
    assert!(
        layer_ids(vcx).is_empty(),
        "the replaced chord opens nothing"
    );
    press_command(vcx, "workspace.command_palette");
    assert_eq!(layer_ids(vcx), ["palette"]);
}

// ---- PF-3: a list's viewport is its own bounds ----------------------------------------------

const ROW_PX: f32 = 18.0;

/// `n` rows of one recorded label each (`line <ix>`).
struct Lines(u64);

impl RowRenderer for Lines {
    fn len(&self) -> u64 {
        self.0
    }

    fn row(&self, ix: u64, _: &mut Window, cx: &mut App) -> AnyElement {
        let t = Theme::get(cx).tokens;
        div()
            .h(px(ROW_PX))
            .w_full()
            .child(
                Label::new(
                    format!("line {ix}"),
                    TextSource::Data,
                    t.type_ramp.body_sm,
                    t.colors.text.to_hsla(),
                )
                .id(gpui::ElementId::Name(format!("list-line-{ix}").into())),
            )
            .into_any_element()
    }
}

/// A list laid out `inner` px tall inside an ancestor that clips at `outer` px.
struct Clipped {
    list: Entity<VirtualList<Lines>>,
    outer: f32,
    inner: f32,
}

impl Render for Clipped {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            div()
                .w_full()
                .h(px(self.outer))
                .overflow_hidden()
                .child(div().w_full().h(px(self.inner)).child(self.list.clone())),
        )
    }
}

/// The frame record of row `ix`'s label in a list `inner` px tall clipped at `outer` px.
fn list_row(cx: &mut TestAppContext, outer: f32, inner: f32, ix: u64) -> RenderedText {
    cx.update(|cx| {
        Theme::install(cx, ThemeMode::Dark);
        cx.set_global(TextRegistry {
            enabled: true,
            frame: Vec::new(),
        });
    });
    let (_, vcx) = cx.add_window_view(move |_, cx| Clipped {
        list: cx.new(|_| VirtualList::new(Lines(40), ROW_PX)),
        outer,
        inner,
    });
    vcx.simulate_resize(size(px(400.0), px(600.0)));
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    let want = format!("line {ix}");
    vcx.read(|cx| cx.global::<TextRegistry>().frame.clone())
        .into_iter()
        .find(|t| t.text.as_ref() == want)
        .unwrap_or_else(|| panic!("{want} is drawn"))
}

/// demofix r4: a list the window lays out taller than an ancestor's clip notes its own bounds
/// as its scroll viewport, so a row that ancestor cuts is clipped (the list cannot scroll it
/// into view), while a row the list itself cuts at its edge is still a scroll away.
#[gpui::test]
fn viewport_note_uses_the_lists_own_bounds(cx: &mut TestAppContext) {
    // Row 5 spans 90..108: the list (100 px, inside a 100 px clip) cuts it at its own fold.
    let own = list_row(cx, 100.0, 100.0, 5);
    assert!(
        own.visible && !own.clipped && own.folded,
        "cut by the list's own edge: a scroll away: {own:?}"
    );
    // The same row in a 300 px list that an ancestor clips at 100 px: clipped, not folded.
    let cut = list_row(cx, 100.0, 300.0, 5);
    assert!(
        cut.visible && cut.clipped && !cut.folded,
        "cut by an ancestor's clip: {cut:?}"
    );
    // A row wholly inside both is whole.
    let whole = list_row(cx, 100.0, 300.0, 1);
    assert!(
        whole.visible && !whole.clipped && !whole.folded,
        "{whole:?}"
    );
}

// ---- PF-2: an ellipsized Output sentence has a tooltip ---------------------------------------

/// A console tab whose results show the Output of `log`, with the text registry on.
fn output_tile(cx: &mut TestAppContext) -> (&'static mut VisualTestContext, Arc<SessionLog>) {
    let vcx = shell_with_connections(cx, "en");
    let profile = add_profile(
        vcx,
        test_profile("orders-dev", Some(EnvTag::Dev), "10.0.0.5"),
    );
    let ws = workspace(vcx);
    let log = in_window(vcx, |window, cx| {
        let tab = ws
            .update(cx, |ws, cx| ws.open_console_tab(Some(profile), window, cx))
            .expect("a console tab opens");
        let log = SessionLog::new();
        let results = cx.new(|_| ConsoleResults::new(log.clone()));
        Consoles::register(
            cx,
            ConsoleState {
                id: ConsoleId(0),
                tab,
                n: 1,
                profile: Some(profile),
                client: ClientId::DEFAULT,
                session: None,
                editor: None,
                results: Some(results),
                sql: None,
                log: log.clone(),
                service: None,
            },
        );
        log
    });
    enable_registry(vcx);
    vcx.run_until_parked();
    (vcx, log)
}

/// demofix r3: a sentence alone on its Output row, cut to fit the row (a narrow window), shows
/// its whole text as a tooltip while hovered.
#[gpui::test]
fn ellipsized_output_sentence_has_a_full_text_tooltip(cx: &mut TestAppContext) {
    let (vcx, log) = output_tile(cx);
    vcx.simulate_resize(size(px(720.0), px(600.0)));
    log.append(
        LogMsg::RunUi {
            id: "exec-script-quiet",
            args: vec![
                ("first", LogArg::U64(1)),
                ("last", LogArg::U64(78_068)),
                ("n", LogArg::U64(78_068)),
                ("rows", LogArg::U64(78_068)),
            ],
            warn: false,
        },
        None,
        None,
    );
    redraw_full(vcx);
    let sentence = full_frame(vcx)
        .into_iter()
        .find(|t| t.path.contains("#log-sentence-0"))
        .expect("the sentence is drawn");
    assert!(
        sentence.truncated,
        "the row cuts the sentence at 720 px: {sentence:?}"
    );
    let full = sentence.text.to_string();
    let row = vcx.debug_bounds("log-row-0").expect("the row is drawn");
    let at = gpui::point(row.left() + px(80.0), row.center().y);
    vcx.simulate_mouse_move(at, None, gpui::Modifiers::none());
    let mut tip = None;
    for _ in 0..40 {
        vcx.executor().advance_clock(Duration::from_millis(50));
        vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
        vcx.run_until_parked();
        // The registry's own records keep the isolation marks `full_frame` strips.
        tip = vcx
            .read(|cx| cx.global::<TextRegistry>().frame.clone())
            .into_iter()
            .find(|r| !r.path.contains("#log-sentence-") && unmarked(&r.text) == full);
        if tip.is_some() {
            break;
        }
    }
    let tip = tip.unwrap_or_else(|| panic!("a tooltip says {full:?} (hovered {at:?} on {row:?})"));
    // Whole: wrapped inside the window, never cut at its edge (720 px is narrower than the
    // sentence on one line).
    assert!(
        tip.visible && !tip.truncated && !tip.clipped && !tip.outside_card,
        "{tip:?}"
    );
}

/// `s` without the Unicode isolation marks Fluent puts around placeables.
fn unmarked(s: &str) -> String {
    s.replace(['\u{2068}', '\u{2069}'], "")
}

// ---- PF-4 m1: the ⌘F label follows the focused find bar --------------------------------------

/// The command the macOS menu bar labels ⌘F with (its key equivalent), if any.
#[cfg(target_os = "macos")]
fn cmd_f_item(vcx: &VisualTestContext) -> Option<String> {
    use hacivat_ui_core::gpui_surface::RunCommand;
    vcx.read(|cx| {
        cx.key_bindings()
            .borrow()
            .bindings()
            .filter(|b| {
                b.keystrokes().len() == 1
                    && b.keystrokes()[0].modifiers().platform
                    && !b.keystrokes()[0].modifiers().shift
                    && b.keystrokes()[0].key() == "f"
            })
            .find_map(|b| {
                b.action()
                    .as_any()
                    .downcast_ref::<RunCommand>()
                    .map(|r| r.id.to_string())
            })
    })
}

/// demofix-4 m1: the Edit menu's Find and View > Focus connection filter share ⌘F, and the
/// menu bar labels the one ⌘F runs. Moving the focus from a console's find field to the
/// explorer moves the label to the filter, and back to the field moves it back (before, no
/// editor changed, so the menu bar was not rebuilt and kept a stale label).
#[cfg(target_os = "macos")]
#[gpui::test]
fn find_label_follows_the_focused_bar(cx: &mut TestAppContext) {
    let vcx = shell_with_connections(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    let p = test_profile("orders-dev", None, "10.0.0.5");
    let profile = add_profile(vcx, p.clone());
    let (session, _fake) = test_session(vcx, p);
    let id = register_test_console(vcx, profile, session);
    let editor = editor_of(vcx, id);
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| v.set_text("SELECT 1 FROM t", cx));
        let f = gpui::Focusable::focus_handle(editor.read(cx), cx);
        window.focus(&f, cx);
    });
    vcx.run_until_parked();
    assert_eq!(cmd_f_item(vcx).as_deref(), Some("editor.find"));
    vcx.simulate_keystrokes(&secondary("f"));
    vcx.run_until_parked();
    assert!(
        vcx.cx
            .read(|cx| hacivat_app::console::find_bar::is_open(id, cx))
    );
    let field = focused(vcx).expect("the find field has the focus");
    assert_eq!(
        cmd_f_item(vcx).as_deref(),
        Some("editor.find"),
        "in the find field, ⌘F is Find"
    );
    in_window(vcx, hacivat_app::connections::explorer::focus_list);
    vcx.run_until_parked();
    assert_eq!(
        cmd_f_item(vcx).as_deref(),
        Some("explorer.focus_filter"),
        "in the explorer, ⌘F is the connection filter"
    );
    in_window(vcx, |window, cx| window.focus(&field, cx));
    vcx.run_until_parked();
    assert_eq!(
        cmd_f_item(vcx).as_deref(),
        Some("editor.find"),
        "back in the find field"
    );
    stop_core_runtime_test(cx);
}

fn editor_of(vcx: &VisualTestContext, id: ConsoleId) -> Entity<EditorView> {
    vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console has an editor")
    })
}

// ---- PF-6: the band is Run's refusal under an unknown context ----------------------------------

/// A PostgreSQL console whose SQL-context probe answers no value (the context is unknown).
fn unknown_context_console(
    cx: &mut TestAppContext,
) -> (
    &'static mut VisualTestContext,
    ConsoleId,
    Arc<FakeDriver>,
    SessionHandle,
) {
    let refused = FakeExec {
        prefix: "SHOW standard_conforming_strings",
        result: Err(hacivat_driver::RawError {
            kind: hacivat_driver::RawErrorKind::Db,
            server: None,
        }),
        delay: Duration::ZERO,
        tx_after: None,
        panics: false,
    };
    let vcx = shell_with_connections(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    let p = hacivat_session::profile::Profile {
        engine: DbmsKind::Postgres,
        ..test_profile("orders-dev", Some(EnvTag::Dev), "127.0.0.1")
    };
    let profile = add_profile(vcx, p.clone());
    let rt = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .core_runtime()
            .handle()
    });
    let fake = FakeDriver::new(DbmsKind::Postgres)
        .tracks_transactions()
        .exec(vec![refused]);
    let (session, fake) =
        futures::executor::block_on(hacivat_session::testing::fake_session(rt, fake, p));
    let id = register_test_console(vcx, profile, session.clone());
    wait_until(vcx, "the console's SQL context", |vcx| {
        vcx.cx
            .read(|cx| hacivat_app::exec_ui::sql_context(id, cx) != SqlContext::Pending)
    });
    (vcx, id, fake, session)
}

/// The band and the status sentence once the preview settled at a caret at `at` in `text`.
fn band_at(
    vcx: &VisualTestContext,
    editor: &Entity<EditorView>,
    text: &str,
    at: usize,
) -> (Option<preview::BandPlan>, Option<String>) {
    let text = text.to_string();
    vcx.cx.update(|cx| {
        editor.update(cx, |e, cx| {
            e.set_text(&text, cx);
            e.select_range(at..at, cx);
        })
    });
    for _ in 0..10 {
        vcx.executor().advance_clock(Duration::from_millis(60));
        vcx.run_until_parked();
    }
    in_window(vcx, |window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    in_window(vcx, |_, cx| {
        let e = editor.read(cx);
        (
            preview::current(e),
            preview::status_message(e, cx).map(|s| s.to_string()),
        )
    })
}

/// The typed queries the session sent.
fn queries(fake: &FakeDriver) -> Vec<String> {
    fake.typed_log()
        .into_iter()
        .filter_map(|c| match c {
            FakeTypedCall::Query(sql) => Some(sql),
            _ => None,
        })
        .collect()
}

/// Runs `editor.run` at the caret and lets every request queued before a sentinel reach the
/// session.
fn run_here(vcx: &VisualTestContext, editor: &Entity<EditorView>, session: &SessionHandle) {
    let e = editor.clone();
    in_window(vcx, |window, cx| {
        e.update(cx, |e, cx| assert!(e.run_command("editor.run", window, cx)));
    });
    vcx.run_until_parked();
    let ticket = session.submit(hacivat_session::session::Request::Exec {
        sql: "SELECT 'barrier'".to_string(),
        opts: hacivat_driver::ExecOpts::default(),
        origin: hacivat_session::session::ExecOrigin::Internal { idempotent: true },
    });
    let _ = futures::executor::block_on(ticket.reply);
    vcx.run_until_parked();
}

/// PF-6 (R-M3-8, the band truth rule): with the SQL context unknown, Run sends only what every
/// mode reading resolves alike. Where the readings disagree (`'a\'` ends at its second quote
/// with standard_conforming_strings on and runs on with it off), Run refuses as uncertain, and
/// the band draws nothing while the status line says the boundary is uncertain; where they
/// agree the band shows exactly what Run sends. Through the console's real language service.
#[gpui::test]
fn band_draws_nothing_where_run_refuses_on_unknown_context(cx: &mut TestAppContext) {
    let (vcx, id, fake, session) = unknown_context_console(cx);
    assert!(matches!(
        vcx.cx.read(|cx| hacivat_app::exec_ui::sql_context(id, cx)),
        SqlContext::Unknown(_)
    ));
    let editor = editor_of(vcx, id);
    let (band, said) = band_at(vcx, &editor, "SELECT 'a\\'; SELECT 2;", 0);
    assert_eq!(band, None, "the band draws nothing");
    assert_eq!(
        said.as_deref(),
        Some("Boundary uncertain: select the statement to run it"),
        "the status line says why"
    );
    run_here(vcx, &editor, &session);
    assert!(queries(&fake).is_empty(), "{:?}", queries(&fake));
    assert!(
        vcx.cx
            .read(|cx| hacivat_app::exec_ui::chooser::is_open(id, cx)),
        "Run refuses as uncertain"
    );
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    // The same in every mode: the band shows what Run sends, and Run sends it.
    let (band, _) = band_at(vcx, &editor, "SELECT 1", 0);
    let band = band.expect("a band");
    assert_eq!(band.style, preview::BandStyle::Run);
    assert_eq!(band.units.to_vec(), vec![0..8_usize]);
    run_here(vcx, &editor, &session);
    wait_until(vcx, "the query to be sent", |_| !queries(&fake).is_empty());
    assert_eq!(queries(&fake), ["SELECT 1"]);
    stop_core_runtime_test(cx);
}

// ---- PF-15: a lost control under a non-modal layer --------------------------------------------

/// T33d r3: while only a non-modal layer is open, a control with no focus home (a toast's ✕)
/// that stops being drawn hands the focus to the active pane's default, as it does with no
/// layer open (before, any open layer turned the fallback off and the focus stayed dead). The
/// layer here has no Tab stop of its own (a focusable surface only), so no home of its can
/// take the focus either.
#[gpui::test]
fn a_lost_control_under_a_non_modal_layer_goes_to_the_pane(cx: &mut TestAppContext) {
    let vcx = shell_with_connections(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    let p = test_profile("orders-dev", None, "10.0.0.5");
    let profile = add_profile(vcx, p.clone());
    let (session, _fake) = test_session(vcx, p);
    let id = register_test_console(vcx, profile, session);
    let editor = editor_of(vcx, id);
    redraw_full(vcx);
    let ws = workspace(vcx);
    let pane = vcx
        .cx
        .read(|cx| ws.read(cx).pane_default())
        .expect("the pane has a default");
    let code = vcx
        .cx
        .read(|cx| gpui::Focusable::focus_handle(editor.read(cx), cx));
    assert_eq!(pane, code, "the console's editor is the pane's default");
    let toast = vcx.cx.update(|cx| {
        ToastQueue::push_id(
            cx,
            Toast::new(
                ToastKind::Info,
                hacivat_app::l10n_global::text_fn_id("hv-pane-focus-moved"),
            ),
        )
    });
    redraw_full(vcx);
    let selector: &'static str =
        Box::leak(format!("button-toast-dismiss-{toast}").into_boxed_str());
    let dismiss = handle_of(vcx, selector);
    push_test_layer(vcx, "probe", "Probe");
    assert_eq!(layer_ids(vcx), ["probe"]);
    in_window(vcx, |window, cx| window.focus(&dismiss, cx));
    redraw_full(vcx);
    assert_focus_on(vcx, "the toast's ✕", &dismiss);
    vcx.cx.update(|cx| ToastQueue::dismiss(cx, toast));
    vcx.run_until_parked();
    redraw_full(vcx);
    redraw_full(vcx);
    assert_eq!(layer_ids(vcx), ["probe"], "the layer stays open");
    assert_focus_on(vcx, "the active pane's default", &pane);
    stop_core_runtime_test(cx);
}

/// A non-modal layer with two buttons (Tab stops); the second goes when `gone` is set.
struct TwoButtons {
    first: gpui::FocusHandle,
    second: gpui::FocusHandle,
    gone: bool,
}

impl Render for TwoButtons {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        use hacivat_ui::button::Button;
        div()
            .child(Button::new("probe-first", "First".into()).focus_handle(self.first.clone()))
            .children((!self.gone).then(|| {
                Button::new("probe-second", "Second".into()).focus_handle(self.second.clone())
            }))
    }
}

// ## m5-t00a fix round 1 (m): PF-15's other half.
/// A control that goes from inside a non-modal layer hands the focus to the layer's own home
/// (its first Tab stop), never to the pane under it.
#[gpui::test]
fn a_lost_control_inside_a_non_modal_layer_goes_to_the_layers_first_stop(cx: &mut TestAppContext) {
    let vcx = shell_with_connections(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    let p = test_profile("orders-dev", None, "10.0.0.5");
    let profile = add_profile(vcx, p.clone());
    let (session, _fake) = test_session(vcx, p);
    let _id = register_test_console(vcx, profile, session);
    redraw_full(vcx);
    let layer = with_ws(vcx, |w, window, cx| {
        let view = cx.new(|cx| TwoButtons {
            first: cx.focus_handle().tab_stop(true),
            second: cx.focus_handle().tab_stop(true),
            gone: false,
        });
        w.push_layer(
            hacivat_app::shell::Layer {
                id: "probe",
                context: "Probe",
                view: view.clone().into(),
                restore_focus: None,
                modal: false,
            },
            window,
            cx,
        );
        let second = view.read(cx).second.clone();
        window.focus(&second, cx);
        view
    });
    redraw_full(vcx);
    let (first, second) = vcx
        .cx
        .read(|cx| (layer.read(cx).first.clone(), layer.read(cx).second.clone()));
    assert_focus_on(vcx, "the layer's second button", &second);
    vcx.cx.update(|cx| {
        layer.update(cx, |l, cx| {
            l.gone = true;
            cx.notify();
        })
    });
    vcx.run_until_parked();
    redraw_full(vcx);
    redraw_full(vcx);
    assert_eq!(layer_ids(vcx), ["probe"], "the layer stays open");
    assert_focus_on(vcx, "the layer's first stop", &first);
    stop_core_runtime_test(cx);
}

// ---- PF-16: the workspace's Tab routes ---------------------------------------------------------

// ## m5-t00a fix round 2 (m)
/// A route added while the routes are walked (a surface created by a step) is kept when a gone
/// route is dropped in the same walk: the next Tab reaches it.
#[gpui::test]
fn a_tab_route_added_during_the_walk_is_kept(cx: &mut TestAppContext) {
    use std::cell::Cell;
    use std::rc::Rc;
    let vcx = shell(cx, "en");
    let calls = Rc::new(Cell::new(0));
    let added = Rc::new(Cell::new(false));
    let (c, a) = (calls.clone(), added.clone());
    vcx.cx.update(|cx| {
        hacivat_app::shell::workspace::add_tab_route(
            cx,
            Rc::new(move |_, _, _, cx| {
                if !a.replace(true) {
                    let c = c.clone();
                    hacivat_app::shell::workspace::add_tab_route(
                        cx,
                        Rc::new(move |before, _, _, _| {
                            if before.is_some() {
                                c.set(c.get() + 1);
                            }
                            Some(false)
                        }),
                    );
                }
                // Gone from now on: the walk drops it.
                None
            }),
        )
    });
    redraw_full(vcx);
    in_window(vcx, |window, cx| window.focus_next(cx));
    redraw_full(vcx);
    press_key(vcx, "tab");
    assert!(added.get(), "the first route ran");
    press_key(vcx, "tab");
    assert!(calls.get() >= 1, "the route added during the walk was kept");
}

// ---- PF-16: one clear question per profile -----------------------------------------------------

/// The clear questions open now.
fn dialogs(vcx: &VisualTestContext) -> usize {
    layer_ids(vcx).iter().filter(|l| **l == "dialog").count()
}

/// T33b nit: the open question is remembered per profile. With two profiles' questions open,
/// asking the first again opens no duplicate (before, the second overwrote the first in one
/// global and the first could be asked again).
#[gpui::test]
fn the_clear_question_is_one_per_profile(cx: &mut TestAppContext) {
    use hacivat_app::history::clear;
    let vcx = shell_with_connections(cx, "en");
    let a = add_profile(vcx, test_profile("a-dev", Some(EnvTag::Dev), "10.0.0.5"));
    let b = add_profile(vcx, test_profile("b-dev", Some(EnvTag::Dev), "10.0.0.6"));
    vcx.cx.update(|cx| clear::ask(a, cx));
    wait_until(vcx, "a's question", |vcx| dialogs(vcx) == 1);
    vcx.cx.update(|cx| clear::ask(b, cx));
    wait_until(vcx, "b's question", |vcx| dialogs(vcx) == 2);
    vcx.cx.update(|cx| clear::ask(a, cx));
    wait_until(vcx, "a's listing answered", |vcx| {
        vcx.cx.read(|cx| !clear::asking(a, cx))
    });
    for _ in 0..5 {
        vcx.run_until_parked();
    }
    assert_eq!(dialogs(vcx), 2, "{:?}", layer_ids(vcx));
    assert!(vcx.cx.read(|cx| clear::question_open(a, cx)));
    assert!(vcx.cx.read(|cx| clear::question_open(b, cx)));
    stop_core_runtime_test(cx);
}
