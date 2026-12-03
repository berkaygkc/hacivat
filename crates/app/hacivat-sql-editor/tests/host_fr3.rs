//! ## m5-t36-fr3: the second re-review's fixes. The catalog watcher keeps refreshing after a
//! switch to a younger catalog (the reviewer's probe); an `Open` that always panics resets the
//! host at most once per editor version; a lost file is opened again by its next read; the
//! viewport-only tier asks again when the viewport moves, lands through the listener, and
//! parks when the editor is idle.

mod support;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::TestAppContext;
use hacivat_sql_editor::{
    AnalysisHost, CatalogSource, ConnectionBinding, Readers, SqlLanguageService,
};
use hacivat_ui_editor::{DocContext, DocId, LanguageService, Tier};
use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use support::lang::{
    LDoc, my_catalog, name_diagnostics, pass_fake, private_host, put_ns, wait_until,
    word_diagnostics,
};
use support::pg;

fn mysql() -> (DialectCtx, ClientFlavor) {
    (
        DialectCtx::new(DialectId::MySql, None),
        ClientFlavor::MySqlCli,
    )
}

fn live(catalog: &Arc<hacivat_meta::snapshot::Catalog>) -> ConnectionBinding {
    ConnectionBinding {
        profile: Arc::from("p"),
        source: CatalogSource::Live {
            catalog: catalog.clone(),
            hooks: None,
            search_path: None,
        },
        session: None,
    }
}

