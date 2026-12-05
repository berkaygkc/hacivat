//! The explorer toolbar, its commands and menus (m4b-explorer-1; spec
//! `2026-12-01-explorer-toolbar-design.md`).
//!
//! ## xtb-t1-commands: Connect and Disconnect apart, the double-click and Enter rule, Query
//! console in the selection's context, Refresh's "else every connected profile", Expand all
//! (reads nothing), Collapse all, Locate, and the disabled reasons every surface shares.

mod support;

use std::sync::Arc;
use std::time::Duration;

use gpui::{TestAppContext, VisualTestContext};
use hacivat_app::commands::reasons;
use hacivat_app::connections::ConnectionsModel;
use hacivat_app::connections::explorer::{self, ShownRow};
use hacivat_app::console::context::{ConsoleContext, context_of_selection};
use hacivat_app::explorer::actions;
use hacivat_app::explorer::adapter::{self, database_key, env_key, namespace_key, profile_key};
use hacivat_app::explorer::live::{self as hlive, CatalogSource, RevealOutcome};
use hacivat_driver::fake::{FakeDriver, FakeExec};
use hacivat_introspect::testing::fake::FakeIntrospector;
use hacivat_meta::{LoadState, NsKey};
use hacivat_proto::{DbmsKind, EnvTag, ProfileId};
use hacivat_session::LiveState;
use hacivat_session::profile::Profile;
use hacivat_settings::LocalPaths;
use hacivat_ui::tree::TreeKey;
use hacivat_ui_core::keymap::{KeymapPlatform, Resolution, chord_string};
use support::live::*;
use support::*;

// ---- helpers ----------------------------------------------------------------------------------

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn strip(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
        .collect()
}

/// A connections shell over the fake PostgreSQL driver with `names` saved (Dev).
fn with_profiles(cx: &mut TestAppContext, names: &[&str]) -> &'static mut VisualTestContext {
    let vcx = shell_with_fake(cx, "en", answers_probe(FakeDriver::new(DbmsKind::Postgres)));
    for name in names {
        add_profile(vcx, test_profile(name, Some(EnvTag::Dev), "127.0.0.1"));
    }
    vcx
}

fn enabled(vcx: &VisualTestContext, id: &str) -> bool {
    vcx.cx.read(|cx| reasons::is_enabled(id, cx))
}

fn reason(vcx: &VisualTestContext, id: &str) -> Option<String> {
    vcx.cx
        .read(|cx| reasons::disabled_reason(id, cx))
        .map(|r| strip(&r))
}

fn select(vcx: &VisualTestContext, name: &str) {
    let id = profile_id(vcx, name);
    vcx.cx.update(|cx| ConnectionsModel::select(cx, Some(id)));
    vcx.run_until_parked();
}

fn focus_list(vcx: &VisualTestContext) {
    in_window(vcx, explorer::focus_list);
    vcx.run_until_parked();
}

fn tab_count_now(vcx: &VisualTestContext) -> usize {
    let ws = workspace(vcx);
    vcx.cx.read(|cx| {
        let (panes, _) = ws.read(cx).layout();
        panes
            .leaves()
            .into_iter()
            .map(|p| panes.panes[&p].tabs.len())
            .sum()
    })
}

fn is_expanded(vcx: &VisualTestContext, key: TreeKey) -> bool {
    vcx.cx
        .read(|cx| explorer::tree(cx).is_some_and(|t| t.read(cx).is_expanded(key)))
}

fn cursor(vcx: &VisualTestContext) -> Option<TreeKey> {
    vcx.cx
        .read(|cx| explorer::tree(cx).and_then(|t| t.read(cx).cursor()))
}

fn put_cursor(vcx: &VisualTestContext, key: TreeKey) {
    vcx.cx.update(|cx| {
        let tree = explorer::tree(cx).expect("the tree");
        tree.update(cx, |t, cx| t.select(key, cx));
    });
    vcx.run_until_parked();
}

fn set_expanded(vcx: &VisualTestContext, key: TreeKey, on: bool) {
    vcx.cx.update(|cx| {
        let tree = explorer::tree(cx).expect("the tree");
        tree.update(cx, |t, cx| t.set_expanded(key, on, cx));
    });
    vcx.run_until_parked();
}

fn rows(vcx: &VisualTestContext) -> Vec<ShownRow> {
    vcx.run_until_parked();
    vcx.cx.read(explorer::shown_rows)
}

fn runtime(vcx: &VisualTestContext) -> tokio::runtime::Handle {
    vcx.cx.read(|cx| cx.global::<ConnectionsModel>().runtime())
}

fn public() -> NsKey {
    NsKey::schema(["app", "public"])
}

fn audit() -> NsKey {
    NsKey::schema(["app", "audit"])
}

fn pg_profile(name: &str) -> Profile {
    let mut p = test_profile(name, Some(EnvTag::Dev), "127.0.0.1");
    p.database = Some("app".to_string());
    // ## m5-ci-3: the connect deadline runs on the real (tokio) clock, which the test's
    // simulated `advance_clock` does not move; a slow runner's real seconds must not end a gated
    // connect that the tests below hold open, so the deadline is far beyond any test's length.
    p.connect_timeout_s = 3600;
    p
}

/// A shell over `fake` whose explorer uses a [`FakeSource`] over `intro`.
fn fake_shell(
    cx: &mut TestAppContext,
    intro: FakeIntrospector,
) -> (&'static mut VisualTestContext, Arc<FakeSource>) {
    let vcx = shell_with_fake_prepared(
        cx,
        "en",
        answers_probe(FakeDriver::new(DbmsKind::Postgres)),
        |_: &LocalPaths| {},
    );
    let dir = temp_dir(vcx).join("fake-cache");
    let src = Arc::new(FakeSource::new(runtime(vcx), intro, dir));
    let as_source: Arc<dyn CatalogSource> = src.clone();
    vcx.cx.update(|cx| hlive::set_source(as_source, cx));
    (vcx, src)
}

fn loaded_state(vcx: &VisualTestContext, id: ProfileId, ns: &NsKey) -> Option<LoadState> {
    vcx.cx.read(|cx| {
        adapter::catalog_of(id, cx).and_then(|c| {
            c.states
                .get(&hacivat_meta::snapshot::ContainerKey::Namespace(ns.clone()))
                .cloned()
        })
    })
}

/// A connected PostgreSQL profile `app-dev` whose `app.public` the fake server holds (plus
/// `extra` namespaces, listed but not loaded), loaded in the explorer.
fn connected_loaded(
    cx: &mut TestAppContext,
    extra: &[NsKey],
) -> (&'static mut VisualTestContext, Arc<FakeSource>, ProfileId) {
    let intro = FakeIntrospector::new(DbmsKind::Postgres);
    intro.put_ns(public(), fake_tables(&["users", "orders"]));
    for ns in extra {
        intro.put_ns(ns.clone(), fake_tables(&["log"]));
    }
    let (vcx, src) = fake_shell(cx, intro);
    let id = add_profile(vcx, pg_profile("app-dev"));
    set_expanded(vcx, profile_key(id), true);
    connect(vcx, "app-dev");
    wait_until(vcx, "the current schema loaded", |vcx| {
        matches!(
            loaded_state(vcx, id, &public()),
            Some(LoadState::Loaded { stale: false, .. })
        )
    });
    (vcx, src, id)
}

/// A console session of profile `id` whose context reads `database`.`schema` (the probe the
/// session runs after a switch), registered as the active tab's console.
fn console_in(vcx: &VisualTestContext, id: ProfileId, schema: &str) {
    let probe = FakeExec {
        prefix: "SELECT current_database()",
        result: Ok(hacivat_driver::ExecSummary {
            rows: vec![vec![
                Some("app".to_string()),
                Some(schema.to_string()),
                Some(schema.to_string()),
                Some("deploy".to_string()),
                Some(schema.to_string()),
            ]],
            row_count: 1,
            ..hacivat_driver::ExecSummary::default()
        }),
        delay: Duration::ZERO,
        tx_after: None,
        panics: false,
    };
    let profile = vcx
        .cx
        .read(|cx| cx.global::<ConnectionsModel>().get(id))
        .expect("the profile")
        .as_ref()
        .clone();
    let (session, _) = futures::executor::block_on(hacivat_session::testing::fake_session(
        runtime(vcx),
        FakeDriver::new(DbmsKind::Postgres).exec(vec![probe]),
        profile,
    ));
    let switched = session.submit(hacivat_session::session::Request::SwitchSchema(
        schema.to_string(),
    ));
    let _ = futures::executor::block_on(switched.reply);
    register_test_console(vcx, id, session);
}

