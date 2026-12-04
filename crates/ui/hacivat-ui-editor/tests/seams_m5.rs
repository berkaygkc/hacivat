// ## m5-t01b-seams
//! M5 Task 1b: the editor's seams for completion, hover, diagnostics, format and fixes fail
//! closed (F31): a service that does not implement them never replies, has no diagnostics and
//! says nothing in the status bar; M5's editor commands are stub rows; and the completion keys
//! act only inside the popup's own contexts, so Enter and Tab keep their editor meaning with
//! nothing selected (UI-EDIT-16 step 4).

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::TestAppContext;
use hacivat_text::{ChangeDesc, Snapshot, TokenOracle};
use hacivat_ui::keymaps::{PRESETS, load};
use hacivat_ui_core::keymap::{
    ContextStack, KeyboardLayoutId, KeymapPlatform, Resolution, parse_chord,
};
use hacivat_ui_editor::commands::commands;
use hacivat_ui_editor::{
    COMPLETION_OPEN_CONTEXT, COMPLETION_SELECTED_CONTEXT, CompletionRequest, CompletionTrigger,
    DecorationSource, DocContext, DocId, EDITOR_CONTEXT, ExecAction, ExecAt, ExecPreview,
    FailClosedService, FixId, FormatScope, InvalidateFn, LanguageService, LanguageStatus, NoTokens,
    RequestId, StatementSpan,
};
use smallvec::SmallVec;

/// A service that implements only the M3 methods: every M5 method is the trait's default.
struct M3Only;

impl LanguageService for M3Only {
    fn open(&self, _: DocId, _: &Snapshot, _: DocContext, _: &mut gpui::App) {}
    fn set_context(&self, _: DocId, _: DocContext, _: &mut gpui::App) {}
    fn change(&self, _: DocId, _: &Snapshot, _: &ChangeDesc, _: &mut gpui::App) {}
    fn close(&self, _: DocId) {}
    fn on_update(&self, _: DocId, _: InvalidateFn) {}
    fn statements(&self, _: DocId, _: u64, _: Range<usize>) -> Arc<[StatementSpan]> {
        Arc::from([])
    }
    fn exec_preview(&self, _: DocId, _: u64, _: &ExecAt, _: ExecAction) -> Option<ExecPreview> {
        None
    }
    fn token_oracle(&self, _: DocId) -> Rc<dyn TokenOracle> {
        Rc::new(NoTokens)
    }
    fn decoration_sources(&self, _: DocId) -> SmallVec<[Rc<dyn DecorationSource>; 2]> {
        SmallVec::new()
    }
}

/// Asks every M5 request of `service` and returns how many replies came, after the executor
/// ran everything it had (a reply from a later task would have landed).
fn replies_from(service: &dyn LanguageService, cx: &mut TestAppContext) -> u32 {
    let calls = Rc::new(Cell::new(0u32));
    let doc = DocId(1);
    let ids = cx.update(|cx| {
        let c = calls.clone();
        let completion = service.request_completion(
            CompletionRequest {
                doc,
                version: 1,
                offset: 3,
                trigger: CompletionTrigger::Invoked,
            },
            Box::new(move |_, _| c.set(c.get() + 1)),
            cx,
        );
        let c = calls.clone();
        let hover = service.hover(doc, 1, 3, Box::new(move |_, _| c.set(c.get() + 1)), cx);
        let c = calls.clone();
        let format = service.format(
            doc,
            1,
            FormatScope::Caret(3),
            Box::new(move |_, _| c.set(c.get() + 1)),
            cx,
        );
        let c = calls.clone();
        let fix = service.apply_fix(
            doc,
            1,
            FixId(7),
            Box::new(move |_, _| c.set(c.get() + 1)),
            cx,
        );
        // ## m5-t40-format (named item): the keyword-case request's default declines too.
        let c = calls.clone();
        let case = service.keyword_case(
            doc,
            1,
            FormatScope::Caret(3),
            Box::new(move |_, _| c.set(c.get() + 1)),
            cx,
        );
        [completion, hover, format, fix, case]
    });
    // Declined: nothing to cancel, nothing pending.
    assert_eq!(ids, [RequestId::NONE; 5]);
    service.cancel(doc, ids[0]);
    cx.run_until_parked();
    calls.get()
}

