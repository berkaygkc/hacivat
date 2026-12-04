//! M3b Task 1b: every M3b/M3c command id is registered and bound as the plan's table lists; the
//! M3b stubs answer the safe value (Cancel, Roll back, Stop, no values) and draw nothing, so the
//! M3a shots hold; the `Results` key context joins the stack on the results tile's root; the six
//! new icons are bundled.

#![cfg_attr(not(unix), allow(dead_code, unused_imports, unused_variables))]
mod support;

use std::sync::Arc;
use std::time::Instant;

use gpui::{AppContext as _, AssetSource as _, Focusable as _, TestAppContext};
use hacivat_app::console::{
    ConsoleId, ConsoleState, Consoles, find_bar, idle_toast, tx_badge, tx_chip,
};
use hacivat_app::exec_ui::{
    AppConfirmPort, ErrorAsk, commit_prompt, confirm, error_bar, fetch_policy_for, params_prompt,
    policy_popover,
};
use hacivat_app::results::view::hosts;
use hacivat_app::results::{ConsoleResults, RESULTS_CONTEXT, count};
use hacivat_exec::{
    CommitAnswer, CommitQuestion, ConfirmAnswer, ConfirmPort as _, ConfirmQuestion, GateReason,
    ParamPrompt, RunChoice,
};
use hacivat_exec::{ResultTab, SessionLog, TabKey};
use hacivat_results::{
    CloseReason, Completeness, FetchControl, FetchPolicy, ResultId, ResultStore, StoreSource,
};
use hacivat_session::session::{ClientId, ExecError, ExecErrorKind, RunId, UnitId};
use hacivat_ui::actions::ActionRegistry;
use hacivat_ui::icon::IconName;
use hacivat_ui::keymaps::load;
use hacivat_ui_core::assets::BundledAssets;
use hacivat_ui_core::keymap::{
    ContextStack, KeyboardLayoutId, Keymap, KeymapPlatform, Resolution, chord_string, normalize,
};
use hacivat_values::{ColumnMeta, LogicalType, NativeType, ResultSchema, Value};
use support::*;

// ---- the keymap table ----------------------------------------------------------------------

