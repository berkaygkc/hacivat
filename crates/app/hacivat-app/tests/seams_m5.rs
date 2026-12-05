// ## m5-t01b-seams
//! M5 Task 1b: every M5 command is registered, titled in EN and TR, disabled while it is a stub
//! and bound exactly as R-M5-18 lists it (per platform and preset); ⌘J / Ctrl+J stay the results
//! toggle (R-DF-14); the accepted Option chord ⇧⌥F never fires during an IME composition and a
//! user row replaces it; Enter and Tab keep their editor meaning while the completion popup has
//! no selection, through the real keymap and dispatcher; and the new slots (the Problems tab,
//! the format toast, the service's M5 requests, the document origin) add nothing, so the M3/M4
//! shots hold.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

mod support;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AppContext as _, Entity, KeyDownEvent, Keystroke, TestAppContext, VisualTestContext};
use hacivat_app::commands::{DispatchOutcome, Dispatcher};
use hacivat_app::console::find_bar::FIND_BAR_CONTEXT;
use hacivat_app::console::{ConsoleId, Consoles, format_toast};
use hacivat_app::results::problems::{self, PROBLEMS_CONTEXT};
use hacivat_app::results::{ActiveResult, ConsoleResults};
use hacivat_exec::SessionLog;
use hacivat_sql_editor::{DocOrigin, SqlLanguageService};
use hacivat_ui::actions::ActionRegistry;
use hacivat_ui::keymaps::{PRESETS, load};
use hacivat_ui_core::keymap::{
    ContextStack, KeyboardLayoutId, Keymap, KeymapPlatform, Resolution, chord_string,
    option_only_printables, parse_chord,
};
use hacivat_ui_editor::{
    COMPLETION_OPEN_CONTEXT, COMPLETION_SELECTED_CONTEXT, CompletionRequest, CompletionTrigger,
    DocId, EditorView, FormatOutcome, LanguageService, LanguageStatus,
};
use smallvec::SmallVec;
use support::*;

const ALL_PLATFORMS: [KeymapPlatform; 3] = [
    KeymapPlatform::MacOs,
    KeymapPlatform::Windows,
    KeymapPlatform::Linux,
];

// ---- the R-M5-18 table ------------------------------------------------------------------------

/// One command's row: id, the context it is registered in, the context of its keymap rows, the
/// default chords on macOS, Windows and Linux, and the DataGrip preset's where they differ
/// (`None`: the default's).
struct Row {
    id: &'static str,
    registered: &'static str,
    context: &'static str,
    mac: &'static [&'static str],
    win: &'static [&'static str],
    linux: &'static [&'static str],
    dg_mac: Option<&'static [&'static str]>,
    dg_win: Option<&'static [&'static str]>,
    dg_linux: Option<&'static [&'static str]>,
}

const fn row(
    id: &'static str,
    registered: &'static str,
    context: &'static str,
    mac: &'static [&'static str],
    pc: &'static [&'static str],
) -> Row {
    Row {
        id,
        registered,
        context,
        mac,
        win: pc,
        linux: pc,
        dg_mac: None,
        dg_win: None,
        dg_linux: None,
    }
}

const NONE: &[&str] = &[];

/// R-M5-18 (v3), with the approved mocks' palette rows (`editor.reformat_file`).
const M5_ROWS: &[Row] = &[
    row(
        "editor.complete",
        "Editor",
        "Editor",
        // ## m5-t01b fix round 1 (I1): ⌘I first on macOS.
        &["cmd-i", "ctrl-space"],
        &["ctrl-space", "ctrl-i"],
    ),
    Row {
        linux: &["shift-alt-f", "ctrl-shift-i"],
        dg_mac: Some(&["cmd-alt-l"]),
        dg_win: Some(&["ctrl-alt-l"]),
        dg_linux: Some(&["ctrl-alt-l"]),
        ..row(
            "editor.reformat",
            "Editor",
            "Editor",
            &["alt-shift-f"],
            &["shift-alt-f"],
        )
    },
    Row {
        // ## m5-t01b fix round 1 (I2, R-M5-49): a second macOS pair that needs no fn.
        mac: &["f8", "ctrl-alt-cmd-down"],
        dg_mac: Some(&["f2", "ctrl-alt-cmd-down"]),
        dg_win: Some(&["f2"]),
        dg_linux: Some(&["f2"]),
        ..row("editor.next_problem", "Editor", "Editor", &["f8"], &["f8"])
    },
    Row {
        mac: &["shift-f8", "ctrl-alt-cmd-up"],
        dg_mac: Some(&["shift-f2", "ctrl-alt-cmd-up"]),
        dg_win: Some(&["shift-f2"]),
        dg_linux: Some(&["shift-f2"]),
        ..row(
            "editor.prev_problem",
            "Editor",
            "Editor",
            &["shift-f8"],
            &["shift-f8"],
        )
    },
    Row {
        dg_win: Some(&["ctrl-q"]),
        ..row(
            "editor.show_info",
            "Editor",
            "Editor",
            &["ctrl-j"],
            &["shift-f1"],
        )
    },
    row(
        "editor.replace",
        "Editor",
        "Editor",
        &["cmd-alt-f"],
        &["ctrl-h"],
    ),
    row(
        "editor.replace_all",
        "Editor",
        "FindBar",
        &["cmd-alt-enter"],
        &["ctrl-alt-enter"],
    ),
    row(
        "editor.toggle_soft_wrap",
        "Editor",
        "Editor",
        &["cmd-alt-z"],
        &["alt-z"],
    ),
    row(
        "console.show_problems",
        "Workspace",
        "Workspace",
        &["cmd-shift-m"],
        &["ctrl-shift-m"],
    ),
    row("editor.keyword_case", "Editor", "Editor", NONE, NONE),
    row("editor.show_problem", "Editor", "Editor", NONE, NONE),
    row("editor.reformat_file", "Editor", "Editor", NONE, NONE),
    row(
        "console.toggle_resolve_mode",
        "Workspace",
        "Workspace",
        NONE,
        NONE,
    ),
    row(
        "editor.complete_accept",
        "Editor",
        "CompletionSelected",
        &["enter"],
        &["enter"],
    ),
    row(
        "editor.complete_accept_replace",
        "Editor",
        "CompletionSelected",
        &["tab"],
        &["tab"],
    ),
    row(
        "editor.complete_dismiss",
        "Editor",
        "CompletionOpen",
        &["escape"],
        &["escape"],
    ),
    row(
        "editor.complete_select_next",
        "Editor",
        "CompletionOpen",
        &["down"],
        &["down"],
    ),
    row(
        "editor.complete_select_prev",
        "Editor",
        "CompletionOpen",
        &["up"],
        &["up"],
    ),
];