fn connected(vcx: &VisualTestContext, name: &str) -> bool {
    matches!(live(vcx, name), LiveState::Connected(_))
}

// ---- Connect, Disconnect, the double-click rule -------------------------------------------------

#[gpui::test]
fn connect_and_disconnect_are_separate_and_never_open_a_console(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &["a"]);
    focus_list(vcx);
    select(vcx, "a");
    assert!(enabled(vcx, "connection.connect"));
    assert_eq!(
        reason(vcx, "connection.disconnect").as_deref(),
        Some("Not connected")
    );
    let tabs = tab_count_now(vcx);
    assert!(run(vcx, "connection.connect"));
    wait_until(vcx, "connected", |vcx| connected(vcx, "a"));
    assert_eq!(tab_count_now(vcx), tabs, "a connect opens no console");
    assert_eq!(
        reason(vcx, "connection.connect").as_deref(),
        Some("Already connected")
    );
    assert!(run(vcx, "connection.disconnect"));
    wait_until(vcx, "disconnected", |vcx| {
        live(vcx, "a") == LiveState::Disconnected
    });
}

/// Review Focus 1: a connecting profile disables Connect ("Connecting…"); Disconnect cancels.
#[gpui::test]
fn connecting_profile_disables_connect_and_disconnect_cancels(cx: &mut TestAppContext) {
    let vcx = shell_with_fake(
        cx,
        "en",
        answers_probe(FakeDriver::new(DbmsKind::Postgres)).gated(),
    );
    add_profile(vcx, test_profile("a", Some(EnvTag::Dev), "127.0.0.1"));
    focus_list(vcx);
    select(vcx, "a");
    assert!(run(vcx, "connection.connect"));
    assert!(matches!(live(vcx, "a"), LiveState::Connecting(_)));
    assert_eq!(
        reason(vcx, "connection.connect").as_deref(),
        Some("Connecting…")
    );
    assert!(run(vcx, "connection.disconnect"));
    settle(vcx, ms(50));
    assert_eq!(live(vcx, "a"), LiveState::Disconnected);
    // As the menu's Disconnect always did: no toast (Escape's cancel confirms with one).
}

/// Review Focus 1: a double-click (or Enter) on a connecting row only toggles it.
#[gpui::test]
fn double_click_while_connecting_never_cancels(cx: &mut TestAppContext) {
    let vcx = shell_with_fake(
        cx,
        "en",
        answers_probe(FakeDriver::new(DbmsKind::Postgres)).gated(),
    );
    let id = add_profile(vcx, test_profile("a", Some(EnvTag::Dev), "127.0.0.1"));
    focus_list(vcx);
    select(vcx, "a");
    assert!(run(vcx, "connection.open"), "starts the connect");
    assert!(matches!(live(vcx, "a"), LiveState::Connecting(_)));
    assert!(is_expanded(vcx, profile_key(id)));
    assert!(run(vcx, "connection.open"), "toggles the row only");
    settle(vcx, ms(30));
    assert!(matches!(live(vcx, "a"), LiveState::Connecting(_)));
    assert!(!is_expanded(vcx, profile_key(id)));
    fake(vcx).release();
}

#[gpui::test]
fn enter_and_double_click_connect_and_expand_then_only_toggle(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &["a"]);
    let id = profile_id(vcx, "a");
    let tabs = tab_count_now(vcx);
    focus_list(vcx);
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert_ne!(live(vcx, "a"), LiveState::Disconnected, "Enter connects");
    assert!(is_expanded(vcx, profile_key(id)));
    wait_until(vcx, "connected", |vcx| connected(vcx, "a"));
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert!(
        !is_expanded(vcx, profile_key(id)),
        "connected: Enter collapses"
    );
    assert!(connected(vcx, "a"), "never disconnects");
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert!(is_expanded(vcx, profile_key(id)));
    assert!(connected(vcx, "a"));
    assert_eq!(tab_count_now(vcx), tabs, "no console, ever");
}

/// Review Focus 2: a read-only store disables New and every write with one reason; Connect,
/// Query console and Copy as URL stay.
#[gpui::test]
fn read_only_store_disables_new_and_edit_with_one_reason(cx: &mut TestAppContext) {
    let vcx = shell_with_connections_file(
        cx,
        "en",
        "version = 2\n[[connection]]\nid = \"6f9619ff-8b86-d011-b42d-00c04fc964ff\"\nname = \"a\"\nengine = \"postgres\"\nhost = \"127.0.0.1\"\nenvironment = \"dev\"\n",
    );
    focus_list(vcx);
    for id in [
        "connection.new_menu",
        "connection.new",
        "connection.paste_url",
        "connection.import_pg_service",
        "connection.edit",
        "connection.duplicate",
        "connection.delete",
    ] {
        assert_eq!(
            reason(vcx, id).as_deref(),
            Some("The connections file is read-only"),
            "{id}"
        );
    }
    for id in [
        "connection.connect",
        "console.new_for_selection",
        "connection.copy_url",
    ] {
        assert!(enabled(vcx, id), "{id}");
    }
}

// ---- Query console --------------------------------------------------------------------------

/// Spec: Query console opens on the selected schema's context (one `SET search_path` once the
/// console's session is idle); a connect opens no console of its own.
#[gpui::test]
fn query_console_opens_with_the_schema_context(cx: &mut TestAppContext) {
    let (vcx, _src, id) = connected_loaded(cx, &[audit()]);
    set_expanded(vcx, database_key(id, "app"), true);
    let key = namespace_key(id, &audit());
    wait_until(vcx, "audit listed", |vcx| {
        rows(vcx).iter().any(|r| r.key == key)
    });
    put_cursor(vcx, key);
    assert_eq!(
        vcx.cx.read(context_of_selection),
        Some(ConsoleContext {
            profile: id,
            database: Some("app".into()),
            schema: Some("audit".into()),
        })
    );
    let tabs = tab_count_now(vcx);
    assert!(run(vcx, "console.new_for_selection"));
    vcx.run_until_parked();
    assert_eq!(tab_count_now(vcx), tabs + 1);
    wait_until(vcx, "the switch", |vcx| {
        fake(vcx)
            .executed()
            .iter()
            .any(|q| q == "SET search_path TO \"audit\"")
    });
    assert_eq!(
        fake(vcx)
            .executed()
            .iter()
            .filter(|q| q.starts_with("SET search_path"))
            .count(),
        1,
        "{:?}",
        fake(vcx).executed()
    );
    wait_until(vcx, "the queue drained", |vcx| {
        vcx.cx.read(hacivat_app::console::context::queued_switches) == 0
    });
    stop_core_runtime_test(cx);
}

/// Ruling R-EX-2: Query console on another PostgreSQL database is disabled with its reason.
#[gpui::test]
fn query_console_on_another_pg_database_is_disabled_with_its_reason(cx: &mut TestAppContext) {
    let (vcx, _src, id) = connected_loaded(cx, &[NsKey::schema(["other", "public"])]);
    let key = database_key(id, "other");
    wait_until(vcx, "other listed", |vcx| {
        rows(vcx).iter().any(|r| r.key == key)
    });
    put_cursor(vcx, key);
    assert!(!enabled(vcx, "console.new_for_selection"));
    let why = reason(vcx, "console.new_for_selection").expect("a reason");
    assert!(why.contains("other") && why.contains("app"), "{why}");
    // The profile row and its own database still open one.
    put_cursor(vcx, database_key(id, "app"));
    assert!(enabled(vcx, "console.new_for_selection"));
}

