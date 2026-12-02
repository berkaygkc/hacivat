// ## m5-t47b (HV-EXEC-13; R-M5-37; ADR 0006 `## m5-t47b`)
//! Explain plan and Explain analyze (Task 47b): `console.explain` and `console.explain_analyze`
//! (palette only, context `Console`; NOTES M5 chords table: no chord) fetch the plan of the
//! statement Run would send at the caret (or the selected one) and show it in the results'
//! Plan tab (`results::explain_view`).
//!
//! **What is sent is Task 47a's `ExplainCommand`, and only through it** (ADR 0006
//! `## m5-t47a`, its carry for 47b). The steps, each one refusing with a sentence and sending
//! nothing:
//! 1. As Run: never on a T2 preview or a session a streamed run holds; not while the console
//!    runs, prepares a run or explains; a console without a connection connects first; the SQL
//!    context must be read.
//! 2. **The statement is Run's**: `orchestrator::resolve_for_run_with` over the editor's
//!    snapshot at the caret or selection (Run's preview gate included; with unknown modes every
//!    reading must agree). Exactly one unit, without parameters (Explain fills none in).
//! 3. **The session's context** (`SessionHandle::run_context`, within Run's wait): its
//!    generation is required (none: refused), and its lexing modes must be the console's.
//! 4. **The command** (`hacivat_exec::explain::explain_command`, off the UI thread): classified
//!    in the session's context as Run classifies (`orchestrator::classify_ctx_in`, one
//!    statement), with the session's real transaction state ([`OpenTx`], from its snapshot)
//!    and the context's generation; the actor is the human user (the console), so `ANALYZE` is
//!    built only for a read and an AI agent never gets one here.
//! 5. **Run's gate over the composed `EXPLAIN`** (`ExplainCommand::gate`, the named 47b
//!    exception in `hacivat-exec`): production's and the read-only connection's rows apply as
//!    they would to the same text run in the console. A denial is said; a `Confirm`/`Warn` asks
//!    Run's dialog (`confirm::ask_plan_at`), and only an Execute sends; any other decision
//!    (Run's rollback wraps, a transaction then confirm) sends nothing.
//! 6. The connection's tag and read-only flag are read again; a change sends nothing.
//! 7. **Sent** with `ExplainCommand::start`: one atomic session request whose number the Plan
//!    tab keeps, so Stop (`exec.cancel`, the toolbar's Stop) cancels exactly that request, and
//!    the session closes its envelope. The answer (`ExplainTicket::plan`) becomes the tab's
//!    plan, its raw text when it could not be read or was too large (never parsed).

use std::rc::Rc;
use std::sync::Arc;

use hacivat_exec::explain::{
    Actor, ExplainError, ExplainMode, ExplainOptions, ExplainRefusal, OpenTx, explain_command,
};
use hacivat_exec::{ExecUnit, Expect, GateDecision, GatePlan, ParamAnswers, Prepared, Resolution};
use hacivat_l10n::ArgValue;
use hacivat_proto::EnvTag;
use hacivat_session::session::{ExecErrorKind, RunId, SessionHandle};
use hacivat_sql_editor::{RopeChunks, effective_flavor};
use hacivat_ui::actions::{ActionDef, ActionRegistry};
use hacivat_ui::toast::{Toast, ToastKind, ToastQueue};
use hacivat_ui_core::gpui_surface::{App, SharedString, Window};
use hacivat_ui_editor::{ExecAction, ExecAt};
use sql_dialect::{ClientFlavor, DialectCtx};
use sql_split::{ParamSettings, SqlDocument};

use crate::console::{ConsoleId, Consoles};
use crate::exec_ui::cancel::{CONSOLE, focused_console};
use crate::exec_ui::context::{self, SqlContext};
use crate::exec_ui::marks::message;
use crate::exec_ui::orchestrator::{
    self, CONTEXT_WAIT, ParamMemory, classify_ctx_in, conn_safety, context_within, live_session,
    profile_of, resolve_for_run_with, same_runnable,
};
use crate::exec_ui::{console_exec, pending_read_only};
use crate::results::explain_view::{self, PlanStatus};