impl Row {
    fn want(&self, platform: KeymapPlatform, preset: &str) -> &'static [&'static str] {
        let (default, dg) = match platform {
            KeymapPlatform::MacOs => (self.mac, self.dg_mac),
            KeymapPlatform::Windows => (self.win, self.dg_win),
            KeymapPlatform::Linux => (self.linux, self.dg_linux),
        };
        match (preset, dg) {
            ("datagrip", Some(chords)) => chords,
            _ => default,
        }
    }
}

/// `chord` in the keymap's canonical spelling.
fn canonical(platform: KeymapPlatform, chord: &str) -> String {
    let text = format!("[[binding]]\nchord = \"{chord}\"\ncommand = \"t.x\"\ncontext = \"T\"\n");
    let (km, diags) = Keymap::from_sources(platform, &text, "", &[], None);
    assert!(diags.is_empty(), "{chord}: {diags:?}");
    chord_string(&km.bindings()[0].chord)
}

/// The generic chords of `id` in `context` (layout overlays left out).
fn chords(km: &Keymap, id: &str, context: &str) -> Vec<String> {
    km.bindings()
        .iter()
        .filter(|b| b.command == id && b.context == context && b.when_layout.is_none())
        .map(|b| chord_string(&b.chord))
        .collect()
}

fn registry(cx: &mut TestAppContext) -> ActionRegistry {
    cx.update(|cx| {
        hacivat_app::init(cx);
        cx.global::<ActionRegistry>().clone()
    })
}

const TR_UI: &str = include_str!("../../../../locales/tr/hacivat-ui.ftl");
const EN_UI: &str = include_str!("../../../../locales/en/hacivat-ui.ftl");

#[gpui::test]
fn every_m5_command_is_registered_and_bound_as_listed(cx: &mut TestAppContext) {
    let reg = registry(cx);
    let en = l10n_en();
    let tr_ids = message_ids_in(TR_UI);
    for r in M5_ROWS {
        let def = reg
            .get(r.id)
            .unwrap_or_else(|| panic!("{} is not registered", r.id));
        assert_eq!(def.context, r.registered, "{}", r.id);
        assert_eq!(
            def.title_id,
            format!("hv-cmd-{}", r.id.replace(['.', '_'], "-")),
            "{}",
            r.id
        );
        assert!(
            !en.t_english(def.title_id).starts_with('⟦'),
            "{}: no EN title",
            r.id
        );
        assert!(
            tr_ids.iter().any(|t| t == def.title_id),
            "{}: no TR title",
            r.id
        );
        for preset in PRESETS {
            for platform in ALL_PLATFORMS {
                let km = load(platform, preset, None).0;
                let want: Vec<String> = r
                    .want(platform, preset)
                    .iter()
                    .map(|c| canonical(platform, c))
                    .collect();
                assert_eq!(
                    chords(&km, r.id, r.context),
                    want,
                    "{} {platform:?} {preset}",
                    r.id
                );
                // No other context binds it (one context per command).
                let anywhere = km
                    .bindings()
                    .iter()
                    .filter(|b| b.command == r.id && b.when_layout.is_none())
                    .count();
                assert_eq!(anywhere, want.len(), "{} {platform:?} {preset}", r.id);
                // Nothing else takes the chord in the same context.
                for chord in &want {
                    let others: Vec<&str> = km
                        .bindings()
                        .iter()
                        .filter(|b| {
                            b.context == r.context
                                && chord_string(&b.chord[..1]) == *chord
                                && b.command != r.id
                        })
                        .map(|b| b.command.as_str())
                        .collect();
                    assert!(
                        others.is_empty(),
                        "{} {platform:?} {preset}: {chord} also {others:?}",
                        r.id
                    );
                }
            }
        }
    }
}

