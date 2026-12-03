//! ## m5-t36: the catalog bridge (M4-1, A-10, A-22): a bound connection's `Catalog::subscribe()`
//! writes `CatalogSnapshot` on `Published` and `NamespaceReplaced`, cancelling readers in
//! flight, which the host issues again; `PendingConfirmation` writes nothing; a lagged
//! subscription re-reads `current()`; an unloaded schema is `Unknown` and enqueues one load
//! through the engine's hooks; a connection switch refreshes within 200 ms.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::TestAppContext;
use hacivat_meta::ids::NsKey;
use hacivat_meta::view::LookupHooks;
use hacivat_sql_editor::{CatalogSource, ConnectionBinding, Readers, SqlLanguageService};
use hacivat_ui_editor::DocId;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use support::lang::{LDoc, my_catalog, name_diagnostics, pass_fake, private_host, put_ns};

fn mysql() -> (DialectCtx, ClientFlavor) {
    (
        DialectCtx::new(DialectId::MySql, None),
        ClientFlavor::MySqlCli,
    )
}

fn live(
    catalog: &Arc<hacivat_meta::snapshot::Catalog>,
    hooks: Option<Arc<LookupHooks>>,
) -> ConnectionBinding {
    ConnectionBinding {
        profile: Arc::from("orders-dev"),
        source: CatalogSource::Live {
            catalog: catalog.clone(),
            hooks,
            search_path: None,
        },
        session: None,
    }
}

/// A document bound to `binding`, its names reported by the fake reader.
fn bound(cx: &mut TestAppContext, text: &str, binding: ConnectionBinding) -> LDoc {
    let host = private_host();
    let svc = SqlLanguageService::with_host(host);
    svc.set_readers(Readers {
        diagnostics: name_diagnostics,
        ..Readers::default()
    });
    let s = svc.clone();
    LDoc::open_on(cx, svc, DocId(7), text, mysql(), move |cx| {
        s.set_connection(DocId(7), Some(binding), cx)
    })
}

fn codes(d: &[(std::ops::Range<usize>, String)]) -> Vec<String> {
    d.iter().map(|(_, c)| c.clone()).collect()
}

#[gpui::test]
fn catalog_publish_cancels_and_recomputes(cx: &mut TestAppContext) {
    let (catalog, publisher) = my_catalog(&[("app", &[])], &[]);
    let d = bound(cx, "SELECT * FROM app.t", live(&catalog, None));
    let before = d.wait_diags(cx, "the name is not found", |d| !d.is_empty());
    assert_ne!(codes(&before), vec!["name.found"], "{before:?}");
    // A pass in flight holds its snapshot (held at its start); the publish's write cancels it.
    d.host.hold_readers(true);
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    pass_fake(cx, 10);
    let (_, retries) = d.host.reads();
    publisher.publish(put_ns("app", &["t"])).expect("published");
    // The host drains the bridge within its poll and waits on the held reader to write.
    std::thread::sleep(std::time::Duration::from_millis(300));
    d.host.hold_readers(false);
    let after = d.wait_diags(cx, "the name is found", |d| codes(d) == ["name.found"]);
    assert_eq!(codes(&after), ["name.found"]);
    assert!(
        d.host.reads().1 > retries,
        "the cancelled pass was issued again"
    );
}

#[gpui::test]
fn pending_confirmation_writes_nothing(cx: &mut TestAppContext) {
    let (catalog, publisher) = my_catalog(&[("app", &["t"])], &[]);
    let d = bound(cx, "SELECT * FROM app.t", live(&catalog, None));
    d.wait_diags(cx, "found", |d| codes(d) == ["name.found"]);
    let writes = d.svc.catalog_writes(d.doc).expect("bound");
    let revisions = d.host.writes();
    publisher.announce_pending_confirmation(NsKey::schema(["app"]), 3);
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    pass_fake(cx, 300);
    assert_eq!(
        d.svc.catalog_writes(d.doc),
        Some(writes),
        "no snapshot written"
    );
    assert_eq!(d.host.writes(), revisions, "no input written");
}

#[gpui::test]
fn lagged_subscription_rereads_the_current_snapshot(cx: &mut TestAppContext) {
    let (catalog, publisher) = my_catalog(&[("app", &[])], &[]);
    let d = bound(cx, "SELECT * FROM app.t", live(&catalog, None));
    d.wait_diags(cx, "the first pass", |d| !d.is_empty());
    // More publishes than the channel holds (64) before the bridge looks: it lags.
    for i in 0..200 {
        let tables: &[&str] = if i == 199 { &["t"] } else { &[] };
        publisher.publish(put_ns("app", tables)).expect("published");
    }
    let newest = catalog.current().generation;
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    support::lang::wait_until(cx, "the newest generation is written", || {
        d.svc.catalog_generation(d.doc) == Some(newest)
    });
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    d.wait_diags(cx, "found in the newest", |d| codes(d) == ["name.found"]);
}

#[gpui::test]
fn unloaded_schema_is_unknown_and_enqueues_one_load(cx: &mut TestAppContext) {
    let (catalog, _publisher) = my_catalog(&[("app", &["t"])], &["sales"]);
    let loads = Arc::new(AtomicUsize::new(0));
    let asked = Arc::new(std::sync::Mutex::new(Vec::<NsKey>::new()));
    let (l, a) = (loads.clone(), asked.clone());
    let hooks = Arc::new(LookupHooks::new(
        move |ns: &NsKey| {
            l.fetch_add(1, Ordering::SeqCst);
            a.lock().unwrap().push(ns.clone());
        },
        |_, _| {},
    ));
    let d = bound(
        cx,
        "SELECT * FROM sales.orders; SELECT * FROM sales.items; SELECT * FROM app.t",
        live(&catalog, Some(hooks)),
    );
    let got = d.wait_diags(cx, "every name answered", |d| d.len() == 3);
    assert_eq!(
        codes(&got),
        ["name.unknown", "name.unknown", "name.found"],
        "an unloaded schema is never Missing"
    );
    // More passes over the same generation enqueue nothing more.
    for _ in 0..3 {
        cx.update(|cx| d.svc.refresh(d.doc, cx));
        pass_fake(cx, 50);
    }
    assert_eq!(
        loads.load(Ordering::SeqCst),
        1,
        "{:?}",
        asked.lock().unwrap()
    );
    assert_eq!(asked.lock().unwrap()[0], NsKey::schema(["sales"]));
}

/// UI-EDIT-15 case 4: switching the connection asks the diagnostics again at once; they land
/// within 200 ms (of the editor's clock).
#[gpui::test]
fn connection_switch_refreshes_within_200ms(cx: &mut TestAppContext) {
    let (with_t, _p1) = my_catalog(&[("app", &["t"])], &[]);
    let (without_t, _p2) = my_catalog(&[("app", &["u"])], &[]);
    let d = bound(cx, "SELECT * FROM app.t", live(&with_t, None));
    d.wait_diags(cx, "found on the first connection", |d| {
        codes(d) == ["name.found"]
    });
    cx.update(|cx| {
        d.svc
            .set_connection(d.doc, Some(live(&without_t, None)), cx)
    });
    let mut waited = 0;
    while codes(&d.diags()) == ["name.found"] {
        assert!(waited < 200, "not refreshed within 200 ms: {:?}", d.diags());
        pass_fake(cx, 2);
        waited += 2;
    }
    assert_ne!(codes(&d.diags()), ["name.found"]);
}
