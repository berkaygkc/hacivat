//! M5 Task 39: the language service's diagnostics and hover in a console's editor, and
//! execution errors placed on the statement that ran (UI-EDIT-18 app half; ADR 0010
//! `## m5-t39`), end to end over FakeDriver sessions.

mod support;

use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext};
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_app::exec_ui::context::SqlContext;
use hacivat_driver::ExecSummary;
use hacivat_driver::fake::{FakeDriver, FakeExec, FakeQuery};
use hacivat_proto::{DbmsKind, EnvTag};
use hacivat_ui_editor::{
    DiagSource, EditorDiagnostic, EditorView, ExecAction, ExecAt, LanguageService, Severity,
};
use smallvec::smallvec;
use support::*;

/// A console over a FakeDriver session, its SQL context read.
struct Console {
    vcx: &'static mut VisualTestContext,
    id: ConsoleId,
    editor: Entity<EditorView>,
    /// The session's connection (what it heard).
    fake: std::sync::Arc<FakeDriver>,
}

fn profile(name: &str, engine: DbmsKind) -> hacivat_session::profile::Profile {
    hacivat_session::profile::Profile {
        engine,
        ..test_profile(name, Some(EnvTag::Dev), "127.0.0.1")
    }
}

/// `value` answering `prefix`, 8 times (the SQL-context probes).
fn probes(prefix: &'static str, values: &[&str]) -> Vec<FakeExec> {
    (0..8)
        .map(|_| FakeExec {
            prefix,
            result: Ok(ExecSummary {
                rows: vec![values.iter().map(|v| Some(v.to_string())).collect()],
                row_count: 1,
                ..ExecSummary::default()
            }),
            delay: Duration::ZERO,
            tx_after: None,
            panics: false,
        })
        .collect()
}

fn pg(queries: Vec<FakeQuery>) -> FakeDriver {
    FakeDriver::new(DbmsKind::Postgres)
        .tracks_transactions()
        .exec(
            probes("SHOW standard_conforming_strings", &["on"])
                .into_iter()
                .chain(probes(
                    "SELECT pg_catalog.current_setting('standard_conforming_strings')",
                    &["on", "\"$user\", public"],
                ))
                .collect(),
        )
        .queries(queries)
}

// ## m5-t39-fr1
/// [`pg`] on a server whose `server_encoding` is `encoding`.
fn pg_encoded(queries: Vec<FakeQuery>, encoding: &str) -> FakeDriver {
    FakeDriver::new(DbmsKind::Postgres)
        .tracks_transactions()
        .exec(
            probes("SHOW standard_conforming_strings", &["on"])
                .into_iter()
                .chain(probes(
                    "SELECT pg_catalog.current_setting('standard_conforming_strings')",
                    &["on", "\"$user\", public"],
                ))
                .chain(probes("SHOW server_encoding", &[encoding]))
                .collect(),
        )
        .queries(queries)
}

fn mysql(queries: Vec<FakeQuery>) -> FakeDriver {
    FakeDriver::new(DbmsKind::MySql)
        .tracks_transactions()
        .exec(probes("SELECT @@SESSION.sql_mode", &["ONLY_FULL_GROUP_BY"]))
        .queries(queries)
}

/// A typed query starting `prefix` that fails at once with `server`.
fn failing(prefix: &'static str, server: hacivat_driver::ServerMessage) -> FakeQuery {
    // A failure "after 0 rows" needs a result set to fail in (an empty script ends at once).
    FakeQuery {
        prefix,
        sets: vec![hacivat_driver::fake::FakeResultSet {
            columns: vec![(
                "x",
                hacivat_values::LogicalType::Text {
                    max_chars: None,
                    fixed: false,
                },
            )],
            rows: hacivat_driver::fake::FakeRows::Literal(vec![vec![hacivat_values::Value::Text(
                "x".into(),
            )]]),
        }],
        fail_after: Some((
            0,
            hacivat_driver::RawError {
                kind: hacivat_driver::RawErrorKind::Db,
                server: Some(server),
            },
        )),
        ..Default::default()
    }
}

fn server(
    sqlstate: &str,
    vendor: Option<i64>,
    text: &str,
    position: Option<u32>,
) -> hacivat_driver::ServerMessage {
    hacivat_driver::ServerMessage {
        sqlstate: Some(sqlstate.into()),
        vendor_code: vendor,
        severity: Some("ERROR".into()),
        text: text.into(),
        detail: None,
        hint: None,
        lang_hint: None,
        position,
    }
}