/// The M5 stubs are registered disabled until their tasks fill them: out of the palette, and
/// running one does nothing. A filling task removes its ids (a named exception here).
// ## m5-t01b fix round 1 (M2): with an editor focused, where the editor rows would be enabled.
#[cfg(unix)]
#[gpui::test]
fn m5_stub_commands_are_disabled_and_out_of_the_palette(cx: &mut TestAppContext) {
    let (vcx, _, editor) = console_with(cx, "SELECT 1");
    assert!(
        in_window(vcx, |window, cx| gpui::Focusable::focus_handle(
            editor.read(cx),
            cx
        )
        .is_focused(window)),
        "the editor has the focus"
    );
    let stubs: Vec<&str> = hacivat_ui_editor::commands::commands()
        .iter()
        .filter(|c| c.stub)
        .map(|c| c.id)
        .chain(problems::STUB_COMMANDS)
        .collect();
    // ## m5-t07-completion (named exception): Task 7 filled the six completion rows; their
    // `enabled` follows the popup (checked below with the popup closed, and in
    // `hacivat-ui-editor/tests/completion_popup.rs` while it is open).
    // ## m5-t12a (named exception): Task 12a filled `editor.replace` and `editor.replace_all`.
    // ## m5-t08-diagnostics (named exception): Task 8 filled the problem rows and the hover
    // card's (`hacivat-ui-editor/tests/{diagnostics_view,hover_card}.rs`).
    // ## m5-t12b (named exception): Task 12b filled `editor.toggle_soft_wrap`
    // (`hacivat-ui-editor/tests/wrap.rs`).
    // ## m5-t39 (named exception): Task 39 filled `console.show_problems`
    // (`tests/problems.rs`).
    // ## m5-t40-format (named exception): Task 40 filled the three format rows
    // (`hacivat-ui-editor/tests/format_commands.rs`, `tests/format_m5.rs`).
    // ## m5-t41 (named exception): Task 41 filled `console.toggle_resolve_mode`
    // (`tests/status_lang.rs`).
    // ## m5-t39x-fr1: all three merged, twelve filled, no stub left.
    const FILLED: [&str; 12] = [
        "console.toggle_resolve_mode",
        "editor.replace",
        "editor.replace_all",
        "editor.next_problem",
        "editor.prev_problem",
        "editor.show_info",
        "editor.show_problem",
        "editor.toggle_soft_wrap",
        "console.show_problems",
        "editor.reformat",
        "editor.reformat_file",
        "editor.keyword_case",
    ];
    assert!(stubs.is_empty(), "{stubs:?}");
    for r in M5_ROWS {
        let filled = r.id.starts_with("editor.complete") || FILLED.contains(&r.id);
        assert_eq!(stubs.contains(&r.id), !filled, "{} is a stub", r.id);
    }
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
        assert!(!run(vcx, id), "{id} ran");
    }
    // ## m5-t12a: with the editor focused, Replace is enabled and listed; Replace all only
    // while an open find bar can replace (fix round 1, I1), so not here.
    assert!(enabled.contains(&"editor.replace") && listed.contains(&"editor.replace"));
    assert!(!enabled.contains(&"editor.replace_all") && !listed.contains(&"editor.replace_all"));
    assert!(listed.contains(&"workspace.open_settings"));
    // ## m5-t40-format: with the editor focused, the format rows are enabled and listed.
    for id in [
        "editor.reformat",
        "editor.reformat_file",
        "editor.keyword_case",
    ] {
        assert!(enabled.contains(&id) && listed.contains(&id), "{id}");
    }
    // ## m5-t07-completion: with the popup closed, Show suggestions is on (and listed); the
    // popup's own commands are off and out of the palette, so their keys stay the editor's.
    assert!(enabled.contains(&"editor.complete") && listed.contains(&"editor.complete"));
    for id in [
        "editor.complete_accept",
        "editor.complete_accept_replace",
        "editor.complete_dismiss",
        "editor.complete_select_next",
        "editor.complete_select_prev",
    ] {
        assert!(!enabled.contains(&id), "{id} is enabled");
        assert!(!listed.contains(&id), "{id} is in the palette");
    }
}

#[test]
fn every_m5_title_id_exists_in_en_and_tr() {
    let block = |ftl: &str| -> Vec<String> {
        let (_, after) = ftl
            .split_once("\n## m5-t01b-seams\n")
            .expect("the M5 Task 1b block");
        message_ids_in(after.split("\n## ").next().unwrap_or(after))
    };
    let en = block(EN_UI);
    let tr = block(TR_UI);
    assert_eq!(en.len(), 18);
    assert_eq!(en, tr, "EN and TR hold the same ids, in the same order");
    for r in M5_ROWS {
        let title = format!("hv-cmd-{}", r.id.replace(['.', '_'], "-"));
        assert!(en.contains(&title), "{title}");
    }
}

// ---- chords the plan pins -----------------------------------------------------------------------

fn press(s: &str) -> hacivat_ui_core::keymap::KeyPress {
    parse_chord(s).unwrap()[0]
}

fn us() -> KeyboardLayoutId {
    KeyboardLayoutId("us".into())
}

fn editor_stack() -> ContextStack {
    ContextStack(vec!["Workspace", "Console", "Editor"])
}

/// R-DF-14 is unchanged by M5: ⌘J (macOS) / Ctrl+J (Windows, Linux) toggles the results from the
/// editor in every preset; macOS's ⌃J is Show info, another key.
#[test]
fn cmd_j_and_ctrl_j_stay_results_focus() {
    for platform in ALL_PLATFORMS {
        let toggle = if platform == KeymapPlatform::MacOs {
            "cmd-j"
        } else {
            "ctrl-j"
        };
        for preset in PRESETS {
            let km = load(platform, preset, None).0;
            assert_eq!(
                km.resolve(&editor_stack(), &[], &press(toggle), &us(), false),
                Resolution::Command("console.toggle_results_focus".into()),
                "{platform:?} {preset}"
            );
        }
    }
    for preset in PRESETS {
        let mac = load(KeymapPlatform::MacOs, preset, None).0;
        assert_eq!(
            mac.resolve(&editor_stack(), &[], &press("ctrl-j"), &us(), false),
            Resolution::Command("editor.show_info".into()),
            "{preset}"
        );
    }
}

#[test]
fn show_info_is_shift_f1_off_macos() {
    for (platform, preset, want) in [
        (KeymapPlatform::Windows, "hacivat", "shift-f1"),
        (KeymapPlatform::Linux, "hacivat", "shift-f1"),
        (KeymapPlatform::Linux, "datagrip", "shift-f1"),
        // DataGrip's Quick Documentation on Windows (Ctrl+Q quits on Linux).
        (KeymapPlatform::Windows, "datagrip", "ctrl-q"),
    ] {
        let km = load(platform, preset, None).0;
        assert_eq!(
            km.resolve(&editor_stack(), &[], &press(want), &us(), false),
            Resolution::Command("editor.show_info".into()),
            "{platform:?} {preset}"
        );
        // Never Ctrl+J there: that is the results toggle.
        assert_ne!(
            km.resolve(&editor_stack(), &[], &press("ctrl-j"), &us(), false),
            Resolution::Command("editor.show_info".into())
        );
    }
    let linux = load(KeymapPlatform::Linux, "datagrip", None).0;
    assert_eq!(
        linux.resolve(
            &ContextStack(vec!["Workspace"]),
            &[],
            &press("ctrl-q"),
            &us(),
            false
        ),
        Resolution::Command("app.quit".into())
    );
}