/// SQLite has no level to switch: its rows' context is the profile alone.
#[gpui::test]
fn query_console_on_sqlite_main_opens_on_the_file_without_a_switch(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &[]);
    let mut p = test_profile("lite", Some(EnvTag::Local), "127.0.0.1");
    p.engine = DbmsKind::Sqlite;
    p.endpoint = hacivat_session::profile::ProfileEndpoint::File {
        path: "/tmp/hv-xtb.db".into(),
        create_if_missing: false,
    };
    let id = add_profile(vcx, p);
    let cat = support::catalogs::catalog(
        DbmsKind::Sqlite,
        vec![support::catalogs::schema(
            DbmsKind::Sqlite,
            &["main"],
            false,
            vec![support::catalogs::table("t", None, &[("id", "integer")])],
        )],
    );
    vcx.cx
        .update(|cx| adapter::set_catalog(id, Some(cat), None, cx));
    set_expanded(vcx, profile_key(id), true);
    let main = namespace_key(id, &NsKey::schema(["main"]));
    put_cursor(vcx, main);
    assert_eq!(
        vcx.cx.read(context_of_selection),
        Some(ConsoleContext::profile(id))
    );
    assert!(enabled(vcx, "console.new_for_selection"));
    // Locate on a SQLite console's context stops at `main`.
    put_cursor(vcx, profile_key(id));
    let outcome = vcx
        .cx
        .update(|cx| hlive::reveal_context(&ConsoleContext::profile(id), cx));
    assert_eq!(outcome, RevealOutcome::Revealed);
    let outcome = vcx.cx.update(|cx| {
        hlive::reveal_context(
            &ConsoleContext {
                profile: id,
                database: None,
                schema: None,
            },
            cx,
        )
    });
    assert_eq!(outcome, RevealOutcome::Revealed);
    vcx.run_until_parked();
    assert_eq!(cursor(vcx), Some(main), "SQLite stops at main");
}

// ---- Refresh, Expand all, Collapse all -------------------------------------------------------

#[gpui::test]
fn refresh_without_a_row_refreshes_every_connected_profile(cx: &mut TestAppContext) {
    let (vcx, _src, a) = connected_loaded(cx, &[]);
    let b = add_profile(vcx, pg_profile("app-stg"));
    connect(vcx, "app-stg");
    wait_until(vcx, "both catalogs open", |vcx| {
        vcx.cx
            .read(|cx| hlive::is_open(a, cx) && hlive::is_open(b, cx))
    });
    // The cursor on the environment header: no profile's row.
    put_cursor(vcx, env_key(Some(EnvTag::Dev)));
    let mut targets = vcx.cx.read(actions::refresh_targets);
    targets.sort_by_key(|k| k.0);
    let mut want = vec![profile_key(a), profile_key(b)];
    want.sort_by_key(|k| k.0);
    assert_eq!(targets, want);
    assert!(enabled(vcx, "explorer.refresh"));
    // A row of a profile: that row only.
    put_cursor(vcx, database_key(a, "app"));
    assert_eq!(
        vcx.cx.read(actions::refresh_targets),
        [database_key(a, "app")]
    );
}

// ## m5-t38b-catalog-on-connect
/// A source over `inner` whose open of `held` waits until [`Held::release`]: the profile is
/// connected while its catalog is still opening, so its engine was not told yet (R-M5-102: a
/// connect tells the engine as soon as the catalog is open).
struct Held {
    inner: Arc<FakeSource>,
    held: ProfileId,
    entered: std::sync::atomic::AtomicBool,
    gate: tokio::sync::Semaphore,
}

impl Held {
    fn release(&self) {
        self.gate.add_permits(1);
    }
}

impl CatalogSource for Held {
    fn ensure(
        &self,
        profile: Arc<Profile>,
    ) -> futures::future::BoxFuture<
        '_,
        Result<hacivat_introspect::hub::ProfileCatalog, hacivat_introspect::hub::HubError>,
    > {
        Box::pin(async move {
            if profile.id == self.held {
                self.entered
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                let _permit = self.gate.acquire().await;
            }
            self.inner.ensure(profile).await
        })
    }
    fn shutdown(&self, profile: ProfileId) -> futures::future::BoxFuture<'_, ()> {
        self.inner.shutdown(profile)
    }
    fn has_cache(&self, profile: ProfileId) -> bool {
        self.inner.has_cache(profile)
    }
}

/// Review Focus 4: Expand all opens only loaded rows and reads nothing; a connected root whose
/// engine was not told yet (its catalog still opening, R-M5-102) stays closed.
#[gpui::test]
fn expand_all_opens_only_loaded_rows_and_reads_nothing(cx: &mut TestAppContext) {
    let (vcx, src, id) = connected_loaded(cx, &[audit()]);
    let big = add_profile(vcx, pg_profile("big"));
    let held = Arc::new(Held {
        inner: src.clone(),
        held: big,
        entered: std::sync::atomic::AtomicBool::new(false),
        gate: tokio::sync::Semaphore::new(0),
    });
    let as_source: Arc<dyn CatalogSource> = held.clone();
    vcx.cx.update(|cx| hlive::set_source(as_source, cx));
    connect(vcx, "big");
    wait_until(vcx, "big's catalog opening", |vcx| {
        held.entered.load(std::sync::atomic::Ordering::SeqCst)
            && matches!(live(vcx, "big"), LiveState::Connected(_))
    });
    settle(vcx, ms(30));
    let calls = src.intro.calls().len();
    assert!(enabled(vcx, "explorer.expand_all"));
    assert!(run(vcx, "explorer.expand_all"));
    settle(vcx, ms(50));
    assert_eq!(src.intro.calls().len(), calls, "{:?}", src.intro.calls());
    assert!(is_expanded(vcx, namespace_key(id, &public())));
    assert!(!is_expanded(vcx, namespace_key(id, &audit())));
    assert!(!is_expanded(vcx, profile_key(big)));
    assert!(!vcx.cx.read(|cx| hlive::engine_connected(big, cx)));
    // Nothing more to open.
    assert_eq!(
        reason(vcx, "explorer.expand_all").as_deref(),
        Some("Everything loaded is open"),
        "m12: open rows, nothing more to open"
    );
    // Once its catalog is open, big's engine is told (the connect, not an expansion).
    held.release();
    wait_until(vcx, "big's engine told", |vcx| {
        vcx.cx.read(|cx| hlive::engine_connected(big, cx))
    });
    assert!(!is_expanded(vcx, profile_key(big)));
}

#[gpui::test]
fn collapse_all_closes_every_row(cx: &mut TestAppContext) {
    let (vcx, _src, _id) = connected_loaded(cx, &[]);
    assert!(run(vcx, "explorer.collapse_all"));
    vcx.run_until_parked();
    assert!(
        vcx.cx
            .read(|cx| explorer::tree(cx).is_some_and(|t| t.read(cx).expanded().is_empty()))
    );
    assert_eq!(
        reason(vcx, "explorer.collapse_all").as_deref(),
        Some("Nothing is expanded")
    );
}

// ---- Locate ---------------------------------------------------------------------------------

/// Review Focus 3: Locate expands a collapsed profile down to the console's schema.
#[gpui::test]
fn locate_console_expands_a_collapsed_profile_to_its_schema(cx: &mut TestAppContext) {
    let (vcx, _src, id) = connected_loaded(cx, &[]);
    console_in(vcx, id, "public");
    assert!(run(vcx, "explorer.collapse_all"));
    vcx.run_until_parked();
    assert!(run(vcx, "explorer.locate_active"));
    wait_until(vcx, "located", |vcx| {
        cursor(vcx) == Some(namespace_key(id, &public()))
    });
    assert!(is_expanded(vcx, profile_key(id)));
    assert!(is_expanded(vcx, database_key(id, "app")));
    stop_core_runtime_test(cx);
}

/// Review Focus 3, ruling R-EX-3: a filter that hides the target is cleared.
#[gpui::test]
fn locate_clears_a_filter_that_hides_the_target(cx: &mut TestAppContext) {
    let (vcx, _src, id) = connected_loaded(cx, &[]);
    console_in(vcx, id, "public");
    in_window(vcx, explorer::focus_filter);
    vcx.simulate_input("zzz-nothing");
    vcx.run_until_parked();
    assert_eq!(vcx.cx.read(explorer::filter_text), "zzz-nothing");
    assert!(run(vcx, "explorer.locate_active"));
    vcx.run_until_parked();
    assert_eq!(vcx.cx.read(explorer::filter_text), "");
    wait_until(vcx, "located", |vcx| {
        cursor(vcx) == Some(namespace_key(id, &public()))
    });
    stop_core_runtime_test(cx);
}

/// Review Focus 3, ruling R-EX-9: a profile still connecting: the deepest row reached (its
/// root) is selected and opened; once connected, its first catalog read runs and the schema
/// is selected.
#[gpui::test]
fn locate_selects_the_deepest_loaded_ancestor_then_the_schema_when_it_loads(
    cx: &mut TestAppContext,
) {
    let (vcx, id) = waiting_locate(cx);
    assert_eq!(
        cursor(vcx),
        Some(profile_key(id)),
        "the deepest row reached"
    );
    fake(vcx).release();
    wait_until(vcx, "public", |vcx| {
        cursor(vcx) == Some(namespace_key(id, &public()))
    });
    assert!(!vcx.cx.read(actions::locate_pending));
    stop_core_runtime_test(cx);
}

