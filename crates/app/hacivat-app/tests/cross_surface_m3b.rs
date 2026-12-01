//! M3b Task 29: the cross-surface flows of `design/m3b-safe`, each end to end through the
//! product's own Run (Task 24's orchestrator: classify → parameters → gate → confirmations →
//! run) over a FakeDriver session registered on a console, and every wait on a condition.
//!
//! - Production writes (R-M3-55, D-036, D-043, T26): on PostgreSQL a DML runs first and asks
//!   after (Commit / Roll back in Auto-commit, Keep / Undo in Manual), then the log and the
//!   gutter say what happened; on MySQL a DML is confirmed before it is sent; `DELETE FROM t`
//!   needs its name typed; the confirm-in-transaction deadline undoes the statement and says so.
//!   Production never offers "don't ask again" nor Execute all.
//! - The error policy's Roll back and continue (P-M3b-19), a parameter prompt into a bound run
//!   (R-M3-79), Run as one into untyped tabs (R-M3-60), the idle toast's Keep open (D-014), the
//!   slow cancel into the escalation dialog's Keep waiting (HV-EXEC-09), and History's Insert
//!   and run through the gate (D-061).
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]
#![allow(
    clippy::disallowed_methods,
    reason = "tests force a frame (a change frame or a read) with `Window::refresh`; the app asks through `hacivat_ui::frame` (m4b-refresh-fix)"
)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use gpui::{Entity, Focusable as _, InputEvent as _, TestAppContext, VisualTestContext};
use hacivat_app::connections::prompt_kit::parts;
use hacivat_app::console::{ConsoleId, Consoles, idle_toast, tx_badge};
use hacivat_app::exec_ui::context::SqlContext;
use hacivat_app::exec_ui::{self, commit_prompt, confirm, escalation, orchestrator, params_prompt};
use hacivat_driver::fake::{
    FakeCall, FakeDriver, FakeExec, FakeQuery, FakeResultSet, FakeTypedCall,
};
use hacivat_driver::{ExecSummary, RawError, RawErrorKind, ServerMessage, TxStatus};
use hacivat_exec::{ConfirmAnswer, RunChoice};
use hacivat_proto::{DbmsKind, EnvTag, ProfileId};
use hacivat_session::session::{
    ExecOrigin, Request, SessionHandle, SessionState, TxCommand, TxMode, TxOwner,
};
use hacivat_ui_editor::{EditorView, ExecMarkState};
use hacivat_values::{BindValue, LogicalType};
use support::*;

// ---- the console ------------------------------------------------------------------------------

/// A console over a FakeDriver session of its profile, with its SQL context read.
struct Console {
    vcx: &'static mut VisualTestContext,
    id: ConsoleId,
    profile: ProfileId,
    fake: Arc<FakeDriver>,
    side: Option<Arc<FakeDriver>>,
    session: SessionHandle,
    editor: Entity<EditorView>,
}

fn profile(name: &str, engine: DbmsKind, env: EnvTag) -> hacivat_session::profile::Profile {
    hacivat_session::profile::Profile {
        engine,
        ..test_profile(name, Some(env), "127.0.0.1")
    }
}

/// `n` answers to an internal read starting with `prefix`.
fn reads(prefix: &'static str, row: Vec<&str>) -> Vec<FakeExec> {
    (0..8)
        .map(|_| FakeExec {
            prefix,
            result: Ok(ExecSummary {
                rows: vec![row.iter().map(|v| Some(v.to_string())).collect()],
                row_count: 1,
                ..ExecSummary::default()
            }),
            delay: Duration::ZERO,
            tx_after: None,
            panics: false,
        })
        .collect()
}

/// PostgreSQL answering the console's SQL-context probe and Run's context reads.
fn pg() -> FakeDriver {
    FakeDriver::new(DbmsKind::Postgres)
        .backend(7)
        .tracks_transactions()
        .exec(
            reads("SHOW standard_conforming_strings", vec!["on"])
                .into_iter()
                .chain(reads(
                    "SELECT pg_catalog.current_setting('standard_conforming_strings')",
                    vec!["on", "\"$user\", public"],
                ))
                .collect(),
        )
}

/// MySQL answering the console's SQL-context probe.
fn mysql() -> FakeDriver {
    FakeDriver::new(DbmsKind::MySql)
        .tracks_transactions()
        .exec(reads(
            "SELECT @@SESSION.sql_mode",
            vec!["ONLY_FULL_GROUP_BY"],
        ))
}

fn console(
    cx: &mut TestAppContext,
    p: hacivat_session::profile::Profile,
    fake: FakeDriver,
) -> Console {
    console_with(cx, p, fake, None)
}

/// [`console`], its session with a side connection (`fake_session_with_side`) when `side` is
/// given (the escalation dialog's terminate goes there).
fn console_with(
    cx: &mut TestAppContext,
    p: hacivat_session::profile::Profile,
    fake: FakeDriver,
    side: Option<FakeDriver>,
) -> Console {
    console_in(cx, "en", p, fake, side)
}

// ## m4b-demofix-10 (PO demo F29)
/// [`console_with`] in the UI language `lang`.
fn console_in(
    cx: &mut TestAppContext,
    lang: &str,
    p: hacivat_session::profile::Profile,
    fake: FakeDriver,
    side: Option<FakeDriver>,
) -> Console {
    let vcx = shell_with_connections(cx, lang);
    in_window(vcx, |window, _| window.activate_window());
    let profile = add_profile(vcx, p.clone());
    let rt = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .core_runtime()
            .handle()
    });
    let (session, fake, side) = match side {
        Some(side) => {
            let (s, f, d) = futures::executor::block_on(
                hacivat_session::testing::fake_session_with_side(rt, fake, side, p),
            );
            (s, f, Some(d))
        }
        None => {
            let (s, f) =
                futures::executor::block_on(hacivat_session::testing::fake_session(rt, fake, p));
            (s, f, None)
        }
    };
    let id = register_test_console(vcx, profile, session.clone());
    wait_until(vcx, "the console's SQL context", |vcx| {
        vcx.cx
            .read(|cx| exec_ui::sql_context(id, cx) != SqlContext::Pending)
    });
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console has an editor")
    });
    Console {
        vcx,
        id,
        profile,
        fake,
        side,
        session,
        editor,
    }
}

impl Console {
    fn set_text(&self, text: &str) {
        let text = text.to_string();
        self.vcx
            .cx
            .update(|cx| self.editor.update(cx, |e, cx| e.set_text(&text, cx)));
        self.vcx.run_until_parked();
    }

    fn select(&self, r: std::ops::Range<usize>) {
        self.vcx
            .cx
            .update(|cx| self.editor.update(cx, |e, cx| e.select_range(r, cx)));
        self.vcx.run_until_parked();
    }

    fn run_selected(&self) {
        let editor = self.editor.clone();
        in_window(self.vcx, |window, cx| {
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            editor.update(cx, |e, cx| assert!(e.run_command("editor.run", window, cx)));
        });
        self.vcx.run_until_parked();
    }

    /// Run with the caret at byte `at`.
    fn run_at(&self, at: usize) {
        self.select(at..at);
        self.run_selected();
    }

    /// Sets the text and runs all of it as a selection (one unit per statement).
    fn run_all(&self, text: &str) {
        self.set_text(text);
        self.select(0..text.len());
        self.run_selected();
    }

    fn queries(&self) -> Vec<String> {
        self.fake
            .typed_log()
            .into_iter()
            .filter_map(|c| match c {
                FakeTypedCall::Query(sql) => Some(sql),
                _ => None,
            })
            .collect()
    }

    fn statements(&self) -> Vec<String> {
        self.fake
            .call_log()
            .into_iter()
            .filter_map(|c| match c {
                FakeCall::Statement(s) => Some(s),
                _ => None,
            })
            .collect()
    }

    /// Whether any call the connection heard carries `needle`.
    fn ever_sent(&self, needle: &str) -> bool {
        self.fake
            .call_log()
            .iter()
            .any(|c| format!("{c:?}").contains(needle))
    }

    fn log_ids(&self) -> Vec<&'static str> {
        self.vcx.cx.read(|cx| {
            Consoles::get(cx, self.id)
                .map(|s| s.log.lines().iter().map(|l| l.msg.fluent_id()).collect())
                .unwrap_or_default()
        })
    }

    fn wait_log(&self, id: &'static str) {
        wait_until(self.vcx, id, |_| self.log_ids().contains(&id));
    }

    fn marks(&self) -> Vec<ExecMarkState> {
        self.vcx.cx.read(|cx| {
            exec_ui::last_run_marks(self.id, cx)
                .into_iter()
                .flatten()
                .collect()
        })
    }

    fn wait_run_end(&self) {
        wait_until(self.vcx, "the run's end", |vcx| {
            vcx.cx.read(|cx| exec_ui::last_run_ended(self.id, cx))
        });
    }

    fn confirm_open(&self) -> bool {
        self.vcx.cx.read(confirm::confirm_open)
    }

    /// Waits for a confirmation, then lets its run buttons arm (T21 fix round 1, I1).
    fn wait_confirm(&self) {
        wait_until(self.vcx, "a confirmation", |vcx| {
            vcx.cx.read(confirm::confirm_open)
        });
        self.arm(confirm::ARM_DELAY);
    }

    fn commit_open(&self) -> bool {
        layer_ids(self.vcx).contains(&commit_prompt::COMMIT_LAYER_ID)
    }

    /// Waits for the confirm-in-transaction prompt, then lets Commit / Keep arm.
    fn wait_commit(&self) {
        wait_until(self.vcx, "the confirm-in-transaction prompt", |vcx| {
            layer_ids(vcx).contains(&commit_prompt::COMMIT_LAYER_ID)
        });
        // Commit / Keep arm as the confirmation's run buttons do.
        self.arm(confirm::ARM_DELAY);
    }

    fn arm(&self, delay: Duration) {
        self.vcx
            .executor()
            .advance_clock(delay + Duration::from_millis(50));
        self.vcx.run_until_parked();
    }

    fn buttons(&self) -> Vec<&'static str> {
        self.vcx
            .cx
            .read(confirm::open_dialog_buttons)
            .into_iter()
            .map(|b| b.id)
            .collect()
    }

    fn set_mode(&self, mode: TxMode) {
        let _ticket = self.session.submit(Request::Tx(TxCommand::SetMode(mode)));
        wait_until(self.vcx, "the mode", |_| {
            self.session.state().borrow().tx.mode == mode
        });
    }

    // ## T29 fix round 1 (I5, I6)

    /// Everything the connection heard from `mark` on, without Hacivat's own reads (the SQL
    /// context and schema reads, all `SELECT`/`SHOW` statements of its own).
    fn heard_since(&self, mark: usize) -> Vec<FakeCall> {
        self.fake.call_log()[mark..]
            .iter()
            .filter(|c| !matches!(c, FakeCall::Statement(s) if s.starts_with("SELECT ") || s.starts_with("SHOW ")))
            .cloned()
            .collect()
    }

    fn mark(&self) -> usize {
        self.fake.call_log().len()
    }

    /// Presses and releases `key` on the focused element (GPUI's keyboard activation of a
    /// focused control: its click fires on the key-up).
    fn press(&mut self, key: &'static str) {
        let keystroke = gpui::Keystroke::parse(key).expect("a keystroke");
        in_window(self.vcx, |window, cx| {
            window.dispatch_event(
                gpui::KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(gpui::KeyUpEvent { keystroke }.to_platform_input(), cx);
        });
        self.vcx.run_until_parked();
    }

    fn keys(&mut self, keys: &str) {
        self.vcx.simulate_keystrokes(keys);
        self.vcx.run_until_parked();
    }

    /// The name of the focused dialog part (`confirm-cancel`, `commit-keep`, …).
    fn focused(&self) -> Option<String> {
        in_window(self.vcx, |window, cx| parts::focused(window, cx))
    }

    /// Presses `key` (Tab or Shift-Tab) until `part` has the focus; the parts passed on the way.
    fn tab_to(&mut self, key: &str, part: &str) -> Vec<String> {
        let mut passed = Vec::new();
        for _ in 0..12 {
            let now = self.focused().unwrap_or_default();
            if now == part {
                return passed;
            }
            passed.push(now);
            self.keys(key);
        }
        panic!("{key} never reached {part}: {passed:?}");
    }

    fn end(self, cx: &mut TestAppContext) {
        self.fake.kill_connections();
        stop_core_runtime_test(cx);
    }
}