/// Ctrl+Space is eaten by the macOS input-source switch and by CJK IMEs (P25): completion always
/// has a second chord.
#[test]
fn completion_has_a_second_chord_on_every_platform() {
    for platform in ALL_PLATFORMS {
        let second = if platform == KeymapPlatform::MacOs {
            "cmd-i"
        } else {
            "ctrl-i"
        };
        for preset in PRESETS {
            let km = load(platform, preset, None).0;
            for chord in ["ctrl-space", second] {
                assert_eq!(
                    km.resolve(&editor_stack(), &[], &press(chord), &us(), false),
                    Resolution::Command("editor.complete".into()),
                    "{platform:?} {preset} {chord}"
                );
            }
        }
    }
}

#[test]
fn linux_ctrl_shift_i_is_reformat_not_show_info() {
    let km = load(KeymapPlatform::Linux, "hacivat", None).0;
    assert_eq!(
        km.resolve(&editor_stack(), &[], &press("ctrl-shift-i"), &us(), false),
        Resolution::Command("editor.reformat".into())
    );
    // Not on Windows (VS Code's Linux habit only).
    let win = load(KeymapPlatform::Windows, "hacivat", None).0;
    assert_eq!(
        win.resolve(&editor_stack(), &[], &press("ctrl-shift-i"), &us(), false),
        Resolution::PassThrough
    );
}

/// The key down GPUI gives for ⇧⌥F on a US Mac (it types `Ï`).
fn option_shift_f() -> KeyDownEvent {
    let mut keystroke = Keystroke::parse("alt-shift-f").expect("a keystroke");
    keystroke.key_char = Some("Ï".into());
    KeyDownEvent {
        keystroke,
        is_held: false,
        prefer_character_input: false,
    }
}

/// F15 through the dispatcher: during an IME composition (Kotoeri, a dead key) ⇧⌥F goes to the
/// input method; outside one it reformats.
#[test]
fn option_chord_never_fires_during_ime_composition() {
    let km = Arc::new(load(KeymapPlatform::MacOs, "hacivat", None).0);
    let mut d = Dispatcher::new(km.clone(), us());
    let now = std::time::Instant::now();
    assert_eq!(
        d.on_key_down(&option_shift_f(), &editor_stack(), true, now),
        DispatchOutcome::PassThrough
    );
    assert_eq!(
        d.on_key_down(&option_shift_f(), &editor_stack(), false, now),
        DispatchOutcome::Run("editor.reformat".into())
    );
    // The row is not marked to fire during a composition.
    assert!(
        km.bindings()
            .iter()
            .filter(|b| b.command == "editor.reformat")
            .all(|b| !b.during_composition)
    );
}

/// A user keymap row moves Reformat to ⇧⌘L: ⇧⌥F no longer reformats (it types its character),
/// and the user's keymap needs no accepted Option chord.
#[test]
fn user_override_replaces_editor_reformat() {
    let user = "[[binding]]\nchord = \"cmd-shift-l\"\ncommand = \"editor.reformat\"\n\
                context = \"Editor\"\n";
    let (km, diags) = load(KeymapPlatform::MacOs, "hacivat", Some(user));
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(
        km.resolve(&editor_stack(), &[], &press("alt-shift-f"), &us(), false),
        Resolution::PassThrough
    );
    assert_eq!(
        km.resolve(&editor_stack(), &[], &press("cmd-shift-l"), &us(), false),
        Resolution::Command("editor.reformat".into())
    );
    assert!(option_only_printables(&km).is_empty());
}

// ---- the new slots add nothing --------------------------------------------------------------

/// A shell with one console over `text`, its editor focused with the caret at the end.
fn console_with(
    cx: &mut TestAppContext,
    text: &str,
) -> (
    &'static mut VisualTestContext,
    ConsoleId,
    Entity<EditorView>,
) {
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
    let end = text.len();
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            v.set_text(text, cx);
            v.select_range(end..end, cx);
        });
        let handle = gpui::Focusable::focus_handle(editor.read(cx), cx);
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
    (vcx, id, editor)
}

fn text_of(vcx: &VisualTestContext, editor: &Entity<EditorView>) -> String {
    vcx.cx
        .read(|cx| editor.read(cx).snapshot().buffer.to_string())
}

/// Pushes the completion popup's open context on the focused editor, as Task 7's popup will.
fn popup_open(vcx: &mut VisualTestContext, editor: &Entity<EditorView>) {
    in_window(vcx, |_, cx| {
        let handle = gpui::Focusable::focus_handle(editor.read(cx), cx);
        hacivat_app::shell::hooks::add_focus_context(cx, handle, COMPLETION_OPEN_CONTEXT);
    });
    vcx.run_until_parked();
}

/// UI-EDIT-16 step 4 through the real keymap and dispatcher: with the popup open and nothing
/// selected (`CompletionOpen` without `CompletionSelected`), Enter inserts a new line.
#[cfg(unix)]
#[gpui::test]
fn enter_without_selection_is_a_newline_through_the_real_keymap(cx: &mut TestAppContext) {
    let (vcx, _, editor) = console_with(cx, "SELECT 1");
    popup_open(vcx, &editor);
    let stack = context_stack(vcx);
    assert!(stack.0.contains(&COMPLETION_OPEN_CONTEXT), "{stack:?}");
    assert!(!stack.0.contains(&COMPLETION_SELECTED_CONTEXT), "{stack:?}");
    press_key(vcx, "enter");
    assert_eq!(text_of(vcx, &editor), "SELECT 1\n");
}

