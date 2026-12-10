// ## m5-t43-perf (named module: the M5 modes of the B3 bench, Task 43)
//! The M5 modes of `b3` (Task 43, ADR B3, UI-EDIT-16): the completion popup in the real app.
//!
//! **`completion-popup`** (P2, P12) on the T0 fixture (`gen-sql --lines 50000`, the full tier;
//! UI-EDIT-16 test 6's 50k-line file), in a console connected to the bench's PostgreSQL fake:
//! - the line `SELECT 1 ` is added under line 25,000 (unmeasured) and the caret put after it,
//!   a keyword position whose list needs no catalog;
//! - each of [`SAMPLES`] rounds runs the editor's `editor.complete` command (the explicit
//!   invoke; the keymap's lookup is not timed) and records the time from the command to the
//!   frame that shows the popup: the first editor paint after the one in which the popup was
//!   placed ([`PopupProbe`]; the popup's first frame only measures it, B3's "popup painted"
//!   is the next). Budget ≤ 50 ms p95 (P2);
//! - then one key (`f`) is typed with the popup open, which refilters it locally: the time from
//!   the editor's input handler to the presented frame that shows it ([`super::PresentProbe`],
//!   the B3 typing rule). Budget ≤ 16 ms p95 (P12);
//! - then the popup is dismissed and the key erased (unmeasured), and the round rests 150 ms.
//!
//! Every invoke follows two edits, so the language worker's passes over the file (more than
//! 2,000 statements: chunked) run while completion reads: this is also the R-M5-89 carry's
//! "completion while chunked passes run" in the real app. Results are graded on the reference
//! display only, as the other B3 modes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::bail;
use hacivat_ui_core::gpui_surface::{App, AppContext, Entity, EntityInputHandler, WeakEntity, WindowHandle};
use hacivat_ui_editor::{EditorView, FrameProbe};

use super::b3::{Key, send_key};
use super::{Figures, Outcome, PresentProbe, Sleep, wait_until};
use crate::shell::workspace::Workspace;

/// Invokes measured.
pub const SAMPLES: usize = 200;
/// Unmeasured invokes first (the first shapes of the popup, its fonts).
const WARM: usize = 5;
/// P2 (ADR B3): explicit invoke → popup painted, p95.
pub const POPUP_BUDGET_MS: f64 = 50.0;
/// P12 (UI-EDIT-16): a refilter keystroke → its frame, p95.
pub const REFILTER_BUDGET_MS: f64 = 16.0;
/// The line added under line 25,000; the caret goes after it.
pub const LINE: &str = "\nSELECT 1 ";
const REST: Duration = Duration::from_millis(150);
const POPUP_TIMEOUT: Duration = Duration::from_secs(3);

/// The probe of `completion-popup`: the B3 present probe for the refilter keys, and the popup's
/// own clock for the invokes.
#[derive(Clone)]
pub struct PopupProbe {
    pub present: PresentProbe,
    editor: WeakEntity<EditorView>,
    state: Rc<PopupState>,
}

#[derive(Default)]
struct PopupState {
    /// When the measured invoke ran (`None`: nothing waits for a popup).
    mark: Cell<Option<Instant>>,
    /// A paint after the mark already saw the popup placed (its measuring frame).
    placed: Cell<bool>,
    samples: RefCell<Vec<f64>>,
    /// The rows the last measured popup showed.
    rows: Cell<usize>,
}

impl PopupProbe {
    pub fn new(label: &str, editor: &Entity<EditorView>) -> PopupProbe {
        PopupProbe {
            present: PresentProbe::new(label),
            editor: editor.downgrade(),
            state: Rc::default(),
        }
    }

    /// Starts the clock of one invoke.
    pub fn mark_invoke(&self) {
        self.state.placed.set(false);
        self.state.mark.set(Some(Instant::now()));
    }

    /// Stops waiting for a popup (a timed-out invoke).
    pub fn clear(&self) {
        self.state.mark.set(None);
    }

    /// Whether an invoke still waits for its popup frame.
    pub fn waiting(&self) -> bool {
        self.state.mark.get().is_some()
    }

    pub fn samples(&self) -> Vec<f64> {
        self.state.samples.borrow().clone()
    }

    pub fn rows(&self) -> usize {
        self.state.rows.get()
    }
}

impl FrameProbe for PopupProbe {
    fn input(&self, at: Instant) {
        self.present.input(at);
    }

    fn painted(&self, cx: &mut App) {
        self.present.painted(cx);
        let (state, editor) = (self.state.clone(), self.editor.clone());
        // After the draw (the present probe's rule): the editor is no longer leased.
        cx.defer(move |cx| {
            let Some(mark) = state.mark.get() else {
                return;
            };
            let Some(e) = editor.upgrade() else {
                return;
            };
            let Some(popup) = e.read(cx).completion_popup() else {
                return;
            };
            if popup.side.is_none() {
                return;
            }
            if !state.placed.replace(true) {
                // The measuring frame placed it; the next paint shows it.
                return;
            }
            state
                .samples
                .borrow_mut()
                .push(mark.elapsed().as_secs_f64() * 1e3);
            state.rows.set(popup.rows.len());
            state.mark.set(None);
        });
    }
}

