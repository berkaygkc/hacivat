//! ## m5-t36: the versioned, cancellable language service (UI-EDIT-15 steps 3-7, cases 1-3;
//! UI-EDIT-16 step 6; D-055; R-M5-15): results are applied at their version or mapped through
//! the edits since, completion answers follow the prefix rule, the resolve mode follows the
//! document's origin, usage is recorded only where the app allows it, and the M3 band is the
//! same with the host running.

mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::TestAppContext;
use hacivat_sql_editor::{
    CatalogSource, ConnectionBinding, DocOrigin, Readers, SqlLanguageService, UsageEntry,
    UsageScore, UsageSink, preview_of,
};
use hacivat_ui_editor::{DocId, ExecAction, LanguageService, RequestId};
use sql_ide::Trigger;
use support::lang::{
    LDoc, ident_completion, pass_fake, private_host, replies, span, wait_until, word_diagnostics,
};
use support::{caret, pg};

/// A document whose fake reader reports every `bad` word (semantic) and `oops` word (parse).
fn worded(cx: &mut TestAppContext, text: &str) -> LDoc {
    let host = private_host();
    let d = LDoc::open(cx, &host, text, pg());
    d.svc.set_readers(Readers {
        completion: ident_completion,
        diagnostics: word_diagnostics,
        ..Readers::default()
    });
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    d
}

/// UI-EDIT-15 case 1: a result computed for an older version is mapped through the edits since
/// and applied (positions shifted), with no new result landing meanwhile.
#[gpui::test]
fn semantic_result_is_mapped_through_later_edits(cx: &mut TestAppContext) {
    let text = "SELECT bad FROM t;\nSELECT oops FROM u WHERE bad2 = 1;";
    let mut d = worded(cx, text);
    let at0 = d.wait_diags(cx, "both stages", |d| d.len() == 3);
    let v0 = d.version();
    // From here no pass lands: the edits are mapped.
    d.host.hold_readers(true);
    d.edit(cx, 0..0, "-- x\n");
    d.edit(cx, 0..0, "  ");
    pass_fake(cx, 400);
    let v2 = d.version();
    assert_eq!(v2, v0 + 2);
    let mapped = d.diags();
    let shifted: Vec<_> = at0
        .iter()
        .map(|(r, c)| (r.start + 7..r.end + 7, c.clone()))
        .collect();
    assert_eq!(
        mapped, shifted,
        "every item shifted by the 7 bytes typed above"
    );
    for (r, _) in &mapped {
        let t = d.text();
        assert!(
            ["bad", "oops"].iter().any(|w| t[r.clone()].starts_with(w)),
            "{r:?}"
        );
    }
    d.host.hold_readers(false);
}

/// UI-EDIT-15 case 2: an edit inside an item's range drops that item only; the others are
/// mapped.
#[gpui::test]
fn token_edited_inside_drops_that_item_only(cx: &mut TestAppContext) {
    let text = "SELECT bad FROM t;\nSELECT oops FROM u WHERE bad2 = 1;";
    let mut d = worded(cx, text);
    let at0 = d.wait_diags(cx, "both stages", |d| d.len() == 3);
    d.host.hold_readers(true);
    // Inside the first `bad` (between `b` and `ad`).
    let inside = text.find("bad").unwrap() + 1;
    d.edit(cx, inside..inside, "x");
    pass_fake(cx, 50);
    let mapped = d.diags();
    let expect: Vec<_> = at0[1..]
        .iter()
        .map(|(r, c)| (r.start + 1..r.end + 1, c.clone()))
        .collect();
    assert_eq!(
        mapped, expect,
        "the edited item is dropped, the others shift"
    );
    d.host.hold_readers(false);
}