#[cfg(unix)]
#[gpui::test]
fn tab_without_selection_keeps_its_editor_meaning(cx: &mut TestAppContext) {
    let (vcx, _, editor) = console_with(cx, "SELECT 1");
    popup_open(vcx, &editor);
    press_key(vcx, "tab");
    let text = text_of(vcx, &editor);
    assert!(
        text.starts_with("SELECT 1") && text.len() > "SELECT 1".len(),
        "Tab indents: {text:?}"
    );
    assert!(
        text["SELECT 1".len()..]
            .chars()
            .all(|c| c == ' ' || c == '\t')
    );
}

/// The Problems tab is never shown, the find field carries its own `FindBar` context, a stub
/// chord passes through without editing, the format toast says nothing, and the SQL service
/// answers M5's requests with the fail-closed defaults.
#[cfg(unix)]
#[gpui::test]
fn new_slots_render_nothing_so_m3_shots_hold(cx: &mut TestAppContext) {
    // The Problems tab: `set_active` refuses it.
    let results = cx.new(|_| ConsoleResults::new(SessionLog::new()));
    cx.update(|cx| {
        results.update(cx, |r, cx| r.set_active(ActiveResult::Problems, cx));
    });
    assert_eq!(
        cx.read(|cx| results.read(cx).active()),
        ActiveResult::Output
    );
    assert_eq!(PROBLEMS_CONTEXT, "Problems");
    assert_eq!(FIND_BAR_CONTEXT, "FindBar");
    // The format toast.
    // ## m5-t40-format (named exception): the toast reads Fluent now; an answer that changed
    // nothing and skipped nothing still has no toast (the real toasts: `format_m5.rs`).
    let outcome = FormatOutcome {
        version: 1,
        edits: Arc::from([]),
        formatted: 3,
        skipped: SmallVec::new(),
        keyword_case_only: false,
        selected: 3,
    };
    assert_eq!(cx.read(|cx| format_toast::toast_text(&outcome, cx)), None);

    let (vcx, _, editor) = console_with(cx, "SELECT 1");
    enable_registry(vcx);
    // F8 (## m5-t08-diagnostics: Next problem, with no problem to go to) edits nothing.
    press_key(vcx, "f8");
    assert_eq!(text_of(vcx, &editor), "SELECT 1");
    // The strip draws no Problems tab.
    assert!(
        !full_frame(vcx)
            .iter()
            .any(|t| t.text.as_ref() == "Problems"),
        "no Problems tab"
    );

    // The service: completion declined, no reply; no diagnostics; no status; the origin seam.
    let service = SqlLanguageService::new();
    let replied = Rc::new(Cell::new(false));
    let r2 = replied.clone();
    let id = vcx.cx.update(|cx| {
        service.request_completion(
            CompletionRequest {
                doc: DocId(9),
                version: 0,
                offset: 0,
                trigger: CompletionTrigger::Invoked,
            },
            Box::new(move |_, _| r2.set(true)),
            cx,
        )
    });
    vcx.run_until_parked();
    assert_eq!(id, hacivat_ui_editor::RequestId::NONE);
    assert!(!replied.get());
    assert!(service.diagnostics(DocId(9), 0, 0..8).is_empty());
    assert_eq!(service.status(DocId(9)), LanguageStatus::default());
    assert_eq!(service.origin(DocId(9)), None);
    vcx.cx
        .update(|cx| service.set_origin(DocId(9), DocOrigin::Console, cx));
    assert_eq!(service.origin(DocId(9)), Some(DocOrigin::Console));
    service.close(DocId(9));
    assert_eq!(service.origin(DocId(9)), None);
    vcx.cx
        .update(|cx| service.set_origin(DocId(9), DocOrigin::Console, cx));
    assert_eq!(service.origin(DocId(9)), None, "ignored once closed");
    // The usage seam (T1a N6): until Task 36 nothing is recorded or ranked.
    use hacivat_sql_editor::{NoUsage, UsageEntry, UsageSink};
    let sink = NoUsage;
    sink.record(UsageEntry {
        profile: "orders-dev".into(),
        kind: hacivat_ui_editor::ItemKind::Record,
        name: "customers".into(),
    });
    assert!(sink.top("orders-dev", 10).is_empty());
    sink.clear(None);
}

/// The find field adds `FindBar` innermost, so `editor.replace_all`'s row resolves there and
/// nowhere else.
#[test]
fn replace_all_lives_in_the_find_bar_context() {
    for platform in ALL_PLATFORMS {
        let chord = if platform == KeymapPlatform::MacOs {
            "cmd-alt-enter"
        } else {
            "ctrl-alt-enter"
        };
        let km = load(platform, "hacivat", None).0;
        let field = ContextStack(vec!["Workspace", "Console", "Editor", FIND_BAR_CONTEXT]);
        assert_eq!(
            km.resolve(&field, &[], &press(chord), &us(), false),
            Resolution::Command("editor.replace_all".into())
        );
        assert_eq!(
            km.resolve(&editor_stack(), &[], &press(chord), &us(), false),
            Resolution::PassThrough
        );
    }
}

// ---- fix round 1 ------------------------------------------------------------------------------

/// I1: on macOS ⌘I is the chord the palette and the menus show for completion (⌃Space switches
/// the input source when two are on), in both presets.
#[test]
fn completion_shows_cmd_i_first_on_macos() {
    for preset in PRESETS {
        let km = load(KeymapPlatform::MacOs, preset, None).0;
        let shown = km.bindings_for("editor.complete", &us());
        assert_eq!(chord_string(&shown[0].chord), "cmd-i", "{preset}");
        assert_eq!(chord_string(&shown[1].chord), "ctrl-space", "{preset}");
    }
}

