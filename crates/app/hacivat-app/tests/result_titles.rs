//! M5 Task 41 (M3a Deferred; datagrip/07 ALG-EXEC-04 step 2; ADR 0007 `## m5-t41`): a result
//! tab without a comment title is titled by the one relation its statement reads (Task 22's
//! touched objects of the bytes Run sends), shown as data; anything else keeps M3's comment or
//! `Result N` title.
//!
//! The consoles run over a `FakeDriver` session through the real Run pipeline, as in
//! `results_m3b.rs`.

#![cfg_attr(not(unix), allow(dead_code, unused_imports, unused_variables))]

mod support;

use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext};
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_app::exec_ui::context::SqlContext;
use hacivat_app::results::titles::single_read_relation;
use hacivat_driver::ExecSummary;
use hacivat_driver::fake::{FakeDriver, FakeExec, FakeQuery, FakeResultSet, FakeRows};
use hacivat_proto::{DbmsKind, EnvTag};
use hacivat_session::session::UnitId;
use hacivat_ui::text::TextSource;
use hacivat_values::{LogicalType, Value};
use sql_dialect::{DialectCtx, DialectId};
use support::*;

// ---- fixtures -------------------------------------------------------------------------------

fn probes(prefix: &'static str, value: &str) -> Vec<FakeExec> {
    (0..8)
        .map(|_| FakeExec {
            prefix,
            result: Ok(ExecSummary {
                rows: vec![vec![Some(value.to_string())]],
                row_count: 1,
                ..ExecSummary::default()
            }),
            delay: Duration::ZERO,
            tx_after: None,
            panics: false,
        })
        .collect()
}

/// Three rows of one integer column for every statement starting `prefix`.
fn three_rows(prefix: &'static str) -> FakeQuery {
    FakeQuery {
        prefix,
        sets: vec![FakeResultSet {
            columns: vec![(
                "n",
                LogicalType::Int {
                    bits: 64,
                    signed: true,
                },
            )],
            rows: FakeRows::Generated {
                count: 3,
                cell: |r, _| Value::Int(r as i64),
            },
        }],
        ..Default::default()
    }
}

/// A console over a FakeDriver session with its SQL context read.
struct Console {
    vcx: &'static mut VisualTestContext,
    id: ConsoleId,
    editor: Entity<hacivat_ui_editor::EditorView>,
}

fn pg_console(cx: &mut TestAppContext, queries: Vec<FakeQuery>) -> Console {
    let fake = FakeDriver::new(DbmsKind::Postgres)
        .tracks_transactions()
        .exec(probes("SHOW standard_conforming_strings", "on"))
        .queries(queries);
    let p = hacivat_session::profile::Profile {
        engine: DbmsKind::Postgres,
        ..test_profile("orders-dev", Some(EnvTag::Dev), "127.0.0.1")
    };
    let vcx = shell_with_connections(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    let profile = add_profile(vcx, p.clone());
    let rt = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .core_runtime()
            .handle()
    });
    let (session, _fake, _side) =
        futures::executor::block_on(hacivat_session::testing::fake_session_with_side(
            rt,
            fake,
            FakeDriver::new(DbmsKind::Postgres),
            p,
        ));
    let id = register_test_console(vcx, profile, session);
    wait_until(vcx, "the console's SQL context", |vcx| {
        vcx.cx
            .read(|cx| hacivat_app::exec_ui::sql_context(id, cx) != SqlContext::Pending)
    });
    enable_registry(vcx);
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console has an editor")
    });
    Console { vcx, id, editor }
}

impl Console {
    /// The unit the first result tab shows (a re-run reuses the tab with a new unit).
    fn shown_unit(&self) -> Option<UnitId> {
        self.vcx.cx.read(|cx| {
            Consoles::get(cx, self.id)
                .and_then(|s| s.results.clone())
                .and_then(|r| r.read(cx).tabs().first().map(|t| t.unit()))
        })
    }

    /// Runs `text` whole and waits for its result in the (reused) first tab.
    fn run(&self, text: &str) {
        let before = self.shown_unit();
        let text = text.to_string();
        let len = text.len();
        self.vcx.cx.update(|cx| {
            self.editor.update(cx, |e, cx| {
                e.set_text(&text, cx);
                e.select_range(0..len, cx);
            });
        });
        self.vcx.run_until_parked();
        let editor = self.editor.clone();
        in_window(self.vcx, |window, cx| {
            editor.update(cx, |e, cx| assert!(e.run_command("editor.run", window, cx)));
        });
        wait_until(self.vcx, "the result tab", |_| {
            self.shown_unit().is_some_and(|u| Some(u) != before)
        });
        // The next run starts once this one ended.
        wait_until(self.vcx, "the run's end", |vcx| {
            vcx.cx
                .read(|cx| hacivat_app::exec_ui::last_run_ended(self.id, cx))
        });
        redraw_full(self.vcx);
    }