/// UI-EDIT-16 step 6 / UI-EDIT-15 case 3: a completion answer computed for an older version is
/// applied only when the edits since typed identifier characters at the end of its replace
/// range; after any other edit it is dropped (the reply is never called with it).
#[gpui::test]
fn older_completion_is_dropped_after_a_non_prefix_edit(cx: &mut TestAppContext) {
    let text = "SELECT * FROM us";
    // A non-prefix edit (`,` typed): dropped.
    let mut d = worded(cx, text);
    d.wait_diags(cx, "settled", |_| true);
    let got = replies();
    let g = got.clone();
    let v0 = d.version();
    let id = cx.update(|cx| {
        d.svc.complete(
            d.doc,
            v0,
            text.len(),
            Trigger::Typing,
            Box::new(move |a, _| g.borrow_mut().push(a)),
            cx,
        )
    });
    assert_ne!(id, RequestId::NONE);
    // The answer is computed for v0 (real time) before the editor looks (fake time).
    std::thread::sleep(Duration::from_millis(300));
    d.edit(cx, text.len()..text.len(), ",");
    pass_fake(cx, 100);
    assert!(
        got.borrow().iter().all(|a| a.version != v0),
        "the v0 answer never reaches the editor: {:?}",
        got.borrow()
    );
    assert!(got.borrow().is_empty(), "dropped, not answered");

    // Identifier characters typed at the end: mapped to the editor's version.
    let mut d = worded(cx, text);
    d.wait_diags(cx, "settled", |_| true);
    let got = replies();
    let g = got.clone();
    let v0 = d.version();
    cx.update(|cx| {
        d.svc.complete(
            d.doc,
            v0,
            text.len(),
            Trigger::Typing,
            Box::new(move |a, _| g.borrow_mut().push(a)),
            cx,
        )
    });
    std::thread::sleep(Duration::from_millis(300));
    d.edit(cx, text.len()..text.len(), "e");
    d.edit(cx, text.len() + 1..text.len() + 1, "r");
    wait_until(cx, "the mapped answer", || !got.borrow().is_empty());
    let a = got.borrow()[0].clone();
    assert_eq!(a.version, d.version());
    assert_eq!(
        span(a.list.replace_range),
        14..18,
        "`user` is the prefix now"
    );
    assert_eq!(a.list.items.len(), 1);
}

/// A newer request of the same kind cancels the older; `cancel` drops a reply; completion
/// gives up after 2 s with "timed out".
#[gpui::test]
fn requests_are_cancelled_and_time_out(cx: &mut TestAppContext) {
    let text = "SELECT * FROM us";
    let d = worded(cx, text);
    d.wait_diags(cx, "settled", |_| true);
    d.host.hold_readers(true);
    let first = replies();
    let second = replies();
    let v = d.version();
    let (f, s) = (first.clone(), second.clone());
    let a = cx.update(|cx| {
        d.svc.complete(
            d.doc,
            v,
            16,
            Trigger::Invoked,
            Box::new(move |x, _| f.borrow_mut().push(x)),
            cx,
        )
    });
    let b = cx.update(|cx| {
        d.svc.complete(
            d.doc,
            v,
            16,
            Trigger::Invoked,
            Box::new(move |x, _| s.borrow_mut().push(x)),
            cx,
        )
    });
    assert!(b > a, "ids grow");
    pass_fake(cx, 2_100);
    assert!(first.borrow().is_empty(), "the older request never replies");
    let late = second.borrow().clone();
    assert_eq!(late.len(), 1);
    assert!(
        late[0].timed_out && late[0].list.items.is_empty(),
        "{late:?}"
    );
    d.host.hold_readers(false);
    // `cancel` drops the reply of a request in flight.
    let third = replies();
    let t = third.clone();
    let c = cx.update(|cx| {
        d.svc.complete(
            d.doc,
            v,
            16,
            Trigger::Invoked,
            Box::new(move |x, _| t.borrow_mut().push(x)),
            cx,
        )
    });
    d.svc.cancel(d.doc, c);
    pass_fake(cx, 200);
    assert!(
        third.borrow().is_empty(),
        "a cancelled request never replies"
    );
    // A closed document is never read.
    d.svc.close(d.doc);
    let none = cx.update(|cx| {
        d.svc.complete(
            d.doc,
            v,
            16,
            Trigger::Invoked,
            Box::new(|_, _| unreachable!()),
            cx,
        )
    });
    assert_eq!(none, RequestId::NONE);
}