/// A target that never comes (its database is loaded without it, the catalog idle): Locate
/// selects the deepest row and gives up at once.
#[gpui::test]
fn locate_gives_up_when_the_target_never_arrives(cx: &mut TestAppContext) {
    let (vcx, _src, id) = connected_loaded(cx, &[]);
    settle(vcx, ms(30));
    console_in(vcx, id, "nope");
    assert!(run(vcx, "explorer.locate_active"));
    vcx.run_until_parked();
    assert_eq!(cursor(vcx), Some(database_key(id, "app")));
    assert!(!vcx.cx.read(actions::locate_pending));
    stop_core_runtime_test(cx);
}

/// A profile held connecting (the driver gated) whose console is in `app.public`: a Locate
/// waits at the root. Answers the shell and the profile.
fn waiting_locate(cx: &mut TestAppContext) -> (&'static mut VisualTestContext, ProfileId) {
    let vcx = shell_with_fake_prepared(
        cx,
        "en",
        answers_probe(FakeDriver::new(DbmsKind::Postgres)).gated(),
        |_: &LocalPaths| {},
    );
    let intro = FakeIntrospector::new(DbmsKind::Postgres);
    intro.put_ns(public(), fake_tables(&["users"]));
    let src = Arc::new(FakeSource::new(
        runtime(vcx),
        intro,
        temp_dir(vcx).join("fake-cache"),
    ));
    let as_source: Arc<dyn CatalogSource> = src;
    vcx.cx.update(|cx| hlive::set_source(as_source, cx));
    let id = add_profile(vcx, pg_profile("app-dev"));
    add_profile(vcx, pg_profile("other"));
    connect(vcx, "app-dev");
    assert!(matches!(live(vcx, "app-dev"), LiveState::Connecting(_)));
    console_in(vcx, id, "public");
    assert!(run(vcx, "explorer.locate_active"));
    vcx.run_until_parked();
    assert!(vcx.cx.read(actions::locate_pending), "it waits at the root");
    assert!(is_expanded(vcx, profile_key(id)));
    (vcx, id)
}