/// Runs the editor command `id` in the window (no keymap lookup).
fn command<C: AppContext>(
    cx: &mut C,
    ws: WindowHandle<Workspace>,
    editor: &Entity<EditorView>,
    id: &'static str,
) -> anyhow::Result<bool> {
    ws.update(cx, |_, window, cx| {
        editor.update(cx, |e, cx| e.run_command(id, window, cx))
    })
}

/// What `completion-popup` measured.
pub struct PopupRun {
    pub popup: Figures,
    pub refilter: Figures,
    pub timeouts: usize,
    pub inactive: usize,
    pub rows: usize,
}

/// `completion-popup` (module docs) on `editor`, whose caret is at the end of `line_end`.
pub async fn completion_popup<C: AppContext>(
    cx: &mut C,
    ws: WindowHandle<Workspace>,
    sleep: &impl Sleep,
    editor: &Entity<EditorView>,
    line_end: usize,
    label: &str,
) -> anyhow::Result<PopupRun> {
    ws.update(cx, |_, window, cx| {
        editor.update(cx, |e, cx| {
            e.select_range(line_end..line_end, cx);
            e.replace_text_in_range(None, LINE, window, cx);
        });
    })?;
    // The analysis of the edit, and the caret's frame.
    sleep(Duration::from_millis(1_000)).await;
    let probe = PopupProbe::new(label, editor);
    ws.update(cx, |_, _, cx| {
        editor.update(cx, |e, _| e.set_probe(Some(Rc::new(probe.clone()))));
    })?;
    let mut timeouts = 0;
    let mut inactive = 0;
    for round in 0..WARM + SAMPLES {
        let measured = round >= WARM;
        if measured {
            probe.mark_invoke();
        }
        if !command(cx, ws, editor, "editor.complete")? {
            bail!("editor.complete did not run");
        }
        let shown = if measured {
            wait_until(cx, ws, sleep, "the popup", POPUP_TIMEOUT, |_, _, _| {
                !probe.waiting()
            })
            .await
            .is_ok()
        } else {
            wait_until(cx, ws, sleep, "the popup", POPUP_TIMEOUT, |_, _, cx| {
                editor
                    .read(cx)
                    .completion_popup()
                    .is_some_and(|p| p.side.is_some())
            })
            .await
            .is_ok()
        };
        if !shown {
            timeouts += 1;
            probe.clear();
        }
        // The refilter key, measured as B3 typing is.
        probe.present.arm(measured && shown);
        if !send_key(cx, ws, Key::Char('f'))? {
            inactive += 1;
        }
        sleep(Duration::from_millis(100)).await;
        probe.present.arm(false);
        let _ = command(cx, ws, editor, "editor.complete_dismiss")?;
        if !send_key(cx, ws, Key::Backspace)? {
            inactive += 1;
        }
        sleep(REST).await;
    }
    ws.update(cx, |_, _, cx| editor.update(cx, |e, _| e.set_probe(None)))?;
    let popup = Figures::of(&probe.samples());
    let refilter = Figures::of(probe.present.latency().samples_ms());
    Ok(PopupRun {
        popup,
        refilter,
        timeouts,
        inactive,
        rows: probe.rows(),
    })
}

/// The outcome of a `completion-popup` run: INVALID with any key to an inactive window or with
/// fewer than nine in ten popups seen; else both budgets (P2 and P12) must hold.
pub fn popup_outcome(run: &PopupRun) -> Outcome {
    if run.inactive > 0 || run.popup.n * 10 < SAMPLES * 9 {
        return Outcome::Invalid;
    }
    if run.popup.p95 <= POPUP_BUDGET_MS && run.refilter.p95 <= REFILTER_BUDGET_MS {
        Outcome::Pass
    } else {
        Outcome::Fail
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn figures(p95: f64, n: usize) -> Figures {
        Figures {
            n,
            p50: p95 / 2.0,
            p95,
            p99: p95,
            max: p95,
            over_3ms: 0,
            over_6ms: 0,
        }
    }

    #[test]
    fn the_popup_outcome_reads_both_budgets() {
        let run = |popup: f64, refilter: f64, n: usize, inactive: usize| PopupRun {
            popup: figures(popup, n),
            refilter: figures(refilter, n),
            timeouts: 0,
            inactive,
            rows: 10,
        };
        assert_eq!(popup_outcome(&run(50.0, 16.0, SAMPLES, 0)), Outcome::Pass);
        assert_eq!(popup_outcome(&run(50.1, 16.0, SAMPLES, 0)), Outcome::Fail);
        assert_eq!(popup_outcome(&run(20.0, 16.5, SAMPLES, 0)), Outcome::Fail);
        assert_eq!(popup_outcome(&run(20.0, 8.0, SAMPLES, 1)), Outcome::Invalid);
        assert_eq!(
            popup_outcome(&run(20.0, 8.0, SAMPLES * 9 / 10 - 1, 0)),
            Outcome::Invalid
        );
    }
}
