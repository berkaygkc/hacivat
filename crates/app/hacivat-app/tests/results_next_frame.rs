//! ## m4b-refresh-fix
//!
//! The results tile measures while the window draws and plans the next frame on it: the
//! strip's width (which tabs show, the "+N" menu) and the go-to popover's room (a short room
//! gives up the title and the field). That next frame is asked for outside the draw
//! (`hacivat_ui::frame`): GPUI drops a `window.refresh()` asked for while it draws. Each test
//! changes the window's size, draws the change's frame (planned on the last measure), then
//! delivers frames as the platform does (`support::next_frame`, never a forced refresh) and
//! checks the frame that follows is planned on the new measure.

#![cfg_attr(not(unix), allow(dead_code, unused_imports, unused_variables))]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use hacivat_app::console::{ConsoleId, ConsoleState, Consoles};
use hacivat_app::results::adapter::ResultDisplay;
use hacivat_app::results::goto::{self, GotoState};
use hacivat_app::results::{ActiveResult, ConsoleResults};
use hacivat_exec::{ResultTab, SessionLog, TabKey};
use hacivat_proto::DbmsKind;
use hacivat_results::{
    CloseReason, Completeness, CursorInfo, FetchControl, FetchPolicy, MemoryBudget, ResultId,
    ResultSource, ResultStore, ResultWriter, StoreSource,
};
use hacivat_session::session::{ClientId, RunId, UnitId};
use hacivat_values::valfmt::DisplayZone;
use hacivat_values::{Chunk, ColumnMeta, LogicalType, NativeType, ResultSchema, Value};
use support::*;

// ---- fixtures -------------------------------------------------------------------------------

fn schema() -> Arc<ResultSchema> {
    Arc::new(ResultSchema {
        columns: Arc::from([ColumnMeta {
            name: "qty".into(),
            logical: LogicalType::Int {
                bits: 64,
                signed: true,
            },
            native: NativeType::Pg {
                oid: 20,
                typmod: -1,
                name: "int8".into(),
            },
            origin: None,
        }]),
    })
}

struct NoFetch;

impl FetchControl for NoFetch {
    fn fetch_more(&self, _: ResultId, _: u64) {}
    fn close(&self, _: ResultId, _: CloseReason) {}
    fn fetch_all(&self, _: ResultId) {}
}

/// A store of `rows` one-column rows in state `state`, and its writer (dropping it ends the
/// result).
fn source(rows: i64, state: Completeness) -> (Arc<dyn ResultSource>, ResultWriter) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 42);
    let id = ResultId(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let schema = schema();
    let (store, mut writer) =
        ResultStore::new(id, schema.clone(), MemoryBudget::new(u64::MAX, u64::MAX), 1);
    writer.append(Chunk::from_values(
        &schema,
        (0..rows).map(|i| vec![Value::Int(i)]).collect(),
    ));
    writer.set_state(state);
    (
        StoreSource::new(store, Arc::new(NoFetch), FetchPolicy::default()),
        writer,
    )
}

fn tab(ordinal: u32, source: Arc<dyn ResultSource>) -> ResultTab {
    ResultTab {
        key: TabKey {
            console: 1,
            unit_ordinal: 1,
            result_ordinal: ordinal,
        },
        title: "".into(),
        unit: UnitId {
            run: RunId(1),
            ordinal: 1,
        },
        source,
    }
}