fn prod_pg(cx: &mut TestAppContext) -> Console {
    console(
        cx,
        profile("orders-prod", DbmsKind::Postgres, EnvTag::Production),
        pg(),
    )
}

fn typed(sql: &str) -> FakeCall {
    FakeCall::Typed(FakeTypedCall::Query(sql.into()))
}

fn stmt(sql: &str) -> FakeCall {
    FakeCall::Statement(sql.into())
}

// ---- production writes (surfaces 1, 2, 4, 13) -------------------------------------------------

/// PostgreSQL production in Auto-commit: Hacivat's own `BEGIN`, then the `UPDATE`, nothing kept;
/// the prompt asks Commit / Roll back with the focus on Roll back; from the keyboard (Shift-Tab
/// to Commit, Enter) the answer sends `COMMIT`, Output says it was committed and the gutter that
/// the statement succeeded. In Manual (the production default, D-036) the statement runs under
/// `SAVEPOINT hv_confirm` in the user's transaction, the prompt asks Keep / Undo, and Keep (by
/// key) releases the savepoint: the badge counts the statement. Fix round 1 (I5, I6): answered
/// by keyboard, and the wrap is asserted on the driver's side.
#[gpui::test]
fn pg_production_update_asks_after_it_runs_then_commit_reaches_log_and_gutter(
    cx: &mut TestAppContext,
) {
    let mut c = prod_pg(cx);
    assert_eq!(c.session.state().borrow().tx.mode, TxMode::Manual, "D-036");
    c.set_mode(TxMode::Auto);
    c.set_text("UPDATE t SET a = 1 WHERE id = 3");
    let mark = c.mark();
    c.run_at(0);
    c.wait_commit();
    assert!(!c.confirm_open(), "a DML on PostgreSQL asks after it ran");
    assert_eq!(
        c.heard_since(mark),
        [stmt("BEGIN"), typed("UPDATE t SET a = 1 WHERE id = 3")],
        "Hacivat's own transaction holds the statement; nothing kept"
    );
    assert_eq!(
        c.focused().as_deref(),
        Some("commit-safe"),
        "Roll back first"
    );
    c.tab_to("shift-tab", "commit-keep");
    c.keys("enter");
    wait_until(c.vcx, "the COMMIT", |_| {
        c.statements().iter().any(|s| s == "COMMIT")
    });
    c.wait_log("exec-confirm-committed");
    c.wait_run_end();
    assert!(!c.commit_open());
    assert!(
        matches!(c.marks().as_slice(), [ExecMarkState::Succeeded { .. }]),
        "{:?}",
        c.marks()
    );

    // Manual: the savepoint form; Keep joins the change to the user's transaction.
    c.set_mode(TxMode::Manual);
    let mark = c.mark();
    c.run_at(0);
    c.wait_commit();
    assert_eq!(
        c.heard_since(mark),
        [
            stmt("BEGIN"),
            stmt("SAVEPOINT hv_confirm"),
            typed("UPDATE t SET a = 1 WHERE id = 3"),
        ],
        "the user's transaction, then the savepoint, then the statement"
    );
    assert_eq!(c.focused().as_deref(), Some("commit-safe"), "Undo first");
    c.tab_to("shift-tab", "commit-keep");
    c.keys("enter");
    wait_until(c.vcx, "the badge to count the kept statement", |vcx| {
        vcx.cx
            .read(|cx| tx_badge::user_tx(c.id, cx))
            .is_some_and(|u| u.statements >= 1 && !u.failed)
    });
    c.wait_run_end();
    let after = c.heard_since(mark);
    assert_eq!(
        after.last(),
        Some(&stmt("RELEASE SAVEPOINT hv_confirm")),
        "Keep releases the savepoint: {after:?}"
    );
    assert!(
        !after.iter().any(
            |s| matches!(s, FakeCall::Statement(s) if s.starts_with("ROLLBACK") || s == "COMMIT")
        ),
        "{after:?}"
    );
    c.end(cx);
}

/// MySQL production (D-043, T26): a DML is confirmed before anything is sent (a table without
/// transactions keeps a write no rollback undoes): until the answer the connection hears no
/// call of any kind beyond Hacivat's own reads (no `UPDATE`, `SAVEPOINT`, `START TRANSACTION`).
/// The dialog offers neither "don't ask again" nor Execute all; Execute, reached from the
/// keyboard (Shift-Tab from Cancel, Enter), sends it, then the log and the gutter say it ran.
#[gpui::test]
fn mysql_production_update_is_confirmed_before_it_is_sent(cx: &mut TestAppContext) {
    let mut c = console(
        cx,
        profile("shop-prod", DbmsKind::MySql, EnvTag::Production),
        mysql(),
    );
    c.set_text("UPDATE t SET a = 1 WHERE id = 3");
    let mark = c.mark();
    c.run_at(0);
    c.wait_confirm();
    assert_eq!(c.heard_since(mark), [], "nothing before the answer");
    let buttons = c.buttons();
    assert!(buttons.contains(&"confirm-execute"), "{buttons:?}");
    assert!(!buttons.contains(&"confirm-suppress"), "{buttons:?}");
    assert!(!buttons.contains(&"confirm-execute-all"), "{buttons:?}");
    assert_eq!(c.focused().as_deref(), Some("confirm-cancel"));
    c.tab_to("shift-tab", "confirm-execute");
    c.keys("enter");
    wait_until(c.vcx, "the UPDATE", |_| {
        c.queries() == ["UPDATE t SET a = 1 WHERE id = 3"]
    });
    c.wait_run_end();
    assert!(
        !c.commit_open(),
        "MySQL never asks Keep / Undo after it ran"
    );
    assert!(
        matches!(c.marks().as_slice(), [ExecMarkState::Succeeded { .. }]),
        "{:?}",
        c.marks()
    );
    assert!(!c.log_ids().contains(&"exec-confirm-cancelled"));
    c.end(cx);
}

/// `DELETE FROM t` on production, from the keyboard: its name must be typed (exact bytes) in
/// the field; nothing is sent until Execute, Execute is off until the name matches, and Tab
/// from the field reaches Execute, which Enter answers (Enter in the field never does).
#[gpui::test]
fn production_delete_from_t_needs_the_name_typed(cx: &mut TestAppContext) {
    let mut c = prod_pg(cx);
    c.set_text("DELETE FROM t;");
    c.run_at(0);
    c.wait_confirm();
    let execute = |c: &Console| {
        c.vcx
            .cx
            .read(confirm::open_dialog_buttons)
            .into_iter()
            .find(|b| b.answer == ConfirmAnswer::Execute)
            .is_some_and(|b| b.enabled)
    };
    assert!(!execute(&c), "Execute waits for the name");
    assert!(!c.buttons().contains(&"confirm-suppress"));
    // From Cancel, Tab goes round to the field (the visual order: field, Copy, run, stop).
    c.tab_to("tab", "confirm-type");
    c.vcx.simulate_input("T");
    c.vcx.run_until_parked();
    assert!(!execute(&c), "letter case counts");
    c.keys("backspace");
    c.vcx.simulate_input("t");
    c.vcx.run_until_parked();
    assert!(execute(&c));
    c.keys("enter");
    assert!(c.confirm_open(), "Enter in the field never executes");
    assert!(!c.ever_sent("DELETE"), "{:?}", c.fake.call_log());
    let passed = c.tab_to("tab", "confirm-execute");
    // A name the keyboard can type has no Copy button: the field, then Execute.
    assert_eq!(passed, ["confirm-type"], "the field, then Execute");
    c.keys("enter");
    wait_until(c.vcx, "the DELETE", |_| c.ever_sent("DELETE FROM t"));
    c.end(cx);
}

/// The confirm-in-transaction deadline (D-014): with no answer, the prompt answers for the user
/// when its countdown ends; the statement is undone (`ROLLBACK TO SAVEPOINT`), never committed,
/// the user's transaction stays open, and Output says the statement was undone.
#[gpui::test]
fn the_confirm_in_transaction_deadline_undoes_the_statement_and_says_so(cx: &mut TestAppContext) {
    let c = prod_pg(cx);
    c.set_text("UPDATE t SET a = 1 WHERE id = 3");
    c.run_at(0);
    c.wait_commit();
    let (left, _) = c
        .vcx
        .cx
        .read(commit_prompt::countdown_of)
        .expect("the countdown");
    assert!(left.starts_with("4:") || left.starts_with("5:"), "{left}");
    // The executor's clock runs past the deadline (5 min, D-014).
    c.vcx
        .executor()
        .advance_clock(Duration::from_secs(5 * 60 + 1));
    c.vcx.run_until_parked();
    wait_until(c.vcx, "the undo", |_| {
        c.statements()
            .iter()
            .any(|s| s == "ROLLBACK TO SAVEPOINT hv_confirm")
    });
    c.wait_log("exec-confirm-undone");
    wait_until(c.vcx, "the prompt to close", |_| !c.commit_open());
    assert!(
        !c.statements().iter().any(|s| s == "COMMIT"),
        "{:?}",
        c.statements()
    );
    // Only the confirmed statement went: the user's transaction (Manual) is still open.
    assert_eq!(
        c.session.state().borrow().tx.status,
        TxStatus::InTx,
        "the user's transaction stays open"
    );
    c.end(cx);
}

/// Production never offers "don't ask again", nor Execute all (T26 fix round 2, N1/R1/R2):
/// two statements that each ask show only Execute, Skip, Skip all and Cancel. Off production
/// the same shape of script offers both.
#[gpui::test]
fn production_never_offers_dont_ask_again_nor_execute_all(cx: &mut TestAppContext) {
    let c = prod_pg(cx);
    c.run_all("CREATE INDEX i_a ON a (x);\nCREATE INDEX i_b ON b (y);");
    c.wait_confirm();
    let buttons = c.buttons();
    assert!(
        buttons.contains(&"confirm-execute") && buttons.contains(&"confirm-skip-all"),
        "statement 1 of 2: {buttons:?}"
    );
    assert!(!buttons.contains(&"confirm-suppress"), "{buttons:?}");
    assert!(!buttons.contains(&"confirm-execute-all"), "{buttons:?}");
    assert!(!c.ever_sent("CREATE INDEX"));
    c.end(cx);
}

#[gpui::test]
fn off_production_the_same_dialog_offers_both(cx: &mut TestAppContext) {
    let c = console(
        cx,
        profile("orders-staging", DbmsKind::Postgres, EnvTag::Staging),
        pg(),
    );
    c.run_all("UPDATE a SET x = 1;\nUPDATE b SET y = 2;");
    c.wait_confirm();
    let buttons = c.buttons();
    assert!(buttons.contains(&"confirm-suppress"), "{buttons:?}");
    assert!(buttons.contains(&"confirm-execute-all"), "{buttons:?}");
    assert!(!c.ever_sent("UPDATE"));
    c.end(cx);
}

// ---- the error policy (surface 7) ----------------------------------------------------------

fn one_text_row() -> FakeResultSet {
    FakeResultSet {
        columns: vec![(
            "v",
            LogicalType::Int {
                bits: 32,
                signed: true,
            },
        )],
        rows: hacivat_driver::fake::FakeRows::Literal(vec![vec![hacivat_values::Value::Int(1)]]),
    }
}

fn answering(prefix: &'static str) -> FakeQuery {
    FakeQuery {
        prefix,
        sets: vec![one_text_row()],
        ..Default::default()
    }
}