fn console(
    cx: &mut TestAppContext,
    p: hacivat_session::profile::Profile,
    fake: FakeDriver,
) -> Console {
    let vcx = shell_with_connections(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    let profile = add_profile(vcx, p.clone());
    let rt = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .core_runtime()
            .handle()
    });
    let (session, fake) =
        futures::executor::block_on(hacivat_session::testing::fake_session(rt, fake, p));
    let id = register_test_console(vcx, profile, session);
    wait_until(vcx, "the console's SQL context", |vcx| {
        vcx.cx
            .read(|cx| hacivat_app::exec_ui::sql_context(id, cx) != SqlContext::Pending)
    });
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console has an editor")
    });
    Console {
        vcx,
        id,
        editor,
        fake,
    }
}

impl Console {
    fn set_text(&self, text: &str) {
        let text = text.to_string();
        self.vcx.cx.update(|cx| {
            self.editor.update(cx, |e, cx| e.set_text(&text, cx));
        });
        self.vcx.run_until_parked();
    }

    /// Types `text` over `r` with the editor focused (a user edit).
    fn edit(&mut self, r: std::ops::Range<usize>, text: &str) {
        let editor = self.editor.clone();
        in_window(self.vcx, |window, cx| {
            editor.update(cx, |e, cx| e.select_range(r, cx));
            let focus = gpui::Focusable::focus_handle(editor.read(cx), cx);
            window.focus(&focus, cx);
        });
        self.vcx.simulate_input(text);
        self.vcx.run_until_parked();
    }

    fn run_at(&self, at: usize) {
        self.vcx.cx.update(|cx| {
            self.editor.update(cx, |e, cx| e.select_range(at..at, cx));
        });
        let editor = self.editor.clone();
        in_window(self.vcx, |window, cx| {
            editor.update(cx, |e, cx| assert!(e.run_command("editor.run", window, cx)));
        });
        self.vcx.run_until_parked();
    }