/// The plan's table (Task 1b, P-M3b-21; P-M3b-T1b-2 for `select_all_occurrences`): id,
/// context, macOS chord, Windows/Linux chord. `None`: palette-only on that platform.
const BOUND: &[(&str, &str, Option<&str>, Option<&str>)] = &[
    (
        "editor.add_caret_above",
        "Editor",
        Some("cmd-alt-up"),
        Some("ctrl-alt-shift-up"),
    ),
    (
        "editor.add_caret_below",
        "Editor",
        Some("cmd-alt-down"),
        Some("ctrl-alt-shift-down"),
    ),
    (
        "editor.select_next_occurrence",
        "Editor",
        Some("ctrl-g"),
        Some("alt-j"),
    ),
    (
        "editor.select_all_occurrences",
        "Editor",
        Some("ctrl-cmd-g"),
        Some("ctrl-shift-l"),
    ),
    (
        "editor.undo_selection",
        "Editor",
        Some("cmd-u"),
        Some("ctrl-u"),
    ),
    ("editor.find_next", "Editor", Some("cmd-g"), Some("f3")),
    (
        "editor.find_prev",
        "Editor",
        Some("cmd-shift-g"),
        Some("shift-f3"),
    ),
    (
        "editor.toggle_comment",
        "Editor",
        Some("cmd-/"),
        Some("ctrl-/"),
    ),
    (
        "editor.duplicate_line",
        "Editor",
        Some("cmd-d"),
        Some("ctrl-d"),
    ),
    (
        "editor.delete_line",
        "Editor",
        Some("cmd-shift-k"),
        Some("ctrl-y"),
    ),
    (
        "editor.move_line_up",
        "Editor",
        Some("alt-shift-up"),
        Some("alt-shift-up"),
    ),
    (
        "editor.move_line_down",
        "Editor",
        Some("alt-shift-down"),
        Some("alt-shift-down"),
    ),
    (
        "editor.history_prev",
        "Editor",
        // ## m4b-demofix-4 (R-DF-6; named exception): off the window managers' chords.
        Some("ctrl-cmd-up"),
        Some("alt-up"),
    ),
    (
        "editor.history_next",
        "Editor",
        Some("ctrl-cmd-down"),
        Some("alt-down"),
    ),
    (
        "grid.select_column",
        "Grid",
        Some("cmd-shift-space"),
        Some("ctrl-shift-space"),
    ),
    (
        "grid.grow_selection",
        "Grid",
        Some("alt-up"),
        Some("alt-shift-up"),
    ),
    (
        "grid.shrink_selection",
        "Grid",
        Some("alt-down"),
        Some("alt-shift-down"),
    ),
    ("grid.goto_row", "Grid", Some("cmd-l"), Some("ctrl-g")),
    (
        "grid.open_value",
        "Grid",
        Some("shift-enter"),
        Some("shift-enter"),
    ),
    (
        "grid.context_menu",
        "Grid",
        Some("shift-f10"),
        Some("shift-f10"),
    ),
    (
        "results.next_tab",
        "Results",
        Some("ctrl-pagedown"),
        Some("ctrl-pagedown"),
    ),
    (
        "results.prev_tab",
        "Results",
        Some("ctrl-pageup"),
        Some("ctrl-pageup"),
    ),
    (
        "history.open",
        "Workspace",
        Some("cmd-shift-h"),
        Some("ctrl-shift-h"),
    ),
    // ## m3c-t33-find (named exception): Task 33 binds `editor.find` (ruling R5).
    ("editor.find", "Editor", Some("cmd-f"), Some("ctrl-f")),
    // ## m3c-t37 (named exception): Task 37 binds `grid.find` (ruling R5) and its own Select all
    // occurrences row (NOTES Plan notes, Task 37).
    ("grid.find", "Grid", Some("cmd-f"), Some("ctrl-f")),
    (
        "grid.select_all_occurrences",
        "Grid",
        Some("ctrl-cmd-g"),
        Some("ctrl-shift-l"),
    ),
    // ## m3c-po (named exception; PO M3c-09, M3c-08): fold and unfold take VS Code's chords
    // (remappable); "Use selection for find" is macOS's ⌘E (no standard Windows/Linux chord).
    (
        "editor.fold",
        "Editor",
        Some("alt-cmd-["),
        Some("ctrl-shift-["),
    ),
    (
        "editor.unfold",
        "Editor",
        Some("alt-cmd-]"),
        Some("ctrl-shift-]"),
    ),
    (
        "editor.use_selection_for_find",
        "Editor",
        Some("cmd-e"),
        None,
    ),
    // Palette-only.
    ("editor.split_selection_into_lines", "Editor", None, None),
    ("editor.redo_selection", "Editor", None, None),
    // ## m3c-po: fold all / unfold all stay palette-only: VS Code's ⌘K ⌘0 / ⌘K ⌘J (Ctrl+K …)
    // start with the default preset's command palette chord.
    ("editor.fold_all", "Editor", None, None),
    ("editor.unfold_all", "Editor", None, None),
    ("editor.find_close", "Editor", None, None),
    ("editor.normalize_line_endings", "Editor", None, None),
    ("grid.auto_fit", "Grid", None, None),
    ("grid.freeze", "Grid", None, None),
    ("grid.unfreeze", "Grid", None, None),
    ("grid.sort_asc", "Grid", None, None),
    ("grid.sort_desc", "Grid", None, None),
    ("grid.clear_sort", "Grid", None, None),
    ("grid.view_table", "Grid", None, None),
    ("grid.view_transposed", "Grid", None, None),
    ("grid.view_text", "Grid", None, None),
    ("grid.toggle_record", "Grid", None, None),
];

/// The datagrip preset's own rows: (id, context, platform, chord).
const DATAGRIP: &[(&str, &str, KeymapPlatform, &str)] = &[
    (
        "editor.select_all_occurrences",
        "Editor",
        KeymapPlatform::Windows,
        "ctrl-alt-shift-j",
    ),
    (
        "editor.select_all_occurrences",
        "Editor",
        KeymapPlatform::Linux,
        "ctrl-alt-shift-j",
    ),
    // ## m3c-t34-editor (named exception): DataGrip's Delete line on macOS.
    (
        "editor.delete_line",
        "Editor",
        KeymapPlatform::MacOs,
        "cmd-backspace",
    ),
    // ## m3c-t35 (named exception): DataGrip's grid Extend / Shrink selection.
    (
        "grid.grow_selection",
        "Grid",
        KeymapPlatform::Windows,
        "ctrl-w",
    ),
    (
        "grid.grow_selection",
        "Grid",
        KeymapPlatform::Linux,
        "ctrl-w",
    ),
    (
        "grid.shrink_selection",
        "Grid",
        KeymapPlatform::Windows,
        "ctrl-shift-w",
    ),
    (
        "grid.shrink_selection",
        "Grid",
        KeymapPlatform::Linux,
        "ctrl-shift-w",
    ),
    // ## m3c-po (named exception; PO M3c-10): the grid's Select all occurrences is DataGrip's
    // own chord, as the editor's is.
    (
        "grid.select_all_occurrences",
        "Grid",
        KeymapPlatform::Windows,
        "ctrl-alt-shift-j",
    ),
    (
        "grid.select_all_occurrences",
        "Grid",
        KeymapPlatform::Linux,
        "ctrl-alt-shift-j",
    ),
];