/// A script whose second statement (a write) fails inside the user's PostgreSQL transaction,
/// which fails with it: the run
/// pauses on the bar, which offers Roll back and continue (and no Retry, no Ignore); the answer
/// rolls the transaction back, runs the rest, and Output says so.
#[gpui::test]
fn error_policy_roll_back_and_continue(cx: &mut TestAppContext) {
    // A write (a read runs in a cursor savepoint, which its failure leaves).
    let missing = FakeQuery {
        prefix: "UPDATE missing",
        // The fake fails a statement once it has a result to fail in.
        sets: vec![one_text_row()],
        fail_after: Some((
            0,
            RawError {
                kind: RawErrorKind::Db,
                server: Some(ServerMessage {
                    sqlstate: Some("42P01".into()),
                    vendor_code: None,
                    severity: Some("ERROR".into()),
                    text: "relation \"missing\" does not exist".into(),
                    detail: None,
                    hint: None,
                    lang_hint: None,
                    position: None,
                }),
            },
        )),
        // PostgreSQL: an error inside a transaction fails it.
        tx_after: Some(TxStatus::Failed),
        ..Default::default()
    };
    let mut c = console(
        cx,
        profile("orders-dev", DbmsKind::Postgres, EnvTag::Dev),
        pg().queries(vec![
            FakeQuery {
                prefix: "BEGIN",
                tx_after: Some(TxStatus::InTx),
                ..Default::default()
            },
            answering("SELECT 1"),
            missing,
            answering("SELECT 3"),
        ]),
    );
    c.set_text("BEGIN");
    c.run_at(0);
    wait_until(c.vcx, "the user's transaction", |_| {
        let tx = c.session.state().borrow().tx.clone();
        tx.owner == TxOwner::User && tx.status == TxStatus::InTx
    });
    c.wait_run_end();
    c.run_all("SELECT 1;\nUPDATE missing SET a = 1 WHERE id = 1;\nSELECT 3;");
    wait_until(c.vcx, "the error bar", |vcx| {
        vcx.cx
            .read(|cx| exec_ui::error_bar::open_question(c.id, cx))
            .is_some()
    });
    let (_, _, offered) = c
        .vcx
        .cx
        .read(|cx| exec_ui::error_bar::open_question(c.id, cx))
        .expect("the question");
    assert_eq!(
        offered,
        [
            RunChoice::RollbackAndContinue,
            RunChoice::IgnoreAll,
            RunChoice::Stop
        ]
    );
    assert!(!c.queries().iter().any(|q| q == "SELECT 3"), "paused");
    // Fix round 1 (I5): from the keyboard: F6 moves the focus to the bar's first button (Roll
    // back and continue), Enter answers it.
    c.keys("f6");
    assert!(
        in_window(c.vcx, |window, cx| {
            exec_ui::error_bar::button_focus(c.id, cx)
                .first()
                .is_some_and(|(_, h)| h.is_focused(window))
        }),
        "F6 enters the bar on its first button"
    );
    // A focused button answers a whole press: Enter down, then up (GPUI's keyboard activation
    // fires on the key-up over the element that saw the key-down).
    c.press("enter");
    wait_until(c.vcx, "the rollback and the rest", |_| {
        c.statements().iter().any(|s| s == "ROLLBACK")
            && c.queries().last().is_some_and(|q| q == "SELECT 3")
    });
    c.wait_log("exec-run-rolled-back-continue");
    c.wait_run_end();
    assert!(
        c.vcx
            .cx
            .read(|cx| exec_ui::error_bar::open_question(c.id, cx))
            .is_none()
    );
    c.end(cx);
}

// ---- parameters and Run as one (surfaces 8, 9, 10) ------------------------------------------

/// The parameter prompt into a bound run: the value is bound (never spliced), the gutter marks
/// the statement, and the prompt asks again next time with the value remembered.
#[gpui::test]
fn params_prompt_into_a_bound_run(cx: &mut TestAppContext) {
    let c = console(
        cx,
        profile("orders-dev", DbmsKind::Postgres, EnvTag::Dev),
        pg(),
    );
    c.set_text("SELECT * FROM t WHERE id = :id");
    c.run_at(0);
    wait_until(c.vcx, "the parameter prompt", |vcx| {
        vcx.cx.read(|cx| params_prompt::open_prompt(cx).is_some())
            && layer_ids(vcx).contains(&params_prompt::PARAMS_LAYER_ID)
    });
    assert!(c.queries().is_empty(), "nothing sent before the values");
    let prompt = c.vcx.cx.read(params_prompt::open_prompt).expect("open");
    c.vcx
        .cx
        .update(|cx| prompt.update(cx, |p, cx| p.set_text(0, "42", cx)));
    in_window(c.vcx, |window, cx| {
        prompt.update(cx, |p, cx| p.submit(window, cx))
    });
    wait_until(c.vcx, "the bound query", |_| !c.queries().is_empty());
    assert_eq!(c.queries(), ["SELECT * FROM t WHERE id = $1"]);
    let binds: Vec<Vec<BindValue>> = c
        .fake
        .typed_log()
        .into_iter()
        .filter_map(|call| match call {
            FakeTypedCall::Binds(b) => Some(b),
            _ => None,
        })
        .collect();
    assert_eq!(
        binds,
        [vec![BindValue::Typed {
            hint: LogicalType::Int {
                bits: 64,
                signed: true
            },
            text: Arc::from("42"),
        }]]
    );
    assert!(!c.ever_sent("= 42"), "never spliced");
    c.wait_run_end();
    assert!(
        matches!(c.marks().as_slice(), [ExecMarkState::Succeeded { .. }]),
        "{:?}",
        c.marks()
    );
    // Fix round 1 (I6): the next Run asks again, its field filled with the remembered 42.
    c.run_at(0);
    wait_until(c.vcx, "the prompt again", |vcx| {
        vcx.cx.read(|cx| params_prompt::open_prompt(cx).is_some())
            && layer_ids(vcx).contains(&params_prompt::PARAMS_LAYER_ID)
    });
    let again = c.vcx.cx.read(params_prompt::open_prompt).expect("open");
    let (text, remembered) = c.vcx.cx.read(|cx| {
        let p = again.read(cx);
        (p.text(0, cx), p.prompts()[0].remembered.is_some())
    });
    assert_eq!(text.as_deref(), Some("42"));
    assert!(remembered, "the value is marked remembered");
    c.end(cx);
}

/// Run as one (the console's selection policy, CHOOSE-06): the selection goes in one request,
/// and each of its result sets lands in its own tab, untyped.
#[gpui::test]
fn run_as_one_lands_in_untyped_tabs(cx: &mut TestAppContext) {
    let text_set = |name: &'static str| FakeResultSet {
        columns: vec![(
            name,
            LogicalType::Text {
                max_chars: None,
                fixed: false,
            },
        )],
        rows: hacivat_driver::fake::FakeRows::Literal(vec![vec![hacivat_values::Value::Text(
            "1".into(),
        )]]),
    };
    let script = "SELECT 1 AS a;\nSELECT 2 AS b;";
    let c = console(
        cx,
        profile("orders-dev", DbmsKind::Postgres, EnvTag::Dev),
        pg().queries(vec![FakeQuery {
            prefix: "SELECT 1 AS a;",
            sets: vec![text_set("a"), text_set("b")],
            ..Default::default()
        }]),
    );
    c.vcx.cx.update(|cx| {
        let policy = orchestrator::policy_of(c.id, cx);
        orchestrator::set_policy(
            c.id,
            hacivat_sql_editor::RunPolicy {
                selection_as_one: true,
                ..policy
            },
            cx,
        );
    });
    c.run_all(script);
    wait_until(c.vcx, "the one request", |_| !c.queries().is_empty());
    assert_eq!(c.queries(), [script], "one request");
    c.wait_run_end();
    let tabs = || {
        c.vcx.cx.read(|cx| {
            Consoles::get(cx, c.id)
                .and_then(|s| s.results.clone())
                .map(|r| {
                    r.read(cx)
                        .tabs()
                        .iter()
                        .map(|t| t.untyped())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    };
    wait_until(c.vcx, "two result tabs", |_| tabs().len() == 2);
    assert_eq!(tabs(), [true, true], "both untyped");
    c.end(cx);
}

// ---- the idle toast and the slow cancel (surfaces 5, 6) -------------------------------------

/// The idle toast's Keep open: the toast goes, nothing is sent, the user's transaction and its
/// badge stay.
#[gpui::test]
fn idle_toast_keep_leaves_the_transaction_open(cx: &mut TestAppContext) {
    let c = console(
        cx,
        profile("orders-staging", DbmsKind::Postgres, EnvTag::Staging),
        pg(),
    );
    for sql in ["BEGIN", "UPDATE t SET a = 1 WHERE id = 3"] {
        let _ticket = c.session.submit(Request::Exec {
            sql: sql.to_string(),
            opts: hacivat_driver::ExecOpts::default(),
            origin: ExecOrigin::User,
        });
    }
    wait_until(c.vcx, "the user's transaction", |vcx| {
        vcx.cx.read(|cx| tx_badge::user_tx(c.id, cx)).is_some()
    });
    c.vcx
        .cx
        .update(|cx| idle_toast::show(c.session.id(), 10, cx));
    c.vcx.run_until_parked();
    let heard = c.fake.call_log().len();
    let toast = c
        .vcx
        .cx
        .read(|cx| idle_toast::toast_id(c.session.id(), cx))
        .expect("the idle toast");
    let keep: &'static str = Box::leak(format!("button-toast-action-{toast}-2").into_boxed_str());
    click(c.vcx, keep);
    c.vcx.run_until_parked();
    assert!(
        c.vcx.cx.read(idle_toast::shown).is_empty(),
        "the toast went"
    );
    assert_eq!(c.fake.call_log().len(), heard, "nothing was sent");
    assert_eq!(c.session.state().borrow().tx.status, TxStatus::InTx);
    assert!(c.vcx.cx.read(|cx| tx_badge::user_tx(c.id, cx)).is_some());
    c.end(cx);
}

/// A cancel the server ignores: the slow-cancel toast after 10 s, then the second Stop opens
/// the escalation dialog on Keep waiting; Enter keeps waiting: nothing is terminated or
/// disconnected, the session is still cancelling, and the gutter shows the hourglass.
#[gpui::test]
fn slow_cancel_into_the_dialog_then_keep_waiting(cx: &mut TestAppContext) {
    let deaf = FakeQuery {
        prefix: "SELECT pg_sleep(600)",
        first_delay: Duration::from_secs(600),
        ignores_cancel: true,
        ..Default::default()
    };
    let c = console_with(
        cx,
        profile("orders-dev", DbmsKind::Postgres, EnvTag::Dev),
        pg().queries(vec![deaf]),
        Some(FakeDriver::new(DbmsKind::Postgres)),
    );
    c.set_text("SELECT pg_sleep(600)");
    c.run_at(0);
    wait_until(c.vcx, "the statement to run", |_| {
        matches!(c.marks().as_slice(), [ExecMarkState::Running { .. }])
    });
    assert!(run(c.vcx, "exec.cancel"));
    wait_until(c.vcx, "the session to cancel", |_| {
        matches!(
            c.session.state().borrow().state,
            SessionState::Cancelling { .. }
        )
    });
    // The toast comes after the session's 10 s mark (real time on the core runtime).
    c.vcx.executor().allow_parking();
    let deadline = std::time::Instant::now() + Duration::from_secs(40);
    while c.vcx.cx.read(escalation::slow_toasts).is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the slow-cancel toast"
        );
        std::thread::sleep(Duration::from_millis(20));
        c.vcx.run_until_parked();
    }
    // The second Stop: the dialog, Keep waiting focused.
    assert!(run(c.vcx, "exec.cancel"));
    c.vcx.run_until_parked();
    assert!(c.vcx.cx.read(|cx| escalation::dialog_open(c.id, cx)));
    assert_eq!(
        in_window(c.vcx, |window, cx| parts::focused(window, cx)).as_deref(),
        Some("escalation-keep")
    );
    c.vcx.simulate_keystrokes("enter");
    c.vcx.run_until_parked();
    assert!(!c.vcx.cx.read(|cx| escalation::dialog_open(c.id, cx)));
    let side = c.side.clone().expect("the side connection");
    assert!(
        side.executed().is_empty(),
        "nothing terminated: {:?}",
        side.executed()
    );
    assert!(matches!(
        c.session.state().borrow().state,
        SessionState::Cancelling { .. }
    ));
    assert!(
        matches!(c.marks().as_slice(), [ExecMarkState::Escalated { .. }]),
        "{:?}",
        c.marks()
    );
    c.end(cx);
}

// ---- history (surface 11) -------------------------------------------------------------------

/// History's Insert and run goes through the same gate as any Run: a recorded `DELETE` without
/// a `WHERE` inserts, then asks (the calm confirmation off production) before anything is sent;
/// Cancel sends nothing and says so.
#[cfg(unix)]
#[gpui::test]
fn history_insert_and_run_meets_the_gate(cx: &mut TestAppContext) {
    let mut c = console(
        cx,
        profile("orders-dev", DbmsKind::Postgres, EnvTag::Dev),
        pg(),
    );
    wait_until(c.vcx, "the history store", |vcx| {
        vcx.cx.read(|cx| hacivat_app::history::store(cx).is_some())
    });
    let store = c
        .vcx
        .cx
        .read(hacivat_app::history::store)
        .expect("the history store");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after the epoch")
        .as_millis() as i64;
    store
        .sink()
        .try_send(Arc::new(history_record(
            c.profile,
            "DELETE FROM orders;",
            now - 60_000,
        )))
        .expect("room in the sink");
    assert!(run(c.vcx, "history.open"));
    wait_until(c.vcx, "the dialog's first answer", |vcx| {
        vcx.cx.read(|cx| {
            hacivat_app::history::dialog::shown(cx)
                .is_some_and(|s| s.loaded && !s.statements.is_empty())
        })
    });
    c.vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-enter"
    } else {
        "ctrl-enter"
    });
    c.vcx.run_until_parked();
    assert_eq!(editor_text(c.vcx, c.id), "DELETE FROM orders;");
    c.wait_confirm();
    assert!(!c.ever_sent("DELETE"), "{:?}", c.fake.call_log());
    // Fix round 1 (I5): Escape answers Cancel.
    c.keys("escape");
    c.wait_log("exec-confirm-cancelled");
    assert!(!c.ever_sent("DELETE"), "{:?}", c.fake.call_log());
    c.end(cx);
}