/// A shell whose focused pane shows a console with empty results, `w` x `h`.
fn tile(
    cx: &mut TestAppContext,
    w: f32,
    h: f32,
) -> (
    &'static mut VisualTestContext,
    ConsoleId,
    Entity<ConsoleResults>,
) {
    let vcx = shell_with_connections(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    let profile = add_profile(vcx, test_profile("orders-dev", None, "10.0.0.5"));
    let ws = workspace(vcx);
    let (console, results) = in_window(vcx, |window, cx| {
        let tab = ws
            .update(cx, |ws, cx| ws.open_console_tab(Some(profile), window, cx))
            .expect("a console tab opens");
        let log = SessionLog::new();
        let results = cx.new(|_| ConsoleResults::new(log.clone()));
        results.update(cx, |r, cx| {
            r.set_display(
                ResultDisplay::new("en-US", DisplayZone::utc(), DbmsKind::Postgres),
                cx,
            )
        });
        let console = Consoles::register(
            cx,
            ConsoleState {
                id: ConsoleId(0),
                tab,
                n: 1,
                profile: Some(profile),
                client: ClientId::DEFAULT,
                session: None,
                editor: None,
                results: Some(results.clone()),
                sql: None,
                log,
                service: None,
            },
        );
        (console, results)
    });
    vcx.simulate_resize(gpui::size(gpui::px(w), gpui::px(h)));
    settle_frames(vcx, 16);
    (vcx, console, results)
}

fn cursor() -> CursorInfo {
    let now = Instant::now();
    CursorInfo {
        opened_at: now,
        last_fetch: now,
        holds_tx: false,
        idle_bound: Duration::from_secs(600),
    }
}

// ---- view.rs: the strip's width --------------------------------------------------------------

/// A narrower window: the strip is planned on its new width in the next frame (its tabs give
/// way to the "+N" menu), which the tile asks for.
#[gpui::test]
fn the_results_strip_is_replanned_on_its_new_width_in_the_next_frame(cx: &mut TestAppContext) {
    let (vcx, _, results) = tile(cx, 1600.0, 900.0);
    let tabs: Vec<ResultTab> = (0..6)
        .map(|i| tab(i, source(3, Completeness::Complete).0))
        .collect();
    in_window(vcx, |_, cx| {
        results.update(cx, |r, cx| {
            r.apply(&tabs, cx);
            r.set_active(ActiveResult::Output, cx);
        })
    });
    settle_frames(vcx, 16);
    assert!(
        vcx.debug_bounds("results-tabs-more").is_none(),
        "1600 px holds the tabs whole"
    );

    vcx.simulate_resize(gpui::size(gpui::px(560.0), gpui::px(900.0)));
    vcx.run_until_parked();
    assert!(
        vcx.debug_bounds("results-tabs-more").is_none(),
        "the resize's frame is planned on the last width"
    );
    assert!(next_frame(vcx) > 0, "nothing asked for a frame");
    settle_frames(vcx, 16);
    assert!(
        vcx.debug_bounds("results-tabs-more").is_some(),
        "the strip was not replanned on its new width"
    );
}

// ---- goto.rs: the popover's room -------------------------------------------------------------

/// A shorter window: the asking go-to popover is planned on its new room in the next frame (a
/// short room gives up its title and field), which the room's probe asks for.
#[gpui::test]
fn the_goto_popover_is_replanned_on_its_new_room_in_the_next_frame(cx: &mut TestAppContext) {
    let (vcx, console, results) = tile(cx, 1600.0, 1400.0);
    let (src, _writer) = source(3, Completeness::Suspended(cursor()));
    in_window(vcx, |_, cx| {
        results.update(cx, |r, cx| {
            r.apply(&[tab(0, src)], cx);
            r.set_active(ActiveResult::Tab(0), cx);
        })
    });
    settle_frames(vcx, 16);
    in_window(vcx, move |_, cx| {
        goto::open(console, cx);
        goto::set_text(console, "1500000", cx);
        goto::submit(console, cx);
    });
    settle_frames(vcx, 16);
    let state = vcx.cx.read(|cx| goto::state(console, cx));
    assert!(
        matches!(state, Some(GotoState::Ask { .. })),
        "{state:?} {:?}",
        vcx.cx.read(|cx| goto::line(console, cx))
    );
    assert!(
        vcx.debug_bounds("goto-title").is_some(),
        "1400 px tall holds the title"
    );

    vcx.simulate_resize(gpui::size(gpui::px(1600.0), gpui::px(600.0)));
    vcx.run_until_parked();
    assert!(
        vcx.debug_bounds("goto-title").is_some(),
        "the resize's frame is planned on the last room"
    );
    assert!(next_frame(vcx) > 0, "nothing asked for a frame");
    settle_frames(vcx, 16);
    assert!(
        vcx.debug_bounds("goto-title").is_none() && vcx.debug_bounds("goto-field").is_none(),
        "the popover was not replanned on its short room"
    );
}