/// Shows the plan of the statement at the caret (palette only).
pub const EXPLAIN: &str = "console.explain";
/// Runs the statement at the caret with `EXPLAIN ANALYZE`, rolled back, and shows its plan
/// (palette only; reads only).
pub const EXPLAIN_ANALYZE: &str = "console.explain_analyze";

/// Registers the two commands (one line in `exec_ui::install`).
pub(crate) fn register(cx: &mut App) {
    let reg = cx.default_global::<ActionRegistry>();
    for (id, title_id, mode) in [
        (EXPLAIN, "hv-cmd-console-explain", ExplainMode::Plan),
        (
            EXPLAIN_ANALYZE,
            "hv-cmd-console-explain-analyze",
            ExplainMode::Analyze,
        ),
    ] {
        let _ = reg.register(ActionDef {
            id,
            title_id,
            context: CONSOLE,
            run: Rc::new(move |_: &mut Window, cx: &mut App| {
                if let Some(console) = focused_console(cx) {
                    explain(console, mode, cx);
                }
            }),
            enabled: can_explain,
        });
    }
}

/// A console with a connection profile and an editor is focused (the steps decide the rest
/// and say why they refuse).
fn can_explain(cx: &App) -> bool {
    focused_console(cx).is_some_and(|c| {
        Consoles::get(cx, c).is_some_and(|s| s.profile.is_some() && s.editor.is_some())
    })
}

/// Says `text` to the user: a toast, and the editor's polite announcement.
fn say_text(console: ConsoleId, text: SharedString, cx: &mut App) {
    if let Some(editor) = console_exec(cx, console).and_then(|e| e.editor.upgrade()) {
        let said = text.clone();
        editor.update(cx, |e, cx| e.announce(said, cx));
    }
    ToastQueue::push(
        cx,
        Toast::new(ToastKind::Info, Rc::new(move |_| text.clone())),
    );
}

/// Says the Fluent message `id` (no arguments).
fn say(console: ConsoleId, id: &'static str, cx: &mut App) {
    let text = message(cx, id, Vec::new());
    say_text(console, text, cx);
}

/// Where Run would be asked on the editor's snapshot (its main selection, else its caret).
fn exec_at(snap: &hacivat_text::Snapshot) -> ExecAt {
    let main = snap.selection.main();
    if main.is_empty() {
        ExecAt::Carets(smallvec::smallvec![main.head])
    } else {
        ExecAt::Selections(smallvec::smallvec![main.range()])
    }
}