/// ## xtb-fr1 (I1): each cause that ends a waiting Locate.
#[gpui::test]
fn a_cursor_move_ends_a_waiting_locate(cx: &mut TestAppContext) {
    let (vcx, _) = waiting_locate(cx);
    put_cursor(vcx, profile_key(profile_id(vcx, "other")));
    assert!(!vcx.cx.read(actions::locate_pending));
    fake(vcx).release();
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn collapsing_the_way_ends_a_waiting_locate(cx: &mut TestAppContext) {
    let (vcx, id) = waiting_locate(cx);
    set_expanded(vcx, profile_key(id), false);
    assert!(!vcx.cx.read(actions::locate_pending), "← or the chevron");
    fake(vcx).release();
    wait_until(vcx, "connected", |vcx| connected(vcx, "app-dev"));
    assert!(!is_expanded(vcx, profile_key(id)), "never opened again");
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn collapse_all_ends_a_waiting_locate(cx: &mut TestAppContext) {
    let (vcx, _) = waiting_locate(cx);
    assert!(run(vcx, "explorer.collapse_all"));
    vcx.run_until_parked();
    assert!(!vcx.cx.read(actions::locate_pending));
    fake(vcx).release();
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn a_filter_edit_ends_a_waiting_locate(cx: &mut TestAppContext) {
    let (vcx, _) = waiting_locate(cx);
    in_window(vcx, explorer::focus_filter);
    vcx.simulate_input("ap");
    vcx.run_until_parked();
    assert!(!vcx.cx.read(actions::locate_pending));
    fake(vcx).release();
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn another_active_tab_ends_a_waiting_locate(cx: &mut TestAppContext) {
    let (vcx, _) = waiting_locate(cx);
    run(vcx, "workspace.open_settings");
    vcx.run_until_parked();
    assert!(!vcx.cx.read(actions::locate_pending));
    fake(vcx).release();
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn a_cancelled_connect_ends_a_waiting_locate(cx: &mut TestAppContext) {
    let (vcx, id) = waiting_locate(cx);
    vcx.cx.update(|cx| ConnectionsModel::cancel_connect(cx, id));
    vcx.run_until_parked();
    assert!(!vcx.cx.read(actions::locate_pending));
    fake(vcx).release();
    stop_core_runtime_test(cx);
}

// ## xtb-fr2: a waiting Locate ends on a time cap, not on a count that other profiles' changes
// could use up.
#[gpui::test]
fn a_waiting_locate_ends_after_its_time(cx: &mut TestAppContext) {
    let (vcx, _) = waiting_locate(cx);
    let other = profile_key(profile_id(vcx, "other"));
    for _ in 0..80 {
        set_expanded(vcx, other, true);
        set_expanded(vcx, other, false);
    }
    assert!(
        vcx.cx.read(actions::locate_pending),
        "other rows' changes use nothing up"
    );
    vcx.executor().advance_clock(Duration::from_secs(11));
    assert!(
        matches!(live(vcx, "app-dev"), LiveState::Connecting(_)),
        "still connecting: the time ends it, not the connection"
    );
    set_expanded(vcx, other, true);
    vcx.run_until_parked();
    assert!(!vcx.cx.read(actions::locate_pending));
    fake(vcx).release();
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn locate_without_a_bound_tab_is_disabled_with_its_reason(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &["a"]);
    run(vcx, "workspace.open_settings");
    vcx.run_until_parked();
    assert!(!enabled(vcx, "explorer.locate_active"));
    assert_eq!(
        reason(vcx, "explorer.locate_active").as_deref(),
        Some("Open a console or a script to locate it")
    );
}

// ---- chords ---------------------------------------------------------------------------------

/// The chords of `id` in `context` on `platform` with `preset`, layout overlays left out.
fn chords(platform: KeymapPlatform, preset: &str, id: &str, context: &str) -> Vec<String> {
    hacivat_ui::keymaps::load(platform, preset, None)
        .0
        .bindings()
        .iter()
        .filter(|b| b.command == id && b.context == context && b.when_layout.is_none())
        .map(|b| chord_string(&b.chord))
        .collect()
}

/// Ruling R-EX-8: ⇧⌘L on macOS only, colliding with nothing in either preset; Enter on a
/// profile root is `connection.open`.
#[gpui::test]
fn query_console_chord_is_bound_on_macos_only_and_collides_with_nothing(cx: &mut TestAppContext) {
    for preset in hacivat_ui::keymaps::PRESETS {
        assert_eq!(
            chords(
                KeymapPlatform::MacOs,
                preset,
                "console.new_for_selection",
                "Workspace"
            ),
            ["shift-cmd-l"],
            "{preset}"
        );
        for p in [KeymapPlatform::Windows, KeymapPlatform::Linux] {
            assert!(
                chords(p, preset, "console.new_for_selection", "Workspace").is_empty(),
                "{preset} {p:?}"
            );
        }
        let km = hacivat_ui::keymaps::load(KeymapPlatform::MacOs, preset, None).0;
        let clash: Vec<String> = km
            .bindings()
            .iter()
            .filter(|b| b.command != "console.new_for_selection")
            .filter(|b| chord_string(&b.chord) == "shift-cmd-l")
            .map(|b| format!("{} ({})", b.command, b.context))
            .collect();
        assert!(clash.is_empty(), "{preset}: {clash:?}");
    }
    let vcx = with_profiles(cx, &["a"]);
    focus_list(vcx);
    let press = hacivat_ui_core::keymap::normalize(&gpui::Keystroke::parse("enter").unwrap())
        .expect("a chord");
    in_window(vcx, |window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    let stack = context_stack(vcx);
    let active = active_keymap(vcx);
    assert_eq!(
        active
            .keymap
            .resolve(&stack, &[], &press, &active.layout, false),
        Resolution::Command("connection.open".into())
    );
}

// ## xtb-t2-toolbar ------------------------------------------------------------------------------

fn install_probe(vcx: &VisualTestContext) {
    vcx.cx
        .update(|cx| cx.set_global(hacivat_ui::toolbar::ToolbarProbe::default()));
    redraw_full(vcx);
}

fn staged(vcx: &VisualTestContext) -> hacivat_ui::toolbar::Staged {
    redraw_full(vcx);
    vcx.cx.read(|cx| {
        cx.global::<hacivat_ui::toolbar::ToolbarProbe>()
            .by_bar
            .get(explorer::TOOLBAR_ID)
            .cloned()
            .expect("the explorer toolbar was drawn")
    })
}

fn set_explorer_width(vcx: &VisualTestContext, width: f32) {
    with_ws(vcx, |ws, _, cx| ws.set_explorer_width(width, cx));
    redraw_full(vcx);
}

/// What every button declared to assistive technology, by its command's title.
fn button_decls(vcx: &VisualTestContext) -> Vec<hacivat_ui::popover::A11yDecl> {
    hacivat_ui::popover::a11y_record();
    redraw_full(vcx);
    hacivat_ui::popover::a11y_take()
}

fn title(vcx: &VisualTestContext, id: &str) -> String {
    strip(&vcx.cx.read(|cx| reasons::command_title(id, cx)))
}

/// The toolbar's index of button `i` of `TOOL_BUTTONS` (a separator sits after Refresh).
fn bar_index(i: usize) -> usize {
    if i > 4 { i + 1 } else { i }
}

#[gpui::test]
fn toolbar_buttons_run_their_commands_and_share_enabled_state(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &["a"]);
    focus_list(vcx);
    select(vcx, "a");
    let decls = button_decls(vcx);
    for b in explorer::TOOL_BUTTONS {
        let name = title(vcx, b.command);
        let decl = decls
            .iter()
            .find(|d| strip(&d.name) == name)
            .unwrap_or_else(|| panic!("{} declared ({name})", b.id));
        assert_eq!(decl.disabled, !enabled(vcx, b.command), "{}", b.id);
        let selector: &'static str = Box::leak(format!("button-{}", b.id).into_boxed_str());
        assert!(vcx.debug_bounds(selector).is_some(), "{} drawn", b.id);
    }
    // A disabled button does nothing; an enabled one runs its command.
    click(vcx, "button-explorer-tb-disconnect");
    assert_eq!(live(vcx, "a"), LiveState::Disconnected);
    click(vcx, "button-explorer-tb-connect");
    assert_ne!(live(vcx, "a"), LiveState::Disconnected, "Connect ran");
}

#[gpui::test]
fn disabled_button_tooltip_says_why(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &["a"]);
    focus_list(vcx);
    select(vcx, "a");
    let tip = strip(
        &vcx.cx
            .read(|cx| reasons::command_tip("connection.disconnect", cx)),
    );
    assert_eq!(tip, "Disconnect: Not connected");
    let decls = button_decls(vcx);
    let decl = decls
        .iter()
        .find(|d| strip(&d.name) == "Disconnect")
        .expect("the Disconnect button");
    assert!(decl.disabled);
    assert_eq!(decl.description.as_deref().map(strip), Some(tip));
}

#[gpui::test]
fn enabled_button_tooltip_names_command_and_chord(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &["a"]);
    focus_list(vcx);
    select(vcx, "a");
    let tip = strip(
        &vcx.cx
            .read(|cx| reasons::command_tip("console.new_for_selection", cx)),
    );
    if cfg!(target_os = "macos") {
        assert_eq!(tip, "New query console (⇧⌘L)");
    } else {
        assert_eq!(tip, "New query console", "palette only off macOS (R-EX-8)");
    }
}

#[gpui::test]
fn new_button_opens_the_new_menu_under_it(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &["a"]);
    redraw_full(vcx);
    let new = vcx
        .debug_bounds("button-explorer-tb-new")
        .expect("New is drawn");
    click(vcx, "button-explorer-tb-new");
    assert_eq!(layer_ids(vcx), ["menu"]);
    let items = vcx.cx.read(explorer::new_menu_items);
    let labels: Vec<String> = items
        .iter()
        .map(|i| strip(&vcx.cx.read(|cx| (i.label)(cx))))
        .collect();
    assert_eq!(
        labels,
        [
            "Connection…",
            "Connection from URL…",
            "Import pg_service.conf…"
        ]
    );
    redraw_full(vcx);
    let menu = vcx.debug_bounds("popup-menu").expect("the menu is drawn");
    assert!(menu.top() >= new.bottom(), "{menu:?} under {new:?}");
}

/// Review Focus 5: a narrow explorer moves the rightmost buttons into ⋯, lowest priority
/// first; at the tile floor New ▾ stays and ⋯ greys a disabled row with its reason.
#[gpui::test]
fn narrow_explorer_moves_rightmost_buttons_into_overflow_in_priority_order(
    cx: &mut TestAppContext,
) {
    let vcx = with_profiles(cx, &["a"]);
    focus_list(vcx);
    select(vcx, "a");
    install_probe(vcx);
    let full = staged(vcx);
    assert!(
        full.fit.overflow.is_empty(),
        "the default width shows all: {full:?}"
    );
    set_explorer_width(vcx, 180.0);
    let s = staged(vcx);
    assert!(!s.fit.overflow.is_empty(), "{s:?}");
    // The rightmost left first: every shown button is left of every moved one.
    let shown_max = s.fit.shown.iter().max().copied().unwrap_or(0);
    let moved_min = s.fit.overflow.iter().min().copied().unwrap_or(usize::MAX);
    assert!(shown_max < moved_min, "{s:?}");
    // The menu lists the moved buttons lowest priority first: Collapse all leads.
    assert_eq!(s.menu.first(), Some(&bar_index(7)), "{s:?}");
    set_explorer_width(vcx, hacivat_app::shell::tiles::MIN_TILE_PX);
    let s = staged(vcx);
    assert!(s.fit.shown.contains(&0), "New ▾ stays: {s:?}");
    assert!(s.menu.contains(&bar_index(2)), "Disconnect moved: {s:?}");
    click(vcx, "toolbar-overflow");
    redraw_full(vcx);
    let frame: Vec<String> = full_frame(vcx)
        .into_iter()
        .map(|r| r.text.to_string())
        .collect();
    assert!(
        frame.iter().any(|t| strip(t) == "Not connected"),
        "Disconnect's reason is its hint: {frame:?}"
    );
}

/// Review Focus 5: the ⋯ menu stays inside the window in Turkish and the pseudo-locales.
#[gpui::test]
fn overflow_menu_fits_the_window_in_tr_and_pseudo(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &["a"]);
    for lang in ["tr", "en-XA", "tr-XT"] {
        switch_to(vcx, lang);
        focus_list(vcx);
        select(vcx, "a");
        set_explorer_width(vcx, hacivat_app::shell::tiles::MIN_TILE_PX);
        click(vcx, "toolbar-overflow");
        redraw_full(vcx);
        let menu = vcx.debug_bounds("popup-menu").expect("the ⋯ menu");
        let size = in_window(vcx, |window, _| window.viewport_size());
        assert!(
            menu.left() >= gpui::px(0.0)
                && menu.right() <= size.width
                && menu.bottom() <= size.height,
            "{lang}: {menu:?} in {size:?}"
        );
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
    }
}

/// Still Focus Rule: a selection change never refits the row.
#[gpui::test]
fn selection_change_never_refits_the_toolbar(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &["a", "b"]);
    connect(vcx, "b");
    wait_until(vcx, "b connected", |vcx| connected(vcx, "b"));
    focus_list(vcx);
    select(vcx, "a");
    install_probe(vcx);
    set_explorer_width(vcx, 200.0);
    let before = staged(vcx);
    select(vcx, "b");
    assert_eq!(staged(vcx), before);
}

// Reads the painted scene: `scene-check` only.
#[cfg(feature = "scene-check")]
#[gpui::test]
fn light_theme_header_and_filter_sit_on_the_side_token(cx: &mut TestAppContext) {
    use hacivat_settings::ThemePref;
    use hacivat_ui_core::theme::LIGHT;
    let vcx = with_profiles(cx, &["a"]);
    apply(vcx, ThemePref::Light);
    redraw_full(vcx);
    let within = vcx.debug_bounds("explorer-header").expect("the header");
    let slabs = in_window(vcx, |window, _| {
        hacivat_ui_core::named_rules::solid_quads_within(
            window,
            LIGHT.colors.panel.to_hsla(),
            within,
        )
    });
    // The filter field's own fill may be `panel`; no slab as wide as the header is.
    let wide: Vec<_> = slabs
        .into_iter()
        .filter(|b| b.size.width >= within.size.width - gpui::px(20.0))
        .collect();
    assert!(wide.is_empty(), "{wide:?}");
}