// ---- keyboard-only completion (fix round 1, I5) ---------------------------------------------

/// The calm confirmation off production, from the keyboard: the focus starts on Cancel, Tab
/// goes Execute → Execute and don't ask again → Cancel (the visual order), and Enter on Execute
/// sends the statement.
#[gpui::test]
fn calm_confirmation_by_keyboard(cx: &mut TestAppContext) {
    let mut c = console(
        cx,
        profile("orders-staging", DbmsKind::Postgres, EnvTag::Staging),
        pg(),
    );
    c.set_text("UPDATE a SET x = 1;");
    c.run_at(0);
    c.wait_confirm();
    assert_eq!(c.focused().as_deref(), Some("confirm-cancel"));
    c.keys("tab");
    let cycle = c.tab_to("tab", "confirm-cancel");
    assert_eq!(cycle, ["confirm-execute", "confirm-suppress"]);
    c.tab_to("tab", "confirm-execute");
    assert!(!c.ever_sent("UPDATE a"));
    c.keys("enter");
    wait_until(c.vcx, "the UPDATE", |_| c.ever_sent("UPDATE a SET x = 1"));
    c.end(cx);
}

/// A production script of two statements that each ask, from the keyboard: Tab to Skip and
/// Enter skips the first (never sent); the second asks in turn, and Shift-Tab from Cancel to
/// Execute and Enter sends only it.
#[gpui::test]
fn multi_unit_confirmation_by_keyboard(cx: &mut TestAppContext) {
    let mut c = prod_pg(cx);
    c.run_all("CREATE INDEX i_a ON a (x);\nCREATE INDEX i_b ON b (y);");
    c.wait_confirm();
    assert_eq!(c.focused().as_deref(), Some("confirm-cancel"));
    c.tab_to("shift-tab", "confirm-skip");
    c.keys("enter");
    wait_until(c.vcx, "the second statement's question", |_| {
        c.vcx
            .cx
            .read(confirm::open_dialog_buttons)
            .iter()
            .all(|b| b.id != "confirm-skip-all")
            && c.confirm_open()
    });
    c.arm(confirm::ARM_DELAY);
    c.tab_to("shift-tab", "confirm-execute");
    c.keys("enter");
    wait_until(c.vcx, "the second CREATE INDEX", |_| {
        c.ever_sent("CREATE INDEX i_b")
    });
    c.wait_run_end();
    assert!(
        !c.ever_sent("CREATE INDEX i_a"),
        "the skipped one is never sent"
    );
    c.end(cx);
}

/// The staging six-button footer at the 960 x 600 minimum, from the keyboard: the focus starts
/// on Cancel and Tab follows the footer as drawn (Execute → Execute all → Execute and don't ask
/// again → Skip → Skip all → Cancel); Execute all, by Enter, runs both statements without a
/// second question.
#[gpui::test]
fn staging_footer_tab_order_is_visual(cx: &mut TestAppContext) {
    let mut c = console(
        cx,
        profile("orders-staging", DbmsKind::Postgres, EnvTag::Staging),
        pg(),
    );
    in_window(c.vcx, |window, cx| {
        window.resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
        window.bounds_changed(cx);
    });
    c.vcx.run_until_parked();
    c.run_all("UPDATE a SET x = 1;\nUPDATE b SET y = 2;");
    c.wait_confirm();
    assert_eq!(c.focused().as_deref(), Some("confirm-cancel"));
    c.keys("tab");
    let cycle = c.tab_to("tab", "confirm-cancel");
    assert_eq!(
        cycle,
        [
            "confirm-execute",
            "confirm-execute-all",
            "confirm-suppress",
            "confirm-skip",
            "confirm-skip-all",
        ]
    );
    c.tab_to("tab", "confirm-execute-all");
    c.keys("enter");
    wait_until(c.vcx, "both UPDATEs", |_| {
        c.ever_sent("UPDATE a SET x = 1") && c.ever_sent("UPDATE b SET y = 2")
    });
    c.wait_run_end();
    assert!(!c.confirm_open(), "Execute all answered the second too");
    c.end(cx);
}

/// The chooser from the keyboard: Run between two statements asks; Enter runs the preselected
/// statement only; Down then Enter runs the whole script.
#[gpui::test]
fn chooser_by_keyboard(cx: &mut TestAppContext) {
    let mut c = console(
        cx,
        profile("orders-dev", DbmsKind::Postgres, EnvTag::Dev),
        pg(),
    );
    c.set_text("SELECT 1;\nSELECT 2;");
    c.run_at(9);
    assert!(
        c.vcx.cx.read(|cx| exec_ui::chooser::is_open(c.id, cx)),
        "Run asks"
    );
    assert!(c.queries().is_empty());
    // Enter runs the preselected statement only.
    c.keys("enter");
    wait_until(c.vcx, "one statement", |_| !c.queries().is_empty());
    c.wait_run_end();
    assert_eq!(c.queries(), ["SELECT 1"]);
    // Down moves to the whole script; Enter runs both statements.
    c.run_at(9);
    c.keys("down");
    c.keys("enter");
    wait_until(c.vcx, "the whole script", |_| c.queries().len() == 3);
    c.wait_run_end();
    assert_eq!(c.queries()[1..], ["SELECT 1", "SELECT 2"]);
    c.end(cx);
}

/// A stored history entry of `profile` (Task 17's record) with its masked text `sql`.
fn history_record(profile: ProfileId, sql: &str, at_ms: i64) -> hacivat_exec::HistoryRecord {
    hacivat_exec::HistoryRecord {
        ts_start_ms: at_ms,
        duration_ms: 12,
        profile,
        database: Some("orders".into()),
        schema: Some("public".into()),
        console: 1,
        origin: hacivat_exec::HistoryOrigin::Console,
        statement_masked: Arc::from(sql),
        text_hash: [0; 32],
        fingerprint: 0,
        params_masked: None,
        outcome: hacivat_exec::Outcome::Ok,
        rows_affected: None,
        rows_fetched: Some(0),
        error_code: None,
        error_message: None,
        tx_mode: TxMode::Auto,
        run: None,
        redacted: false,
    }
}

// ---- m4b-demofix-10 (PO demo F29): Roll back where the refusal is told ------------------------

use std::cell::RefCell;
use std::rc::Rc;

use hacivat_app::console::tx_badge::LineRollback;
use hacivat_app::exec_ui::tx::RollbackPress;
use hacivat_app::results::output_view::{press_rollback, says_only_rollback};
use hacivat_session::session::TxKey;

/// [`pg`] whose session also answers `extra` on its plain path.
fn pg_plus(extra: Vec<FakeExec>) -> FakeDriver {
    FakeDriver::new(DbmsKind::Postgres)
        .backend(7)
        .tracks_transactions()
        .exec(
            reads("SHOW standard_conforming_strings", vec!["on"])
                .into_iter()
                .chain(reads(
                    "SELECT pg_catalog.current_setting('standard_conforming_strings')",
                    vec!["on", "\"$user\", public"],
                ))
                .chain(extra)
                .collect(),
        )
}

/// A server error that fails the user's PostgreSQL transaction.
fn relation_missing() -> RawError {
    RawError {
        kind: RawErrorKind::Db,
        server: Some(ServerMessage {
            sqlstate: Some("42P01".into()),
            vendor_code: None,
            severity: Some("ERROR".into()),
            text: "relation \"missing\" does not exist".into(),
            detail: None,
            hint: None,
            lang_hint: None,
            position: None,
        }),
    }
}

/// A write that fails inside the user's PostgreSQL transaction and fails it (a run's unit).
fn failing_write() -> FakeQuery {
    FakeQuery {
        prefix: "UPDATE missing",
        // The fake fails a statement once it has a result to fail in.
        sets: vec![one_text_row()],
        fail_after: Some((0, relation_missing())),
        tx_after: Some(TxStatus::Failed),
        ..Default::default()
    }
}

/// The same failing write on the session's plain path (`Request::Exec`).
fn failing_exec() -> FakeExec {
    FakeExec {
        prefix: "UPDATE missing",
        result: Err(relation_missing()),
        delay: Duration::ZERO,
        tx_after: Some(TxStatus::Failed),
        panics: false,
    }
}

const FAILING_WRITE: &str = "UPDATE missing SET a = 1 WHERE id = 1";

/// A PostgreSQL console in Manual mode whose session fails `UPDATE missing` (as many times as
/// asked) and answers `SELECT 2`.
fn f29_console(cx: &mut TestAppContext, lang: &str, failures: usize) -> Console {
    let mut queries: Vec<FakeQuery> = (0..failures).map(|_| failing_write()).collect();
    queries.extend((0..4).map(|_| answering("SELECT 2")));
    let fake = pg_plus((0..failures).map(|_| failing_exec()).collect()).queries(queries);
    let c = console_in(
        cx,
        lang,
        profile("orders-dev", DbmsKind::Postgres, EnvTag::Dev),
        fake,
        None,
    );
    enable_registry(c.vcx);
    c.set_mode(TxMode::Manual);
    c
}