/// Explain in `mode` at console `console`'s caret (the module docs' steps).
pub fn explain(console: ConsoleId, mode: ExplainMode, cx: &mut App) {
    // 1. As Run.
    if orchestrator::refuse_plain_run(console, cx) {
        return;
    }
    let Some(state) = Consoles::get(cx, console).cloned() else {
        return;
    };
    let Some(exec) = console_exec(cx, console) else {
        return;
    };
    let busy = exec.run.as_ref().is_some_and(|r| !r.ended)
        || orchestrator::preparing(console, cx)
        || explain_view::running(console, cx);
    if busy {
        say(console, "hv-plan-refused-busy", cx);
        return;
    }
    let remembered = exec.remembered;
    let console_ctx = exec.context;
    let Some(editor) = exec.editor.upgrade() else {
        return;
    };
    if crate::scripts::tabs::runs_nowhere(console, cx) {
        crate::scripts::tabs::say_runs_nowhere(cx);
        return;
    }
    let Some(profile) = profile_of(cx, console) else {
        return;
    };
    let Some(session) = live_session(cx, console) else {
        orchestrator::connect_first(&profile, cx);
        return;
    };
    if pending_read_only(console, cx) {
        say(console, "hv-exec-pending-read-only", cx);
        return;
    }
    let (dialect, unknown) = match console_ctx {
        SqlContext::Known(ctx) => (ctx, false),
        SqlContext::Unknown(base) => (base, true),
        SqlContext::Pending => {
            say(console, "hv-editor-describe-pending", cx);
            return;
        }
    };
    // 2. The statement Run would send.
    let custom = orchestrator::policy_of(console, cx);
    let snapshot = editor.read(cx).snapshot();
    let doc_id = editor.read(cx).doc();
    let reused = state
        .service
        .as_ref()
        .and_then(|s| s.doc_snapshot(doc_id, snapshot.version));
    let at = exec_at(&snapshot);
    let buffer = snapshot.buffer.clone();
    let action = ExecAction::Execute1;
    // Until it is sent or refused, a second explain (and Run) waits.
    explain_view::set_preparing(console, true, cx);
    let resolve = cx.background_executor().spawn(async move {
        let analyse = |ctx: DialectCtx| {
            let flavor = effective_flavor(&ctx, ClientFlavor::None);
            SqlDocument::from_chunks(&RopeChunks(buffer.clone()), ctx, flavor).snapshot()
        };
        let doc = reused.unwrap_or_else(|| analyse(dialect));
        let r = resolve_for_run_with(&doc, &at, action, remembered, &custom);
        if !unknown {
            return r;
        }
        let alike = context::variants(&dialect).into_iter().all(|v| {
            let other = analyse(v);
            same_runnable(
                &r,
                &resolve_for_run_with(&other, &at, action, remembered, &custom),
            )
        });
        if alike {
            r
        } else {
            Resolution::Uncertain(Vec::new())
        }
    });
    cx.spawn(async move |cx| {
        // Every way out of the steps below ends the preparation (a `return` leaves this block).
        async {
            let resolution = resolve.await;
            let unit = match resolution {
                Resolution::Units(mut units) if units.len() == 1 => units.remove(0),
                Resolution::NothingToRun => {
                    cx.update(|cx| say(console, "hv-editor-nothing-to-run", cx));
                    return;
                }
                _ => {
                    cx.update(|cx| say(console, "hv-plan-refused-one", cx));
                    return;
                }
            };
            let job = Job {
                console,
                mode,
                unit,
                profile,
                session,
                dialect,
                modes_known: !unknown,
            };
            // Steps 2 (parameters) to 7 of the module docs.
            let console = job.console;
            // Parameters: none may be left to fill in (off the UI thread).
            let text = {
                let (unit, base, known) = (job.unit.clone(), job.dialect, job.modes_known);
                let profile = job.profile.id;
                cx.background_executor()
                    .spawn(async move { plain_text(&unit, profile, base, known) })
                    .await
            };
            let Some(text) = text else {
                cx.update(|cx| say(console, "hv-plan-refused-params", cx));
                return;
            };
            // 3. The session's context and its generation.
            let (sctx, generation) =
                context_within(&job.session, cx.background_executor().timer(CONTEXT_WAIT)).await;
            let Some(generation) = generation else {
                cx.update(|cx| say(console, "hv-plan-refused-context", cx));
                return;
            };
            let (session_dialect, session_known) =
                hacivat_exec::classify_pool::modes_of(job.profile.engine, &sctx);
            if job.modes_known && session_known && session_dialect.modes != job.dialect.modes {
                cx.update(|cx| {
                    say(console, "hv-plan-refused-context", cx);
                    orchestrator::probe_context(console, cx);
                });
                return;
            }
            // 4. The command, in Run's classification context, with the session's transaction state.
            let open_tx = match job.session.state().borrow().tx.status {
                hacivat_driver::TxStatus::Idle => OpenTx::None,
                _ => OpenTx::Open,
            };
            let ctx = classify_ctx_in(&job.profile, &sctx, Expect::SingleStatement);
            let opts = ExplainOptions::new(Actor::Human, open_tx, generation);
            let mode = job.mode;
            let built = {
                let text = text.clone();
                cx.background_executor()
                    .spawn(async move { explain_command(&text, mode, &ctx, &opts) })
                    .await
            };
            let command = match built {
                Ok(c) => c,
                Err(refusal) => {
                    cx.update(|cx| say(console, refusal_id(&refusal), cx));
                    return;
                }
            };
            // 5. Run's gate over the composed EXPLAIN.
            let (item, gated) = cx.update(|cx| {
                let live = profile_of(cx, console).unwrap_or_else(|| job.profile.clone());
                let conn = conn_safety(&live, &job.session, cx);
                let suppressed = orchestrator::suppressed_set(cx);
                (
                    command.gate(&conn, &suppressed, console.0),
                    (conn.env, conn.read_only),
                )
            });
            match &item.decision {
                GateDecision::Run => {}
                GateDecision::Deny(reason) => {
                    let reason = reason.clone();
                    cx.update(|cx| {
                        let args = reason
                            .args
                            .iter()
                            .map(|(k, v)| (*k, ArgValue::Text(v.to_string())))
                            .collect();
                        let text = message(cx, reason.fluent_id, args);
                        say_text(console, text, cx);
                    });
                    return;
                }
                GateDecision::Confirm { .. } | GateDecision::Warn(_) => {
                    let masked = hacivat_exec::mask_secrets(&text, &job.dialect);
                    let asked = cx.update(|cx| {
                        crate::console::tx_badge::set_choice_pending(console, true, cx);
                        let facts = crate::exec_ui::confirm::console_facts(cx, console);
                        let production = gated.0 == Some(EnvTag::Production);
                        let base = crate::exec_ui::confirm::ConfirmContext {
                            env: facts.as_ref().and_then(|f| f.env),
                            engine: facts.as_ref().and_then(|f| f.engine.clone()),
                            console: facts.as_ref().map(|f| {
                                Arc::from(
                                    f.visible_title(cx, crate::exec_ui::confirm::NAME_MAX_CHARS),
                                )
                            }),
                            ..Default::default()
                        };
                        let name =
                            facts.map_or_else(|| Arc::from(job.profile.name.as_str()), |f| f.name);
                        crate::exec_ui::confirm::ask_plan_at(
                            RunId(0),
                            GatePlan {
                                items: vec![item.clone()],
                            },
                            vec![masked],
                            production,
                            name,
                            base,
                            cx,
                        )
                    });
                    let answered = asked.await;
                    cx.update(|cx| {
                        crate::console::tx_badge::set_choice_pending(console, false, cx)
                    });
                    let go = match answered {
                        Ok(answers) => {
                            let go = answers
                                .plan
                                .items
                                .first()
                                .is_some_and(|i| i.decision == GateDecision::Run);
                            if go {
                                cx.update(|cx| {
                                    orchestrator::remember_suppressed(console, answers.suppress, cx)
                                });
                            }
                            go
                        }
                        Err(_) => false,
                    };
                    if !go {
                        cx.update(|cx| say(console, "hv-plan-cancelled", cx));
                        return;
                    }
                }
                // Run's rollback wrap and its transaction-then-confirm are Run's own sends: an explain
                // never takes them.
                GateDecision::ExplainAnalyzeRollback | GateDecision::RunInTxThenConfirm { .. } => {
                    cx.update(|cx| say(console, "hv-plan-refused-denied", cx));
                    return;
                }
            }
            // 6. The connection as it was gated, read again right before the send.
            let unchanged = cx.update(|cx| {
                let live = profile_of(cx, console).unwrap_or_else(|| job.profile.clone());
                (live.environment, job.session.state().borrow().read_only) == gated
            });
            if !unchanged {
                cx.update(|cx| say(console, "hv-plan-refused-context", cx));
                return;
            }
            // 7. Sent: one atomic request; the tab keeps its number for Stop.
            let started = cx.background_executor().now();
            let (token, ticket) = cx.update(|cx| {
                let engine = crate::exec_ui::confirm::console_facts(cx, console)
                    .and_then(|f| f.engine)
                    .unwrap_or_default();
                let token = explain_view::begin(console, mode, engine, cx);
                let ticket = command.start(&job.session);
                explain_view::sent(console, token, ticket.seq, cx);
                (token, ticket)
            });
            let answer = ticket.plan().await;
            let wall_ms = cx
                .background_executor()
                .now()
                .saturating_duration_since(started)
                .as_secs_f64()
                * 1000.0;
            let status = match answer {
                Ok(plan) => PlanStatus::Ready(Arc::new(plan)),
                Err(ExplainError::Transaction(_)) => PlanStatus::Failed {
                    why: "hv-plan-failed-tx",
                    server: None,
                },
                Err(ExplainError::Failed(e)) => match e.kind {
                    ExecErrorKind::Cancelled => PlanStatus::Stopped,
                    ExecErrorKind::ContextChanged => PlanStatus::Failed {
                        why: "hv-plan-failed-context",
                        server: None,
                    },
                    ExecErrorKind::Db => PlanStatus::Failed {
                        why: "hv-plan-failed",
                        server: e.server.as_ref().map(|m| Arc::from(m.text.as_str())),
                    },
                    ExecErrorKind::ConnectionLost { .. } | ExecErrorKind::NotConnected => {
                        PlanStatus::Failed {
                            why: "hv-plan-failed-lost",
                            server: None,
                        }
                    }
                    ExecErrorKind::ReadOnlyDenied(_) | ExecErrorKind::SafetyDenied(_) => {
                        PlanStatus::Failed {
                            why: "hv-plan-refused-denied",
                            server: None,
                        }
                    }
                    _ => PlanStatus::Failed {
                        why: "hv-plan-failed-other",
                        server: None,
                    },
                },
            };
            cx.update(|cx| explain_view::finish(console, token, status, wall_ms, cx));
        }
        .await;
        cx.update(|cx| explain_view::set_preparing(console, false, cx));
    })
    .detach();
}