    /// Lets the fake clock and the pools move until `done`.
    /// Up to 60 s of wall time: libpg_query's one thread and the parse pool are shared with
    /// every test of the binary, so a loaded machine answers late, never wrongly.
    fn wait(&self, what: &str, mut done: impl FnMut(&Console) -> bool) {
        self.vcx.executor().allow_parking();
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            self.vcx.executor().advance_clock(Duration::from_millis(5));
            self.vcx.run_until_parked();
            if done(self) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_run(&self) {
        self.wait("the run to end", |c| {
            c.vcx
                .cx
                .read(|cx| hacivat_app::exec_ui::last_run_ended(c.id, cx))
        });
    }

    fn drawn(&self) -> Vec<EditorDiagnostic> {
        self.vcx
            .cx
            .read(|cx| self.editor.read(cx).drawn_diagnostics())
    }

    fn of(&self, source: DiagSource) -> Vec<EditorDiagnostic> {
        self.drawn()
            .into_iter()
            .filter(|d| d.source == source)
            .collect()
    }

    fn service(&self) -> std::rc::Rc<hacivat_sql_editor::SqlLanguageService> {
        self.vcx.cx.read(|cx| {
            Consoles::get(cx, self.id)
                .and_then(|s| s.service.clone())
                .expect("a service")
        })
    }

    fn version(&self) -> u64 {
        self.vcx
            .cx
            .read(|cx| self.editor.read(cx).snapshot().version)
    }
}

/// `ranges` is exactly `r`.
fn is_only(ranges: &[std::ops::Range<usize>], r: std::ops::Range<usize>) -> bool {
    ranges.len() == 1 && ranges[0] == r
}

/// Fluent's isolation marks around placeables, removed (the text in them is what matters).
fn plain(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
        .collect()
}

// ---- UI-EDIT-18 case 2: PostgreSQL's `P` counts characters -------------------------------------

#[gpui::test]
fn pg_position_is_character_based(cx: &mut TestAppContext) {
    let text = "SELECT 'ü', * FROM t WHERE x = 'a' + 1";
    let fake = pg(vec![failing(
        "SELECT 'ü'",
        server(
            "22P02",
            None,
            "invalid input syntax for type integer: \"a\"",
            Some(30),
        ),
    )]);
    let c = console(cx, profile("orders-dev", DbmsKind::Postgres), fake);
    c.set_text(text);
    c.run_at(0);
    c.wait_run();
    c.wait("the execution error", |c| {
        !c.of(DiagSource::Execution).is_empty()
    });
    let errors = c.of(DiagSource::Execution);
    assert_eq!(errors.len(), 1, "{errors:?}");
    // The 30th character is `=`, at byte 30 (the `ü` takes two bytes); a byte reading would
    // land one byte earlier, on the space.
    assert_eq!(errors[0].range, 30..31, "{errors:?}");
    assert_eq!(&text[30..31], "=");
    assert_eq!(errors[0].severity, Severity::Error);
    assert_eq!(errors[0].code.as_deref(), Some("22P02"));
    assert_eq!(
        plain(&errors[0].message),
        "Server error 22P02: invalid input syntax for type integer: \"a\""
    );
    stop_core_runtime_test(cx);
}

// ---- UI-EDIT-18 case 3: MySQL's `near '…'` ------------------------------------------------------

#[gpui::test]
fn mysql_near_fragment_is_underlined_when_unique(cx: &mut TestAppContext) {
    let near = "You have an error in your SQL syntax; check the manual that corresponds to your \
                MySQL server version for the right syntax to use near 'WHERE a = 1' at line 1";
    let twice = "You have an error in your SQL syntax; check the manual that corresponds to your \
                 MySQL server version for the right syntax to use near 'a' at line 1";
    let fake = mysql(vec![
        failing(
            "SELECT b FROM t WHERE",
            server("42000", Some(1064), near, None),
        ),
        failing("SELECT a FROM a", server("42000", Some(1064), twice, None)),
    ]);
    let c = console(cx, profile("shop-dev", DbmsKind::MySql), fake);
    let text = "SELECT b FROM t WHERE a = 1";
    c.set_text(text);
    c.run_at(0);
    c.wait_run();
    c.wait("the execution error", |c| {
        !c.of(DiagSource::Execution).is_empty()
    });
    let errors = c.of(DiagSource::Execution);
    assert_eq!(errors[0].range, 16..27, "{errors:?}");
    assert_eq!(&text[16..27], "WHERE a = 1");
    // A fragment found twice in the unit: the whole unit.
    let text = "SELECT a FROM a";
    c.set_text(text);
    c.run_at(0);
    c.wait_run();
    c.wait("the second execution error", |c| {
        c.of(DiagSource::Execution)
            .iter()
            .any(|d| d.range == (0..text.len()))
    });
    stop_core_runtime_test(cx);
}

// ---- UI-EDIT-18 case 4: a successful re-run removes the error -----------------------------------

#[gpui::test]
fn rerun_success_removes_the_execution_error(cx: &mut TestAppContext) {
    let fake = pg(vec![failing(
        "SELECT nope",
        server("42703", None, "column \"nope\" does not exist", Some(8)),
    )]);
    let mut c = console(cx, profile("orders-dev", DbmsKind::Postgres), fake);
    c.set_text("SELECT nope FROM t");
    c.run_at(0);
    c.wait_run();
    c.wait("the execution error", |c| {
        !c.of(DiagSource::Execution).is_empty()
    });
    assert_eq!(c.of(DiagSource::Execution)[0].range, 7..11);
    // An edit inside the statement marks it stale (drawn dimmed, still there).
    c.edit(18..18, " ");
    let stale = c.of(DiagSource::Execution);
    assert_eq!(stale.len(), 1);
    assert!(stale[0].stale, "{stale:?}");
    // The same unit runs again and succeeds (the fake has no more failures): gone.
    c.run_at(0);
    c.wait_run();
    c.wait("the error to go", |c| {
        c.of(DiagSource::Execution).is_empty()
    });
    stop_core_runtime_test(cx);
}

// ## m5-t39-fr1 (the `## m5-t37-fr1` I3 carry)
/// A `SQL_ASCII` server counts `P` in bytes: the error lands on the 30th byte (the space before
/// `=`; the `ü` takes two bytes), once the session said its encoding.
#[gpui::test]
fn sql_ascii_server_position_is_in_bytes(cx: &mut TestAppContext) {
    let text = "SELECT 'ü', * FROM t WHERE x = 'a' + 1";
    let fake = pg_encoded(
        vec![failing(
            "SELECT 'ü'",
            server("22P02", None, "invalid input syntax", Some(30)),
        )],
        "SQL_ASCII",
    );
    let c = console(cx, profile("orders-dev", DbmsKind::Postgres), fake);
    c.set_text(text);
    c.run_at(0);
    c.wait_run();
    c.wait("the error placed by bytes", |c| {
        c.of(DiagSource::Execution)
            .iter()
            .any(|d| d.range == (29..30))
    });
    assert_eq!(c.of(DiagSource::Execution).len(), 1);
    stop_core_runtime_test(cx);
}

/// A UTF8 server: characters, as before (the session is asked once, and nothing moves).
#[gpui::test]
fn utf8_server_position_stays_in_characters(cx: &mut TestAppContext) {
    let text = "SELECT 'ü', * FROM t WHERE x = 'a' + 1";
    let fake = pg_encoded(
        vec![failing(
            "SELECT 'ü'",
            server("22P02", None, "invalid input syntax", Some(30)),
        )],
        "UTF8",
    );
    let c = console(cx, profile("orders-dev", DbmsKind::Postgres), fake);
    c.set_text(text);
    c.run_at(0);
    c.wait_run();
    c.wait("the error", |c| !c.of(DiagSource::Execution).is_empty());
    for _ in 0..40 {
        c.vcx.executor().advance_clock(Duration::from_millis(5));
        c.vcx.run_until_parked();
    }
    let errors = c.of(DiagSource::Execution);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].range, 30..31);
    stop_core_runtime_test(cx);
}