/// I2 (R-M5-49): F8 / ⇧F8 stay (VS Code parity; F2 / ⇧F2 in DataGrip), and a second macOS pair
/// that a Mac keyboard sends without fn, ⌃⌥⌘↓ / ⌃⌥⌘↑, moves between problems in both presets.
/// No other row on any platform, preset or context takes those keys; ⌃⌥↑ / ⌃⌥↓ stay unbound
/// on macOS (window managers take them, R-DF-6).
#[test]
fn problems_have_a_second_mac_pair_that_needs_no_fn() {
    for preset in PRESETS {
        let km = load(KeymapPlatform::MacOs, preset, None).0;
        let (next, prev) = if preset == "datagrip" {
            ("f2", "shift-f2")
        } else {
            ("f8", "shift-f8")
        };
        for (chord, command) in [
            (next, "editor.next_problem"),
            (prev, "editor.prev_problem"),
            ("ctrl-alt-cmd-down", "editor.next_problem"),
            ("ctrl-alt-cmd-up", "editor.prev_problem"),
        ] {
            assert_eq!(
                km.resolve(&editor_stack(), &[], &press(chord), &us(), false),
                Resolution::Command(command.into()),
                "{preset} {chord}"
            );
        }
        // The shown chord stays F8 (F2): demo steps say "fn + F8" or the second chord.
        assert_eq!(
            chord_string(&km.bindings_for("editor.next_problem", &us())[0].chord),
            next
        );
    }
    for platform in ALL_PLATFORMS {
        for preset in PRESETS {
            let km = load(platform, preset, None).0;
            for b in km.bindings() {
                let first = chord_string(&b.chord[..1]);
                if matches!(first.as_str(), "ctrl-alt-cmd-down" | "ctrl-alt-cmd-up") {
                    // ## m5-t39-fr1 (named exception, M3): the Problems list's pair too.
                    assert!(
                        (matches!(
                            b.command.as_str(),
                            "editor.next_problem" | "editor.prev_problem"
                        ) && b.context == "Editor"
                            || matches!(b.command.as_str(), "problems.next" | "problems.prev")
                                && b.context == "Problems")
                            && platform == KeymapPlatform::MacOs,
                        "{platform:?} {preset}: {} ({}) on {first}",
                        b.command,
                        b.context
                    );
                }
                if platform == KeymapPlatform::MacOs {
                    assert!(
                        !matches!(first.as_str(), "ctrl-alt-up" | "ctrl-alt-down"),
                        "{preset}: {} on {first}",
                        b.command
                    );
                }
            }
        }
    }
}

/// M7 through the dispatcher: while an IME composes, Enter under `CompletionSelected` goes to
/// the input method (not to the popup, not to the editor).
#[test]
fn enter_under_a_selection_passes_through_while_composing() {
    let km = Arc::new(load(KeymapPlatform::MacOs, "hacivat", None).0);
    let mut d = Dispatcher::new(km, us());
    let selected = ContextStack(vec![
        "Workspace",
        "Console",
        "Editor",
        COMPLETION_OPEN_CONTEXT,
        COMPLETION_SELECTED_CONTEXT,
    ]);
    let enter = KeyDownEvent {
        keystroke: Keystroke::parse("enter").expect("a keystroke"),
        is_held: false,
        prefer_character_input: false,
    };
    let now = std::time::Instant::now();
    assert_eq!(
        d.on_key_down(&enter, &selected, true, now),
        DispatchOutcome::PassThrough
    );
    assert_eq!(
        d.on_key_down(&enter, &selected, false, now),
        DispatchOutcome::Run("editor.complete_accept".into())
    );
}

/// Pushes both completion contexts on `editor`'s focus handle, as a popup with a selection
/// would, and leaves them there (a registration gone stale).
fn stale_popup_contexts(vcx: &mut VisualTestContext, editor: &Entity<EditorView>) {
    in_window(vcx, |_, cx| {
        let handle = gpui::Focusable::focus_handle(editor.read(cx), cx);
        hacivat_app::shell::hooks::add_focus_context(cx, handle.clone(), COMPLETION_OPEN_CONTEXT);
        hacivat_app::shell::hooks::add_focus_context(cx, handle, COMPLETION_SELECTED_CONTEXT);
    });
    vcx.run_until_parked();
}

