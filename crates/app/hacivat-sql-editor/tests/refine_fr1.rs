//! ## m5-t39-fr1 (I2): the editor-boundary refinement never holds a parse-pool thread. A
//! PostgreSQL refinement waits on libpg_query's thread; on a 2-thread pool it once took one
//! thread while the diagnostics lane (capped at `threads - 1`) took the other, waiting on the
//! same busy oracle, and completion and hover had nothing left to run on.

mod support;

use std::sync::Arc;

use gpui::TestAppContext;
use hacivat_sql_editor::AnalysisHost;
use sql_ide::Trigger;
use support::lang::{LDoc, pass_fake, replies, wait_until};
use support::pg;

#[gpui::test]
fn completion_and_hover_answer_while_a_refinement_waits_on_a_busy_oracle(cx: &mut TestAppContext) {
    let host = Arc::new(AnalysisHost::new(2));
    let mut d = LDoc::open(cx, &host, "SELECT a FROM t\nSELECT 2", pg());
    // The first statement's reads land with the oracle free (its lint, whose destructive rules
    // classify through libpg_query, is then known: a hover there never waits on it).
    wait_until(cx, "the worker's passes", || d.svc.syntax_settled(d.doc));
    pass_fake(cx, 600);
    // libpg_query's thread busy from here on. An edit of the second statement asks a new
    // refinement of the cut at its `SELECT` (it waits on the oracle) and new diagnostics passes
    // (the counted lane's one thread waits on the oracle too).
    let hold = hacivat_sql_editor::hold_pg_oracle();
    d.edit(cx, 24..24, "2");
    wait_until(cx, "the worker's passes", || d.svc.syntax_settled(d.doc));
    pass_fake(cx, 300);
    let v = d.version();
    let completed = replies();
    let c = completed.clone();
    cx.update(|cx| {
        d.svc.complete(
            d.doc,
            v,
            7,
            Trigger::Invoked,
            Box::new(move |a, _| c.borrow_mut().push(a)),
            cx,
        )
    });
    let hovered = replies();
    let h = hovered.clone();
    cx.update(|cx| {
        d.svc.hover_info(
            d.doc,
            v,
            7,
            Box::new(move |a, _| h.borrow_mut().push(a)),
            cx,
        )
    });
    wait_until(cx, "completion with the oracle busy", || {
        !completed.borrow().is_empty()
    });
    let answer = completed.borrow()[0].clone();
    assert!(!answer.timed_out, "completion answered in time");
    wait_until(cx, "hover with the oracle busy", || {
        !hovered.borrow().is_empty()
    });
    drop(hold);
}