    /// The first tab's title and where its text comes from.
    fn title(&self) -> (String, TextSource) {
        self.vcx.cx.read(|cx| {
            let (title, source) = Consoles::get(cx, self.id)
                .and_then(|s| s.results.clone())
                .and_then(|r| r.read(cx).title_with_source(0, cx))
                .expect("a tab");
            // Without the isolation marks Fluent puts around its arguments.
            let title: String = title
                .chars()
                .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
                .collect();
            (title, source)
        })
    }
}

// ---- the plan's test ------------------------------------------------------------------------

/// A single-table SELECT titles its tab by the table, as data; a join, a statement with no
/// table, and a comment title (which wins) keep M3's titles. Each run reuses the tab (one
/// statement, the same key), which takes the new run's title.
#[gpui::test]
fn single_table_select_titles_the_tab(cx: &mut TestAppContext) {
    let c = pg_console(
        cx,
        // The fake answers each query once.
        vec![
            three_rows("SELECT * FROM orders WHERE total"),
            three_rows("SELECT * FROM orders o JOIN"),
            three_rows("SELECT 1"),
            three_rows("SELECT * FROM orders WHERE paid"),
            three_rows("SELECT * FROM orders WHERE paid"),
        ],
    );
    c.run("SELECT * FROM orders WHERE total > 10");
    assert_eq!(c.title(), ("orders".to_string(), TextSource::Data));
    c.run("SELECT * FROM orders o JOIN customers c ON c.id = o.customer_id");
    assert_eq!(c.title(), ("Result 1".to_string(), TextSource::Fluent));
    c.run("SELECT 1");
    assert_eq!(c.title(), ("Result 1".to_string(), TextSource::Fluent));
    c.run("-- Paid ones\nSELECT * FROM orders WHERE paid");
    assert_eq!(c.title(), ("Paid ones".to_string(), TextSource::Data));
    c.run("SELECT * FROM orders WHERE paid");
    assert_eq!(c.title(), ("orders".to_string(), TextSource::Data));
    stop_core_runtime_test(cx);
}

// ---- the rule -------------------------------------------------------------------------------

fn title_of(text: &str, dialect: DialectId) -> Option<String> {
    let host = hacivat_sql_editor::AnalysisHost::shared();
    let touched = sql_resolve::touched_objects_for_text(
        text,
        &DialectCtx::new(dialect, None),
        &sql_resolve::PinnedSession::unknown(),
        None,
        host.pool(),
    )
    .expect("the facade answers");
    single_read_relation(&touched).map(|t| t.to_string())
}

/// The rule on Task 22's touched objects: one statement whose reads all name one relation, as
/// written (qualified, quotes undone, never re-cased); nothing else.
#[test]
fn only_one_read_relation_titles() {
    use DialectId::{MySql, Postgres};
    let cases: [(&str, DialectId, Option<&str>); 14] = [
        ("SELECT * FROM orders", Postgres, Some("orders")),
        (
            "SELECT id FROM sales.orders o WHERE o.id > 1",
            Postgres,
            Some("sales.orders"),
        ),
        (
            "SELECT * FROM \"Şehir Kodları\"",
            Postgres,
            Some("Şehir Kodları"),
        ),
        ("SELECT * FROM `İşlem`", MySql, Some("İşlem")),
        (
            "SELECT a.x FROM orders a, orders b",
            Postgres,
            Some("orders"),
        ),
        (
            "SELECT * FROM orders JOIN customers USING (id)",
            Postgres,
            None,
        ),
        (
            "SELECT * FROM orders WHERE id IN (SELECT id FROM refunds)",
            Postgres,
            None,
        ),
        ("SELECT 1", Postgres, None),
        ("SELECT now()", Postgres, None),
        ("INSERT INTO log SELECT * FROM orders", Postgres, None),
        ("UPDATE orders SET paid = true RETURNING id", Postgres, None),
        ("DELETE FROM orders RETURNING *", Postgres, None),
        ("EXPLAIN SELECT * FROM orders", Postgres, None),
        ("SELECT * FROM orders; SELECT * FROM orders", Postgres, None),
    ];
    for (text, dialect, want) in cases {
        assert_eq!(title_of(text, dialect).as_deref(), want, "{text}");
    }
}