/// `chord` in the keymap's canonical spelling (modifier order).
fn canonical(platform: KeymapPlatform, chord: &str) -> String {
    let text = format!("[[binding]]\nchord = \"{chord}\"\ncommand = \"t.x\"\ncontext = \"T\"\n");
    let (km, diags) = Keymap::from_sources(platform, &text, "", &[], None);
    assert!(diags.is_empty(), "{chord}: {diags:?}");
    chord_string(&km.bindings()[0].chord)
}

/// The chords of `id` in `context` on `platform` with `preset`, layout overlays left out.
fn chords(platform: KeymapPlatform, preset: &str, id: &str, context: &str) -> Vec<String> {
    load(platform, preset, None)
        .0
        .bindings()
        .iter()
        .filter(|b| b.command == id && b.context == context && b.when_layout.is_none())
        .map(|b| chord_string(&b.chord))
        .collect()
}

#[gpui::test]
fn every_m3b_command_id_is_registered_and_bound_as_listed(cx: &mut TestAppContext) {
    let reg = cx.update(|cx| {
        hacivat_app::init(cx);
        cx.global::<ActionRegistry>().clone()
    });
    for (id, context, mac, pc) in BOUND {
        let def = reg
            .get(id)
            .unwrap_or_else(|| panic!("{id} is not registered"));
        assert_eq!(def.context, *context, "{id}");
        assert_eq!(
            def.title_id,
            format!("hv-cmd-{}", id.replace(['.', '_'], "-")),
            "{id}"
        );
        for (platform, want) in [
            (KeymapPlatform::MacOs, mac),
            (KeymapPlatform::Windows, pc),
            (KeymapPlatform::Linux, pc),
        ] {
            let want: Vec<String> = want.iter().map(|c| canonical(platform, c)).collect();
            assert_eq!(
                chords(platform, "hacivat", id, context),
                want,
                "{id} {platform:?}"
            );
        }
    }
    for (id, context, platform, chord) in DATAGRIP {
        assert_eq!(
            chords(*platform, "datagrip", id, context),
            vec![canonical(*platform, chord)],
            "{id} {platform:?}"
        );
    }
    // Fix round 2 (I1, I2): datagrip binds neither Delete line nor grid grow/shrink before
    // Tasks 34 and 35. ## m3c-t35 (named exception): Task 35 binds grid grow/shrink on Windows
    // and Linux (the `DATAGRIP` rows above); macOS keeps the default's chords.
    // ## m3c-t34-editor (named exception): Task 34 binds Delete line on macOS (the `DATAGRIP`
    // row above); Windows and Linux keep the default's ctrl-y, DataGrip's own.
    for (id, context, platforms) in [
        (
            "editor.delete_line",
            "Editor",
            &[KeymapPlatform::Windows, KeymapPlatform::Linux][..],
        ),
        ("grid.grow_selection", "Grid", &[KeymapPlatform::MacOs][..]),
        (
            "grid.shrink_selection",
            "Grid",
            &[KeymapPlatform::MacOs][..],
        ),
    ] {
        for platform in platforms.iter().copied() {
            assert_eq!(
                chords(platform, "datagrip", id, context),
                chords(platform, "hacivat", id, context),
                "{id} {platform:?}"
            );
        }
    }
}

// ---- the stubs answer the safe value --------------------------------------------------------

fn confirm_question() -> ConfirmQuestion {
    ConfirmQuestion {
        run: RunId(1),
        unit: 0,
        index: 1,
        total: 1,
        sql_masked: "DELETE FROM t".into(),
        reasons: vec![GateReason {
            fluent_id: "exec-gate-no-where",
            args: vec![("table", "t".into())],
        }],
        type_to_confirm: None,
        irreversible: true,
        suppressible: false,
        warn_only: false,
        production: true,
        connection: "orders-prod".into(),
    }
}

fn commit_question() -> CommitQuestion {
    CommitQuestion {
        run: RunId(1),
        unit: UnitId {
            run: RunId(1),
            ordinal: 0,
        },
        question: 1,
        affected: Some(3),
        deadline: Instant::now(),
        savepoint: true,
        production: true,
        connection: "orders-prod".into(),
    }
}

// ## m3b-t21-confirm (named exception): Task 21 filled the dialogs and the port. With no
// window to ask in, the dialogs still answer the safe value at once, and so does a port that is
// not connected to the UI (`AppConfirmPort::default()`; the port now holds state, so it is no
// longer a unit struct).
#[gpui::test]
fn confirm_stub_answers_cancel(cx: &mut TestAppContext) {
    let mut rx = cx.update(|cx| confirm::open(confirm_question(), cx));
    assert!(matches!(rx.try_recv(), Ok(ConfirmAnswer::Cancel)));
    let mut rx = AppConfirmPort::default().confirm(confirm_question());
    assert!(matches!(rx.try_recv(), Ok(ConfirmAnswer::Cancel)));
}