#[gpui::test]
fn default_service_never_replies_to_completion(cx: &mut TestAppContext) {
    assert_eq!(replies_from(&M3Only, cx), 0);
    assert_eq!(replies_from(&FailClosedService, cx), 0);
}

#[test]
fn default_service_has_no_diagnostics_and_says_nothing() {
    for service in [&M3Only as &dyn LanguageService, &FailClosedService] {
        assert!(service.diagnostics(DocId(1), 1, 0..usize::MAX).is_empty());
        assert_eq!(service.status(DocId(1)), LanguageStatus::default());
    }
    let status = LanguageStatus::default();
    assert_eq!(status.mode, None);
    assert_eq!(status.reduction, hacivat_ui_editor::Reduction::Full);
    assert_eq!(status.catalog, hacivat_ui_editor::CatalogFreshness::None);
}

/// M5's editor rows (R-M5-18 and the mocks' palette rows): registered as stubs, titled
/// `hv-cmd-editor-*`, sealing nothing.
// ## m5-t12a (named exception): `editor.replace` and `editor.replace_all` are commands now
// (`tests/replace.rs`).
const M5_EDITOR_COMMANDS: [&str; 14] = [
    "editor.complete",
    "editor.complete_accept",
    "editor.complete_accept_replace",
    "editor.complete_dismiss",
    "editor.complete_select_next",
    "editor.complete_select_prev",
    "editor.next_problem",
    "editor.prev_problem",
    "editor.show_info",
    "editor.show_problem",
    "editor.toggle_soft_wrap",
    "editor.reformat",
    "editor.reformat_file",
    "editor.keyword_case",
];

// ## m5-t07-completion (named exception): Task 7 filled the six completion rows; they are
// commands now (their tests: `completion_popup.rs`).
// ## m5-t08-diagnostics (named exception): Task 8 filled the next four (problems and the hover
// card; their tests: `diagnostics_view.rs`, `hover_card.rs`).
const FILLED_BY_T7: usize = 6;
const FILLED_BY_T8: usize = 4;
// ## m5-t12b (named exception): Task 12b filled `editor.toggle_soft_wrap` (its tests:
// `wrap.rs`).
const FILLED_BY_T12B: usize = 1;
// ## m5-t40-format (named exception): Task 40 filled the last three (reformat, reformat file,
// keyword case; their tests: `format_commands.rs`).
const FILLED_BY_T40: usize = 3;

#[test]
fn m5_editor_commands_are_stub_rows() {
    let filled = FILLED_BY_T7 + FILLED_BY_T8 + FILLED_BY_T12B + FILLED_BY_T40;
    let stubs: Vec<&str> = commands().iter().filter(|c| c.stub).map(|c| c.id).collect();
    assert_eq!(stubs, M5_EDITOR_COMMANDS[filled..]);
    for id in &M5_EDITOR_COMMANDS[..filled] {
        let c = commands().iter().find(|c| c.id == *id).expect("a row");
        assert!(!c.stub, "{id}");
    }
    for id in M5_EDITOR_COMMANDS {
        let c = commands().iter().find(|c| c.id == id).expect("a row");
        assert_eq!(
            c.title_id,
            format!("hv-cmd-{}", id.replace(['.', '_'], "-")),
            "{id}"
        );
        assert!(!c.seals_history, "{id}");
    }
}