/// D-055: a console resolves in Playground, a library file in Script (the status names the
/// mode); the mode reaches the analysis (a table made above is known only in Script).
#[gpui::test]
fn console_defaults_to_playground_file_to_script(cx: &mut TestAppContext) {
    let host = private_host();
    let text = "CREATE TABLE z (a int);\nSELECT a FROM z;";
    let open = |cx: &mut TestAppContext, doc: DocId, origin: Option<DocOrigin>| {
        let svc = SqlLanguageService::with_host(host.clone());
        svc.set_readers(Readers {
            diagnostics: support::lang::name_diagnostics,
            ..Readers::default()
        });
        let s = svc.clone();
        let d = LDoc::open_on(cx, svc, doc, text, pg(), move |cx| {
            let seed = support::lang::seed_view();
            let binding = ConnectionBinding {
                profile: Arc::from("p"),
                session: Some(sql_resolve::PinnedSession {
                    search_path: seed.search_path(),
                    database: Some(Arc::from("postgres")),
                }),
                source: CatalogSource::Fixed(seed),
            };
            s.set_connection(doc, Some(binding), cx);
        });
        if let Some(o) = origin {
            cx.update(|cx| d.svc.set_origin(doc, o, cx));
            cx.update(|cx| d.svc.refresh(doc, cx));
        }
        d
    };
    let console = open(cx, DocId(1), Some(DocOrigin::Console));
    let file = open(
        cx,
        DocId(2),
        Some(DocOrigin::LibraryFile {
            library: hacivat_scripts::LibraryId::new(),
            rel: hacivat_scripts::RelPath::parse("q/a.sql").expect("a path"),
        }),
    );
    let untold = open(cx, DocId(3), None);
    let mode = |d: &LDoc| d.svc.status(d.doc).mode;
    assert_eq!(mode(&console), Some("hv-status-resolve-playground"));
    assert_eq!(mode(&untold), Some("hv-status-resolve-playground"));
    assert_eq!(mode(&file), Some("hv-status-resolve-script"));
    // The table made above: known in Script, never in Playground.
    let z = |d: &LDoc| {
        d.diags()
            .into_iter()
            .filter(|(r, _)| d.text()[r.clone()] == *"z" && r.start > 20)
            .map(|(_, c)| c)
            .collect::<Vec<_>>()
    };
    let in_file = file.wait_diags(cx, "the script's names", |d| d.len() >= 2);
    assert!(!in_file.is_empty());
    console.wait_diags(cx, "the console's names", |d| d.len() >= 2);
    assert_eq!(z(&file), ["name.found"], "Script folds the CREATE above");
    assert_ne!(z(&console), ["name.found"], "Playground does not");
    // The status-bar toggle overrides it.
    cx.update(|cx| {
        console
            .svc
            .set_resolve_mode(console.doc, Some(sql_resolve::ResolveMode::Script), cx)
    });
    assert_eq!(mode(&console), Some("hv-status-resolve-script"));
    console.wait_diags(cx, "found once in Script", |_| {
        z(&console) == ["name.found"]
    });
}

/// R-M5-15, D-061: an accepted item is counted only where the app allowed recording (history
/// on, not a private console), under the bound profile; never without a connection.
#[gpui::test]
fn private_console_records_no_usage(cx: &mut TestAppContext) {
    #[derive(Default)]
    struct Sink(RefCell<Vec<UsageEntry>>);
    impl UsageSink for Sink {
        fn record(&self, entry: UsageEntry) {
            self.0.borrow_mut().push(entry);
        }
        fn top(&self, profile: &str, _: usize) -> Vec<UsageScore> {
            self.0
                .borrow()
                .iter()
                .filter(|e| &*e.profile == profile)
                .map(|e| UsageScore {
                    kind: e.kind,
                    name: e.name.clone(),
                    score: 1.0,
                })
                .collect()
        }
        fn clear(&self, _: Option<&str>) {}
    }
    let host = private_host();
    let d = LDoc::open(cx, &host, "SELECT * FROM users", pg());
    let sink = Rc::new(Sink::default());
    d.svc.set_usage_sink(sink.clone());
    let kind = hacivat_ui_editor::ItemKind::Record;
    // No connection: nothing.
    d.svc.set_usage_recording(d.doc, true);
    d.svc.record_accepted(d.doc, kind, "users");
    assert!(sink.0.borrow().is_empty(), "no profile, nothing counted");
    let binding = ConnectionBinding {
        profile: Arc::from("orders-dev"),
        source: CatalogSource::Fixed(Arc::new(sql_catalog::EmptyCatalog::new(
            sql_ident::key::IdentCtx::new(sql_ident::key::DialectId::Postgres),
        ))),
        session: None,
    };
    cx.update(|cx| d.svc.set_connection(d.doc, Some(binding), cx));
    // A private console (or history off): the app turns recording off.
    d.svc.set_usage_recording(d.doc, false);
    d.svc.record_accepted(d.doc, kind, "users");
    assert!(
        sink.0.borrow().is_empty(),
        "a private console counts nothing"
    );
    assert!(d.svc.usage_top(d.doc, 10).is_empty());
    // Allowed: counted under the profile, name byte-exact.
    d.svc.set_usage_recording(d.doc, true);
    d.svc.record_accepted(d.doc, kind, "İşlem");
    assert_eq!(sink.0.borrow().len(), 1);
    assert_eq!(&*sink.0.borrow()[0].profile, "orders-dev");
    assert_eq!(&*sink.0.borrow()[0].name, "İşlem");
    assert_eq!(d.svc.usage_top(d.doc, 10).len(), 1);
}