#[gpui::test]
fn commit_prompt_stub_answers_roll_back(cx: &mut TestAppContext) {
    let mut rx = cx.update(|cx| commit_prompt::open(commit_question(), cx));
    assert!(matches!(rx.try_recv(), Ok(CommitAnswer::RollBack)));
    let mut rx = AppConfirmPort::default().commit_decision(commit_question());
    assert!(matches!(rx.try_recv(), Ok(CommitAnswer::RollBack)));
}

#[gpui::test]
fn error_bar_and_params_stubs_answer_stop_and_cancel(cx: &mut TestAppContext) {
    let ask = ErrorAsk {
        unit: UnitId {
            run: RunId(1),
            ordinal: 0,
        },
        question: 1,
        error: ExecError::of(ExecErrorKind::Internal),
        rollback_and_continue: false,
    };
    let mut rx = cx.update(|cx| error_bar::show(ConsoleId(1), ask, cx));
    assert!(matches!(rx.try_recv(), Ok(RunChoice::Stop)));
    let prompts = vec![ParamPrompt {
        name: "id".into(),
        occurrences: 1,
        remembered: None,
        // ## m3b-t15-gate (named exception, fix round 1): a named parameter's prompt.
        unit: None,
    }];
    // ## m3b-t24-exec-ui (named exception): the prompt takes its context; without a workspace
    // window it still answers `None` (cancelled: nothing is sent).
    let ctx = params_prompt::PromptContext {
        connection: Arc::from("x"),
        env: None,
        engine: hacivat_proto::DbmsKind::Postgres,
        sql: Arc::from("SELECT :id"),
        notices: Vec::new(),
        grouping_dot: false,
    };
    let mut rx = cx.update(|cx| params_prompt::open(prompts, ctx, cx));
    assert!(matches!(rx.try_recv(), Ok(None)));
    // The run's fetch policy is M3a's until Task 25.
    let policy = cx.update(|cx| fetch_policy_for(ConsoleId(1), cx));
    assert_eq!(policy, FetchPolicy::default());
}

#[gpui::test]
fn new_slots_render_nothing_so_m3a_shots_hold(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    let console = ConsoleId(1);
    vcx.cx.update(|cx| {
        assert!(tx_chip::render(console, cx).is_none());
        assert!(tx_badge::render(console, cx).is_none());
        assert!(idle_toast::render(console, cx).is_none());
        assert!(find_bar::render(console, cx).is_none());
        assert!(policy_popover::render(console, cx).is_none());
        assert!(count::render(console, cx).is_none());
    });
    // The history dialog: `history.open` is disabled (its chord passes through) and opens
    // nothing.
    // ## m3b-t27-history (named exception): without a history store (none in this shell).
    assert!(!run(vcx, "history.open"));
    vcx.cx.update(hacivat_app::history::open);
    vcx.run_until_parked();
    assert!(layer_ids(vcx).is_empty());
    // The stub M3b commands are not listed in the palette.
    let listed: Vec<&str> = vcx
        .cx
        .read(hacivat_app::commands::palette::command_entries)
        .iter()
        .map(|e| e.id)
        .collect();
    // ## m3c-t36 (named exception): the sort commands are real since Task 36 (enabled with a
    // shown grid; `results_sort.rs` covers them), so they are not checked as stubs here.
    for id in ["history.open", "results.next_tab", "grid.view_text"] {
        assert!(!listed.contains(&id), "{id}");
    }
}

// ---- the `Results` context ------------------------------------------------------------------

struct NoControl;

impl FetchControl for NoControl {
    fn fetch_more(&self, _: ResultId, _: u64) {}
    fn close(&self, _: ResultId, _: CloseReason) {}
    fn fetch_all(&self, _: ResultId) {}
}

/// A finished one-column result of two rows.
fn one_result() -> ResultTab {
    let schema = Arc::new(ResultSchema {
        columns: Arc::from([ColumnMeta {
            name: "id".into(),
            logical: LogicalType::Int {
                bits: 64,
                signed: true,
            },
            native: NativeType::Pg {
                oid: 20,
                typmod: -1,
                name: "int8".into(),
            },
            origin: None,
        }]),
    });
    let store = ResultStore::from_rows(
        schema,
        vec![vec![Value::Int(1)], vec![Value::Int(2)]],
        Completeness::Complete,
    );
    ResultTab {
        key: TabKey {
            console: 1,
            unit_ordinal: 0,
            result_ordinal: 0,
        },
        title: "".into(),
        unit: UnitId {
            run: RunId(1),
            ordinal: 0,
        },
        source: StoreSource::new(store, Arc::new(NoControl), FetchPolicy::default()),
    }
}