fn focus(vcx: &mut VisualTestContext, editor: &Entity<EditorView>) {
    in_window(vcx, |window, cx| {
        let handle = gpui::Focusable::focus_handle(editor.read(cx), cx);
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
}

fn caret(vcx: &VisualTestContext, editor: &Entity<EditorView>) -> usize {
    vcx.cx
        .read(|cx| editor.read(cx).snapshot().selection.main().range().end)
}

/// M1: a popup context left registered after the popup closed (its commands off) never
/// swallows the editor's keys: the key falls through to the editor. Enter types a newline, Tab
/// indents, ↑ moves the caret; after a document switch and back (a blur) the same.
#[cfg(unix)]
#[gpui::test]
fn a_stale_popup_context_never_swallows_editor_keys(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console_with(cx, "SELECT 1");
    stale_popup_contexts(vcx, &editor);
    let stack = context_stack(vcx);
    assert!(
        stack
            .0
            .ends_with(&[COMPLETION_OPEN_CONTEXT, COMPLETION_SELECTED_CONTEXT]),
        "{stack:?}"
    );
    // Closed popup: Enter is a newline.
    press_key(vcx, "enter");
    assert_eq!(text_of(vcx, &editor), "SELECT 1\n");
    // Tab indents; ↑ goes back to the first line.
    press_key(vcx, "tab");
    let text = text_of(vcx, &editor);
    assert!(
        text.starts_with("SELECT 1\n") && text.len() > "SELECT 1\n".len(),
        "{text:?}"
    );
    press_key(vcx, "up");
    assert!(caret(vcx, &editor) <= "SELECT 1".len(), "↑ moved the caret");

    // Document switch: a second console's editor; its keys are its own.
    let p = test_profile("orders-qa", None, "10.0.0.6");
    let profile = add_profile(vcx, p.clone());
    let (session, _fake) = test_session(vcx, p);
    let id2 = register_test_console(vcx, profile, session);
    let other = vcx.cx.read(|cx| {
        Consoles::get(cx, id2)
            .and_then(|s| s.editor.clone())
            .expect("the second console has an editor")
    });
    in_window(vcx, |_, cx| {
        other.update(cx, |v, cx| {
            v.set_text("SELECT 2", cx);
            v.select_range(8..8, cx);
        });
    });
    focus(vcx, &other);
    press_key(vcx, "enter");
    assert_eq!(text_of(vcx, &other), "SELECT 2\n");

    // Back to the first (its registration still stale): Enter is still a newline.
    let ws = workspace(vcx);
    let first_tab = vcx
        .cx
        .read(|cx| Consoles::get(cx, id).map(|s| s.tab).expect("the first tab"));
    vcx.cx.update(|cx| {
        ws.update(cx, |ws, cx| ws.focus_tab(first_tab, cx));
    });
    vcx.run_until_parked();
    focus(vcx, &editor);
    let before = text_of(vcx, &editor);
    press_key(vcx, "enter");
    assert_eq!(text_of(vcx, &editor).len(), before.len() + 1);
}

/// M1's guard is scoped to the popup's contexts: with none on the stack, a key whose command is
/// off (F8, `editor.next_problem`, a stub until Task 8; ## m5-t08-diagnostics: now a command that
/// finds no problem here and moves nothing) is not resolved again, so a Workspace row on the same
/// key never runs in its place. A Workspace row on another key runs from the editor (the
/// control: such rows are live there).
#[cfg(unix)]
#[gpui::test]
fn an_off_command_is_not_resolved_again_without_popup_contexts(cx: &mut TestAppContext) {
    let (vcx, _, editor) = console_with(cx, "SELECT 1");
    let hits = Rc::new(Cell::new(0u32));
    let h = hits.clone();
    let active = active_keymap(vcx);
    let user = "[[binding]]\nchord = \"f8\"\ncommand = \"test.probe\"\ncontext = \"Workspace\"\n\
                [[binding]]\nchord = \"f9\"\ncommand = \"test.probe\"\ncontext = \"Workspace\"\n";
    vcx.cx.update(|cx| {
        let _ = cx
            .default_global::<ActionRegistry>()
            .register(hacivat_ui::actions::ActionDef {
                id: "test.probe",
                title_id: "hv-cmd-test-probe",
                context: "Workspace",
                run: Rc::new(move |_, _| h.set(h.get() + 1)),
                enabled: |_| true,
            });
        hacivat_app::shell::install_keymap_with(
            cx,
            active.platform,
            active.layout.clone(),
            Some(user.to_string()),
        );
    });
    focus(vcx, &editor);
    let stack = context_stack(vcx);
    assert!(
        !stack.0.contains(&COMPLETION_OPEN_CONTEXT)
            && !stack.0.contains(&COMPLETION_SELECTED_CONTEXT),
        "{stack:?}"
    );
    press_key(vcx, "f8");
    assert_eq!(hits.get(), 0, "F8 stays the editor's (off) command");
    assert_eq!(text_of(vcx, &editor), "SELECT 1");
    press_key(vcx, "f9");
    assert_eq!(
        hits.get(),
        1,
        "the control: a Workspace row runs from the editor"
    );
}

/// M3: the real find field's context stack ends in `FindBar`, over the editor's.
#[cfg(unix)]
#[gpui::test]
fn the_find_field_stack_ends_in_find_bar(cx: &mut TestAppContext) {
    let (vcx, _, _) = console_with(cx, "SELECT 1");
    assert!(run(vcx, "editor.find"), "find opens");
    vcx.run_until_parked();
    let stack = context_stack(vcx);
    assert_eq!(stack.0.last(), Some(&FIND_BAR_CONTEXT), "{stack:?}");
    assert!(stack.0.contains(&"Editor"), "{stack:?}");
}

// ## m5-t07-completion fix round 1 (m-7)

/// A language service that answers completion with fixed items, from a later foreground task.
struct CompletionFake {
    items: Vec<hacivat_ui_editor::PopupItem>,
    text: std::cell::RefCell<String>,
    asked: Cell<u32>,
}

impl LanguageService for CompletionFake {
    fn open(
        &self,
        _: DocId,
        snap: &hacivat_text::Snapshot,
        _: hacivat_ui_editor::DocContext,
        _: &mut gpui::App,
    ) {
        *self.text.borrow_mut() = snap.buffer.to_string();
    }
    fn set_context(&self, _: DocId, _: hacivat_ui_editor::DocContext, _: &mut gpui::App) {}
    fn change(
        &self,
        _: DocId,
        snap: &hacivat_text::Snapshot,
        _: &hacivat_text::ChangeDesc,
        _: &mut gpui::App,
    ) {
        *self.text.borrow_mut() = snap.buffer.to_string();
    }
    fn close(&self, _: DocId) {}
    fn on_update(&self, _: DocId, _: hacivat_ui_editor::InvalidateFn) {}
    fn statements(
        &self,
        _: DocId,
        _: u64,
        _: std::ops::Range<usize>,
    ) -> Arc<[hacivat_ui_editor::StatementSpan]> {
        Arc::from([])
    }
    fn exec_preview(
        &self,
        _: DocId,
        _: u64,
        _: &hacivat_ui_editor::ExecAt,
        _: hacivat_ui_editor::ExecAction,
    ) -> Option<hacivat_ui_editor::ExecPreview> {
        None
    }
    fn token_oracle(&self, _: DocId) -> Rc<dyn hacivat_text::TokenOracle> {
        Rc::new(hacivat_ui_editor::NoTokens)
    }
    fn decoration_sources(
        &self,
        _: DocId,
    ) -> SmallVec<[Rc<dyn hacivat_ui_editor::DecorationSource>; 2]> {
        SmallVec::new()
    }
    fn request_completion(
        &self,
        req: CompletionRequest,
        reply: hacivat_ui_editor::CompletionReply,
        cx: &mut gpui::App,
    ) -> hacivat_ui_editor::RequestId {
        self.asked.set(self.asked.get() + 1);
        let text = self.text.borrow().clone();
        let start = text[..req.offset]
            .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map_or(0, |i| i + 1);
        let resp = hacivat_ui_editor::CompletionResponse {
            version: req.version,
            items: Arc::from(self.items.clone()),
            replace: start..req.offset,
            valid_for: hacivat_ui_editor::ValidFor::WordExtension,
            is_incomplete: false,
            // ## m5-t38-completion (named exception: the new field)
            notice: None,
        };
        cx.spawn(async move |cx| cx.update(|cx| reply(resp, cx)))
            .detach();
        hacivat_ui_editor::RequestId::new(u64::from(self.asked.get()))
    }
}

fn popup_item(label: &str, preselect: bool) -> hacivat_ui_editor::PopupItem {
    hacivat_ui_editor::PopupItem {
        label: label.to_string().into(),
        kind: hacivat_ui_editor::ItemKind::Record,
        detail: None,
        insert: hacivat_ui_editor::ItemEdit {
            text: label.to_string().into(),
            caret: None,
            additional: Arc::from([]),
        },
        sort_score: 0,
        preselect,
        filter_key: label.to_string().into(),
        tolerant_key: label.to_string().into(),
    }
}

/// A console whose editor completes from `items`; `typed` is typed and the popup opens and is
/// looked at past its 75 ms accept guard (R-M5-61).
fn console_completing(
    cx: &mut TestAppContext,
    text: &str,
    caret: Option<usize>,
    items: Vec<hacivat_ui_editor::PopupItem>,
    typed: &str,
) -> (&'static mut VisualTestContext, Entity<EditorView>) {
    let (vcx, _, editor) = console_with(cx, text);
    let fake = Rc::new(CompletionFake {
        items,
        text: Default::default(),
        asked: Cell::new(0),
    });
    in_window(vcx, |_, cx| {
        editor.update(cx, |v, cx| {
            v.set_language_service(fake, cx);
            if let Some(at) = caret {
                v.select_range(at..at, cx);
            }
        });
    });
    vcx.simulate_input(typed);
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    settle_frames(vcx, 8);
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(75));
    settle_frames(vcx, 8);
    (vcx, editor)
}

/// m-7: the popup in a real console, through the real dispatcher, keymap and focus contexts:
/// the editor's contexts reach the workspace's stack (`sync_completion_contexts`), ↓ selects,
/// Enter accepts (`completion_enabled`), and the stack is clean afterwards.
#[cfg(unix)]
#[gpui::test]
fn the_popup_runs_through_the_real_dispatcher(cx: &mut TestAppContext) {
    let (vcx, editor) = console_completing(
        cx,
        "SELECT * FROM u",
        None,
        vec![
            popup_item("users", false),
            popup_item("user_settings", false),
        ],
        "s",
    );
    assert!(
        vcx.cx
            .read(|cx| editor.read(cx).completion_popup())
            .is_some(),
        "open"
    );
    let stack = context_stack(vcx);
    assert!(stack.0.ends_with(&[COMPLETION_OPEN_CONTEXT]), "{stack:?}");
    press_key(vcx, "down");
    settle_frames(vcx, 8);
    let stack = context_stack(vcx);
    assert!(
        stack
            .0
            .ends_with(&[COMPLETION_OPEN_CONTEXT, COMPLETION_SELECTED_CONTEXT]),
        "{stack:?}"
    );
    press_key(vcx, "enter");
    assert_eq!(text_of(vcx, &editor), "SELECT * FROM users");
    let stack = context_stack(vcx);
    assert!(
        !stack.0.contains(&COMPLETION_OPEN_CONTEXT)
            && !stack.0.contains(&COMPLETION_SELECTED_CONTEXT),
        "{stack:?}"
    );
}

/// m-7: with the popup open and nothing selected, Enter is a newline through the real
/// dispatcher (the accept is off, the key falls through).
#[cfg(unix)]
#[gpui::test]
fn enter_without_a_selection_is_a_newline_in_a_real_console(cx: &mut TestAppContext) {
    let (vcx, editor) = console_completing(
        cx,
        "SELECT * FROM u",
        None,
        vec![popup_item("users", false)],
        "s",
    );
    assert!(context_stack(vcx).0.ends_with(&[COMPLETION_OPEN_CONTEXT]));
    press_key(vcx, "enter");
    assert_eq!(text_of(vcx, &editor), "SELECT * FROM us\n");
}

/// m-7: with a (preselected) selection, Tab accepts through the real dispatcher, replacing
/// the whole word.
#[cfg(unix)]
#[gpui::test]
fn tab_accepts_the_selection_in_a_real_console(cx: &mut TestAppContext) {
    let (vcx, editor) = console_completing(
        cx,
        "SELECT * FROM uxyz",
        Some(15),
        vec![popup_item("users", true)],
        "s",
    );
    let stack = context_stack(vcx);
    assert!(
        stack
            .0
            .ends_with(&[COMPLETION_OPEN_CONTEXT, COMPLETION_SELECTED_CONTEXT]),
        "{stack:?}"
    );
    press_key(vcx, "tab");
    assert_eq!(text_of(vcx, &editor), "SELECT * FROM users");
}
