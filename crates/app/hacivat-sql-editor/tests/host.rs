//! ## m5-t36: the analysis host (UI-EDIT-15; R-M5-5, R-M5-25, R-M5-82): readers run as jobs on
//! the parse pool (never on the UI thread or a GPUI executor thread), a panicking reader yields
//! an empty result and the editor goes on, deep nesting through the real request path does not
//! overflow, and a whole-file pass runs in chunks with sweeps between them.

mod support;

use std::time::Duration;

use gpui::TestAppContext;
use hacivat_sql_editor::Readers;
use hacivat_ui_editor::{ExecAction, LanguageService};
use sql_ide::Trigger;
use support::lang::{
    LDoc, ident_completion, panicking_completion, panicking_diagnostics, panicking_hover,
    parsing_hover, private_host, replies, resolving_completion, sema_diagnostics, wait_until,
    word_diagnostics,
};
use support::{caret, pg};

/// Asks a completion, a hover and lets both diagnostics stages run at the editor's version.
fn ask_everything(cx: &mut TestAppContext, d: &LDoc, offset: usize) -> (bool, bool) {
    // ## m5-t36-fr1 (I2): counted before anything is sent (a fast pool may finish first).
    let reads = d.host.reads().0;
    let completed = replies();
    let c = completed.clone();
    let v = d.version();
    let id = cx.update(|cx| {
        d.svc.complete(
            d.doc,
            v,
            offset,
            Trigger::Invoked,
            Box::new(move |a, _| c.borrow_mut().push(a)),
            cx,
        )
    });
    assert_ne!(
        id,
        hacivat_ui_editor::RequestId::NONE,
        "an open document is read"
    );
    let hovered = replies();
    let h = hovered.clone();
    cx.update(|cx| {
        d.svc.hover_info(
            d.doc,
            v,
            offset,
            Box::new(move |a, _| h.borrow_mut().push(a)),
            cx,
        )
    });
    // The semantic stage runs 150 ms after the last edit; a hover answering nothing never
    // replies, so the wait is on the completion and on the pool's reads.
    wait_until(cx, "the completion and the passes", || {
        !completed.borrow().is_empty() && d.host.reads().0 >= reads + 2
    });
    support::lang::pass_fake(cx, 200);
    (!completed.borrow().is_empty(), !hovered.borrow().is_empty())
}

#[gpui::test]
fn readers_run_on_the_parse_pool(cx: &mut TestAppContext) {
    let host = private_host();
    host.probe_readers(true);
    let d = LDoc::open(cx, &host, "SELECT a FROM t;\nSELECT b FROM u;", pg());
    d.svc.set_readers(Readers {
        completion: resolving_completion,
        hover: parsing_hover,
        diagnostics: sema_diagnostics,
    });
    ask_everything(cx, &d, 8);
    let probes = host.reader_probes();
    for entry in ["completions", "hover", "diagnostics"] {
        assert!(
            probes.iter().any(|p| p.entry == entry),
            "{entry} ran: {probes:?}"
        );
    }
    for p in &probes {
        assert!(p.big_stack, "a reader off the big stack: {p:?}");
        assert!(
            p.thread_name
                .as_deref()
                .is_some_and(|n| n.starts_with("hacivat-parse-")),
            "a reader off the parse pool: {p:?}"
        );
    }
}

/// GPUI's test executor runs the UI thread and the background executor on the test's thread:
/// no `sql-ide` entry ran there.
#[gpui::test]
fn no_analysis_work_on_the_ui_thread(cx: &mut TestAppContext) {
    let host = private_host();
    host.probe_readers(true);
    let mut d = LDoc::open(cx, &host, "SELECT a FROM t WHERE bad = 1;", pg());
    d.svc.set_readers(Readers {
        completion: resolving_completion,
        hover: parsing_hover,
        diagnostics: word_diagnostics,
    });
    let ui = std::thread::current().id();
    for i in 0..5 {
        d.edit(cx, 0..0, " ");
        cx.run_until_parked();
        ask_everything(cx, &d, 9 + i);
    }
    let probes = host.reader_probes();
    assert!(probes.len() >= 10, "{probes:?}");
    assert!(
        probes.iter().all(|p| p.thread != ui),
        "a reader ran on the UI thread: {probes:?}"
    );
}