// ## xtb-t3-submenu -------------------------------------------------------------------------------

/// The connection menu's rows as `(label, disabled, hint)`; a submenu row reads "Label ▸".
fn conn_menu(vcx: &VisualTestContext, name: &str) -> Vec<(String, bool, Option<String>)> {
    let id = profile_id(vcx, name);
    vcx.cx.read(|cx| {
        explorer::menu_items(cx, id)
            .iter()
            .filter(|i| !i.separator)
            .map(|i| {
                let mut label = strip(&(i.label)(cx));
                if i.submenu.is_some() {
                    label.push_str(" ▸");
                }
                (label, i.disabled, i.hint.as_ref().map(|h| strip(&h(cx))))
            })
            .collect()
    })
}

fn row<'a>(
    rows: &'a [(String, bool, Option<String>)],
    label: &str,
) -> &'a (String, bool, Option<String>) {
    rows.iter()
        .find(|r| r.0 == label)
        .unwrap_or_else(|| panic!("{label} in {rows:?}"))
}

#[gpui::test]
fn connection_menu_greys_connect_or_disconnect_by_state(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &["a"]);
    focus_list(vcx);
    select(vcx, "a");
    let rows = conn_menu(vcx, "a");
    assert!(!row(&rows, "Connect").1);
    assert_eq!(
        row(&rows, "Disconnect"),
        &(
            "Disconnect".to_string(),
            true,
            Some("Not connected".to_string())
        )
    );
    assert!(run(vcx, "connection.connect"));
    wait_until(vcx, "connected", |vcx| connected(vcx, "a"));
    let rows = conn_menu(vcx, "a");
    assert!(!row(&rows, "Disconnect").1);
    assert_eq!(
        row(&rows, "Connect").2.as_deref(),
        Some("Already connected")
    );
}

/// Review Focus 2: a read-only store greys New ▸'s connection rows; its Query console stays.
#[gpui::test]
fn read_only_store_greys_the_new_submenu_rows(cx: &mut TestAppContext) {
    let vcx = shell_with_connections_file(
        cx,
        "en",
        "version = 2\n[[connection]]\nid = \"6f9619ff-8b86-d011-b42d-00c04fc964ff\"\nname = \"a\"\nengine = \"postgres\"\nhost = \"127.0.0.1\"\nenvironment = \"dev\"\n",
    );
    focus_list(vcx);
    let id = profile_id(vcx, "a");
    let sub: Vec<(String, bool, Option<String>)> = vcx.cx.read(|cx| {
        let items = explorer::menu_items(cx, id);
        let new = items.first().expect("New ▸");
        new.submenu
            .as_ref()
            .expect("a submenu")
            .iter()
            .map(|i| {
                (
                    strip(&(i.label)(cx)),
                    i.disabled,
                    i.hint.as_ref().map(|h| strip(&h(cx))),
                )
            })
            .collect()
    });
    let disabled: Vec<&str> = sub.iter().filter(|r| r.1).map(|r| r.0.as_str()).collect();
    assert_eq!(disabled, ["Connection…", "Connection from URL…"]);
    assert!(!row(&sub, "Query console").1);
    assert_eq!(
        row(&sub, "Connection…").2.as_deref(),
        Some("The connections file is read-only")
    );
}

/// The connection menu from the keyboard: Shift-F10, → into New ▸, Enter on Query console
/// opens a console (the choice comes out of the parent menu).
#[gpui::test]
fn the_new_submenu_runs_its_command_from_the_keyboard(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &["a"]);
    focus_list(vcx);
    select(vcx, "a");
    let tabs = tab_count_now(vcx);
    vcx.simulate_keystrokes("shift-f10");
    vcx.run_until_parked();
    assert_eq!(layer_ids(vcx), ["menu"]);
    vcx.simulate_keystrokes("right");
    vcx.run_until_parked();
    assert_eq!(
        layer_ids(vcx),
        ["menu"],
        "one layer: the submenu is the menu's"
    );
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert_eq!(layer_ids(vcx), ["menu"], "Escape closed only the submenu");
    vcx.simulate_keystrokes("right enter");
    vcx.run_until_parked();
    assert!(layer_ids(vcx).is_empty());
    assert_eq!(tab_count_now(vcx), tabs + 1, "a query console opened");
    stop_core_runtime_test(cx);
}

/// Spec "Object rows": database, schema, table and view rows lead with New ▸ Query console;
/// other rows do not.
#[gpui::test]
fn schema_table_and_view_menus_lead_with_new_query_console(cx: &mut TestAppContext) {
    let (vcx, _src, id) = connected_loaded(cx, &[]);
    let first = |key: TreeKey| -> String {
        put_cursor(vcx, key);
        vcx.cx.read(|cx| {
            let items = hacivat_app::explorer::node_menu(key, cx).expect("a menu");
            let i = &items[0];
            format!(
                "{}{}",
                strip(&(i.label)(cx)),
                if i.submenu.is_some() { " ▸" } else { "" }
            )
        })
    };
    assert_eq!(first(database_key(id, "app")), "New ▸");
    set_expanded(vcx, database_key(id, "app"), true);
    assert_eq!(first(namespace_key(id, &public())), "New ▸");
    let group = adapter::group_key(
        namespace_key(id, &public()),
        hacivat_app::explorer::rows::DisplayGroup::of(hacivat_meta::ObjectKind::Table)
            .expect("a group"),
    );
    assert_ne!(first(group), "New ▸", "a kind group has no New");
}

/// New ▸ Query console on a table row opens a console in its schema: a table's context is its
/// namespace's.
#[gpui::test]
fn new_query_console_from_a_table_row_opens_in_its_schema(cx: &mut TestAppContext) {
    let (vcx, _src, id) = connected_loaded(cx, &[]);
    let log = hacivat_meta::ObjectKey {
        kind: hacivat_meta::ObjectKind::Table,
        path: ["app", "public", "users"]
            .iter()
            .map(|s| hacivat_meta::Name::from(*s))
            .collect(),
        server_id: None,
        overload_sig: None,
        raw_kind: None,
    };
    let ctx = vcx.cx.read(|cx| {
        hacivat_app::console::context::context_of_node(
            &adapter::NodeInfo::Object {
                profile: id,
                key: log,
            },
            cx,
        )
    });
    assert_eq!(
        ctx,
        Some(ConsoleContext {
            profile: id,
            database: Some("app".into()),
            schema: Some("public".into()),
        })
    );
}

// ## xtb-t4-marks ---------------------------------------------------------------------------------

/// The root row of profile `name`.
fn root_row(vcx: &VisualTestContext, name: &str) -> hacivat_ui::tree::TreeRowData {
    let key = profile_key(profile_id(vcx, name));
    rows(vcx)
        .into_iter()
        .find(|r| r.key == key)
        .unwrap_or_else(|| panic!("{name}'s row"))
        .data
}

#[gpui::test]
fn profile_rows_show_their_engine_mark_and_no_engine_word(cx: &mut TestAppContext) {
    use hacivat_ui::icon::IconName;
    let vcx = with_profiles(cx, &[]);
    for (name, engine) in [
        ("pg", DbmsKind::Postgres),
        ("my", DbmsKind::MySql),
        ("maria", DbmsKind::MariaDb),
        ("lite", DbmsKind::Sqlite),
    ] {
        let mut p = test_profile(name, Some(EnvTag::Dev), "127.0.0.1");
        p.engine = engine;
        if engine == DbmsKind::Sqlite {
            p.endpoint = hacivat_session::profile::ProfileEndpoint::File {
                path: "/tmp/hv-xtb-marks.db".into(),
                create_if_missing: false,
            };
        }
        add_profile(vcx, p);
    }
    let icons: Vec<Option<IconName>> = ["pg", "my", "maria", "lite"]
        .iter()
        .map(|n| root_row(vcx, n).icon)
        .collect();
    assert_eq!(
        icons,
        [
            Some(IconName::EnginePostgres),
            Some(IconName::EngineMySql),
            Some(IconName::EngineMariaDb),
            Some(IconName::EngineSqlite)
        ]
    );
    for (n, word) in [
        ("pg", "PostgreSQL"),
        ("my", "MySQL"),
        ("maria", "MariaDB"),
        ("lite", "SQLite"),
    ] {
        let row = root_row(vcx, n);
        assert!(
            row.meta.as_deref().is_none_or(|m| !m.contains(word)),
            "{n}: no engine word on the right: {:?}",
            row.meta
        );
        assert!(
            row.a11y_description
                .as_deref()
                .is_some_and(|d| strip(d).contains(word)),
            "{n}: the engine is in the description: {:?}",
            row.a11y_description
        );
        assert_eq!(row.icon_tip.as_deref().map(strip).as_deref(), Some(word));
    }
}