// ## m5-t39-fr2 (F1)
/// A positioned error inside the user's transaction (Manual mode: `BEGIN`, the statement under
/// `SAVEPOINT hv_cursor`), then `SHOW server_encoding` refused: the server's 25P02, which
/// fails the transaction. Nothing is latched and the error stays in characters. After the
/// rollback, the next positioned error asks again and is placed by bytes (`SQL_ASCII`).
#[gpui::test]
fn a_refused_encoding_question_is_asked_again_after_rollback(cx: &mut TestAppContext) {
    use hacivat_driver::fake::{FakeCall, FakeExec};
    use hacivat_driver::{RawError, RawErrorKind, TxStatus};
    use hacivat_session::session::{Request, TxCommand, TxMode};
    let text = "SELECT 'ü', * FROM t WHERE x = 'a' + 1";
    let fails = || {
        failing(
            "SELECT 'ü'",
            server("22P02", None, "invalid input syntax", Some(30)),
        )
    };
    let refused = FakeExec {
        prefix: "SHOW server_encoding",
        result: Err(RawError {
            kind: RawErrorKind::Db,
            server: Some(server(
                "25P02",
                None,
                "current transaction is aborted, commands ignored until end of transaction block",
                None,
            )),
        }),
        delay: Duration::ZERO,
        tx_after: Some(TxStatus::Failed),
        panics: false,
    };
    let fake = FakeDriver::new(DbmsKind::Postgres)
        .tracks_transactions()
        .exec(
            probes("SHOW standard_conforming_strings", &["on"])
                .into_iter()
                .chain(probes(
                    "SELECT pg_catalog.current_setting('standard_conforming_strings')",
                    &["on", "\"$user\", public"],
                ))
                .chain([refused])
                .chain(probes("SHOW server_encoding", &["SQL_ASCII"]))
                .collect(),
        )
        .queries(vec![fails(), fails()]);
    let c = console(cx, profile("orders-dev", DbmsKind::Postgres), fake);
    let asked = |c: &Console| {
        c.fake
            .call_log()
            .iter()
            .filter(|call| matches!(call, FakeCall::Statement(s) if s == "SHOW server_encoding"))
            .count()
    };
    let session = c.vcx.cx.read(|cx| {
        Consoles::get(cx, c.id)
            .and_then(|s| s.session.clone())
            .expect("a session")
    });
    let state = |c: &Console| {
        c.vcx
            .cx
            .read(|cx| hacivat_app::console::lang::server_encoding_state(c.id, cx))
    };
    let tx = || session.state().borrow().tx.clone();
    let _ticket = session.submit(Request::Tx(TxCommand::SetMode(TxMode::Manual)));
    c.wait("Manual mode", |_| tx().mode == TxMode::Manual);
    c.set_text(text);
    c.run_at(0);
    // Characters: P 30 is the 30th character, the `ü` one of them.
    let chars = 30..31;
    c.wait("the error in the user's transaction", |c| {
        is_only(
            &c.of(DiagSource::Execution)
                .iter()
                .map(|d| d.range.clone())
                .collect::<Vec<_>>(),
            chars.clone(),
        )
    });
    c.wait("the refused question", |c| {
        asked(c) == 1 && tx().status == TxStatus::Failed
    });
    c.wait("the refused question to latch nothing", |c| {
        state(c).is_none()
    });
    for _ in 0..40 {
        c.vcx.executor().advance_clock(Duration::from_millis(5));
        c.vcx.run_until_parked();
    }
    assert_eq!(state(&c), None, "a refusal is no answer");
    assert_eq!(
        c.of(DiagSource::Execution)
            .iter()
            .map(|d| d.range.clone())
            .collect::<Vec<_>>(),
        [chars]
    );
    let _ticket = session.submit(Request::Tx(TxCommand::Rollback));
    c.wait("the rollback", |_| tx().status == TxStatus::Idle);
    c.run_at(0);
    c.wait("the error placed by bytes", |c| {
        c.of(DiagSource::Execution)
            .iter()
            .any(|d| d.range == (29..30))
    });
    assert_eq!(state(&c), Some("bytes"));
    assert_eq!(asked(&c), 2, "asked again after the refusal");
    stop_core_runtime_test(cx);
}