impl Console {
    /// Each Output line that says only a rollback is accepted, oldest first: its `seq` and
    /// the failed transaction it was written in.
    fn refusals(&self) -> Vec<(u64, Option<TxKey>)> {
        self.vcx.cx.read(|cx| {
            Consoles::get(cx, self.id)
                .map(|s| {
                    s.log
                        .lines()
                        .iter()
                        .filter(|l| says_only_rollback(&l.msg))
                        .map(|l| (l.seq, l.tx))
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    fn serial(&self) -> u64 {
        self.session.state().borrow().tx.serial
    }

    fn status(&self) -> TxStatus {
        self.session.state().borrow().tx.status
    }

    /// Runs the failing write and waits for the user's transaction to fail (the badge too).
    fn fail_the_transaction(&self) {
        self.set_text(FAILING_WRITE);
        self.run_at(0);
        self.wait_failed();
        self.wait_run_end();
    }

    fn wait_failed(&self) {
        wait_until(self.vcx, "the user's transaction to fail", |vcx| {
            let tx = self.session.state().borrow().tx.clone();
            tx.owner == TxOwner::User
                && tx.status == TxStatus::Failed
                && vcx
                    .cx
                    .read(|cx| tx_badge::failed_key(self.id, cx))
                    .is_some_and(|k| k.serial == tx.serial)
        });
    }

    /// Runs `SELECT 2` in the failed transaction: it is not sent, and Output says only a
    /// rollback is accepted now. Answers that line's `seq` and transaction.
    fn refused_line(&self) -> (u64, TxKey) {
        let before = self.refusals().len();
        self.set_text("SELECT 2");
        self.run_at(0);
        wait_until(self.vcx, "the refusal in Output", |_| {
            self.refusals().len() > before
        });
        self.wait_run_end();
        assert!(!self.queries().iter().any(|q| q == "SELECT 2"), "not sent");
        let (seq, tx) = *self.refusals().last().expect("the refusal");
        (seq, tx.expect("the refusal names its failed transaction"))
    }

    fn rollbacks_sent(&self) -> usize {
        self.statements()
            .iter()
            .filter(|s| s.starts_with("ROLLBACK"))
            .count()
    }

    fn line_rollback(&self, tx: TxKey) -> LineRollback {
        self.vcx
            .cx
            .read(|cx| tx_badge::line_rollback(self.id, tx, cx))
    }

    fn press_line(&self, tx: TxKey) -> Option<RollbackPress> {
        self.vcx.cx.update(|cx| press_rollback(self.id, tx, cx))
    }

    fn show_output(&self) {
        self.vcx.cx.update(|cx| {
            let results = Consoles::get(cx, self.id)
                .and_then(|s| s.results.clone())
                .expect("the console's results");
            results.update(cx, |r, cx| {
                r.set_active(hacivat_app::results::ActiveResult::Output, cx)
            });
        });
        redraw_full(self.vcx);
    }

    /// The text of the Roll back of line `seq`, as drawn (with the Output tab shown: the
    /// fake's failing write leaves a result tab in front).
    fn rollback_label(&self, seq: u64) -> Option<String> {
        self.show_output();
        text_of(self.vcx, &format!("button-label-log-rollback-{seq}"))
    }

    /// Runs `sql` on the session's plain path, as the user, and waits for its answer: whether
    /// it succeeded.
    fn exec(&self, sql: &str) -> bool {
        let ticket = self.session.submit(Request::Exec {
            sql: sql.to_string(),
            opts: hacivat_driver::ExecOpts::default(),
            origin: ExecOrigin::User,
        });
        futures::executor::block_on(ticket.reply)
            .expect("the actor replies")
            .is_ok()
    }

    /// Everything sent so far has reached the session (a sentinel internal read is answered
    /// only after every request queued before it).
    fn barrier(&self) {
        self.vcx.run_until_parked();
        let ticket = self.session.submit(Request::Exec {
            sql: "SELECT 'barrier'".to_string(),
            opts: hacivat_driver::ExecOpts::default(),
            origin: ExecOrigin::Internal { idempotent: true },
        });
        let _ = futures::executor::block_on(ticket.reply);
        self.vcx.run_until_parked();
    }

    fn toasts(&self) -> Vec<String> {
        in_window(self.vcx, |window, _| window.refresh());
        toast_texts(self.vcx)
    }
}

fn rollback_selector(seq: u64) -> &'static str {
    Box::leak(format!("button-log-rollback-{seq}").into_boxed_str())
}

/// The buttons declared in one fresh frame, as (name, disabled).
fn declared_buttons(vcx: &VisualTestContext) -> Vec<(String, bool)> {
    use hacivat_ui::popover::{a11y_record, a11y_take};
    a11y_record();
    vcx.cx.update(|cx| cx.refresh_windows());
    vcx.run_until_parked();
    a11y_take()
        .into_iter()
        .filter(|d| d.role == Some(gpui::Role::Button))
        .map(|d| (d.name.to_string(), d.disabled))
        .collect()
}

/// The strings of one language the F29 tests read.
struct F29Words {
    lang: &'static str,
    roll_back: &'static str,
    rolled_back: &'static str,
    roll_back_name: &'static str,
    rolled_back_name: &'static str,
    already_ended: &'static str,
}

const EN: F29Words = F29Words {
    lang: "en",
    roll_back: "Roll back",
    rolled_back: "Rolled back",
    roll_back_name: "Roll back the failed transaction",
    rolled_back_name: "The failed transaction was rolled back",
    already_ended: "That transaction has already ended; nothing was rolled back.",
};

const TR: F29Words = F29Words {
    lang: "tr",
    roll_back: "Rollback et",
    rolled_back: "Rollback edildi",
    roll_back_name: "Başarısız transaction'ı rollback et",
    rolled_back_name: "Başarısız transaction rollback edildi",
    already_ended: "O transaction zaten sona ermiş; hiçbir şey rollback edilmedi.",
};

/// PO demo F29: in Manual mode a statement that fails inside the transaction fails it, and the
/// next statements are not sent; the newest of their Output lines carries the badge's Roll back
/// (the older one stays plain), named for what it rolls back. From the keyboard (a Tab stop,
/// Enter, with an older line selected) it rolls the transaction back as the badge does (one
/// `ROLLBACK`, Output says so, the badge goes, no go to source, the focus back on the log);
/// the line's action is then a disabled "Rolled back". When a later transaction fails, the old
/// line's action stays spent; the new refusal's own Roll back, clicked, ends the new one.
fn rollback_from_output(cx: &mut TestAppContext, w: F29Words) {
    let mut c = f29_console(cx, w.lang, 2);
    c.fail_the_transaction();
    let (older, tx) = c.refused_line();
    let (first, same) = c.refused_line();
    assert_eq!(tx, same, "one transaction");
    // The log's own focus (a press on a line without a button).
    c.show_output();
    let log_focus = handle_of(c.vcx, "log-row-0");
    assert_eq!(tx.serial, c.serial());
    assert!(matches!(c.line_rollback(tx), LineRollback::Live(_)));
    // Only the newest refusal of the transaction carries the action (M3).
    assert_eq!(c.rollback_label(first).as_deref(), Some(w.roll_back));
    assert_eq!(c.rollback_label(older), None, "the older line stays plain");
    let buttons = declared_buttons(c.vcx);
    assert!(
        buttons.contains(&(w.roll_back_name.to_string(), false)),
        "named for what it rolls back: {buttons:?}"
    );
    // M4: an older line is selected; Enter on the button presses it, never go to source.
    let host = c
        .vcx
        .cx
        .read(|cx| hacivat_app::results::view::hosts(cx).into_iter().next())
        .expect("the results tile");
    let list = c
        .vcx
        .cx
        .read(|cx| host.read(cx).log_list(c.id))
        .expect("the log list");
    let older_ix = c.vcx.cx.read(|cx| {
        list.read(cx)
            .rows()
            .lines()
            .iter()
            .position(|l| l.seq == older)
            .expect("the older line is shown")
    });
    c.vcx
        .cx
        .update(|cx| list.update(cx, |l, cx| l.rows_mut(cx).select(older_ix)));
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let results = c.vcx.cx.read(|cx| {
        Consoles::get(cx, c.id)
            .and_then(|s| s.results.clone())
            .expect("the console's results")
    });
    c.vcx.cx.update(|cx| {
        cx.subscribe(
            &results,
            move |_, e: &hacivat_app::results::ResultsEvent, _| sink.borrow_mut().push(e.clone()),
        )
        .detach();
    });
    // From the keyboard: a Tab stop; Enter presses it.
    let sel = rollback_selector(first);
    c.show_output();
    let handle = handle_of(c.vcx, sel);
    assert!(tab_order(c.vcx).contains(&handle), "a Tab stop");
    in_window(c.vcx, |window, cx| window.focus(&handle, cx));
    c.vcx.run_until_parked();
    assert_eq!(c.rollbacks_sent(), 0);
    c.press("enter");
    wait_until(c.vcx, "the rollback", |_| c.status() == TxStatus::Idle);
    c.wait_log("exec-tx-rolled-back");
    assert_eq!(c.rollbacks_sent(), 1);
    assert!(
        !events
            .borrow()
            .iter()
            .any(|e| matches!(e, hacivat_app::results::ResultsEvent::GoToSource { .. })),
        "{:?}",
        events.borrow()
    );
    // M2: the focus is back on the log.
    assert_focus_on(c.vcx, "the log", &log_focus);
    wait_until(c.vcx, "the badge to go", |vcx| {
        vcx.cx.read(|cx| tx_badge::user_tx(c.id, cx)).is_none()
    });
    // Spent: a disabled "Rolled back".
    assert_eq!(c.line_rollback(tx), LineRollback::Ended);
    assert_eq!(c.rollback_label(first).as_deref(), Some(w.rolled_back));
    let buttons = declared_buttons(c.vcx);
    assert!(
        buttons.contains(&(w.rolled_back_name.to_string(), true)),
        "{buttons:?}"
    );
    assert!(
        !buttons.iter().any(|(name, _)| name == w.roll_back_name),
        "no Roll back is left: {buttons:?}"
    );

    // A later transaction fails: the old line's action never ends it.
    c.fail_the_transaction();
    assert_eq!(c.line_rollback(tx), LineRollback::Ended);
    assert_eq!(c.rollback_label(first).as_deref(), Some(w.rolled_back));
    assert_eq!(c.press_line(tx), None, "a spent action takes no press");
    click(c.vcx, sel);
    c.barrier();
    assert_eq!(c.rollbacks_sent(), 1, "the old line sent nothing");
    assert_eq!(c.status(), TxStatus::Failed);
    // The new refusal's own Roll back ends the new transaction.
    let (second, tx2) = c.refused_line();
    assert!(second > first && tx2.serial > tx.serial);
    assert!(matches!(c.line_rollback(tx2), LineRollback::Live(_)));
    assert_eq!(c.rollback_label(second).as_deref(), Some(w.roll_back));
    click(c.vcx, rollback_selector(second));
    wait_until(c.vcx, "the second rollback", |_| {
        c.status() == TxStatus::Idle
    });
    assert_eq!(c.rollbacks_sent(), 2);
    wait_until(c.vcx, "the badge to go again", |vcx| {
        vcx.cx.read(|cx| tx_badge::user_tx(c.id, cx)).is_none()
    });
    assert_eq!(c.rollback_label(second).as_deref(), Some(w.rolled_back));
    assert_eq!(c.rollback_label(first).as_deref(), Some(w.rolled_back));
    c.end(cx);
}

#[gpui::test]
fn the_refusal_in_output_rolls_back_its_own_transaction_only(cx: &mut TestAppContext) {
    rollback_from_output(cx, EN);
}

#[gpui::test]
fn the_refusal_in_output_rolls_back_its_own_transaction_only_tr(cx: &mut TestAppContext) {
    rollback_from_output(cx, TR);
}

/// Fix round 1 (M1, I3): a toast's Roll back is its transaction's. The refused Commit's toast
/// offers it; pressed after that transaction ended and another failed, it sends nothing and
/// says that transaction has already ended; a fresh one ends the new transaction.
/// The newest drawn toast action button (`button-toast-action-<id>-0`), if any.
fn toast_action(vcx: &mut VisualTestContext) -> Option<&'static str> {
    vcx.cx
        .read(hacivat_ui::toast::ToastQueue::visible_ids)
        .into_iter()
        .rev()
        .map(|id| &*Box::leak(format!("button-toast-action-{id}-0").into_boxed_str()))
        .find(|sel| vcx.debug_bounds(sel).is_some())
}

fn stale_toast(cx: &mut TestAppContext, w: F29Words) {
    let c = f29_console(cx, w.lang, 2);
    c.fail_the_transaction();
    // A Commit the failed transaction refuses: its toast offers Roll back.
    c.vcx
        .cx
        .update(|cx| hacivat_app::exec_ui::tx::end_tx(c.id, true, cx).detach());
    wait_until_mut(c.vcx, "the refused Commit's toast", |vcx| {
        redraw_full(vcx);
        toast_action(vcx).is_some()
    });
    let old = toast_action(c.vcx).expect("the toast's Roll back");
    let label = old.replacen("button-", "button-label-", 1);
    assert_eq!(text_of(c.vcx, &label).as_deref(), Some(w.roll_back));
    // The transaction ends elsewhere (the badge), and another one fails.
    assert!(c.vcx.cx.update(|cx| tx_badge::press(c.id, false, cx)));
    wait_until(c.vcx, "the rollback", |_| c.status() == TxStatus::Idle);
    assert_eq!(c.rollbacks_sent(), 1);
    c.fail_the_transaction();
    redraw_full(c.vcx);
    click(c.vcx, old);
    c.barrier();
    assert_eq!(c.rollbacks_sent(), 1, "the stale toast sent nothing");
    assert_eq!(c.status(), TxStatus::Failed);
    wait_until(c.vcx, "the note", |_| {
        c.toasts().iter().any(|t| t == w.already_ended)
    });
    // A fresh refused Commit: its toast ends the new transaction.
    c.vcx
        .cx
        .update(|cx| hacivat_app::exec_ui::tx::end_tx(c.id, true, cx).detach());
    wait_until_mut(c.vcx, "the fresh toast", |vcx| {
        redraw_full(vcx);
        toast_action(vcx).is_some_and(|sel| sel != old)
    });
    let fresh = toast_action(c.vcx).expect("the fresh toast's Roll back");
    click(c.vcx, fresh);
    wait_until(c.vcx, "the rollback", |_| c.status() == TxStatus::Idle);
    assert_eq!(c.rollbacks_sent(), 2);
    c.end(cx);
}

#[gpui::test]
fn a_stale_toast_never_rolls_back_a_later_transaction(cx: &mut TestAppContext) {
    stale_toast(cx, EN);
}

#[gpui::test]
fn a_stale_toast_never_rolls_back_a_later_transaction_tr(cx: &mut TestAppContext) {
    stale_toast(cx, TR);
}

/// Fix round 1 (I3): the session checks the transaction when it takes the rollback. A
/// `RollbackFailed` that waited behind a plain `ROLLBACK` (which ended its transaction) is
/// refused: one `ROLLBACK` is sent, and the UI says the transaction had already ended.
#[gpui::test]
fn a_queued_rollback_of_an_ended_transaction_is_refused_when_taken(cx: &mut TestAppContext) {
    let c = f29_console(cx, "en", 1);
    c.fail_the_transaction();
    let key = c
        .vcx
        .cx
        .read(|cx| hacivat_app::exec_ui::tx::failed_tx_key(c.id, cx))
        .expect("the failed transaction");
    // The plain ROLLBACK is queued first; the keyed one is taken after it ended the
    // transaction.
    let plain = c.session.submit(Request::Exec {
        sql: "ROLLBACK".into(),
        opts: hacivat_driver::ExecOpts::default(),
        origin: ExecOrigin::User,
    });
    let keyed = c.session.submit(Request::Tx(TxCommand::RollbackFailed {
        serial: key.serial,
    }));
    futures::executor::block_on(plain.reply)
        .expect("the actor replies")
        .expect("the ROLLBACK");
    let refused = futures::executor::block_on(keyed.reply).expect("the actor replies");
    assert_eq!(
        refused.map(|_| ()).map_err(|e| e.kind),
        Err(hacivat_session::session::ExecErrorKind::Tx(
            hacivat_session::session::TxError::AlreadyEnded
        ))
    );
    assert_eq!(c.rollbacks_sent(), 1);
    c.end(cx);
}

/// Fix round 1 (I3): a Roll back waits while the session runs a request (here the user's own
/// slow `ROLLBACK`): the line's action is disabled, and a press sends nothing and says so.
#[gpui::test]
fn the_refusals_roll_back_waits_while_the_session_is_busy(cx: &mut TestAppContext) {
    let slow = FakeExec {
        prefix: "ROLLBACK",
        result: Ok(ExecSummary::default()),
        delay: Duration::from_secs(600),
        tx_after: Some(TxStatus::Idle),
        panics: false,
    };
    let mut queries: Vec<FakeQuery> = vec![failing_write()];
    queries.extend((0..2).map(|_| answering("SELECT 2")));
    let c = console(
        cx,
        profile("orders-dev", DbmsKind::Postgres, EnvTag::Dev),
        pg_plus(vec![slow]).queries(queries),
    );
    enable_registry(c.vcx);
    c.set_mode(TxMode::Manual);
    c.fail_the_transaction();
    let (seq, tx) = c.refused_line();
    let _running = c.session.submit(Request::Exec {
        sql: "ROLLBACK".into(),
        opts: hacivat_driver::ExecOpts::default(),
        origin: ExecOrigin::User,
    });
    wait_until(c.vcx, "the session busy", |_| {
        matches!(c.session.state().borrow().state, SessionState::Busy { .. })
    });
    wait_until(c.vcx, "the line to wait", |_| {
        c.line_rollback(tx) == LineRollback::Waits
    });
    assert_eq!(c.press_line(tx), None, "a disabled action takes no press");
    assert_eq!(
        c.vcx
            .cx
            .update(|cx| hacivat_app::exec_ui::tx::roll_back_failed(c.id, tx, cx)),
        RollbackPress::Waits
    );
    wait_until(c.vcx, "the note", |_| {
        c.toasts().iter().any(|t| {
            t == "Roll back waits until the session finishes what it is running. Try again then."
        })
    });
    let buttons = declared_buttons(c.vcx);
    c.show_output();
    assert_eq!(c.rollback_label(seq).as_deref(), Some("Roll back"));
    assert!(
        buttons.contains(&("Roll back the failed transaction".to_string(), true)),
        "{buttons:?}"
    );
    assert_eq!(c.rollbacks_sent(), 1, "only the user's own, still running");
    c.end(cx);
}

/// Fix round 1 (I4): a `ROLLBACK TO SAVEPOINT` recovers the failed transaction: the same
/// transaction is open, not failed, and its lines offer nothing (no button, no "Rolled back").
#[gpui::test]
fn a_recovered_transaction_leaves_its_lines_plain(cx: &mut TestAppContext) {
    let c = f29_console(cx, "en", 1);
    c.fail_the_transaction();
    let (seq, tx) = c.refused_line();
    assert_eq!(c.rollback_label(seq).as_deref(), Some("Roll back"));
    assert!(c.exec("ROLLBACK TO SAVEPOINT s"), "the recovery");
    wait_until(c.vcx, "the recovered transaction", |vcx| {
        vcx.cx
            .read(|cx| tx_badge::user_tx(c.id, cx))
            .is_some_and(|u| !u.failed)
    });
    assert_eq!(c.serial(), tx.serial, "the same transaction");
    assert_eq!(c.line_rollback(tx), LineRollback::Hidden);
    assert_eq!(c.rollback_label(seq), None);
    assert_eq!(c.press_line(tx), None);
    // Fix round 2 (R1): it then commits. It ended, but it was not rolled back: the line never
    // says "Rolled back".
    assert!(c.exec("COMMIT"), "the commit");
    wait_until(c.vcx, "the badge to go", |vcx| {
        vcx.cx.read(|cx| tx_badge::user_tx(c.id, cx)).is_none()
    });
    assert!(c.serial() > tx.serial);
    assert_eq!(c.line_rollback(tx), LineRollback::Hidden);
    assert_eq!(c.rollback_label(seq), None);
    let buttons = declared_buttons(c.vcx);
    assert!(
        !buttons.iter().any(|(name, _)| name.contains("rolled back")),
        "{buttons:?}"
    );
    assert_eq!(c.rollbacks_sent(), 1, "only the savepoint's");
    c.end(cx);
}

/// Fix round 1 (I2): the mirror may see the user's failed transaction A replaced by a failed
/// transaction B at once (the end and the new failure coalesced): A's line is spent, B is live.
#[gpui::test]
fn a_failed_transaction_replaced_unseen_by_another_spends_the_old_line(cx: &mut TestAppContext) {
    let c = f29_console(cx, "en", 2);
    c.fail_the_transaction();
    let (seq, tx) = c.refused_line();
    // ROLLBACK, BEGIN and the failure, without the UI running in between.
    assert!(c.exec("ROLLBACK"), "the ROLLBACK");
    assert!(c.exec("BEGIN"), "the BEGIN");
    let _ = c.exec(FAILING_WRITE);
    c.wait_failed();
    assert!(c.serial() > tx.serial);
    assert_eq!(c.line_rollback(tx), LineRollback::Ended);
    assert_eq!(c.rollback_label(seq).as_deref(), Some("Rolled back"));
    assert_eq!(c.press_line(tx), None);
    c.barrier();
    assert_eq!(c.rollbacks_sent(), 1);
    assert_eq!(c.status(), TxStatus::Failed);
    c.end(cx);
}

/// Fix round 1: two consoles share one session. A refusal in the first console's Output is
/// the shared transaction's: the second console's badge rolls it back, and the first's line is
/// spent; when the shared session's next transaction fails, the old line stays spent.
#[gpui::test]
fn a_shared_sessions_line_follows_the_shared_transaction(cx: &mut TestAppContext) {
    let c = f29_console(cx, "en", 2);
    let other = register_test_console(c.vcx, c.profile, c.session.clone());
    wait_until(c.vcx, "the other console's mirror", |vcx| {
        vcx.cx.read(|cx| tx_badge::view(other, cx).is_some())
    });
    c.fail_the_transaction();
    let (_, tx) = c.refused_line();
    assert!(matches!(c.line_rollback(tx), LineRollback::Live(_)));
    assert_eq!(
        c.vcx.cx.read(|cx| tx_badge::failed_key(other, cx)),
        Some(tx),
        "the same transaction in both"
    );
    assert!(c.vcx.cx.update(|cx| tx_badge::press(other, false, cx)));
    wait_until(c.vcx, "the rollback", |_| c.status() == TxStatus::Idle);
    wait_until(c.vcx, "the first console's line to be spent", |_| {
        c.line_rollback(tx) == LineRollback::Ended
    });
    assert!(c.exec("BEGIN"));
    let _ = c.exec(FAILING_WRITE);
    c.wait_failed();
    assert_eq!(c.line_rollback(tx), LineRollback::Ended);
    // (The second console is in front: the first one's Output is not drawn.)
    assert_eq!(c.press_line(tx), None);
    c.barrier();
    assert_eq!(c.rollbacks_sent(), 1);
    c.end(cx);
}

// ---- m4b-demofix-14 (PO demo F33, R-DF-14): the keyboard's way to the results and back ------

/// The chord of `console.toggle_results_focus`: ⌘J on macOS, Ctrl+J elsewhere.
const TOGGLE_RESULTS: &str = if cfg!(target_os = "macos") {
    "cmd-j"
} else {
    "ctrl-j"
};

impl Console {
    /// Focuses this console's editor (the window's keyboard), as a click in it would.
    fn focus_editor(&self) {
        let editor = self.editor.clone();
        in_window(self.vcx, |window, cx| {
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        self.vcx.run_until_parked();
    }

    fn editor_focus(&self) -> gpui::FocusHandle {
        self.vcx.cx.read(|cx| self.editor.read(cx).focus_handle(cx))
    }

    /// The editor's caret and selection.
    fn caret(&self) -> std::ops::Range<usize> {
        self.vcx
            .cx
            .read(|cx| self.editor.read(cx).snapshot().selection.main().range())
    }

    fn host(&self) -> Entity<hacivat_app::results::view::ResultsHost> {
        self.vcx
            .cx
            .read(|cx| hacivat_app::results::view::hosts(cx).into_iter().next())
            .expect("the results tile")
    }

    /// The focus of this console's Output log.
    fn log_focus(&self) -> gpui::FocusHandle {
        let host = self.host();
        self.vcx
            .cx
            .read(|cx| host.read(cx).log_focus(self.id))
            .expect("the log was shown")
    }

    /// The selected Output line (its index among the log's lines) and the newest line's index.
    fn log_selection(&self) -> (Option<usize>, usize) {
        let host = self.host();
        self.vcx.cx.read(|cx| {
            let list = host.read(cx).log_list(self.id).expect("the log list");
            let rows = list.read(cx).rows();
            (rows.selected(), rows.line_count() - 1)
        })
    }

    /// The focus of the grid of this console's result tab `ix`.
    fn grid_focus(&self, ix: usize) -> gpui::FocusHandle {
        let host = self.host();
        self.vcx.cx.read(|cx| {
            let grid = host
                .read(cx)
                .grid_of(self.id, ix, cx)
                .expect("the grid was shown");
            grid.read(cx).focus_handle(cx)
        })
    }

    fn results_focused(&self) -> bool {
        in_window(self.vcx, |window, cx| {
            hacivat_app::results::focus::results_focused(window, cx)
        })
    }

    fn run_command(&self, id: &str) -> bool {
        let ran = in_window(self.vcx, |window, cx| {
            hacivat_ui::actions::ActionRegistry::run(id, window, cx)
        });
        self.vcx.run_until_parked();
        ran
    }
}

/// PO demo F33: from the editor, ⌘J (Ctrl+J) lands on the Output log, which follows its newest
/// lines, so the newest line is selected; Tab reaches the Roll back of the transaction's newest
/// refusal (the first control in the log, not reached through the selection); Enter rolls the
/// failed transaction back; ⌘J returns to the editor with its caret where it was; ⌘J again and
/// Esc return there too.
#[gpui::test]
fn the_toggle_reaches_the_outputs_roll_back_and_returns_to_the_editor(cx: &mut TestAppContext) {
    let mut c = f29_console(cx, "en", 1);
    c.fail_the_transaction();
    let (seq, _tx) = c.refused_line();
    c.show_output();
    let log = c.log_focus();
    c.select(3..5);
    c.focus_editor();
    let caret = c.caret();
    assert_focus_on(c.vcx, "the editor", &c.editor_focus());
    assert_eq!(c.log_selection().0, None, "no line is selected yet");

    c.keys(TOGGLE_RESULTS);
    assert_focus_on(c.vcx, "the log", &log);
    assert!(c.results_focused());
    let (selected, newest) = c.log_selection();
    assert_eq!(selected, Some(newest), "the newest line is selected");

    // Tab: the newest line's Roll back.
    redraw_full(c.vcx);
    c.keys("tab");
    let tabbed = focused(c.vcx);
    let button = handle_of(c.vcx, rollback_selector(seq));
    assert_eq!(tabbed.as_ref(), Some(&button), "Tab reaches the Roll back");
    assert_eq!(c.rollbacks_sent(), 0);
    c.press("enter");
    wait_until(c.vcx, "the rollback", |_| c.status() == TxStatus::Idle);
    c.wait_log("exec-tx-rolled-back");
    assert_eq!(c.rollbacks_sent(), 1);
    assert_focus_on(c.vcx, "the log", &log);

    // Back to the editor, its caret unchanged.
    c.keys(TOGGLE_RESULTS);
    assert_focus_on(c.vcx, "the editor", &c.editor_focus());
    assert_eq!(c.caret(), caret);
    assert!(!c.results_focused());

    // Esc in the results area goes back too.
    c.keys(TOGGLE_RESULTS);
    assert_focus_on(c.vcx, "the log", &log);
    c.keys("escape");
    assert_focus_on(c.vcx, "the editor", &c.editor_focus());
    assert_eq!(c.caret(), caret);
    c.end(cx);
}

/// The palette's and the menu's rows: Focus results and Focus editor, each one way; the
/// Window menu lists the three, the toggle with its chord.
#[gpui::test]
fn focus_results_and_focus_editor_run_one_way_each(cx: &mut TestAppContext) {
    let c = f29_console(cx, "en", 1);
    c.fail_the_transaction();
    c.show_output();
    let log = c.log_focus();
    c.focus_editor();
    assert!(c.run_command("console.focus_editor"));
    assert_focus_on(c.vcx, "the editor", &c.editor_focus());
    assert!(c.run_command("console.focus_results"));
    assert_focus_on(c.vcx, "the log", &log);
    assert!(c.run_command("console.focus_results"));
    assert_focus_on(c.vcx, "the log", &log);
    assert!(c.run_command("console.focus_editor"));
    assert_focus_on(c.vcx, "the editor", &c.editor_focus());
    let window_menu = c.vcx.cx.read(|cx| {
        hacivat_app::menus::menu_model(cx.global::<hacivat_ui::actions::ActionRegistry>())
            .into_iter()
            .find(|g| g.title_id == "hv-menu-window")
            .expect("the Window menu")
            .items
    });
    for id in [
        "console.toggle_results_focus",
        "console.focus_results",
        "console.focus_editor",
    ] {
        assert!(
            window_menu.contains(&hacivat_app::menus::MenuEntry::Action(id)),
            "{id}"
        );
    }
    let label = c.vcx.cx.read(|cx| {
        hacivat_app::shell::keymap_state::shortcut_label(cx, "console.toggle_results_focus")
    });
    let want = if cfg!(target_os = "macos") {
        "⌘J"
    } else {
        "Ctrl+J"
    };
    assert_eq!(label.as_deref(), Some(want));
    c.end(cx);
}

/// With a result tab in front, ⌘J lands on its grid (its current cell kept). Esc with one
/// cell selected goes back to the editor; with several, the first Esc collapses them and only
/// the next goes back. Esc in the grid's find field closes the find and never jumps.
#[gpui::test]
fn the_toggle_lands_on_the_grid_and_esc_returns_once_nothing_takes_it(cx: &mut TestAppContext) {
    let mut c = f29_console(cx, "en", 0);
    c.set_text("SELECT 2");
    c.run_at(0);
    c.wait_run_end();
    redraw_full(c.vcx);
    let grid = c.grid_focus(0);
    c.focus_editor();

    c.keys(TOGGLE_RESULTS);
    assert_focus_on(c.vcx, "the grid", &grid);
    c.keys("escape");
    assert_focus_on(c.vcx, "the editor", &c.editor_focus());

    // Several cells: the first Esc collapses them.
    c.keys(TOGGLE_RESULTS);
    assert_focus_on(c.vcx, "the grid", &grid);
    assert!(c.run_command("grid.select_all"));
    c.keys("escape");
    assert_focus_on(c.vcx, "the grid", &grid);
    c.keys("escape");
    assert_focus_on(c.vcx, "the editor", &c.editor_focus());

    // The find field keeps its Esc.
    c.keys(TOGGLE_RESULTS);
    assert!(c.run_command("grid.find"));
    redraw_full(c.vcx);
    assert!(c.results_focused(), "the find field is in the results");
    assert_ne!(
        focused(c.vcx).as_ref(),
        Some(&grid),
        "the field has the focus"
    );
    c.keys("escape");
    redraw_full(c.vcx);
    assert_ne!(
        focused(c.vcx).as_ref(),
        Some(&c.editor_focus()),
        "Esc closed the find, it did not jump"
    );
    assert!(c.results_focused());
    c.end(cx);
}

/// With two panes, ⌘J acts on the focused pane's console: from the second pane's console
/// (which has not run, so it has no results) it stays in that console's editor and never jumps
/// to the first one's results; from the first pane's console it reaches that console's log.
#[gpui::test]
fn the_toggle_acts_on_the_focused_panes_console(cx: &mut TestAppContext) {
    let c = f29_console(cx, "en", 1);
    c.fail_the_transaction();
    c.show_output();
    let log = c.log_focus();
    let ws = workspace(c.vcx);
    in_window(c.vcx, |window, cx| {
        ws.update(cx, |ws, cx| {
            ws.split_focused(gpui::Axis::Horizontal, window, cx)
        })
    });
    c.vcx.run_until_parked();
    let other = register_test_console(c.vcx, c.profile, c.session.clone());
    let other_focus = c.vcx.cx.read(|cx| {
        Consoles::get(cx, other)
            .and_then(|s| s.editor.clone())
            .expect("the other console's editor")
            .read(cx)
            .focus_handle(cx)
    });
    in_window(c.vcx, |window, cx| window.focus(&other_focus, cx));
    redraw_full(c.vcx);
    let front = in_window(c.vcx, |_, cx| {
        ws.read(cx)
            .active_tab()
            .and_then(|t| Consoles::by_tab(cx, t))
    });
    assert_eq!(front, Some(other), "the second pane is focused");

    c.vcx.simulate_keystrokes(TOGGLE_RESULTS);
    redraw_full(c.vcx);
    assert_focus_on(c.vcx, "the other console's editor", &other_focus);
    assert!(!c.results_focused());

    // The first pane's console: its log, and back.
    c.focus_editor();
    redraw_full(c.vcx);
    c.vcx.simulate_keystrokes(TOGGLE_RESULTS);
    redraw_full(c.vcx);
    assert_focus_on(c.vcx, "the first console's log", &log);
    c.vcx.simulate_keystrokes(TOGGLE_RESULTS);
    redraw_full(c.vcx);
    assert_focus_on(c.vcx, "the first console's editor", &c.editor_focus());
    c.end(cx);
}

// ---- m4b-demofix-14 fix round 1 -----------------------------------------------------------------

impl Console {
    /// Appends `n` plain lines to this console's Output.
    fn append_lines(&self, n: u64) {
        self.vcx.cx.read(|cx| {
            let log = Consoles::get(cx, self.id).expect("the console").log.clone();
            for ms in 0..n {
                log.append(hacivat_exec::LogMsg::Completed { ms }, None, None);
            }
        });
        redraw_full(self.vcx);
    }

    fn log_list(
        &self,
    ) -> Entity<hacivat_ui_grid::VirtualList<hacivat_app::results::output_view::LogRows>> {
        let host = self.host();
        self.vcx
            .cx
            .read(|cx| host.read(cx).log_list(self.id))
            .expect("the log list")
    }

    /// The log list's scroll state, rows and visible rows.
    fn log_scroll(
        &self,
    ) -> (
        hacivat_ui_grid::model::ScrollState,
        u64,
        std::ops::Range<u64>,
    ) {
        let list = self.log_list();
        self.vcx.cx.read(|cx| {
            let l = list.read(cx);
            (
                *l.scroll_state(),
                hacivat_ui_grid::RowRenderer::len(l.rows()),
                l.visible_rows(),
            )
        })
    }
}

/// Fix round 1 (I1): landing on a short log that follows its newest lines keeps it following
/// (F8): lines appended after ⌘J still scroll into view.
#[gpui::test]
fn the_toggle_keeps_a_following_log_following(cx: &mut TestAppContext) {
    let c = f29_console(cx, "en", 0);
    c.append_lines(2);
    c.show_output();
    let log = c.log_focus();
    c.focus_editor();
    c.vcx.simulate_keystrokes(TOGGLE_RESULTS);
    redraw_full(c.vcx);
    assert_focus_on(c.vcx, "the log", &log);
    let (selected, newest) = c.log_selection();
    assert_eq!(selected, Some(newest));
    c.append_lines(300);
    let (scroll, rows, visible) = c.log_scroll();
    assert!(scroll.follow_tail, "still following");
    assert!(!scroll.paused());
    assert_eq!(visible.end, rows, "the newest lines are in view");
    c.end(cx);
}

/// Fix round 1 (I1): a log the user scrolled up (paused) keeps its position when ⌘J lands on
/// it; the last line it shows whole is selected.
#[gpui::test]
fn the_toggle_keeps_a_paused_logs_position(cx: &mut TestAppContext) {
    let c = f29_console(cx, "en", 0);
    c.append_lines(300);
    c.show_output();
    let list = c.log_list();
    c.vcx
        .cx
        .update(|cx| list.update(cx, |l, cx| l.scroll_to_top(cx)));
    redraw_full(c.vcx);
    let (before, _, visible) = c.log_scroll();
    assert!(before.paused(), "the log is paused");
    c.focus_editor();
    c.vcx.simulate_keystrokes(TOGGLE_RESULTS);
    redraw_full(c.vcx);
    assert_focus_on(c.vcx, "the log", &c.log_focus());
    let (after, _, shown) = c.log_scroll();
    assert_eq!(after.top_row, before.top_row, "the position is kept");
    assert!(after.paused(), "still paused");
    assert_eq!(shown, visible);
    let (selected, newest) = c.log_selection();
    let selected = selected.expect("a shown line is selected") as u64;
    assert!(
        selected < newest as u64 && shown.contains(&selected),
        "{selected} in {shown:?}"
    );
    // The last line shown whole (plain lines are one row each, no header).
    assert!(selected + 2 >= shown.end, "{selected} in {shown:?}");
    c.end(cx);
}

/// Fix round 1 (M3): when the refusal is not the newest line, ⌘J still selects the newest line
/// and Tab still reaches the refusal's Roll back (the log's first control).
#[gpui::test]
fn tab_reaches_the_roll_back_when_the_refusal_is_not_the_newest_line(cx: &mut TestAppContext) {
    let mut c = f29_console(cx, "en", 1);
    c.fail_the_transaction();
    let (seq, _tx) = c.refused_line();
    c.append_lines(1);
    c.show_output();
    let log = c.log_focus();
    c.focus_editor();
    c.keys(TOGGLE_RESULTS);
    assert_focus_on(c.vcx, "the log", &log);
    let (selected, newest) = c.log_selection();
    assert_eq!(selected, Some(newest), "the newest line, after the refusal");
    redraw_full(c.vcx);
    c.keys("tab");
    let tabbed = focused(c.vcx);
    let button = handle_of(c.vcx, rollback_selector(seq));
    assert_eq!(tabbed.as_ref(), Some(&button), "Tab reaches the Roll back");
    c.end(cx);
}

/// Fix round 1 (I2): Esc in the results while a connect is in progress cancels the connect
/// (the shell's Esc comes first) and stays in the results; the next Esc returns to the editor.
#[gpui::test]
fn esc_in_the_results_cancels_a_connect_in_progress_first(cx: &mut TestAppContext) {
    let vcx = shell_with_fake(
        cx,
        "en",
        answers_probe(FakeDriver::new(DbmsKind::Postgres)).gated(),
    );
    in_window(vcx, |window, _| window.activate_window());
    let p = profile("a", DbmsKind::Postgres, EnvTag::Dev);
    let profile_id = add_profile(vcx, p.clone());
    let rt = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .core_runtime()
            .handle()
    });
    let (session, fake) =
        futures::executor::block_on(hacivat_session::testing::fake_session(rt, pg(), p));
    let id = register_test_console(vcx, profile_id, session);
    vcx.cx.read(|cx| {
        Consoles::get(cx, id).expect("the console").log.append(
            hacivat_exec::LogMsg::Completed { ms: 1 },
            None,
            None,
        )
    });
    redraw_full(vcx);
    connect(vcx, "a");
    assert!(matches!(
        live(vcx, "a"),
        hacivat_session::LiveState::Connecting(_)
    ));
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the editor")
    });
    let editor_focus = vcx.cx.read(|cx| editor.read(cx).focus_handle(cx));
    let log = vcx
        .cx
        .read(|cx| {
            hacivat_app::results::view::hosts(cx)
                .into_iter()
                .find_map(|h| h.read(cx).log_focus(id))
        })
        .expect("the log");
    in_window(vcx, |window, cx| window.focus(&editor_focus, cx));
    vcx.simulate_keystrokes(TOGGLE_RESULTS);
    redraw_full(vcx);
    assert_focus_on(vcx, "the log", &log);
    vcx.simulate_keystrokes("escape");
    settle(vcx, Duration::from_millis(50));
    assert_eq!(live(vcx, "a"), hacivat_session::LiveState::Disconnected);
    assert_eq!(toast_texts(vcx), ["Connecting to a was cancelled."]);
    assert_focus_on(vcx, "the log (the Esc was the connect's)", &log);
    vcx.simulate_keystrokes("escape");
    redraw_full(vcx);
    assert_focus_on(vcx, "the editor", &editor_focus);
    fake.kill_connections();
    stop_core_runtime_test(cx);
}

/// Fix round 1 (I2): with a non-modal layer open, Esc in the results closes the layer and
/// stays in the results.
#[gpui::test]
fn esc_in_the_results_goes_to_an_open_layer_first(cx: &mut TestAppContext) {
    let mut c = f29_console(cx, "en", 1);
    c.fail_the_transaction();
    c.show_output();
    let log = c.log_focus();
    c.focus_editor();
    c.keys(TOGGLE_RESULTS);
    assert_focus_on(c.vcx, "the log", &log);
    push_test_layer(c.vcx, "f33-layer", "F33Layer");
    in_window(c.vcx, |window, cx| window.focus(&log, cx));
    c.vcx.run_until_parked();
    assert_eq!(layer_ids(c.vcx), ["f33-layer"]);
    c.keys("escape");
    assert!(layer_ids(c.vcx).is_empty(), "the layer closed");
    assert_ne!(
        focused(c.vcx).as_ref(),
        Some(&c.editor_focus()),
        "the Esc was the layer's"
    );
    c.end(cx);
}

/// Fix round 1 (M6): ⌘J lands on the Transposed grid and on the text view; in the text view
/// Esc first shrinks several selected lines to one (M2), then returns to the editor.
#[gpui::test]
fn the_toggle_lands_on_the_transposed_and_text_views(cx: &mut TestAppContext) {
    use hacivat_app::results::views::{self, TextState, ViewMode};
    let mut c = f29_console(cx, "en", 0);
    c.set_text("SELECT 2");
    c.run_at(0);
    c.wait_run_end();
    redraw_full(c.vcx);

    // Transposed.
    assert!(
        c.vcx
            .cx
            .update(|cx| views::set_mode(c.id, ViewMode::Transposed, cx))
    );
    redraw_full(c.vcx);
    let transposed = c.vcx.cx.read(|cx| {
        views::transposed_grid(c.id, cx)
            .expect("the Transposed grid")
            .read(cx)
            .focus_handle(cx)
    });
    c.focus_editor();
    c.keys(TOGGLE_RESULTS);
    assert_focus_on(c.vcx, "the Transposed grid", &transposed);
    c.keys("escape");
    assert_focus_on(c.vcx, "the editor", &c.editor_focus());

    // Text.
    assert!(
        c.vcx
            .cx
            .update(|cx| views::set_mode(c.id, ViewMode::Text, cx))
    );
    wait_until_mut(c.vcx, "the text view", |vcx| {
        redraw_full(vcx);
        vcx.cx
            .read(|cx| views::text_state(c.id, cx))
            .is_some_and(|s| matches!(s, TextState::Ready))
    });
    let text = c
        .vcx
        .cx
        .read(|cx| views::text_focus(c.id, cx))
        .expect("the text view's focus");
    // (Switching the view gave the text view the focus.)
    c.focus_editor();
    c.keys(TOGGLE_RESULTS);
    assert_focus_on(c.vcx, "the text view", &text);
    let lines = c.vcx.cx.read(|cx| views::text_lines(c.id, cx)).len();
    assert!(lines >= 2, "{lines} lines");
    c.vcx.cx.update(|cx| {
        views::text_select(c.id, 0, false, cx);
        views::text_select(c.id, 1, true, cx);
    });
    redraw_full(c.vcx);
    let selected = |c: &Console| {
        c.vcx
            .cx
            .read(|cx| views::text_selection(c.id, cx))
            .map(|s| s.lines().count())
    };
    assert_eq!(selected(&c), Some(2));
    c.keys("escape");
    assert_focus_on(c.vcx, "the text view", &text);
    assert_eq!(selected(&c), Some(1), "Esc shrank the selection first");
    c.keys("escape");
    assert_focus_on(c.vcx, "the editor", &c.editor_focus());
    c.end(cx);
}

/// Fix round 1 (M4, M6): Esc in the go-to popover or the value viewer closes it and stays in
/// the results; ⌘J or Focus editor while one is open closes it and the editor keeps the focus.
#[gpui::test]
fn the_popover_and_the_viewer_keep_their_esc_and_close_when_the_editor_takes_over(
    cx: &mut TestAppContext,
) {
    use hacivat_app::results::{goto, value_viewer};
    let mut c = f29_console(cx, "en", 0);
    c.set_text("SELECT 2");
    c.run_at(0);
    c.wait_run_end();
    redraw_full(c.vcx);
    let grid = c.grid_focus(0);
    c.focus_editor();
    c.keys(TOGGLE_RESULTS);
    assert_focus_on(c.vcx, "the grid", &grid);
    let editor_kept = |c: &Console| {
        redraw_full(c.vcx);
        c.vcx.run_until_parked();
        redraw_full(c.vcx);
        assert_focus_on(c.vcx, "the editor", &c.editor_focus());
    };

    // The go-to popover.
    c.vcx.cx.update(|cx| goto::open(c.id, cx));
    redraw_full(c.vcx);
    assert!(c.results_focused(), "the popover is in the results");
    assert_ne!(
        focused(c.vcx).as_ref(),
        Some(&grid),
        "the popover has the focus"
    );
    c.keys("escape");
    redraw_full(c.vcx);
    assert!(!c.vcx.cx.read(|cx| goto::is_open(c.id, cx)));
    assert_focus_on(c.vcx, "the grid", &grid);
    c.vcx.cx.update(|cx| goto::open(c.id, cx));
    redraw_full(c.vcx);
    c.keys(TOGGLE_RESULTS);
    assert!(!c.vcx.cx.read(|cx| goto::is_open(c.id, cx)), "it closed");
    editor_kept(&c);

    // The value viewer.
    c.keys(TOGGLE_RESULTS);
    assert_focus_on(c.vcx, "the grid", &grid);
    let cell = hacivat_ui_grid::ModelCell {
        row: hacivat_ui_grid::ModelRow(0),
        col: hacivat_ui_grid::ColId(0),
    };
    let open_viewer = |c: &Console| {
        c.vcx.cx.update(|cx| value_viewer::open(c.id, cell, cx));
        redraw_full(c.vcx);
        assert!(c.vcx.cx.read(|cx| value_viewer::is_open(c.id, cx)));
    };
    open_viewer(&c);
    if !c.results_focused() {
        // The viewer takes the focus on its next frame.
        redraw_full(c.vcx);
    }
    c.keys("escape");
    redraw_full(c.vcx);
    assert!(!c.vcx.cx.read(|cx| value_viewer::is_open(c.id, cx)));
    assert_ne!(
        focused(c.vcx).as_ref(),
        Some(&c.editor_focus()),
        "the viewer's Esc never jumps"
    );
    open_viewer(&c);
    assert!(c.run_command("console.focus_editor"));
    assert!(
        !c.vcx.cx.read(|cx| value_viewer::is_open(c.id, cx)),
        "it closed"
    );
    editor_kept(&c);
    c.end(cx);
}

/// Fix round 1 (M6): Settings is no console: the commands are off and ⌘J passes through.
#[gpui::test]
fn the_toggle_passes_through_on_settings(cx: &mut TestAppContext) {
    let c = f29_console(cx, "en", 1);
    c.fail_the_transaction();
    let ws = workspace(c.vcx);
    in_window(c.vcx, |window, cx| {
        ws.update(cx, |ws, cx| ws.open_registered_tab("settings", window, cx))
    });
    redraw_full(c.vcx);
    for command in [
        "console.toggle_results_focus",
        "console.focus_results",
        "console.focus_editor",
    ] {
        let enabled = c.vcx.cx.read(|cx| {
            let reg = cx.global::<hacivat_ui::actions::ActionRegistry>();
            (reg.get(command).expect("registered").enabled)(cx)
        });
        assert!(!enabled, "{command} is off on Settings");
    }
    let before = focused(c.vcx);
    c.vcx.simulate_keystrokes(TOGGLE_RESULTS);
    redraw_full(c.vcx);
    assert_eq!(focused(c.vcx), before, "the key passed through");
    c.end(cx);
}