#[gpui::test]
fn engine_tip_adds_the_server_version_when_connected(cx: &mut TestAppContext) {
    let server = hacivat_driver::ServerInfo {
        kind: DbmsKind::Postgres,
        product: "PostgreSQL".to_string(),
        version: hacivat_driver::SemVerLoose::parse("16.4"),
        raw_version: "16.4 (Debian 16.4-1.pgdg120+1)".to_string(),
        is_replica: Some(false),
    };
    let vcx = shell_with_fake(
        cx,
        "en",
        answers_probe(FakeDriver::new(DbmsKind::Postgres).server(server)),
    );
    add_profile(vcx, test_profile("a", Some(EnvTag::Dev), "127.0.0.1"));
    assert_eq!(
        root_row(vcx, "a").icon_tip.as_deref().map(strip).as_deref(),
        Some("PostgreSQL")
    );
    connect(vcx, "a");
    wait_until(vcx, "connected", |vcx| connected(vcx, "a"));
    let row = root_row(vcx, "a");
    let tip = strip(row.icon_tip.as_deref().expect("a tip"));
    assert_eq!(tip, "PostgreSQL 16.4", "the version's first token");
    assert!(row.meta.is_some(), "the latency stays");
}

// ## xtb-fr1 -------------------------------------------------------------------------------------

/// m10: the tooltip names the engine the server says it is, its version up to the first `-`.
#[gpui::test]
fn engine_tip_uses_the_detected_engine_and_trims_the_version(cx: &mut TestAppContext) {
    let server = hacivat_driver::ServerInfo {
        kind: DbmsKind::Timescale,
        product: "TimescaleDB".to_string(),
        version: hacivat_driver::SemVerLoose::parse("2.14.1"),
        raw_version: "2.14.1-dev (Debian)".to_string(),
        is_replica: Some(false),
    };
    let vcx = shell_with_fake(
        cx,
        "en",
        answers_probe(FakeDriver::new(DbmsKind::Postgres).server(server)),
    );
    add_profile(vcx, test_profile("a", Some(EnvTag::Dev), "127.0.0.1"));
    use hacivat_ui::icon::IconName;
    assert_eq!(root_row(vcx, "a").icon, Some(IconName::EnginePostgres));
    connect(vcx, "a");
    wait_until(vcx, "connected", |vcx| connected(vcx, "a"));
    let tip = strip(root_row(vcx, "a").icon_tip.as_deref().expect("a tip"));
    assert_eq!(tip, "TimescaleDB 2.14.1");
    // ## xtb-fr2 (I3): the logo names the engine the tooltip names: TimescaleDB has none of
    // its own, so the row keeps the neutral glyph (never PostgreSQL's elephant).
    assert_eq!(root_row(vcx, "a").icon, Some(IconName::Database));
}

// ## xtb-fr2 (I3)
/// The row's logo follows the engine its tooltip names (`ProfileInput::engine`, the connected
/// server's own kind): a MySQL profile whose server says MariaDB shows MariaDB's logo; with no
/// detected engine the profile's own.
#[test]
fn the_row_logo_follows_the_detected_engine() {
    use hacivat_app::explorer::adapter::{
        ExplorerCache, ExplorerInputs, ExplorerModel, ProfileInput,
    };
    use hacivat_ui::icon::IconName;
    use hacivat_ui::tree::TreeModel as _;
    let profile = Arc::new(Profile {
        name: "m".to_string(),
        engine: DbmsKind::MySql,
        ..Profile::default()
    });
    let icon = |engine: Option<DbmsKind>| {
        let mut input = ProfileInput::new(profile.clone(), None);
        input.engine = engine;
        let model = ExplorerModel::build(
            ExplorerInputs {
                profiles: vec![input],
                lang: "en".to_string(),
                ..ExplorerInputs::default()
            },
            std::rc::Rc::new(ExplorerCache::default()),
            1,
        );
        model.row(profile_key(profile.id)).and_then(|r| r.icon)
    };
    assert_eq!(icon(None), Some(IconName::EngineMySql));
    assert_eq!(icon(Some(DbmsKind::MariaDb)), Some(IconName::EngineMariaDb));
    assert_eq!(icon(Some(DbmsKind::TiDb)), Some(IconName::Database));
}

/// I3: Refresh on a closed profile's row (or one of its rows) is disabled ("Connect to
/// refresh"), even while another profile is connected; on a connected one's row, that row.
#[gpui::test]
fn refresh_on_a_closed_profiles_row_is_disabled(cx: &mut TestAppContext) {
    let (vcx, _src, a) = connected_loaded(cx, &[]);
    let cold = add_profile(vcx, pg_profile("cold"));
    put_cursor(vcx, profile_key(cold));
    assert!(vcx.cx.read(actions::refresh_targets).is_empty());
    assert!(!enabled(vcx, "explorer.refresh"));
    assert_eq!(
        reason(vcx, "explorer.refresh").as_deref(),
        Some("Connect to refresh")
    );
    put_cursor(vcx, database_key(a, "app"));
    assert_eq!(
        vcx.cx.read(actions::refresh_targets),
        [database_key(a, "app")]
    );
}

/// m7: the commands act on the tree cursor's profile only. An environment header never takes
/// the cursor (it is a label), so the cursor stays on a profile's row and acts on it.
#[gpui::test]
fn the_toolbar_acts_on_the_cursors_profile(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &["a", "b"]);
    focus_list(vcx);
    select(vcx, "b");
    put_cursor(vcx, env_key(Some(EnvTag::Dev)));
    let b = profile_id(vcx, "b");
    assert_eq!(
        cursor(vcx),
        Some(profile_key(b)),
        "a header takes no cursor"
    );
    assert_eq!(vcx.cx.read(explorer::cursor_profile), Some(Some(b)));
    assert!(enabled(vcx, "connection.connect"));
    assert!(run(vcx, "connection.connect"));
    vcx.run_until_parked();
    assert_eq!(live(vcx, "a"), LiveState::Disconnected, "only the cursor's");
    assert_ne!(live(vcx, "b"), LiveState::Disconnected);
}

/// I2: the Expand all check stops at the first row it would open, never lists a table's
/// columns to answer, and is remembered until the tree changes.
#[gpui::test]
fn the_expand_all_check_stops_early_and_is_remembered(cx: &mut TestAppContext) {
    use support::catalogs::{catalog, schema, table};
    let vcx = with_profiles(cx, &[]);
    let id = add_profile(vcx, pg_profile("big"));
    let tables: Vec<_> = (0..3_000)
        .map(|i| table(&format!("t{i:04}"), Some(20_000 + i), &[("id", "bigint")]))
        .collect();
    let cat = catalog(
        DbmsKind::Postgres,
        vec![schema(
            DbmsKind::Postgres,
            &["app", "public"],
            false,
            tables,
        )],
    );
    vcx.cx
        .update(|cx| adapter::set_catalog(id, Some(cat), None, cx));
    for k in [
        profile_key(id),
        database_key(id, "app"),
        namespace_key(id, &public()),
    ] {
        set_expanded(vcx, k, true);
    }
    redraw_full(vcx);
    // The collapsed TABLES group (3,000 loaded rows) is the first row it would open.
    let before = actions::expand_check_visits();
    assert!(enabled(vcx, "explorer.expand_all"));
    let walked = actions::expand_check_visits() - before;
    assert!(walked <= 10, "{walked} rows looked at");
    // Asked again (the button, its tooltip, the ⋯ row): no walk at all.
    let before = actions::expand_check_visits();
    assert!(enabled(vcx, "explorer.expand_all"));
    assert!(reason(vcx, "explorer.expand_all").is_none());
    assert_eq!(actions::expand_check_visits(), before, "remembered");
}