// ---- server text is verbatim ---------------------------------------------------------------------

#[gpui::test]
fn turkish_server_message_is_shown_verbatim(cx: &mut TestAppContext) {
    // What `lc_messages = 'tr_TR.UTF-8'` makes PostgreSQL answer (the pg17-tr server's wording
    // for 42703); the server text is never translated, re-cased or reworded, and the wrapper
    // is the UI's.
    let tr = "\"İşlem_nö\" sütunu mevcut değil";
    let fake = pg(vec![failing(
        "SELECT \"İşlem_nö\"",
        server("42703", None, tr, Some(8)),
    )]);
    let c = console(cx, profile("orders-dev", DbmsKind::Postgres), fake);
    c.set_text("SELECT \"İşlem_nö\" FROM t");
    c.run_at(0);
    c.wait_run();
    c.wait("the execution error", |c| {
        !c.of(DiagSource::Execution).is_empty()
    });
    let e = &c.of(DiagSource::Execution)[0];
    assert_eq!(plain(&e.message), format!("Server error 42703: {tr}"));
    assert!(e.message.contains(tr), "verbatim: {:?}", e.message);
    // A bidirectional override in a server message is drawn visibly, never applied.
    let line = format!("{}\u{202E}gnp.exe", "bad name ");
    let shown = hacivat_app::console::lang::visible_bidi(&line);
    assert_eq!(shown, "bad name <U+202E>gnp.exe");
    stop_core_runtime_test(cx);
}

// ---- Task 46's wiring ---------------------------------------------------------------------------

/// The PG refinement of "SELECT 1↵SELECT 2" confirms the cut at the second `SELECT` (Task 46's
/// `split_pg_10` golden). ## m5-t39-fr1 (I4): a refinement is served and published only for the
/// version it was computed at. With libpg_query's thread held busy, edits move the cut while
/// a refinement is queued or running; once released, only the newest version's refinement lands
/// and no hint of an older one is ever served (each edit moves the cut, so an older answer would
/// show at its own, wrong place).
#[gpui::test]
fn refinement_applies_only_to_an_unchanged_version(cx: &mut TestAppContext) {
    let mut c = console(
        cx,
        profile("orders-dev", DbmsKind::Postgres),
        pg(Vec::new()),
    );
    let svc = c.service();
    let doc = c.vcx.cx.read(|cx| c.editor.read(cx).doc());
    c.set_text("SELECT 1\nSELECT 2");
    let v1 = c.version();
    c.wait("the refinement", |_| {
        is_only(&svc.refinement_hints(doc, v1), 9..15)
    });
    c.wait("the hint in the editor", |c| {
        c.drawn()
            .iter()
            .any(|d| d.severity == Severity::Hint && d.range == (9..15))
    });
    let landed = svc.refinements_landed(doc).len();
    // libpg_query busy: the next refinements wait.
    let hold = hacivat_sql_editor::hold_pg_oracle();
    c.edit(0..0, "/*c*/ ");
    let v2 = c.version();
    // At once (the stored refinement is still v1's): nothing at v2, the old cut never.
    assert!(
        svc.refinement_hints(doc, v2).is_empty(),
        "v1's answer at v2"
    );
    c.wait("v2's analysis", |_| svc.doc_snapshot(doc, v2).is_some());
    for _ in 0..40 {
        c.vcx.executor().advance_clock(Duration::from_millis(5));
        c.vcx.run_until_parked();
        assert!(
            svc.refinement_hints(doc, v2).is_empty(),
            "nothing while busy"
        );
    }
    // Another edit while v2's refinement waits on the oracle; then the oracle answers.
    c.edit(0..0, "/*d*/ ");
    let v3 = c.version();
    assert!(svc.refinement_hints(doc, v3).is_empty());
    drop(hold);
    c.wait("v3's refinement", |_| {
        is_only(&svc.refinement_hints(doc, v3), 21..27)
    });
    for _ in 0..40 {
        c.vcx.executor().advance_clock(Duration::from_millis(5));
        c.vcx.run_until_parked();
    }
    assert_eq!(
        svc.refinements_landed(doc)[landed..],
        [v3],
        "only the current version's refinement is published (v2 = {v2})"
    );
    let hints: Vec<_> = c
        .drawn()
        .into_iter()
        .filter(|d| d.severity == Severity::Hint)
        .map(|d| d.range)
        .collect();
    assert!(
        is_only(&hints, 21..27),
        "the editor shows v3's hint only: {hints:?}"
    );
    stop_core_runtime_test(cx);
}