#[cfg(unix)]
#[gpui::test]
fn results_context_is_active_on_the_results_root(cx: &mut TestAppContext) {
    let vcx = shell_with_connections(cx, "en");
    let profile = add_profile(vcx, test_profile("orders-dev", None, "10.0.0.5"));
    let ws = workspace(vcx);
    let results = in_window(vcx, |window, cx| {
        let tab = ws
            .update(cx, |ws, cx| ws.open_console_tab(Some(profile), window, cx))
            .expect("a console tab opens");
        let log = SessionLog::new();
        let results = cx.new(|_| ConsoleResults::new(log.clone()));
        Consoles::register(
            cx,
            ConsoleState {
                id: ConsoleId(0),
                tab,
                n: 1,
                profile: Some(profile),
                client: ClientId::DEFAULT,
                session: None,
                editor: None,
                results: Some(results.clone()),
                sql: None,
                log,
                service: None,
            },
        );
        results
    });
    vcx.run_until_parked();
    in_window(vcx, |_, cx| {
        results.update(cx, |r, cx| {
            r.apply(&[one_result()], cx);
        })
    });
    in_window(vcx, |window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    assert!(!context_stack(vcx).0.contains(&RESULTS_CONTEXT));
    let host = vcx
        .cx
        .read(|cx| hosts(cx).into_iter().next())
        .expect("a results tile");
    in_window(vcx, |window, cx| {
        let handle = host.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    in_window(vcx, |window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    let stack = context_stack(vcx);
    assert_eq!(stack.0.last(), Some(&RESULTS_CONTEXT), "{stack:?}");
    // The dispatcher resolves the result-tab chords there (disabled until Task 25).
    let keymap = active_keymap(vcx).keymap;
    assert!(
        keymap
            .bindings()
            .iter()
            .any(|b| b.command == "results.next_tab"
                && b.context == RESULTS_CONTEXT
                && chord_string(&b.chord) == canonical(keymap.platform(), "ctrl-pagedown"))
    );
}

// ---- R5: ⌘F / Ctrl+F in the editor before Task 33 --------------------------------------------

/// Controller ruling R5: until Task 33 binds `editor.find`, ⌘F / Ctrl+F with the editor focused
/// still reaches `explorer.focus_filter` (the Workspace binding), which shows the explorer.
/// ## m3c-t33-find (named exception): Task 33 bound it: with the editor focused the chord opens
/// the find bar and leaves the explorer as it was (the shadowing PO Q10 records).
#[cfg(unix)]
#[gpui::test]
fn primary_f_in_the_editor_opens_find_not_the_explorer_filter(cx: &mut TestAppContext) {
    let vcx = shell_with_connections(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    let p = test_profile("orders-dev", None, "10.0.0.5");
    let profile = add_profile(vcx, p.clone());
    let (session, _fake) = test_session(vcx, p);
    let id = register_test_console(vcx, profile, session);
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console has an editor")
    });
    run(vcx, "workspace.toggle_explorer");
    assert!(!layout(vcx).1.explorer_visible);
    in_window(vcx, |window, cx| {
        let handle = editor.read(cx).focus_handle(cx);
        hacivat_app::shell::register_focus_context(
            cx,
            handle.clone(),
            hacivat_ui_editor::EDITOR_CONTEXT,
        );
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        context_stack(vcx).0.last(),
        Some(&hacivat_ui_editor::EDITOR_CONTEXT)
    );
    let key = if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    };
    vcx.simulate_keystrokes(key);
    vcx.run_until_parked();
    assert!(
        !layout(vcx).1.explorer_visible,
        "{key} reached the explorer filter"
    );
    assert!(
        vcx.cx
            .read(|cx| hacivat_app::console::find_bar::is_open(id, cx)),
        "{key} opened the find bar"
    );
}

/// Fix round 2 (I3): every stub command that does nothing until its task lands is disabled, so
/// no palette entry resolves to one; with an editor focused, M3a's editor commands are enabled
/// and none of the editor and grid stubs (nor the app-registered ones) is.
#[cfg(unix)]
#[gpui::test]
fn stub_commands_are_disabled_and_not_in_the_palette(cx: &mut TestAppContext) {
    let vcx = shell_with_connections(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    let p = test_profile("orders-dev", None, "10.0.0.5");
    let profile = add_profile(vcx, p.clone());
    let (session, _fake) = test_session(vcx, p);
    let id = register_test_console(vcx, profile, session);
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console has an editor")
    });
    in_window(vcx, |window, cx| {
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
    let mut stubs: Vec<&str> = hacivat_ui_editor::commands()
        .iter()
        .filter(|c| c.stub)
        .map(|c| c.id)
        .collect();
    // ## m3c-t31-multi (named exception): Task 31's seven editor rows are commands now.
    // ## m3c-t32-fold (named exception): and Task 32's four folding rows.
    // ## m3c-t33-find (named exception): and Task 33's four find rows.
    // ## m3c-t34-editor (named exception): and Task 34's eight line rows: no editor stub.
    // ## m5-t01b-seams (named exception): M5's sixteen editor rows are stubs (their own test is
    // `seams_m5.rs`); none of M3's is.
    // ## m5-t07-completion (named exception): less Task 7's six completion rows.
    // ## m5-t12a (named exception): and Task 12a's two replace rows.
    // ## m5-t08-diagnostics (named exception): and Task 8's four problem and hover-card rows.
    // ## m5-t12b (named exception): and Task 12b's soft-wrap toggle.
    // ## m5-t40-format (named exception): and Task 40's three format rows: none is left.
    assert_eq!(stubs.len(), 0);
    assert!(stubs.iter().all(|id| {
        hacivat_ui_editor::commands()
            .iter()
            .position(|c| c.id == *id)
            .is_some_and(|ix| ix >= 69)
    }));
    stubs.clear();
    stubs.extend(hacivat_ui_grid::commands::STUB_COMMANDS);
    // ## m3c-t35 (named exception): Task 35 filled five grid commands (grow/shrink, auto-fit,
    // freeze/unfreeze); four grid stubs remain.
    // ## m3c-t33 merge: 8 editor stubs (after T31, T32, T33) + 4 grid stubs.
    // ## m3c-t37 (named exception): Task 37 filled `grid.find` and `grid.goto_row`: 8 + 2.
    // ## m3c-t34 merge: 0 editor stubs (after T34) + 2 grid stubs (after T37).
    // ## m3c-t38 (named exception): Task 38 filled `grid.open_value`: 0 + 1.
    // ## m3c-t39 (named exception): Task 39 filled `grid.context_menu`: 0 + 0.
    assert_eq!(stubs.len(), 0);
    // The app-registered stubs (disabled since Task 1b).
    // ## m3b-t27-history (named exception): `history.open` is no longer a stub; it is enabled
    // once the history store is open (`history_ui.rs` covers it).
    // ## m3c-t36 (named exception): `grid.sort_asc`, `grid.sort_desc` and `grid.clear_sort`
    // are no longer stubs (Task 36 filled them; enabled with a shown grid).
    // ## m3c-t38 (named exception): the view commands are no longer stubs (Task 38 filled
    // them; enabled with a shown result).
    stubs.extend(["results.next_tab", "results.prev_tab"]);
    let (enabled, listed) = vcx.cx.read(|cx| {
        let reg = cx.global::<ActionRegistry>();
        let enabled: Vec<&'static str> = reg
            .all()
            .iter()
            .filter(|d| (d.enabled)(cx))
            .map(|d| d.id)
            .collect();
        let listed: Vec<&'static str> = hacivat_app::commands::palette::command_entries(cx)
            .iter()
            .map(|e| e.id)
            .collect();
        (enabled, listed)
    });
    for id in &stubs {
        assert!(!enabled.contains(id), "{id} is enabled");
        assert!(!listed.contains(id), "{id} is in the palette");
    }
    // The editor's real commands are enabled with the editor focused (the check above is not
    // vacuous).
    assert!(enabled.contains(&"editor.select_all"));
    assert!(listed.contains(&"editor.select_all"));
}

/// Ruling R5 at the keymap level: with the editor or a grid focused, the primary-F chord resolves
/// to `explorer.focus_filter` until Tasks 33 and 37 bind their find commands (the app test above
/// covers the editor end to end; the grid's key context reaches the stack with m3a's F5).
/// ## m3c-t33-find (named exception): in the editor it is `editor.find` now; the grid keeps the
/// explorer filter until Task 37; the Workspace alone keeps it everywhere.
/// ## m3c-t37 (named exception): in a grid it is `grid.find` now.
#[test]
fn primary_f_resolves_to_the_explorer_filter_in_the_editor_and_the_grid() {
    for (platform, chord) in [
        (KeymapPlatform::MacOs, "cmd-f"),
        (KeymapPlatform::Windows, "ctrl-f"),
        (KeymapPlatform::Linux, "ctrl-f"),
    ] {
        let km = load(platform, "hacivat", None).0;
        let press = normalize(&gpui::Keystroke::parse(chord).unwrap()).unwrap();
        for (inner, want) in [
            ("Editor", "editor.find"),
            ("Grid", "grid.find"),
            ("Console", "explorer.focus_filter"),
        ] {
            let stack = ContextStack(vec!["Workspace", "Console", inner]);
            let got = km.resolve(&stack, &[], &press, &KeyboardLayoutId("us".into()), false);
            assert!(
                matches!(&got, Resolution::Command(c) if c == want),
                "{platform:?} {inner}: {got:?}"
            );
        }
    }
}

/// What `chord` resolves to under `preset` on `platform` with `stack` (innermost last).
fn resolve(
    platform: KeymapPlatform,
    preset: &str,
    stack: Vec<&'static str>,
    chord: &'static str,
) -> Resolution {
    let km = load(platform, preset, None).0;
    let press = normalize(&gpui::Keystroke::parse(chord).unwrap()).unwrap();
    km.resolve(
        &ContextStack(stack),
        &[],
        &press,
        &KeyboardLayoutId("us".into()),
        false,
    )
}

/// Fix round 2 (I1): under datagrip on macOS, cmd-backspace in the editor still deletes to the
/// line start (M3a), not the Delete line stub.
/// ## m3c-t34-editor (named exception): Delete line is filled, so under datagrip cmd-backspace
/// deletes the line (DataGrip's chord); the default preset keeps deleting to the line start.
#[test]
fn datagrip_cmd_backspace_deletes_the_line() {
    let editor = vec!["Workspace", "Console", "Editor"];
    let got = resolve(
        KeymapPlatform::MacOs,
        "datagrip",
        editor.clone(),
        "cmd-backspace",
    );
    assert!(
        matches!(&got, Resolution::Command(c) if c == "editor.delete_line"),
        "{got:?}"
    );
    let got = resolve(KeymapPlatform::MacOs, "hacivat", editor, "cmd-backspace");
    assert!(
        matches!(&got, Resolution::Command(c) if c == "editor.delete_to_line_start"),
        "{got:?}"
    );
}

/// Fix round 2 (I2): under the default preset on Windows and Linux, ctrl-w with a grid innermost
/// still closes the tab (M3a; the grid's context reaches the stack with m3a's F5).
/// ## m3c-t35 (named exception): under datagrip, ctrl-w / ctrl-shift-w in a grid grow and
/// shrink the selection (the plan's key table, P-M3b-21); outside a grid ctrl-w closes the tab.
#[test]
fn datagrip_ctrl_w_in_a_grid_grows_the_selection() {
    for platform in [KeymapPlatform::Windows, KeymapPlatform::Linux] {
        let in_grid = vec!["Workspace", "Console", "Grid"];
        let got = resolve(platform, "hacivat", in_grid.clone(), "ctrl-w");
        assert!(
            matches!(&got, Resolution::Command(c) if c == "workspace.close_tab"),
            "{platform:?} hacivat: {got:?}"
        );
        let got = resolve(platform, "hacivat", in_grid.clone(), "ctrl-shift-w");
        assert!(
            matches!(got, Resolution::PassThrough),
            "{platform:?} hacivat: {got:?}"
        );
        let got = resolve(platform, "datagrip", in_grid.clone(), "ctrl-w");
        assert!(
            matches!(&got, Resolution::Command(c) if c == "grid.grow_selection"),
            "{platform:?} datagrip: {got:?}"
        );
        let got = resolve(platform, "datagrip", in_grid, "ctrl-shift-w");
        assert!(
            matches!(&got, Resolution::Command(c) if c == "grid.shrink_selection"),
            "{platform:?} datagrip: {got:?}"
        );
        let got = resolve(platform, "datagrip", vec!["Workspace", "Console"], "ctrl-w");
        assert!(
            matches!(&got, Resolution::Command(c) if c == "workspace.close_tab"),
            "{platform:?} datagrip outside a grid: {got:?}"
        );
    }
}

// ---- icons ----------------------------------------------------------------------------------

/// The bundled bytes of `path` (`BundledAssets`, what `Application::with_assets` serves).
fn asset_bytes(path: &str) -> Option<Vec<u8>> {
    BundledAssets.load(path).ok().flatten().map(|b| b.to_vec())
}

#[test]
fn new_icons_are_embedded() {
    for n in [
        IconName::Play,
        IconName::Pin,
        IconName::Sigma,
        IconName::Filter,
        IconName::ArrowUpDown,
        IconName::Snowflake,
        // ## m3c-t31-multi (controller ruling 8, named exception): the M3c icons.
        IconName::ArrowUp,
        IconName::CaseSensitive,
        IconName::WholeWord,
        IconName::Regex,
    ] {
        assert!(asset_bytes(n.path()).is_some(), "{n:?}");
    }
}

/// Controller ruling RC-4: every `IconName` (the list is checked complete in `hacivat-ui`)
/// resolves to a bundled SVG.
#[test]
fn every_icon_name_resolves_to_an_asset() {
    for n in IconName::ALL {
        let bytes = asset_bytes(n.path()).unwrap_or_else(|| panic!("{n:?}: no asset"));
        // ## m4b-explorer-2 (R-EX-11): the engines' marks too (Simple Icons' files, no XML
        // declaration).
        assert!(bytes.starts_with(b"<svg"), "{n:?}");
    }
}

// ## m3c-t40 fix round 1 (m6, named exception): Tab and Shift+Tab leave the grid from any cell
// (R-M3-69), so `grid.next_cell` / `grid.prev_cell` keep their keys (enabled) but are no
// palette rows ("Grid: next cell" no longer says what they do).
#[gpui::test]
fn the_tab_grid_commands_are_enabled_but_not_in_the_palette(cx: &mut TestAppContext) {
    let vcx = shell_with_connections(cx, "en");
    let (enabled, listed) = vcx.cx.read(|cx| {
        let reg = cx.global::<ActionRegistry>();
        let enabled: Vec<&'static str> = reg
            .all()
            .iter()
            .filter(|d| (d.enabled)(cx))
            .map(|d| d.id)
            .collect();
        let listed: Vec<&'static str> = hacivat_app::commands::palette::command_entries(cx)
            .iter()
            .map(|e| e.id)
            .collect();
        (enabled, listed)
    });
    for id in ["grid.next_cell", "grid.prev_cell"] {
        assert!(enabled.contains(&id), "{id} keeps its key");
        assert!(!listed.contains(&id), "{id} is in the palette");
    }
    assert!(
        listed.contains(&"grid.move_down"),
        "the other grid commands stay"
    );
}

// ## m3c-po (PO M3c-08, M3c-09, M3c-10)
/// The chords the PO items add collide with nothing in any preset on any platform: no other
/// command on the same chord, or on a chord that starts with it (or that it starts with), in a
/// context that is on the stack with theirs.
#[test]
fn m3c_po_chords_collide_with_nothing_in_any_preset() {
    const EDITOR_STACK: &[&str] = &["Workspace", "Console", "Editor"];
    const ADDED: [(&str, &[&str]); 4] = [
        ("editor.fold", EDITOR_STACK),
        ("editor.unfold", EDITOR_STACK),
        ("editor.use_selection_for_find", EDITOR_STACK),
        (
            "grid.select_all_occurrences",
            &["Workspace", "Console", "Results", "Grid"],
        ),
    ];
    let mut checked = 0;
    for preset in hacivat_ui::keymaps::PRESETS {
        for platform in [
            KeymapPlatform::MacOs,
            KeymapPlatform::Windows,
            KeymapPlatform::Linux,
        ] {
            let km = load(platform, preset, None).0;
            for (id, stack) in ADDED {
                for b in km.bindings().iter().filter(|b| b.command == id) {
                    checked += 1;
                    let clash: Vec<String> = km
                        .bindings()
                        .iter()
                        .filter(|o| o.command != id && stack.contains(&o.context.as_str()))
                        .filter(|o| o.when_layout.is_none() || o.when_layout == b.when_layout)
                        .filter(|o| o.chord.starts_with(&b.chord) || b.chord.starts_with(&o.chord))
                        .map(|o| {
                            format!("{} {} ({})", chord_string(&o.chord), o.command, o.context)
                        })
                        .collect();
                    assert!(
                        clash.is_empty(),
                        "{preset} {platform:?}: {} {id} clashes with {clash:?}",
                        chord_string(&b.chord)
                    );
                }
            }
        }
    }
    // fold + unfold ×6, ⌘E ×2 (macOS), grid Select all ×6; and (## m4b-demofix-8, F27,
    // R-DF-10) the macOS fold and unfold alternatives of TR-Q, TR-F, DE and FR ×2 presets.
    assert_eq!(checked, 20 + 16);
}

/// PO M3c-10: under the datagrip preset the editor's and the grid's Select all occurrences
/// share one chord on every platform (DataGrip's ⌃⌘G on macOS, Ctrl+Alt+Shift+J elsewhere).
#[test]
fn datagrip_select_all_occurrences_is_one_chord_in_editor_and_grid() {
    for platform in [
        KeymapPlatform::MacOs,
        KeymapPlatform::Windows,
        KeymapPlatform::Linux,
    ] {
        let editor = chords(
            platform,
            "datagrip",
            "editor.select_all_occurrences",
            "Editor",
        );
        let grid = chords(platform, "datagrip", "grid.select_all_occurrences", "Grid");
        assert_eq!(editor, grid, "{platform:?}");
        let want = match platform {
            KeymapPlatform::MacOs => "ctrl-cmd-g",
            _ => "ctrl-alt-shift-j",
        };
        assert_eq!(grid, vec![canonical(platform, want)], "{platform:?}");
    }
}