// ## m5-t01b fix round 1 (M5)
/// `DiagSource::COUNT` and `ALL` follow the variants: each variant is its own index below
/// `COUNT` (the match fails to compile when a variant is added without updating them).
#[test]
fn diag_source_count_follows_the_variants() {
    use hacivat_ui_editor::DiagSource;
    let index = |s: DiagSource| match s {
        DiagSource::Parse
        | DiagSource::Semantic
        | DiagSource::Safety
        | DiagSource::Lint
        | DiagSource::Execution => s as usize,
    };
    assert_eq!(DiagSource::ALL.len(), DiagSource::COUNT);
    for (i, s) in DiagSource::ALL.into_iter().enumerate() {
        assert_eq!(index(s), i, "{s:?}");
    }
    // Real services number their requests from 1.
    assert_eq!(RequestId::new(1), RequestId(1));
    assert_ne!(RequestId::new(1), RequestId::NONE);
}

#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "from 1")]
fn request_id_zero_is_refused_in_debug_builds() {
    let _ = RequestId::new(0);
}

#[test]
fn completion_contexts_sit_inside_the_editor() {
    assert_eq!(COMPLETION_OPEN_CONTEXT, "CompletionOpen");
    assert_eq!(COMPLETION_SELECTED_CONTEXT, "CompletionSelected");
    assert_eq!(EDITOR_CONTEXT, "Editor");
}

/// UI-EDIT-16 step 4 through the shipped keymaps: with the popup open and nothing selected,
/// Enter is a newline and Tab a tab; with a selection they accept; Escape, ↑ and ↓ act on the
/// popup only while it is open. Every platform and preset.
#[test]
fn completion_keys_act_only_in_their_contexts() {
    let us = KeyboardLayoutId("us".into());
    let press = |s: &str| parse_chord(s).unwrap()[0];
    let closed = ContextStack(vec!["Workspace", "Console", EDITOR_CONTEXT]);
    let open = ContextStack(vec![
        "Workspace",
        "Console",
        EDITOR_CONTEXT,
        COMPLETION_OPEN_CONTEXT,
    ]);
    let selected = ContextStack(vec![
        "Workspace",
        "Console",
        EDITOR_CONTEXT,
        COMPLETION_OPEN_CONTEXT,
        COMPLETION_SELECTED_CONTEXT,
    ]);
    let cmd = |s: &str| Resolution::Command(s.into());
    for p in [
        KeymapPlatform::MacOs,
        KeymapPlatform::Windows,
        KeymapPlatform::Linux,
    ] {
        for preset in PRESETS {
            let km = load(p, preset, None).0;
            let at = |ctx: &ContextStack, key: &str| km.resolve(ctx, &[], &press(key), &us, false);
            for (key, editor) in [
                ("enter", "editor.newline"),
                ("tab", "editor.tab"),
                ("escape", "editor.escape"),
                ("up", "editor.move_up"),
                ("down", "editor.move_down"),
            ] {
                assert_eq!(at(&closed, key), cmd(editor), "{p:?} {preset} {key}");
            }
            assert_eq!(at(&open, "enter"), cmd("editor.newline"), "{p:?} {preset}");
            assert_eq!(at(&open, "tab"), cmd("editor.tab"), "{p:?} {preset}");
            assert_eq!(at(&open, "escape"), cmd("editor.complete_dismiss"));
            assert_eq!(at(&open, "down"), cmd("editor.complete_select_next"));
            assert_eq!(at(&open, "up"), cmd("editor.complete_select_prev"));
            assert_eq!(at(&selected, "enter"), cmd("editor.complete_accept"));
            assert_eq!(at(&selected, "tab"), cmd("editor.complete_accept_replace"));
            assert_eq!(at(&selected, "down"), cmd("editor.complete_select_next"));
            // ## m5-t01b fix round 1 (M7): while an IME composes, the popup's keys (and the
            // editor's) go to the input method.
            for key in ["enter", "tab", "escape", "up", "down"] {
                assert_eq!(
                    km.resolve(&selected, &[], &press(key), &us, true),
                    Resolution::PassThrough,
                    "{p:?} {preset} {key} while composing"
                );
            }
        }
    }
}