fn bound(cx: &mut TestAppContext, text: &str, binding: ConnectionBinding) -> LDoc {
    let svc = SqlLanguageService::with_host(private_host());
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

/// The reviewer's control: a fresh binding refreshes on a publish.
#[gpui::test]
fn a_publish_refreshes_a_fresh_binding(cx: &mut TestAppContext) {
    let (b, pb) = my_catalog(&[("app", &[])], &[]);
    let d = bound(cx, "SELECT * FROM app.t", live(&b));
    d.wait_diags(cx, "not found", |x| {
        !x.is_empty() && codes(x) != ["name.found"]
    });
    pass_fake(cx, 300);
    pb.publish(put_ns("app", &["t"])).expect("published");
    d.wait_diags(cx, "found after the publish", |x| {
        codes(x) == ["name.found"]
    });
}

/// The reviewer's probe: after switching from a catalog at a high generation to one at a low
/// one, the new catalog's publishes refresh the diagnostics (generations are per catalog).
#[gpui::test]
fn a_switch_to_a_younger_catalog_keeps_refreshing(cx: &mut TestAppContext) {
    let (a, pa) = my_catalog(&[("app", &[])], &[]);
    for _ in 0..40 {
        pa.publish(put_ns("app", &[])).expect("published");
    }
    let d = bound(cx, "SELECT * FROM app.t", live(&a));
    d.wait_diags(cx, "not found on A", |x| {
        !x.is_empty() && codes(x) != ["name.found"]
    });
    pass_fake(cx, 300);
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    pass_fake(cx, 300);
    let (b, pb) = my_catalog(&[("app", &[])], &[]);
    cx.update(|cx| d.svc.set_connection(d.doc, Some(live(&b)), cx));
    pass_fake(cx, 300);
    assert_ne!(codes(&d.diags()), ["name.found"]);
    pb.publish(put_ns("app", &["t"])).expect("published");
    // No refresh by hand: the watcher asks again.
    d.wait_diags(cx, "B's publish refreshed", |x| codes(x) == ["name.found"]);
}

/// An `Open` that always panics resets the host at most once per editor version, never while
/// idle; the other consoles keep and update their diagnostics.
#[gpui::test]
fn an_open_that_always_panics_resets_once_per_version(cx: &mut TestAppContext) {
    hacivat_sql_editor::install_quiet_panic_hook();
    let host = Arc::new(AnalysisHost::new(2));
    host.panic_on_open(Some("PANIC_ON_OPEN"));
    let mut good = LDoc::open(cx, &host, "SELECT bad FROM t;", pg());
    good.svc.set_readers(Readers {
        diagnostics: word_diagnostics,
        ..Readers::default()
    });
    cx.update(|cx| good.svc.refresh(good.doc, cx));
    good.wait_diags(cx, "good shown", |x| x.len() == 1);
    let mut bad = LDoc::open(cx, &host, "SELECT 1; -- PANIC_ON_OPEN", pg());
    bad.svc.set_readers(Readers {
        diagnostics: word_diagnostics,
        ..Readers::default()
    });
    wait_until(cx, "the first reset", || host.resets() >= 1);
    pass_fake(cx, 500);
    let edits = 5;
    for _ in 0..edits {
        bad.edit(cx, 0..0, " ");
        pass_fake(cx, 300);
    }
    pass_fake(cx, 1_000);
    let resets = host.resets();
    // The first open plus one per edited version, at most.
    assert!(
        resets <= 1 + edits,
        "{resets} resets for {} versions",
        1 + edits
    );
    pass_fake(cx, 2_000);
    assert_eq!(host.resets(), resets, "no reset while idle");
    assert_eq!(host.open_files(), 1, "the good console stays open");
    good.edit(cx, 0..0, "SELECT bad;\n");
    good.wait_diags(cx, "the good console's new diagnostics", |x| x.len() == 2);
}

/// A file the host lost (as a reset would lose it) is opened again by its next read, with the
/// editor's newest text, and the read lands.
#[gpui::test]
fn a_lost_file_is_opened_again_and_its_read_lands(cx: &mut TestAppContext) {
    let host = Arc::new(AnalysisHost::new(2));
    let mut d = LDoc::open(cx, &host, "SELECT bad FROM t;", pg());
    d.svc.set_readers(Readers {
        diagnostics: word_diagnostics,
        ..Readers::default()
    });
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    d.wait_diags(cx, "shown", |x| x.len() == 1);
    host.forget_file(d.svc.host_file(d.doc).expect("open"));
    wait_until(cx, "forgotten", || host.open_files() == 0);
    // The edit's text reaches no file; the next read answers `NotOpen` and the service opens
    // the file again with the newest text.
    d.edit(cx, 0..0, "SELECT bad;\n");
    d.wait_diags(cx, "the new text's diagnostics", |x| x.len() == 2);
    assert_eq!(host.open_files(), 1);
}

/// In sema's viewport-only tier the diagnostics follow the viewport: a move asks again and
/// the landing calls the listener; without `statements()` for 2 s the watch parks, and the
/// next call wakes it.
#[gpui::test]
fn the_viewport_tier_follows_the_viewport(cx: &mut TestAppContext) {
    let host = Arc::new(AnalysisHost::new(2));
    let text: String = (0..200).map(|i| format!("SELECT bad{i:03};\n")).collect();
    let d = LDoc::open(cx, &host, &text, pg());
    d.svc.set_readers(Readers {
        diagnostics: word_diagnostics,
        ..Readers::default()
    });
    let landed = Rc::new(Cell::new(0));
    let l = landed.clone();
    d.svc
        .on_diagnostics(d.doc, Rc::new(move |_| l.set(l.get() + 1)));
    let reduced = DocContext {
        connected: true,
        tier: Tier::Reduced,
    };
    cx.update(|cx| d.svc.set_context(d.doc, reduced, cx));
    wait_until(cx, "the watch runs", || d.svc.viewport_watch(d.doc).0);
    let line = "SELECT bad000;\n".len();
    let v = d.version();
    for (n, first) in [(0usize, 0usize), (1, 100), (2, 150)] {
        let before = landed.get();
        let range = first * line..(first + 3) * line;
        let _ = d.svc.statements(d.doc, v, range.clone());
        wait_until(cx, "the viewport's diagnostics", || {
            let got = d.diags();
            got.len() == 3 && got.iter().all(|(r, _)| range.contains(&r.start))
        });
        assert!(landed.get() > before, "move {n}: the listener was called");
        if n == 1 {
            // Idle: no `statements()` for 2 s parks the watch.
            pass_fake(cx, 2_200);
            assert_eq!(d.svc.viewport_watch(d.doc), (true, true), "parked");
        }
    }
    assert_eq!(
        d.svc.viewport_watch(d.doc),
        (true, false),
        "woken by the last call"
    );
}

/// ## m5-t36-fr4 (the reviewer's probe): both stages meet a lost file at once; the first
/// re-opens it, the second finds it already re-opened for this version and is asked again
/// too, so both stages land for the new text.
#[gpui::test]
fn both_stages_land_after_a_lost_file(cx: &mut TestAppContext) {
    let host = Arc::new(AnalysisHost::new(2));
    let mut d = LDoc::open(cx, &host, "SELECT bad oops FROM t;", pg());
    d.svc.set_readers(Readers {
        diagnostics: word_diagnostics,
        ..Readers::default()
    });
    let count = |d: &LDoc, code: &str| d.diags().iter().filter(|(_, c)| c == code).count();
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    wait_until(cx, "shown", || {
        count(&d, "fake.bad") == 1 && count(&d, "fake.oops") == 1
    });
    host.forget_file(d.svc.host_file(d.doc).expect("open"));
    wait_until(cx, "forgotten", || host.open_files() == 0);
    d.edit(cx, 0..0, "SELECT bad oops;\n");
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    wait_until(cx, "both stages landed", || {
        count(&d, "fake.bad") == 2 && count(&d, "fake.oops") == 2
    });
    assert_eq!(host.open_files(), 1, "re-opened once");
}