/// A refinement that merges a run back changes the editor's statements, never Run's: the band
/// answers the same at every caret before and after it lands (SPLIT-03 step 6).
#[gpui::test]
fn refined_boundary_never_changes_the_run_preview(cx: &mut TestAppContext) {
    let c = console(
        cx,
        profile("orders-dev", DbmsKind::Postgres),
        pg(Vec::new()),
    );
    let svc = c.service();
    let doc = c.vcx.cx.read(|cx| c.editor.read(cx).doc());
    // Cut by the splitter (two start words), whole to libpg_query: merged.
    let text = "INSERT INTO t\n\nWITH x AS (SELECT 1)\n\nSELECT * FROM x";
    let previews = |c: &Console| -> Vec<Option<hacivat_ui_editor::ExecPreview>> {
        let v = c.version();
        (0..=text.len())
            .map(|at| {
                svc.exec_preview(doc, v, &ExecAt::Carets(smallvec![at]), ExecAction::Execute1)
            })
            .collect()
    };
    let settled = |c: &Console| {
        svc.doc_snapshot(doc, c.version()).is_some() && svc.subquery_map(doc).is_some()
    };
    // Without refinement: the splitter's cuts.
    svc.set_refinement(false);
    c.set_text(text);
    c.wait("the unrefined analysis", |c| settled(c));
    let unrefined = svc.all_statements(doc, c.version());
    assert!(unrefined.len() > 1, "the splitter's cuts: {unrefined:?}");
    let before = previews(&c);
    // The same text again (a new version), refined this time.
    svc.set_refinement(true);
    c.set_text(text);
    c.wait("the merge", |c| {
        settled(c) && svc.all_statements(doc, c.version()).len() == 1
    });
    assert_eq!(
        previews(&c),
        before,
        "Run's answer is the same at every caret"
    );
    stop_core_runtime_test(cx);
}

/// The hover card renders the service's answer through Fluent: an unresolved column (no
/// catalog) is never shown as an object.
#[gpui::test]
fn hover_shows_the_service_answer_through_fluent(cx: &mut TestAppContext) {
    let c = console(
        cx,
        profile("orders-dev", DbmsKind::Postgres),
        pg(Vec::new()),
    );
    c.set_text("SELECT total FROM orders");
    let editor = c.editor.clone();
    c.wait("the analysis", |c| {
        !c.service()
            .all_statements(c.vcx.cx.read(|cx| c.editor.read(cx).doc()), c.version())
            .is_empty()
    });
    in_window(c.vcx, |window, cx| {
        editor.update(cx, |e, cx| {
            e.select_range(9..9, cx);
            assert!(e.run_command("editor.show_info", window, cx));
        });
    });
    c.wait("the card's symbol part", |c| {
        c.vcx.cx.read(|cx| {
            c.editor
                .read(cx)
                .hover_card()
                .is_some_and(|card| card.content.parts.iter().any(|p| p.severity.is_none()))
        })
    });
    let card = c
        .vcx
        .cx
        .read(|cx| c.editor.read(cx).hover_card())
        .expect("a card");
    let part = card
        .content
        .parts
        .iter()
        .find(|p| p.severity.is_none())
        .expect("the symbol part");
    assert_eq!(
        plain(&part.title),
        "total couldn't be resolved to a column."
    );
    stop_core_runtime_test(cx);
}