// ## xtb-fr2: the check and the action agree on a table: one whose columns are loaded counts
// (by its child count, its columns never listed to answer), even when this model has not
// worked its children out yet.
#[gpui::test]
fn the_expand_all_check_counts_a_table_with_loaded_columns(cx: &mut TestAppContext) {
    use support::catalogs::{catalog, schema, table};
    let vcx = with_profiles(cx, &[]);
    let id = add_profile(vcx, pg_profile("small"));
    let cat = || {
        catalog(
            DbmsKind::Postgres,
            vec![schema(
                DbmsKind::Postgres,
                &["app", "public"],
                false,
                vec![
                    table("t0", Some(20_000), &[("id", "bigint")]),
                    table("t1", Some(20_001), &[("id", "bigint")]),
                ],
            )],
        )
    };
    vcx.cx
        .update(|cx| adapter::set_catalog(id, Some(cat()), None, cx));
    for k in [
        profile_key(id),
        database_key(id, "app"),
        namespace_key(id, &public()),
    ] {
        set_expanded(vcx, k, true);
    }
    assert!(run(vcx, "explorer.expand_all"));
    let tables: Vec<TreeKey> = rows(vcx)
        .into_iter()
        .filter(|r| matches!(strip(&r.data.label).as_str(), "t0" | "t1"))
        .map(|r| r.key)
        .collect();
    assert_eq!(tables.len(), 2);
    for k in &tables {
        assert!(is_expanded(vcx, *k), "Expand all opened the table");
        set_expanded(vcx, *k, false);
    }
    // A new model: nothing worked out yet.
    vcx.cx
        .update(|cx| adapter::set_catalog(id, Some(cat()), None, cx));
    redraw_full(vcx);
    assert!(enabled(vcx, "explorer.expand_all"), "the tables would open");
    assert!(run(vcx, "explorer.expand_all"));
    vcx.run_until_parked();
    assert!(tables.iter().all(|k| is_expanded(vcx, *k)));
    assert!(!enabled(vcx, "explorer.expand_all"));
}

/// m11: the real SQLite path: Query console on its `main` opens a console on the file with no
/// switch, and Locate on that console selects `main`.
#[gpui::test]
fn sqlite_query_console_and_locate_on_main(cx: &mut TestAppContext) {
    use support::catalogs::{catalog, schema, table};
    let dir = temp_root();
    let file = dir.join("orders.db");
    std::fs::write(&file, b"").unwrap();
    let path: &'static str = Box::leak(file.to_string_lossy().into_owned().into_boxed_str());
    let pragma = FakeExec {
        prefix: "PRAGMA database_list",
        result: Ok(hacivat_driver::ExecSummary {
            rows: vec![vec![
                Some("0".to_string()),
                Some("main".to_string()),
                Some(path.to_string()),
            ]],
            row_count: 1,
            ..hacivat_driver::ExecSummary::default()
        }),
        delay: Duration::ZERO,
        tx_after: None,
        panics: false,
    };
    let (vcx, fakes) = shell_with_routes(
        cx,
        "en",
        vec![(
            DbmsKind::Sqlite,
            ".db",
            FakeDriver::new(DbmsKind::Sqlite).exec(vec![pragma; 32]),
        )],
    );
    let mut p = test_profile("lite", Some(EnvTag::Local), "127.0.0.1");
    p.engine = DbmsKind::Sqlite;
    p.endpoint = hacivat_session::profile::ProfileEndpoint::File {
        path: file.clone(),
        create_if_missing: false,
    };
    let id = add_profile(vcx, p);
    let cat = catalog(
        DbmsKind::Sqlite,
        vec![schema(
            DbmsKind::Sqlite,
            &["main"],
            false,
            vec![table("t", None, &[("id", "integer")])],
        )],
    );
    vcx.cx
        .update(|cx| adapter::set_catalog(id, Some(cat), None, cx));
    set_expanded(vcx, profile_key(id), true);
    let main = namespace_key(id, &NsKey::schema(["main"]));
    put_cursor(vcx, main);
    let tabs = tab_count_now(vcx);
    assert!(run(vcx, "console.new_for_selection"));
    wait_until(vcx, "connected", |vcx| connected(vcx, "lite"));
    assert_eq!(tab_count_now(vcx), tabs + 1);
    settle(vcx, ms(50));
    assert_eq!(
        vcx.cx.read(hacivat_app::console::context::queued_switches),
        0
    );
    assert!(
        !fakes[0]
            .executed()
            .iter()
            .any(|q| q.starts_with("USE") || q.starts_with("SET search_path")),
        "{:?}",
        fakes[0].executed()
    );
    put_cursor(vcx, profile_key(id));
    assert!(run(vcx, "explorer.locate_active"));
    wait_until(vcx, "main", |vcx| cursor(vcx) == Some(main));
    stop_core_runtime_test(cx);
}

/// m13: the New menu from the palette opens under the `+▾` when the explorer shows, else
/// below the title bar; never at the window's corner.
#[gpui::test]
fn the_new_menu_from_the_palette_never_opens_at_the_corner(cx: &mut TestAppContext) {
    let vcx = with_profiles(cx, &["a"]);
    redraw_full(vcx);
    let new = vcx
        .debug_bounds("button-explorer-tb-new")
        .expect("New is drawn");
    assert!(run(vcx, "connection.new_menu"));
    redraw_full(vcx);
    let menu = vcx.debug_bounds("popup-menu").expect("the menu");
    assert!(menu.top() >= new.bottom(), "{menu:?} under {new:?}");
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(run(vcx, "workspace.toggle_explorer"));
    redraw_full(vcx);
    assert!(run(vcx, "connection.new_menu"));
    redraw_full(vcx);
    let menu = vcx.debug_bounds("popup-menu").expect("the menu");
    assert!(menu.top() > gpui::px(20.0), "{menu:?}");
}

/// m15: a queued schema switch whose connect is cancelled is dropped (a later connect never
/// switches that console by surprise).
#[gpui::test]
fn a_cancelled_connect_drops_the_queued_switch(cx: &mut TestAppContext) {
    use support::catalogs::{catalog, schema, table};
    let vcx = shell_with_fake(
        cx,
        "en",
        answers_probe(FakeDriver::new(DbmsKind::Postgres)).gated(),
    );
    let id = add_profile(vcx, pg_profile("a"));
    let cat = catalog(
        DbmsKind::Postgres,
        vec![schema(
            DbmsKind::Postgres,
            &["app", "audit"],
            false,
            vec![table("log", Some(16_400), &[("id", "bigint")])],
        )],
    );
    vcx.cx
        .update(|cx| adapter::set_catalog(id, Some(cat), None, cx));
    set_expanded(vcx, profile_key(id), true);
    set_expanded(vcx, database_key(id, "app"), true);
    put_cursor(vcx, namespace_key(id, &audit()));
    assert!(run(vcx, "console.new_for_selection"));
    vcx.run_until_parked();
    assert!(matches!(live(vcx, "a"), LiveState::Connecting(_)));
    assert_eq!(
        vcx.cx.read(hacivat_app::console::context::queued_switches),
        1
    );
    vcx.cx.update(|cx| ConnectionsModel::cancel_connect(cx, id));
    vcx.run_until_parked();
    assert_eq!(
        vcx.cx.read(hacivat_app::console::context::queued_switches),
        0
    );
    fake(vcx).release();
    stop_core_runtime_test(cx);
}

// ## xtb-logos (PO ruling R-EX-10)
/// `engine_icon` is the one engine → logo table: a logo names its own product only, so the
/// PostgreSQL and MySQL families' other products and every engine without a logo keep the
/// neutral database glyph.
#[test]
fn only_the_four_engines_get_their_logo() {
    use hacivat_app::connections::capsule::engine_icon;
    use hacivat_ui::icon::IconName;
    assert_eq!(engine_icon(DbmsKind::Postgres), IconName::EnginePostgres);
    assert_eq!(engine_icon(DbmsKind::MySql), IconName::EngineMySql);
    assert_eq!(engine_icon(DbmsKind::MariaDb), IconName::EngineMariaDb);
    assert_eq!(engine_icon(DbmsKind::Sqlite), IconName::EngineSqlite);
    for other in [
        DbmsKind::Redshift,
        DbmsKind::Cockroach,
        DbmsKind::Yugabyte,
        DbmsKind::Timescale,
        DbmsKind::TiDb,
    ] {
        assert_eq!(engine_icon(other), IconName::Database, "{other:?}");
    }
}