/// One explain on its way.
struct Job {
    console: ConsoleId,
    mode: ExplainMode,
    unit: ExecUnit,
    profile: Arc<hacivat_session::profile::Profile>,
    session: SessionHandle,
    dialect: DialectCtx,
    modes_known: bool,
}

/// The statement's text when it has no parameters, under every reading of unknown modes.
fn plain_text(
    unit: &ExecUnit,
    profile: hacivat_proto::ProfileId,
    base: DialectCtx,
    modes_known: bool,
) -> Option<Arc<str>> {
    // A fresh store: remembered values only pre-fill a prompt, and Explain asks none.
    let store = ParamMemory::default();
    let read = |ctx: &DialectCtx| -> Option<Arc<str>> {
        match hacivat_exec::prepare_units_with(
            vec![unit.clone()],
            ctx,
            &ParamSettings::default(),
            &store,
            &profile,
            &ParamAnswers::default(),
        ) {
            Prepared::Ready(p) => match p.as_slice() {
                [one] if one.binds.is_empty() => Some(one.final_text.clone()),
                _ => None,
            },
            _ => None,
        }
    };
    let text = read(&base)?;
    if !modes_known {
        for v in context::variants(&base) {
            if read(&v).as_ref() != Some(&text) {
                return None;
            }
        }
    }
    Some(text)
}

/// Why the command was not built, as a Fluent ID.
fn refusal_id(r: &ExplainRefusal) -> &'static str {
    match r {
        ExplainRefusal::Unsupported {
            mode: ExplainMode::Analyze,
            ..
        } => "hv-plan-refused-analyze-unsupported",
        ExplainRefusal::Unsupported { .. } => "hv-plan-refused-unsupported",
        ExplainRefusal::NotOneStatement => "hv-plan-refused-one",
        ExplainRefusal::AlreadyExplain => "hv-plan-refused-already",
        ExplainRefusal::AnalyzeNotRead(_) => "hv-plan-analyze-off",
        ExplainRefusal::InOpenTransaction => "hv-plan-refused-in-tx",
        ExplainRefusal::AgentAnalyzeNotPermitted
        | ExplainRefusal::NotTheExplainBuilt
        | ExplainRefusal::Denied(_) => "hv-plan-refused-denied",
    }
}