/// The real request path (`complete`, `hover_info`, the diagnostics passes) over 10,000 nested
/// parentheses and 10,000 levels of `CASE` in function arguments in subqueries: empty answers or
/// `parse.too-deep`, and the process lives on (a stack overflow would abort it).
#[gpui::test]
fn deep_nesting_through_a_reader_does_not_overflow(cx: &mut TestAppContext) {
    let host = private_host();
    let parens = format!("SELECT {}1{};", "(".repeat(10_000), ")".repeat(10_000));
    let cases = format!(
        "SELECT {}1{};",
        "(SELECT f(CASE WHEN ".repeat(10_000),
        " THEN 1 END))".repeat(10_000)
    );
    for text in [parens, cases] {
        let d = LDoc::open(cx, &host, &text, pg());
        d.svc.set_readers(Readers {
            completion: resolving_completion,
            hover: parsing_hover,
            diagnostics: sema_diagnostics,
        });
        let (completed, _) = ask_everything(cx, &d, 20);
        assert!(completed, "the completion answered");
        let diags = d.wait_diags(cx, "the parse stage landed", |_| true);
        assert!(
            diags.iter().all(|(_, code)| code == "parse.too-deep"),
            "only too-deep: {diags:?}"
        );
        // The editor and the host go on.
        assert!(d.svc.doc_snapshot(d.doc, d.version()).is_some());
        let again = LDoc::open(cx, &host, "SELECT 1;", pg());
        again.svc.set_readers(Readers {
            completion: ident_completion,
            ..Readers::default()
        });
        assert!(ask_everything(cx, &again, 8).0, "a later request answers");
    }
}

/// A reader that panics answers empty (logged once); highlighting, statements, the Run preview
/// and `doc_snapshot` keep working, and later requests answer.
#[gpui::test]
fn host_panic_keeps_the_editor_usable(cx: &mut TestAppContext) {
    hacivat_sql_editor::install_quiet_panic_hook();
    let host = private_host();
    let d = LDoc::open(cx, &host, "SELECT a FROM t;\nSELECT b FROM u;", pg());
    cx.run_until_parked();
    d.svc.set_readers(Readers {
        completion: panicking_completion,
        hover: panicking_hover,
        diagnostics: panicking_diagnostics,
    });
    let answers = replies();
    let a = answers.clone();
    let v = d.version();
    cx.update(|cx| {
        d.svc.complete(
            d.doc,
            v,
            8,
            Trigger::Invoked,
            Box::new(move |x, _| a.borrow_mut().push(x)),
            cx,
        )
    });
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    wait_until(cx, "the panicking completion answered", || {
        !answers.borrow().is_empty() && host.reader_panics() >= 2
    });
    let got = answers.borrow()[0].clone();
    assert!(got.list.items.is_empty() && !got.timed_out, "{got:?}");
    assert!(d.diags().is_empty(), "a panicking pass reports nothing");
    // The editor's own analysis is untouched.
    assert!(d.svc.doc_snapshot(d.doc, v).is_some(), "Run's snapshot");
    let spans = d.svc.statements(d.doc, v, 0..32);
    assert_eq!(spans.len(), 2, "statements");
    let p = d
        .svc
        .exec_preview(d.doc, v, &caret(3), ExecAction::Execute1)
        .expect("the band answers");
    assert!(!p.ranges.is_empty(), "{p:?}");
    let sources = d.svc.decoration_sources(d.doc);
    assert!(!sources.is_empty(), "L1 highlighting");
    // Later requests answer again.
    d.svc.set_readers(Readers {
        completion: ident_completion,
        ..Readers::default()
    });
    let later = replies();
    let l = later.clone();
    cx.update(|cx| {
        d.svc.complete(
            d.doc,
            v,
            8,
            Trigger::Invoked,
            Box::new(move |x, _| l.borrow_mut().push(x)),
            cx,
        )
    });
    wait_until(cx, "a later completion", || !later.borrow().is_empty());
    assert_eq!(later.borrow()[0].list.items.len(), 1);
}

/// R-M5-82: a whole-file pass reads at most 2,000 statements per snapshot, with a sweep between
/// chunks and one after a pass over more statements than the LRU holds; every statement's
/// diagnostics arrive.
#[gpui::test]
fn a_whole_file_pass_runs_in_chunks_with_sweeps(cx: &mut TestAppContext) {
    let host = private_host();
    let text: String = (0..4_500).map(|i| format!("SELECT bad{i};\n")).collect();
    let d = LDoc::open(cx, &host, &text, pg());
    d.svc.set_readers(Readers {
        diagnostics: word_diagnostics,
        ..Readers::default()
    });
    let sweeps = host.sweeps();
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    let diags = d.wait_diags(cx, "every statement's diagnostic", |d| d.len() == 4_500);
    assert!(diags.iter().all(|(_, c)| c == "fake.bad"));
    // Two passes (parse and semantic stages), each with two sweeps between its three chunks
    // and one at its end.
    wait_until(cx, "the sweeps", || host.sweeps() >= sweeps + 6);
    std::thread::sleep(Duration::from_millis(1));
}