/// The M3 band with the host running: the Run preview equals a fresh analysis' at every caret,
/// and landing diagnostics never asks the band again (the editor's notifier is not called).
#[gpui::test]
fn m3_preview_truth_and_d011_unchanged(cx: &mut TestAppContext) {
    let text = "SELECT bad FROM t;\nSELECT oops;\nUPDATE t SET a = 1 WHERE bad = 2;";
    let d = worded(cx, text);
    let notified = Rc::new(std::cell::Cell::new(0));
    let n = notified.clone();
    d.svc.on_update(d.doc, Rc::new(move |_| n.set(n.get() + 1)));
    d.wait_diags(cx, "both stages", |d| d.len() == 3);
    let before = notified.get();
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    d.wait_diags(cx, "again", |d| d.len() == 3);
    pass_fake(cx, 200);
    assert_eq!(notified.get(), before, "diagnostics never notify the band");
    let v = d.version();
    let snap = d.svc.doc_snapshot(d.doc, v).expect("Run's snapshot");
    for at in 0..=text.len() {
        let ours = d
            .svc
            .exec_preview(d.doc, v, &caret(at), ExecAction::Execute1);
        let fresh = preview_of(&snap, &caret(at), ExecAction::Execute1, true, None);
        assert_eq!(ours, Some(fresh), "caret {at}");
    }
}

// ## m5-t41-fr2
/// An origin changed in place (a console saved into a library) moves the mode `status()`
/// answers, and the status listener is told (deferred), so the status bar's label follows; the
/// same origin again tells nothing.
#[gpui::test]
fn an_origin_change_tells_the_status_listener(cx: &mut TestAppContext) {
    let host = private_host();
    let svc = SqlLanguageService::with_host(host);
    let doc = DocId(11);
    let s = svc.clone();
    let d = LDoc::open_on(cx, svc, doc, "SELECT 1", pg(), move |cx| {
        s.set_origin(doc, DocOrigin::Console, cx)
    });
    assert_eq!(d.svc.status(doc).mode, Some("hv-status-resolve-playground"));
    let told = Rc::new(std::cell::Cell::new(0u32));
    let t = told.clone();
    d.svc.on_status(doc, Rc::new(move |_| t.set(t.get() + 1)));
    let file = DocOrigin::LibraryFile {
        library: hacivat_scripts::LibraryId::new(),
        rel: hacivat_scripts::RelPath::parse("q/a.sql").expect("a path"),
    };
    cx.update(|cx| {
        d.svc.set_origin(doc, file.clone(), cx);
        assert_eq!(told.get(), 0, "told later, never inside the call");
    });
    cx.run_until_parked();
    assert_eq!(told.get(), 1);
    assert_eq!(d.svc.status(doc).mode, Some("hv-status-resolve-script"));
    cx.update(|cx| d.svc.set_origin(doc, file, cx));
    cx.run_until_parked();
    assert_eq!(told.get(), 1, "an unchanged origin tells nothing");
}
