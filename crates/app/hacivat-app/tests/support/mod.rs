//! Shared app test helpers (Tasks 13, 16, 17, 18 and 19): a real shell in a test window, and
//! getters that read what the last frame drew (the text registry) or the shell's state.
//!
//! `shell*` return a `&'static mut VisualTestContext`, as `add_window_view` does, so a test can
//! open several shells in one app. Every getter takes `&VisualTestContext`. Every text getter
//! strips the Unicode isolation marks U+2068/U+2069.
#![allow(dead_code)]
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use gpui::{
    AnyWindowHandle, App, AppContext as _, BorrowAppContext as _, Context, Entity, FocusHandle,
    Focusable as _, Global, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualContext as _, VisualTestContext, Window, div,
};
use hacivat_app::l10n_global::{L10nGlobal, switch_locale, text_fn_id, tr_id};
use hacivat_app::shell::{
    ActiveKeymap, DemoCapsule, Layer, TabContent, TabContentRegistry, TileLayout, Workspace,
    install_keymap_with, set_key_capture,
};
use hacivat_app::theme_pref::apply_theme;
use hacivat_app::{AppState, Startup, start};
use hacivat_l10n::{
    ArgValue, Catalogs, FormatInputs, L10n, LoadDiag, NegotiationCtx, OsLocale, PrefSource,
    build_runtime, negotiate,
};
use hacivat_settings::{LanguagePref, LocalPaths, ThemePref};
use hacivat_ui::actions::ActionRegistry;
use hacivat_ui::button::ButtonKind;
use hacivat_ui::dialog::{DialogButton, DialogSize, DialogSpec};
use hacivat_ui::input::TextInput;
use hacivat_ui::l10n::UiArg;
use hacivat_ui::panes::PaneTree;
use hacivat_ui::text::{RenderedText, TextRegistry};
use hacivat_ui::toast::{Toast, ToastKind, ToastQueue};
use hacivat_ui_core::keymap::{ContextStack, KeyboardLayoutId, KeymapPlatform};

/// What a test leaves to clean up when its thread ends: the core runtimes of its apps, then its
/// temp roots (the shells' homes, fixture folders).
///
/// Not an app global: GPUI's test harness never drops the app a `VisualTestContext::into_mut`
/// holds, so a root kept there outlived the test (R-W5-15). A thread-local is dropped when the
/// test's thread ends, after the harness's teardown. The runtimes stop first: a worker still
/// opening the history or saving a profile would re-create a removed root.
struct TestEnd {
    runtimes: Vec<std::sync::Arc<hacivat_session::runtime::CoreRuntime>>,
    roots: Vec<tempfile::TempDir>,
}

impl Drop for TestEnd {
    fn drop(&mut self) {
        for rt in self.runtimes.drain(..) {
            rt.shutdown(TEARDOWN_BUDGET);
        }
        // `roots` drops after this body: each folder is removed.
    }
}

thread_local! {
    static TEST_END: RefCell<TestEnd> = const {
        RefCell::new(TestEnd {
            runtimes: Vec::new(),
            roots: Vec::new(),
        })
    };
}

/// A fresh temp folder that lives until the test's thread ends ([`TestEnd`]).
pub fn temp_root() -> std::path::PathBuf {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().to_path_buf();
    TEST_END.with(|t| t.borrow_mut().roots.push(dir));
    path
}

/// Stops the app's core runtime (if it has one) when the test's thread ends, before the temp
/// roots are removed ([`TestEnd`]).
pub fn stop_core_runtime_at_test_end(cx: &App) {
    if let Some(m) = cx.try_global::<hacivat_app::connections::ConnectionsModel>() {
        let rt = m.core_runtime().clone();
        TEST_END.with(|t| t.borrow_mut().runtimes.push(rt));
    }
}

/// Text inputs built by test tabs, newest last.
#[derive(Default)]
struct TestInputs(Vec<Entity<TextInput>>);

impl Global for TestInputs {}

/// A shell in `lang` over a fresh temp root.
pub fn shell(cx: &mut TestAppContext, lang: &str) -> &'static mut VisualTestContext {
    let path = temp_root();
    shell_at(cx, &path, lang)
}

/// A shell over `root` (`LocalPaths::under(root)`): reads `config/settings.toml`, the overlay in
/// `config/locales` and `data/workspace.json` from there. `ui.language` is set to `lang` in
/// memory.
pub fn shell_at(
    cx: &mut TestAppContext,
    root: &Path,
    lang: &str,
) -> &'static mut VisualTestContext {
    let window = boot(cx, root, lang, None);
    finish(cx, window)
}

/// The `--vf-demo` shell: the harman production capsule, in English.
pub fn shell_demo(cx: &mut TestAppContext) -> &'static mut VisualTestContext {
    let path = temp_root();
    let window = boot(cx, &path, "en", Some(DemoCapsule::harman()));
    finish(cx, window)
}

/// An English shell whose `ActiveKeymap` is loaded for `platform` and `layout` with the `user`
/// keymap text.
pub fn shell_with_keymap(
    cx: &mut TestAppContext,
    platform: KeymapPlatform,
    layout: &str,
    user: Option<&str>,
) -> &'static mut VisualTestContext {
    let vcx = shell(cx, "en");
    let layout = KeyboardLayoutId(layout.to_string());
    let user = user.map(str::to_string);
    vcx.cx
        .update(|cx| install_keymap_with(cx, platform, layout, user));
    vcx.run_until_parked();
    vcx
}

fn boot(
    cx: &mut TestAppContext,
    root: &Path,
    lang: &str,
    demo: Option<DemoCapsule>,
) -> AnyWindowHandle {
    let paths = LocalPaths::under(root);
    paths.ensure_dirs().expect("test dirs");
    let mut outcome = hacivat_settings::load(&paths.settings_toml());
    outcome.settings.ui.language = LanguagePref::Tag(lang.to_string());
    let startup = Startup::new(paths, outcome, OsLocale::default());
    cx.update(|cx| {
        cx.set_global(TextRegistry {
            enabled: true,
            frame: Vec::new(),
        });
        start(cx, startup, demo).expect("open the workspace").into()
    })
}

fn finish(cx: &mut TestAppContext, window: AnyWindowHandle) -> &'static mut VisualTestContext {
    cx.read(stop_core_runtime_at_test_end);
    let vcx = VisualTestContext::from_window(window, cx).into_mut();
    vcx.run_until_parked();
    vcx
}

/// Runs `f` with the shell's window.
pub fn in_window<R>(vcx: &VisualTestContext, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
    let handle = vcx.window_handle();
    vcx.cx
        .update(|cx| cx.update_window(handle, |_, window, cx| f(window, cx)))
        .expect("the shell window is open")
}

/// The shell's root view.
pub fn workspace(vcx: &VisualTestContext) -> Entity<Workspace> {
    in_window(vcx, |window, _| window.root::<Workspace>())
        .flatten()
        .expect("the root view is the workspace")
}

/// Runs `f` on the workspace inside its window.
pub fn with_ws<R>(
    vcx: &VisualTestContext,
    f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
) -> R {
    let ws = workspace(vcx);
    in_window(vcx, |window, cx| ws.update(cx, |w, cx| f(w, window, cx)))
}

/// Writes `ui.language = lang` into the in-memory settings and switches to it.
pub fn switch_to(vcx: &VisualTestContext, lang: &str) {
    vcx.cx.update(|cx| {
        let settings = cx.update_global::<AppState, _>(|state, _| {
            state.settings.ui.language = LanguagePref::Tag(lang.to_string());
            state.settings.clone()
        });
        switch_locale(cx, &settings).detach();
    });
}

/// Runs a registered action (`ActionRegistry::run`); false when it is unknown or disabled.
pub fn run(vcx: &VisualTestContext, action_id: &str) -> bool {
    let ran = in_window(vcx, |window, cx| ActionRegistry::run(action_id, window, cx));
    vcx.run_until_parked();
    ran
}

/// Applies a theme preference.
pub fn apply(vcx: &VisualTestContext, pref: ThemePref) {
    vcx.cx.update(|cx| apply_theme(cx, pref));
}

/// Turns the text registry on and repaints.
pub fn enable_registry(vcx: &VisualTestContext) {
    vcx.cx.update(|cx| {
        cx.set_global(TextRegistry {
            enabled: true,
            frame: Vec::new(),
        });
        cx.refresh_windows();
    });
}

fn strip(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
        .collect()
}

/// What the last frame drew, isolation marks stripped. It never repaints by itself, so a test
/// sees whether the app repainted (after a language switch, say).
pub fn registry_frame(vcx: &VisualTestContext) -> Vec<RenderedText> {
    vcx.run_until_parked();
    vcx.cx
        .read(|cx| {
            cx.try_global::<TextRegistry>()
                .map(|r| r.frame.clone())
                .unwrap_or_default()
        })
        .into_iter()
        .map(|mut r| {
            r.text = strip(&r.text).into();
            r
        })
        .collect()
}

// ## m4-t33-flaky3
/// What a frame that renders every view again draws (`window.refresh()`), isolation marks
/// stripped, read right after that frame. [`registry_frame`] reads the last frame, and a frame
/// renders only the views that changed: a cached view it reuses (the console's editor,
/// `hacivat_ui_editor::a11y::embed`) stays on screen but records none of its texts in it. Use
/// this to ask what the window shows now, not whether the app repainted. Nothing runs between
/// the frame and the read, so a later frame that reuses the cached view again cannot replace
/// it.
pub fn full_frame(vcx: &VisualTestContext) -> Vec<RenderedText> {
    vcx.run_until_parked();
    // The update draws the dirty window before it returns (GPUI's test mode).
    in_window(vcx, |window, _| hacivat_ui::frame::force_frame(window));
    vcx.cx
        .read(|cx| {
            cx.try_global::<TextRegistry>()
                .map(|r| r.frame.clone())
                .unwrap_or_default()
        })
        .into_iter()
        .map(|mut r| {
            r.text = strip(&r.text).into();
            r
        })
        .collect()
}

// ## m4b-refresh-fix
/// Delivers the next frame as the platform's frame source does: runs the callbacks queued with
/// `Window::on_next_frame` (`hacivat_ui::frame::request_next_frame`), and the update around
/// them draws the window when they dirtied it. Returns how many callbacks ran (0: nothing asked
/// for a frame). Never a forced `window.refresh()`, which draws a frame the app would not and
/// hides a request GPUI dropped (one made while the window draws).
pub fn next_frame(vcx: &VisualTestContext) -> usize {
    let ran = in_window(vcx, |window, cx| window.simulate_next_frame(cx));
    vcx.run_until_parked();
    ran
}

/// Delivers frames as the platform does until none is asked for; returns how many were
/// delivered. Panics when frames are still asked for after `limit` (a frame loop: a settled
/// window asks for none), so every caller asserts that it settled.
pub fn settle_frames(vcx: &VisualTestContext, limit: usize) -> usize {
    vcx.run_until_parked();
    let delivered = (0..limit).take_while(|_| next_frame(vcx) > 0).count();
    assert!(
        delivered < limit,
        "still asking for frames after {limit} delivered: the window does not settle"
    );
    delivered
}

// ## m4-t33d (T33 flaky3 follow-up)
/// Brings the window up to date with every view rendered in its last frame: the app settles, a
/// frame renders every view again, the app settles on what that frame started, and a last
/// frame renders every view again. Nothing runs after that frame, so a getter that reads the
/// last frame ([`registry_frame`], `debug_bounds`) sees every view, not a frame that reused a
/// cached one (see [`full_frame`]). The `redraw()` helpers of the test targets use it.
///
/// ## m4b-refresh-fix: its frames are forced (a read of every view), so they also draw a frame
/// the app would not: a test of a frame asked for from inside a draw delivers frames with
/// [`next_frame`] instead.
pub fn redraw_full(vcx: &VisualTestContext) {
    vcx.run_until_parked();
    in_window(vcx, |window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    in_window(vcx, |window, _| hacivat_ui::frame::force_frame(window));
}

/// Texts drawn by `file` (a path suffix such as `hacivat-ui/src/toast.rs`), in paint order.
fn texts_from(vcx: &VisualTestContext, file: &str) -> Vec<String> {
    let needle = format!("{file}:");
    registry_frame(vcx)
        .into_iter()
        .filter(|r| r.path.contains(&needle))
        .map(|r| r.text.to_string())
        .collect()
}

/// The texts `hacivat-ui/src/button.rs` drew, in paint order, with each button's label whole.
/// Where access keys show (Linux, Windows) a button's label is drawn as runs around its key
/// letter (`""`, `"R"`, `"oll back"`); the runs share the label's ID (`#button-label-<id>`) and
/// are joined, at most three of them and the middle one a single letter (the shape the key
/// split draws), so the labels of two buttons with one ID never merge. Runs without an ID stay
/// their own entries: a shortcut hint, a `(K)` access-key suffix, and a popup menu item's runs
/// (the menu draws through the same function, without an ID, so its items come split).
pub fn button_labels(vcx: &VisualTestContext) -> Vec<String> {
    struct Label {
        id: Option<String>,
        runs: usize,
        text: String,
    }
    let mut labels: Vec<Label> = Vec::new();
    for r in registry_frame(vcx)
        .into_iter()
        .filter(|r| r.path.contains("hacivat-ui/src/button.rs:"))
    {
        let id = r.path.split_once('#').map(|(_, id)| id.to_string());
        let joins = |last: &Label| {
            last.id.is_some()
                && last.id == id
                && match last.runs {
                    // The key letter follows the part before it.
                    1 => r.text.chars().count() == 1,
                    // The part after the key letter.
                    2 => true,
                    _ => false,
                }
        };
        match labels.last_mut() {
            Some(last) if joins(last) => {
                last.runs += 1;
                last.text.push_str(&r.text);
            }
            _ => labels.push(Label {
                id,
                runs: 1,
                text: r.text.to_string(),
            }),
        }
    }
    labels.into_iter().map(|l| l.text).collect()
}

/// The text of the label with element ID `id`.
fn text_with_id(vcx: &VisualTestContext, id: &str) -> String {
    let needle = format!("#{id}");
    registry_frame(vcx)
        .into_iter()
        .find(|r| r.path.ends_with(&needle))
        .map(|r| r.text.to_string())
        .unwrap_or_else(|| panic!("no label `{id}` in the frame"))
}

/// The title bar's palette field placeholder (label ID `palette-placeholder`).
pub fn palette_label(vcx: &VisualTestContext) -> String {
    text_with_id(vcx, "palette-placeholder")
}

/// The explorer panel's title.
pub fn panel_title(vcx: &VisualTestContext) -> String {
    text_with_id(vcx, "panel-explorer-title")
}

/// The explorer's empty-state text.
pub fn explorer_empty(vcx: &VisualTestContext) -> String {
    text_with_id(vcx, "explorer-empty")
}

/// The visible toasts' texts, oldest first.
pub fn toast_texts(vcx: &VisualTestContext) -> Vec<String> {
    texts_from(vcx, "hacivat-ui/src/toast.rs")
}

/// The open dialog's title.
pub fn dialog_title(vcx: &VisualTestContext) -> String {
    texts_from(vcx, "hacivat-ui/src/dialog.rs")
        .first()
        .cloned()
        .expect("a dialog is open")
}

/// The open dialog's body.
pub fn dialog_body(vcx: &VisualTestContext) -> String {
    texts_from(vcx, "hacivat-ui/src/dialog.rs")
        .get(1)
        .cloned()
        .expect("a dialog is open")
}

/// Everything the status bar drew, joined by spaces.
pub fn status_bar_text(vcx: &VisualTestContext) -> String {
    registry_frame(vcx)
        .into_iter()
        .filter(|r| {
            r.path.contains("hacivat-ui/src/statusbar.rs:") || r.path.contains("#status-language")
        })
        .map(|r| r.text.to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

/// How many tabs the workspace holds.
pub fn tab_count(vcx: &VisualTestContext) -> usize {
    let ws = workspace(vcx);
    vcx.cx.read(|cx| ws.read(cx).tab_count())
}

/// The title of the focused pane's active tab, as its tab strip draws it.
pub fn tab_title(vcx: &VisualTestContext) -> String {
    let ws = workspace(vcx);
    let title = vcx.cx.read(|cx| {
        let w = ws.read(cx);
        w.active_tab().map(|tab| w.tab_title(tab, cx))
    });
    strip(&title.expect("a tab is active"))
}

/// The layer IDs, bottom to top.
pub fn layer_ids(vcx: &VisualTestContext) -> Vec<&'static str> {
    let ws = workspace(vcx);
    vcx.cx.read(|cx| ws.read(cx).layer_ids())
}

/// `Workspace::context_stack` in the shell's window.
pub fn context_stack(vcx: &VisualTestContext) -> ContextStack {
    let ws = workspace(vcx);
    in_window(vcx, |window, cx| ws.read(cx).context_stack(window, cx))
}

/// The focused element's handle.
pub fn focused(vcx: &VisualTestContext) -> Option<FocusHandle> {
    in_window(vcx, |window, cx| window.focused(cx))
}

// ## m4-t33d (R-T33-1)
/// The focus handle of the element drawn as `selector` (a `button-<id>`, whose own handle a
/// test cannot name): a press focuses it, and the release lands outside the window, so nothing
/// clicks. The focus stays there.
pub fn handle_of(vcx: &mut VisualTestContext, selector: &'static str) -> FocusHandle {
    let at = vcx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("`{selector}` is drawn"))
        .center();
    vcx.simulate_mouse_down(at, gpui::MouseButton::Left, gpui::Modifiers::none());
    vcx.simulate_mouse_up(
        gpui::point(gpui::px(-100.0), gpui::px(-100.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    vcx.run_until_parked();
    focused(vcx).unwrap_or_else(|| panic!("`{selector}` takes the focus"))
}

// ## m4-t33d-fr1 (ruling R-T33d-5)
/// Presses and releases `key` on the focused element (a Button clicks on the key-up, and
/// `simulate_keystrokes` sends only the key-down).
pub fn press_key(vcx: &mut VisualTestContext, key: &'static str) {
    let keystroke = gpui::Keystroke::parse(key).expect("a keystroke");
    vcx.simulate_keystrokes(key);
    vcx.simulate_event(gpui::KeyUpEvent { keystroke });
    vcx.run_until_parked();
}

// ## m4-t33d-fr1 (ruling R-T33d-5)
/// Asserts that the focus is on `handle` (`name` in the message).
#[track_caller]
pub fn assert_focus_on(vcx: &VisualTestContext, name: &str, handle: &FocusHandle) {
    assert_eq!(
        focused(vcx).as_ref(),
        Some(handle),
        "the focus is on {name}"
    );
}

// ## m4-t33d (R-T33-1)
/// The window's Tab order: every stop Tab visits from nothing focused, once each, in order
/// (GPUI's `focus_next` over the last frame). The focus ends on the last stop.
pub fn tab_order(vcx: &mut VisualTestContext) -> Vec<FocusHandle> {
    vcx.run_until_parked();
    in_window(vcx, |window, cx| {
        window.blur(cx);
        let mut seen = Vec::new();
        for _ in 0..512 {
            window.focus_next(cx);
            match window.focused(cx) {
                Some(h) if seen.contains(&h) => break,
                Some(h) => seen.push(h),
                None => break,
            }
        }
        seen
    })
}

// ## m4-t33d (R-T33-1)
/// Asserts that `stops` come one right after the other in `order` (Tab from each is the next).
#[track_caller]
pub fn assert_consecutive(order: &[FocusHandle], stops: &[(&str, &FocusHandle)]) {
    let at = |(name, h): &(&str, &FocusHandle)| {
        order
            .iter()
            .position(|o| o == *h)
            .unwrap_or_else(|| panic!("{name} is not a Tab stop"))
    };
    for pair in stops.windows(2) {
        assert_eq!(
            at(&pair[1]),
            at(&pair[0]) + 1,
            "Tab from {} is {}",
            pair[0].0,
            pair[1].0
        );
    }
}

/// Asserts that `handle` is not in `order`.
#[track_caller]
pub fn assert_not_a_stop(order: &[FocusHandle], name: &str, handle: &FocusHandle) {
    assert!(!order.contains(handle), "{name} is not a Tab stop");
}

/// The fill of the largest quad the last frame painted (the root's background).
pub fn root_bg(vcx: &VisualTestContext) -> Hsla {
    vcx.run_until_parked();
    in_window(vcx, |window, _| {
        window
            .painted_quads()
            .iter()
            .max_by(|a, b| {
                let area = |q: &gpui::Quad| q.bounds.size.width.0 * q.bounds.size.height.0;
                area(a).total_cmp(&area(b))
            })
            .and_then(|q| q.background.as_solid())
            .expect("the root paints a solid background")
    })
}

/// The installed runtime's catalog diagnostics.
pub fn l10n_diags(vcx: &VisualTestContext) -> Vec<LoadDiag> {
    vcx.cx
        .read(|cx| cx.global::<L10nGlobal>().l10n.snapshot().diags.clone())
}

/// The (pane tree, tile layout) pair `workspace.json` persists.
pub fn layout(vcx: &VisualTestContext) -> (PaneTree, TileLayout) {
    let ws = workspace(vcx);
    vcx.cx.read(|cx| ws.read(cx).layout())
}

/// Closes every window.
pub fn close_all_windows(vcx: &VisualTestContext) {
    vcx.cx.update(|cx| {
        for window in cx.windows() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    });
    vcx.run_until_parked();
}

/// The `ActiveKeymap` global.
pub fn active_keymap(vcx: &VisualTestContext) -> ActiveKeymap {
    vcx.cx.read(|cx| cx.global::<ActiveKeymap>().clone())
}

// ## m4b-ci-fix-2
/// The first chord the active keymap binds `command` to in the Workspace context, as
/// `simulate_keystrokes` takes it (`cmd-k` on macOS, `ctrl-k` on Linux and Windows), or `None`
/// where this platform binds none (Windows has no quit chord).
pub fn chord_of(vcx: &VisualTestContext, command: &str) -> Option<String> {
    let km = active_keymap(vcx);
    km.keymap
        .bindings_for(command, &km.layout)
        .into_iter()
        .find(|b| b.context == "Workspace")
        .map(|b| hacivat_ui_core::keymap::chord_string(&b.chord))
}

/// The label of the first Workspace chord of `command` as the active platform writes it
/// (`⌘K` on macOS, `Ctrl+K` elsewhere), for failure messages.
pub fn chord_label(vcx: &VisualTestContext, command: &str) -> String {
    let km = active_keymap(vcx);
    km.keymap
        .bindings_for(command, &km.layout)
        .into_iter()
        .find(|b| b.context == "Workspace")
        .map_or_else(
            || format!("({command}: no chord)"),
            |b| hacivat_ui_core::keymap::display_chord(&b.chord, km.platform),
        )
}

/// Pushes a toast whose text is message `id`.
pub fn push_toast(vcx: &VisualTestContext, id: &'static str, kind: ToastKind) {
    vcx.cx
        .update(|cx| ToastQueue::push(cx, Toast::new(kind, text_fn_id(id))));
    vcx.run_until_parked();
}

/// Opens a dialog titled `title_id` with body `body_id` and one close button.
pub fn open_dialog_ids(vcx: &VisualTestContext, title_id: &'static str, body_id: &'static str) {
    with_ws(vcx, |w, window, cx| {
        let spec = DialogSpec {
            title: text_fn_id(title_id),
            body: text_fn_id(body_id),
            buttons: vec![DialogButton {
                label: text_fn_id("hui-dialog-close"),
                kind: ButtonKind::Default,
                accesskey: None,
                english_accesskey: None,
            }],
            cancel: 0,
            primary: 0,
            size: DialogSize::Standard,
        };
        w.open_dialog(spec, window, cx);
    });
    vcx.run_until_parked();
}

/// A test tab: a text input in a view with debug selector `test-tab-content`.
struct TestTab {
    input: Entity<TextInput>,
}

impl Render for TestTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "test-tab-content".to_string())
            .size_full()
            .child(self.input.clone())
    }
}

/// Registers tab content `kind` (context `Test`) titled by message `title_id`.
pub fn register_test_tab(vcx: &VisualTestContext, kind: &'static str, title_id: &'static str) {
    vcx.cx.update(|cx| {
        cx.default_global::<TabContentRegistry>().register(
            kind,
            TabContent {
                title: Rc::new(move |cx: &App| tr_id(cx, title_id)),
                build: Rc::new(|_: &mut Window, cx: &mut App| {
                    let input = cx.new(|cx| TextInput::new(cx, text_fn_id("hv-explorer-filter")));
                    cx.default_global::<TestInputs>().0.push(input.clone());
                    cx.new(|_| TestTab { input }).into()
                }),
                context: "Test",
            },
        );
    });
}

/// Opens the `test` tab (registering it when needed), focuses its text input and returns the
/// input's focus handle.
pub fn focus_test_input(vcx: &VisualTestContext) -> FocusHandle {
    let registered = vcx.cx.read(|cx| {
        cx.try_global::<TabContentRegistry>()
            .is_some_and(|r| r.get("test").is_some())
    });
    if !registered {
        register_test_tab(vcx, "test", "hv-panel-explorer");
    }
    with_ws(vcx, |w, window, cx| {
        w.open_registered_tab("test", window, cx)
    });
    vcx.run_until_parked();
    let input = vcx.cx.read(|cx| {
        cx.global::<TestInputs>()
            .0
            .last()
            .cloned()
            .expect("the test tab built its input")
    });
    let handle = vcx.cx.read(|cx| input.focus_handle(cx));
    in_window(vcx, |window, cx| window.focus(&handle, cx));
    vcx.run_until_parked();
    handle
}

/// The value of the test input whose focus handle is `handle`.
pub fn input_value(vcx: &VisualTestContext, handle: &FocusHandle) -> String {
    vcx.cx.read(|cx| {
        cx.global::<TestInputs>()
            .0
            .iter()
            .find(|i| i.focus_handle(cx) == *handle)
            .map(|i| i.read(cx).value().to_string())
            .expect("a test input with this handle")
    })
}

/// The test input whose focus handle is `handle` (Task 16: drive its IME composition).
pub fn test_input(vcx: &VisualTestContext, handle: &FocusHandle) -> Entity<TextInput> {
    vcx.cx.read(|cx| {
        cx.global::<TestInputs>()
            .0
            .iter()
            .find(|i| i.focus_handle(cx) == *handle)
            .cloned()
            .expect("a test input with this handle")
    })
}

/// A focusable test layer.
struct TestLayer {
    focus: FocusHandle,
}

impl Render for TestLayer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().track_focus(&self.focus).size_full()
    }
}

/// Pushes a layer `id` with key context `context`, then focuses it.
pub fn push_test_layer(vcx: &VisualTestContext, id: &'static str, context: &'static str) {
    with_ws(vcx, |w, window, cx| {
        let view = cx.new(|cx| TestLayer {
            focus: cx.focus_handle(),
        });
        let handle = view.read(cx).focus.clone();
        w.push_layer(
            Layer {
                id,
                context,
                view: view.into(),
                restore_focus: None,
                modal: false,
            },
            window,
            cx,
        );
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
}

/// What a recording key-capture hook saw: (keystroke, context stack).
pub type Seen = Rc<RefCell<Vec<(String, Vec<&'static str>)>>>;

/// Installs a key-capture hook that records every key down and consumes only `consume`
/// (`ctrl-j`, `alt-x`, ...).
pub fn install_recording_hook(vcx: &VisualTestContext, consume: &'static str) -> Seen {
    let seen: Seen = Rc::default();
    let sink = seen.clone();
    vcx.cx.update(|cx| {
        set_key_capture(
            cx,
            Rc::new(move |event, stack, _, _| {
                let m = &event.keystroke.modifiers;
                let mut s = String::new();
                for (on, name) in [
                    (m.control, "ctrl-"),
                    (m.alt, "alt-"),
                    (m.shift, "shift-"),
                    (m.platform, "cmd-"),
                ] {
                    if on {
                        s.push_str(name);
                    }
                }
                s.push_str(&event.keystroke.key);
                let consumed = s == consume;
                sink.borrow_mut().push((s, stack.0.clone()));
                consumed
            }),
        );
    });
    seen
}

/// Writes `content` to `path`, creating its parent directories.
pub fn write(path: impl AsRef<Path>, content: &str) {
    let path = path.as_ref();
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("create dirs");
    std::fs::write(path, content).expect("write file");
}

/// A file of the repository, by its path from the workspace root.
pub fn workspace_file(rel: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    std::fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// An English-only `L10n` over the embedded catalogs.
pub fn l10n_en() -> L10n {
    let catalogs = Catalogs::embedded();
    let ctx = NegotiationCtx {
        sources: vec![PrefSource::Setting("en".to_string())],
        ..Default::default()
    };
    let neg = negotiate(&ctx, catalogs.locales());
    L10n::new(build_runtime(
        &catalogs,
        &neg,
        &FormatInputs::new(&neg, "UTC"),
        1,
    ))
}

/// One message of an FTL file: its ID and its documented variables `(name, type)`.
struct Documented {
    id: String,
    vars: Vec<(String, String)>,
}

fn documented(ftl: &str) -> Vec<Documented> {
    let mut out = Vec::new();
    let mut vars = Vec::new();
    for line in ftl.lines() {
        if let Some(rest) = line.strip_prefix('#') {
            // `#   $name (Type) - description`
            if let Some(var) = rest.trim().strip_prefix('$')
                && let Some((name, rest)) = var.split_once(' ')
                && let Some(ty) = rest.trim().strip_prefix('(')
                && let Some((ty, _)) = ty.split_once(')')
            {
                vars.push((name.to_string(), ty.to_string()));
            }
            continue;
        }
        let is_message = line
            .split_once(" =")
            .is_some_and(|(id, _)| !id.is_empty() && !id.starts_with([' ', '-', '.']));
        if is_message {
            let id = line
                .split_once(" =")
                .map(|(id, _)| id.to_string())
                .unwrap_or_default();
            out.push(Documented {
                id,
                vars: std::mem::take(&mut vars),
            });
        } else if line.trim().is_empty() {
            vars.clear();
        }
    }
    out
}

/// The message IDs defined in an FTL file's text.
pub fn message_ids_in(ftl: &str) -> Vec<String> {
    documented(ftl).into_iter().map(|d| d.id).collect()
}

fn vars_of(id: &str) -> Vec<(&'static str, String)> {
    let domain = id.split('-').next().unwrap_or_default();
    let file = match domain {
        "hui" => "locales/en/hui.ftl",
        "hv" => "locales/en/hacivat-ui.ftl",
        _ => "locales/en/common.ftl",
    };
    documented(&workspace_file(file))
        .into_iter()
        .find(|d| d.id == id)
        .map(|d| {
            d.vars
                .into_iter()
                .map(|(name, ty)| (&*Box::leak(name.into_boxed_str()), ty))
                .collect()
        })
        .unwrap_or_default()
}

/// Sample `UiArg`s for message `id`: numbers are 2, everything else is "x".
pub fn sample_ui_args(id: &str) -> Vec<(&'static str, UiArg)> {
    vars_of(id)
        .into_iter()
        .map(|(name, ty)| match ty.as_str() {
            "Number" => (name, UiArg::Count(2)),
            _ => (name, UiArg::Text("x".into())),
        })
        .collect()
}

/// The same samples as `ArgValue`s for `L10n::t_dynamic`.
pub fn sample_arg_values(id: &str) -> Vec<(&'static str, ArgValue)> {
    vars_of(id)
        .into_iter()
        .map(|(name, ty)| match ty.as_str() {
            "Number" => (name, ArgValue::Count(2)),
            _ => (name, ArgValue::Text("x".to_string())),
        })
        .collect()
}

// ## m2a-t12-profiles

/// The secret backend under a `shell_with_connections*` shell, for tests to read back.
struct TestSecretBackend(std::sync::Arc<dyn hacivat_secrets::SecretBackend>);

impl Global for TestSecretBackend {}

/// A shell started with `ConnectionsBoot::for_tests` (a memory secret backend) and a
/// `FakeDriver` registry (PostgreSQL, MySQL, MariaDB, SQLite), over a fresh temp root.
pub fn shell_with_connections(
    cx: &mut TestAppContext,
    lang: &str,
) -> &'static mut VisualTestContext {
    shell_with_backend(
        cx,
        lang,
        None,
        std::sync::Arc::new(hacivat_secrets::MemoryBackend::new()),
    )
}

/// Like [`shell_with_connections`], with `connections.toml` holding `text` before boot.
pub fn shell_with_connections_file(
    cx: &mut TestAppContext,
    lang: &str,
    text: &str,
) -> &'static mut VisualTestContext {
    shell_with_backend(
        cx,
        lang,
        Some(text),
        std::sync::Arc::new(hacivat_secrets::MemoryBackend::new()),
    )
}

/// A connections shell whose secret store uses `backend`, with `connections.toml` holding
/// `file` (when given) before boot.
pub fn shell_with_backend(
    cx: &mut TestAppContext,
    lang: &str,
    file: Option<&str>,
    backend: std::sync::Arc<dyn hacivat_secrets::SecretBackend>,
) -> &'static mut VisualTestContext {
    shell_with_connections_prepared(cx, lang, backend, |paths: &LocalPaths| {
        if let Some(text) = file {
            write(paths.connections_toml(), text);
        }
    })
}

/// A connections shell whose secret store uses `backend`; `prepare` sets up the local paths
/// (files in place of `connections.toml`, say) before boot.
pub fn shell_with_connections_prepared(
    cx: &mut TestAppContext,
    lang: &str,
    backend: std::sync::Arc<dyn hacivat_secrets::SecretBackend>,
    prepare: impl FnOnce(&LocalPaths),
) -> &'static mut VisualTestContext {
    use hacivat_driver::DriverRegistry;
    use hacivat_driver::fake::FakeDriver;
    use hacivat_proto::DbmsKind;

    let path = temp_root();
    let paths = LocalPaths::under(&path);
    paths.ensure_dirs().expect("test dirs");
    prepare(&paths);
    let mut drivers = DriverRegistry::new();
    for kind in [
        DbmsKind::Postgres,
        DbmsKind::MySql,
        DbmsKind::MariaDb,
        DbmsKind::Sqlite,
    ] {
        drivers.register(std::sync::Arc::new(FakeDriver::new(kind)));
    }
    let mut boot = hacivat_app::connections::ConnectionsBoot::for_tests(&paths, drivers);
    boot.secrets = std::sync::Arc::new(hacivat_secrets::SecretStore::new(Some(backend.clone())));
    let mut outcome = hacivat_settings::load(&paths.settings_toml());
    outcome.settings.ui.language = LanguagePref::Tag(lang.to_string());
    let mut startup = Startup::new(paths, outcome, OsLocale::default());
    startup.connections = Some(boot);
    let window = cx.update(|cx| {
        cx.set_global(TestSecretBackend(backend));
        cx.set_global(TextRegistry {
            enabled: true,
            frame: Vec::new(),
        });
        start(cx, startup, None).expect("open the workspace").into()
    });
    // The core runtime wakes the foreground loops (interaction port, live mirror, connect
    // watch) from its own threads; without this gpui's test scheduler flags that as a
    // non-deterministic test.
    cx.executor().allow_parking();
    finish(cx, window)
}

/// The secret backend of a connections shell.
pub fn secret_backend(
    vcx: &VisualTestContext,
) -> std::sync::Arc<dyn hacivat_secrets::SecretBackend> {
    vcx.cx.read(|cx| cx.global::<TestSecretBackend>().0.clone())
}

/// Waits `d` of real time for core work (Tokio, FakeDriver delays), then runs the GPUI tasks
/// it woke (P22).
pub fn settle(vcx: &VisualTestContext, d: std::time::Duration) {
    vcx.executor().allow_parking();
    std::thread::sleep(d);
    vcx.run_until_parked();
}

/// How long [`wait_until`] waits before it fails: generous, since CI runners (and a loaded
/// machine) can be much slower than a developer's laptop. A passing wait ends as soon as its
/// condition holds, so this only bounds a failing test.
pub const WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Runs the GPUI tasks that core work (Tokio threads, the profile writer, the blocking pool)
/// woke, letting real time pass between rounds, until `done` holds; panics naming `what`
/// after [`WAIT`]. Use it instead of a fixed `settle` whenever a test asserts the outcome of
/// work on another thread (P22). It never advances the executor clock, so GPUI timers (toast
/// dismissal, the capsule clock) stay where the test put them.
#[track_caller]
pub fn wait_until(
    vcx: &VisualTestContext,
    what: &str,
    mut done: impl FnMut(&VisualTestContext) -> bool,
) {
    vcx.executor().allow_parking();
    poll_until(what, || {
        vcx.run_until_parked();
        done(vcx)
    });
}

/// [`wait_until`] for conditions read through `&mut VisualTestContext` (element bounds).
#[track_caller]
pub fn wait_until_mut(
    vcx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    vcx.executor().allow_parking();
    poll_until(what, || {
        vcx.run_until_parked();
        done(vcx)
    });
}

/// Polls `poll` every 5 ms of real time until it returns `true`; panics naming `what` after
/// [`WAIT`]. For waits with no GPUI work to run (after quit, say); else see [`wait_until`].
#[track_caller]
pub fn poll_until(what: &str, mut poll: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + WAIT;
    while !poll() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out after {WAIT:?} waiting for {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Waits (as [`wait_until`]) until `task` is done and returns its output: a save or a
/// delete finishes on the profile writer, off the UI thread.
#[track_caller]
pub fn wait_task<T: 'static>(vcx: &VisualTestContext, task: gpui::Task<T>) -> T {
    let out = Rc::new(RefCell::new(None));
    let slot = out.clone();
    vcx.cx.update(|cx| {
        cx.spawn(async move |_| {
            *slot.borrow_mut() = Some(task.await);
        })
        .detach();
    });
    wait_until(vcx, "the task to finish", |_| out.borrow().is_some());
    out.borrow_mut().take().expect("the task's output")
}

/// The app's local paths.
pub fn paths(vcx: &VisualTestContext) -> LocalPaths {
    vcx.cx.read(|cx| cx.global::<AppState>().paths.clone())
}

/// The message IDs of the visible toasts, oldest first: the frame is drawn once without the
/// localization (every message then renders as its ID), then redrawn as it was.
pub fn toast_ids(vcx: &VisualTestContext) -> Vec<String> {
    let l10n = vcx.cx.update(|cx| {
        let l10n = cx.remove_global::<L10nGlobal>();
        cx.refresh_windows();
        l10n
    });
    vcx.run_until_parked();
    let ids = toast_texts(vcx);
    vcx.cx.update(|cx| {
        cx.set_global(l10n);
        cx.refresh_windows();
    });
    vcx.run_until_parked();
    ids
}

// ## m2a-t18-explorer

/// `FakeDriver` presented as a driver that dials its own direct TCP target (MySQL's shape): the
/// pipeline then opens no stream, and the fake never dials, so no app test opens a socket or
/// sends a DNS query (P46: hosts are IP literals).
struct DialsItself {
    fake: std::sync::Arc<hacivat_driver::fake::FakeDriver>,
    descriptor: hacivat_driver::DriverDescriptor,
}

impl hacivat_driver::Driver for DialsItself {
    fn descriptor(&self) -> &hacivat_driver::DriverDescriptor {
        &self.descriptor
    }
    fn connect(
        &self,
        req: hacivat_driver::DriverConnect,
    ) -> futures::future::BoxFuture<
        'static,
        Result<Box<dyn hacivat_driver::RawConn>, hacivat_driver::RawError>,
    > {
        hacivat_driver::Driver::connect(self.fake.as_ref(), req)
    }
}

/// The PostgreSQL `FakeDriver` of a `shell_with_fake` shell.
struct TestFake(std::sync::Arc<hacivat_driver::fake::FakeDriver>);

impl Global for TestFake {}

/// A connections shell whose PostgreSQL driver is `fake` (dialing itself, so no socket is
/// opened); the other engines get plain fakes. `prepare` runs on the local paths before boot.
pub fn shell_with_fake_prepared(
    cx: &mut TestAppContext,
    lang: &str,
    fake: hacivat_driver::fake::FakeDriver,
    prepare: impl FnOnce(&LocalPaths),
) -> &'static mut VisualTestContext {
    shell_with_fake_backend(
        cx,
        lang,
        fake,
        std::sync::Arc::new(hacivat_secrets::MemoryBackend::new()),
        prepare,
    )
}

/// [`shell_with_fake_prepared`] whose secret store uses `backend`.
pub fn shell_with_fake_backend(
    cx: &mut TestAppContext,
    lang: &str,
    fake: hacivat_driver::fake::FakeDriver,
    backend: std::sync::Arc<dyn hacivat_secrets::SecretBackend>,
    prepare: impl FnOnce(&LocalPaths),
) -> &'static mut VisualTestContext {
    use hacivat_driver::fake::FakeDriver;
    use hacivat_driver::{Driver as _, DriverRegistry};
    use hacivat_proto::DbmsKind;

    let path = temp_root();
    let paths = LocalPaths::under(&path);
    paths.ensure_dirs().expect("test dirs");
    prepare(&paths);
    let fake = std::sync::Arc::new(fake);
    let mut descriptor = fake.descriptor().clone();
    descriptor.caps.stream_injection = false;
    let mut drivers = DriverRegistry::new();
    drivers.register(std::sync::Arc::new(DialsItself {
        fake: fake.clone(),
        descriptor,
    }));
    for kind in [DbmsKind::MySql, DbmsKind::MariaDb, DbmsKind::Sqlite] {
        drivers.register(std::sync::Arc::new(FakeDriver::new(kind)));
    }
    let mut boot = hacivat_app::connections::ConnectionsBoot::for_tests(&paths, drivers);
    boot.secrets = std::sync::Arc::new(hacivat_secrets::SecretStore::new(Some(backend.clone())));
    let mut outcome = hacivat_settings::load(&paths.settings_toml());
    outcome.settings.ui.language = LanguagePref::Tag(lang.to_string());
    let mut startup = Startup::new(paths, outcome, OsLocale::default());
    startup.connections = Some(boot);
    let window = cx.update(|cx| {
        cx.set_global(TestSecretBackend(backend));
        cx.set_global(TestFake(fake));
        cx.set_global(TextRegistry {
            enabled: true,
            frame: Vec::new(),
        });
        start(cx, startup, None).expect("open the workspace").into()
    });
    // Core work (Tokio threads) wakes GPUI tasks throughout these tests (P22).
    cx.executor().allow_parking();
    finish(cx, window)
}

/// [`shell_with_fake_prepared`] with nothing prepared.
pub fn shell_with_fake(
    cx: &mut TestAppContext,
    lang: &str,
    fake: hacivat_driver::fake::FakeDriver,
) -> &'static mut VisualTestContext {
    shell_with_fake_prepared(cx, lang, fake, |_| {})
}

/// The PostgreSQL fake of a `shell_with_fake` shell.
pub fn fake(vcx: &VisualTestContext) -> std::sync::Arc<hacivat_driver::fake::FakeDriver> {
    vcx.cx.read(|cx| cx.global::<TestFake>().0.clone())
}

/// A PostgreSQL test profile `name` at `host` (an IP literal), signing in without a password.
pub fn test_profile(
    name: &str,
    env: Option<hacivat_proto::EnvTag>,
    host: &str,
) -> hacivat_session::profile::Profile {
    hacivat_session::profile::Profile {
        name: name.to_string(),
        environment: env,
        endpoint: hacivat_session::profile::ProfileEndpoint::Server {
            host: host.to_string(),
            port: None,
        },
        user: Some("deploy".to_string()),
        auth: hacivat_secrets::AuthProviderId::None,
        ..Default::default()
    }
}

/// Saves `draft` through the model (its list changes at once; the write is queued).
pub fn save_draft(
    vcx: &VisualTestContext,
    draft: hacivat_session::profile::ProfileDraft,
) -> hacivat_proto::ProfileId {
    let id = draft.profile.id;
    vcx.cx.update(|cx| {
        hacivat_app::connections::ConnectionsModel::save(cx, draft).detach();
    });
    vcx.run_until_parked();
    id
}

/// Saves `profile` as a new profile.
pub fn add_profile(
    vcx: &VisualTestContext,
    profile: hacivat_session::profile::Profile,
) -> hacivat_proto::ProfileId {
    save_draft(
        vcx,
        hacivat_session::profile::ProfileDraft {
            is_new: true,
            ..hacivat_session::profile::ProfileDraft::edit(profile)
        },
    )
}

/// The ID of the profile named `name`.
pub fn profile_id(vcx: &VisualTestContext, name: &str) -> hacivat_proto::ProfileId {
    vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .profiles()
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.id)
            .unwrap_or_else(|| panic!("no profile named {name}"))
    })
}

/// The mirrored live state of the profile named `name`.
pub fn live(vcx: &VisualTestContext, name: &str) -> hacivat_session::LiveState {
    let id = profile_id(vcx, name);
    vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .live(id)
    })
}

/// Connects the profile named `name` through the model.
pub fn connect(vcx: &VisualTestContext, name: &str) {
    let id = profile_id(vcx, name);
    vcx.cx.update(|cx| {
        hacivat_app::connections::ConnectionsModel::connect(cx, id, None);
    });
    vcx.run_until_parked();
}

/// What the capsule shows.
pub fn capsule_model(vcx: &VisualTestContext) -> hacivat_ui::capsule::CapsuleModel {
    let ws = workspace(vcx);
    vcx.cx.read(|cx| ws.read(cx).capsule_model(cx))
}

/// Clicks the centre of the element with debug selector `selector`.
pub fn click(vcx: &mut VisualTestContext, selector: &'static str) {
    let bounds = vcx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("`{selector}` is drawn"));
    vcx.simulate_click(bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
}

/// Texts drawn by `file` (a path suffix such as `hacivat-ui/src/explain.rs`), in paint order.
pub fn texts_drawn_by(vcx: &VisualTestContext, file: &str) -> Vec<String> {
    texts_from(vcx, file)
}

/// The text of the label (or paragraph) with element ID `id`, if drawn.
pub fn text_of(vcx: &VisualTestContext, id: &str) -> Option<String> {
    let needle = format!("#{id}");
    registry_frame(vcx)
        .into_iter()
        .find(|r| r.path.ends_with(&needle))
        .map(|r| r.text.to_string())
}

// ## m4b-demofix-7 fix round 1 (I2)
/// Scrolls the form dialog's body with the wheel, as a user does, until `selector` lies inside
/// it. A settled dialog keeps its top (R-DF-8), so a long form (Advanced, SSH open) ends at the
/// window's bottom and its body scrolls; the dialog itself brings a section just opened and a
/// control the focus moves to into view, and a user scrolls to the rest.
pub fn scroll_form_body_to(vcx: &mut VisualTestContext, selector: &'static str) {
    for _ in 0..30 {
        let (Some(body), Some(target)) = (
            vcx.debug_bounds("form-dialog-body"),
            vcx.debug_bounds(selector),
        ) else {
            return;
        };
        let dy = if target.bottom() > body.bottom() {
            body.bottom() - target.bottom() - gpui::px(8.0)
        } else if target.top() < body.top() {
            body.top() - target.top() + gpui::px(8.0)
        } else {
            return;
        };
        vcx.simulate_event(gpui::ScrollEvent {
            position: body.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), dy)),
            ..Default::default()
        });
        vcx.run_until_parked();
    }
}

// ## m4b-demofix-7 (F24)
/// The texts of `frame` that show an isolation mark escaped (`\u{2066}` to `\u{2069}` written
/// out): a sentence that passed rendered text (Fluent isolates its arguments with U+2068 and
/// U+2069) through the user-data escaper (`prompt_kit::visible`). Test data never holds a raw
/// isolation mark, so any hit is that mistake.
pub fn escaped_isolates(frame: &[RenderedText]) -> Vec<String> {
    frame
        .iter()
        .map(|r| r.text.to_string())
        .filter(|t| (0x2066..=0x2069).any(|c| t.contains(&format!("\\u{{{c:04X}}}"))))
        .collect()
}

/// Fails when the window, every view drawn again ([`full_frame`]), shows an isolation mark
/// escaped ([`escaped_isolates`]).
#[track_caller]
pub fn assert_no_escaped_isolates(vcx: &VisualTestContext) {
    let hits = escaped_isolates(&full_frame(vcx));
    assert!(hits.is_empty(), "escaped isolation marks drawn: {hits:?}");
}

// ## m2b-t01-interfaces

/// Waits until `pred` holds (Q4 ruling): each round lets core threads run (`allow_parking` and
/// a short real sleep), advances the GPUI clock by one frame (16 ms) so its timers fire, and
/// runs the woken GPUI tasks. Panics naming the predicate after `timeout`. Unlike
/// [`wait_until`] it moves the executor clock, so use it where GPUI timers must fire too (a
/// prompt's deferred close, a relay that wakes a timer); a passing wait ends at once.
#[track_caller]
pub fn settle_until<F: FnMut() -> bool>(
    vcx: &VisualTestContext,
    timeout: std::time::Duration,
    mut pred: F,
) {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        vcx.executor().allow_parking();
        vcx.run_until_parked();
        if pred() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out after {timeout:?} waiting for {}",
            std::any::type_name::<F>()
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
    }
}

// ## m2b-t20-ssh

/// A fresh temp folder kept until the test ends (with the shells' own roots, [`temp_root`]),
/// for fixture files the core runtime reads later (a `~/.ssh/config`).
pub fn temp_dir(_vcx: &VisualTestContext) -> std::path::PathBuf {
    temp_root()
}

// ## m3a-t01b-seams

/// How long the core runtime may take to stop before a test's app is dropped (moved from
/// `tests/shots.rs`, P20).
pub const TEARDOWN_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

/// The teardown deadlock (M2b T22 round 1, Task 24): the quit handler stops the core runtime
/// with a 200 ms budget while GPUI's test scheduler blocks on the quit futures, and a worker
/// that outlives the budget drops the event relay's sender, whose wake-up takes the scheduler's
/// locks in the other order. Stopping the runtime first, outside that block and with room to
/// finish, leaves no worker to race the teardown; the quit handler's own stop is then a no-op.
/// One body for both entry points (P20).
fn stop_core_runtime_in(cx: &mut App) {
    // ## m4b-t13-explorer (named exception): the library service's actor ends first (it runs
    // on the core runtime's blocking pool until the service is dropped).
    drop(hacivat_app::scripts::projection::take_service(cx));
    // ## m4b-t14-tabs (named exception): the script library service stops first, so the
    // runtime's stop never waits for its actor.
    if let Some(service) = hacivat_app::scripts::open::service(cx) {
        service.shutdown();
    }
    if let Some(m) = cx.try_global::<hacivat_app::connections::ConnectionsModel>() {
        m.core_runtime().shutdown(TEARDOWN_BUDGET);
    }
}

/// Stops the core runtime of a headless app (the shots) before it is dropped (P20).
pub fn stop_core_runtime(cx: &mut hacivat_ui_core::gpui_surface::HeadlessAppContext) {
    cx.update(stop_core_runtime_in);
    cx.run_until_parked();
}

/// Stops the core runtime of a `#[gpui::test]` app before it is dropped (P20): a test that
/// runs a FakeDriver session on the shell's runtime calls it last.
pub fn stop_core_runtime_test(cx: &mut TestAppContext) {
    cx.update(stop_core_runtime_in);
    cx.run_until_parked();
}

/// A console session of `profile` over a fresh `FakeDriver` of its engine, connected through
/// the real pipeline on the shell's core runtime (`hacivat_session::testing::fake_session`).
/// Returns the handle and the fake, whose logs the test reads.
pub fn test_session(
    vcx: &VisualTestContext,
    profile: hacivat_session::profile::Profile,
) -> (
    hacivat_session::session::SessionHandle,
    std::sync::Arc<hacivat_driver::fake::FakeDriver>,
) {
    let rt = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .core_runtime()
            .handle()
    });
    let fake = hacivat_driver::fake::FakeDriver::new(profile.engine);
    futures::executor::block_on(hacivat_session::testing::fake_session(rt, fake, profile))
}

/// Opens a console tab bound to `profile` in the focused pane, active, and registers a console
/// for it over `session`: a real `EditorView` with the `SqlLanguageService` (whose handle the
/// console keeps, `ConsoleState::service`), an empty `ConsoleResults` and the run UI attached
/// (`exec_ui::attach`), so Tasks 33 and 34 test the run UI and the status bar without Task 32's
/// console host (P12). Its ID. The session comes from `test_session`, which ignores the
/// production policy (a production profile's session is read-write there, as the plan's
/// `fake_session` is; the boot policy is tested by the session crate).
pub fn register_test_console(
    vcx: &VisualTestContext,
    profile: hacivat_proto::ProfileId,
    session: hacivat_session::session::SessionHandle,
) -> hacivat_app::console::ConsoleId {
    use hacivat_app::console::{ConsoleId, ConsoleState, Consoles};
    use hacivat_app::shell::TabKind;
    let ws = workspace(vcx);
    let id = in_window(vcx, |window, cx| {
        let tab = ws
            .update(cx, |ws, cx| ws.open_console_tab(Some(profile), window, cx))
            .expect("a console tab opens");
        let Some(TabKind::Console { n, .. }) = ws.read(cx).tab_kind(tab) else {
            panic!("the new tab is a console");
        };
        // The console keeps the service's concrete handle (Run's `doc_snapshot`, the console's
        // `set_sql_context`; fix round 1); the editor gets it as its `LanguageService`.
        let sql_service = hacivat_sql_editor::SqlLanguageService::new();
        let service: Rc<dyn hacivat_ui_editor::LanguageService> = sql_service.clone();
        // Test data, not a product label (the console host's label is Task 32's).
        let label: hacivat_ui::text::TextFn = Rc::new(|_: &App| gpui::SharedString::from("SQL"));
        let editor = cx.new(|cx| {
            hacivat_ui_editor::EditorView::new(
                hacivat_ui_editor::DocId(u64::from(tab.0)),
                "",
                hacivat_ui_editor::EditorConfig::default(),
                service,
                label,
                window,
                cx,
            )
        });
        let log = hacivat_exec::SessionLog::new();
        let results = cx.new(|_| hacivat_app::results::ConsoleResults::new(log.clone()));
        let id = Consoles::register(
            cx,
            ConsoleState {
                id: ConsoleId(0),
                tab,
                n,
                profile: Some(profile),
                client: hacivat_session::session::ClientId::DEFAULT,
                session: Some(session),
                editor: Some(editor.clone()),
                results: Some(results),
                sql: None,
                log,
                service: Some(sql_service),
            },
        );
        hacivat_app::exec_ui::attach(id, &editor, window, cx);
        id
    });
    vcx.run_until_parked();
    id
}

/// The text of console `console`'s editor.
pub fn editor_text(vcx: &VisualTestContext, console: hacivat_app::console::ConsoleId) -> String {
    vcx.cx.read(|cx| {
        let state = hacivat_app::console::Consoles::get(cx, console).expect("a registered console");
        let editor = state.editor.as_ref().expect("the console has an editor");
        editor.read(cx).snapshot().buffer.to_string()
    })
}

/// The drawn runs that spell `label` (P15): the one run with exactly that text, else the
/// consecutive runs whose texts join into it. On Linux and Windows a `PopupMenu` draws an item
/// as runs around its access-key letter; a test that finds a menu or button label by its drawn
/// text uses this. `None` when nothing spells it.
pub fn find_label_runs(frame: &[RenderedText], label: &str) -> Option<Vec<RenderedText>> {
    if let Some(r) = frame.iter().find(|r| r.text.as_ref() == label) {
        return Some(vec![r.clone()]);
    }
    for i in 0..frame.len() {
        let mut spelled = String::new();
        for (j, run) in frame.iter().enumerate().skip(i) {
            spelled.push_str(run.text.as_ref());
            if spelled == label {
                return Some(frame[i..=j].to_vec());
            }
            if !label.starts_with(spelled.as_str()) {
                break;
            }
        }
    }
    None
}

/// The element IDs of the labels the last frame drew (a label's registry path ends in
/// `#<id>`), in paint order.
pub fn rendered_markers(vcx: &VisualTestContext) -> Vec<String> {
    registry_frame(vcx)
        .into_iter()
        .filter_map(|r| r.path.rsplit_once('#').map(|(_, id)| id.to_string()))
        .collect()
}

// ## m3a-t32-console

/// `fake` answering the console's SQL-context probe as a PostgreSQL server does. Since M3a a
/// connect binds the focused console (Task 32), whose run UI probes the context (Task 33): on a
/// read-write session as a statement, on a read-only (production) one as a typed query inside
/// the read-only guard, which tracks the transaction it opens and whose canary
/// (`txid_current_if_assigned()`) finds no transaction ID.
/// A fake that should connect a profile answers both, like a server.
pub fn answers_probe(fake: hacivat_driver::fake::FakeDriver) -> hacivat_driver::fake::FakeDriver {
    answers_probe_with(fake, Vec::new())
}

/// [`answers_probe`], with `extra` typed queries scripted after the probe's.
pub fn answers_probe_with(
    fake: hacivat_driver::fake::FakeDriver,
    extra: Vec<hacivat_driver::fake::FakeQuery>,
) -> hacivat_driver::fake::FakeDriver {
    use hacivat_driver::fake::{FakeExec, FakeQuery, FakeResultSet, FakeRows};
    let answer = |prefix: &'static str, value: Option<&str>| FakeExec {
        prefix,
        result: Ok(hacivat_driver::ExecSummary {
            rows: vec![vec![value.map(str::to_string)]],
            row_count: 1,
            ..hacivat_driver::ExecSummary::default()
        }),
        delay: std::time::Duration::ZERO,
        tx_after: None,
        panics: false,
    };
    let exec = (0..32)
        .flat_map(|_| {
            [
                answer("SHOW standard_conforming_strings", Some("on")),
                answer("SELECT pg_catalog.txid_current_if_assigned()", None),
            ]
        })
        .collect();
    let queries: Vec<FakeQuery> = (0..32)
        .map(|_| FakeQuery {
            prefix: "SHOW standard_conforming_strings",
            sets: vec![FakeResultSet {
                columns: vec![(
                    "standard_conforming_strings",
                    hacivat_values::LogicalType::Text {
                        max_chars: None,
                        fixed: false,
                    },
                )],
                rows: FakeRows::Literal(vec![vec![hacivat_values::Value::Text("on".into())]]),
            }],
            ..Default::default()
        })
        .collect();
    // The guard reads the transaction state it opened (`BEGIN … READ ONLY`).
    fake.tracks_transactions()
        .exec(exec)
        .queries(queries.into_iter().chain(extra).collect())
}

// ## m3c-t41-chrome (fix round 1, m8)

/// As [`register_test_console`], but the console's tab is opened and the Settings tab shown
/// again in the same update, so the console is attached (its results take the display of the
/// moment) while its host has not drawn a frame yet.
pub fn register_test_console_unseen(
    vcx: &VisualTestContext,
    profile: hacivat_proto::ProfileId,
    session: hacivat_session::session::SessionHandle,
) -> hacivat_app::console::ConsoleId {
    use hacivat_app::console::{ConsoleId, ConsoleState, Consoles};
    use hacivat_app::shell::TabKind;
    let ws = workspace(vcx);
    let id = in_window(vcx, |window, cx| {
        let tab = ws
            .update(cx, |ws, cx| ws.open_console_tab(Some(profile), window, cx))
            .expect("a console tab opens");
        let Some(TabKind::Console { n, .. }) = ws.read(cx).tab_kind(tab) else {
            panic!("the new tab is a console");
        };
        let sql_service = hacivat_sql_editor::SqlLanguageService::new();
        let service: Rc<dyn hacivat_ui_editor::LanguageService> = sql_service.clone();
        // Test data, not a product label.
        let label: hacivat_ui::text::TextFn = Rc::new(|_: &App| gpui::SharedString::from("SQL"));
        let editor = cx.new(|cx| {
            hacivat_ui_editor::EditorView::new(
                hacivat_ui_editor::DocId(u64::from(tab.0)),
                "",
                hacivat_ui_editor::EditorConfig::default(),
                service,
                label,
                window,
                cx,
            )
        });
        let log = hacivat_exec::SessionLog::new();
        let results = cx.new(|_| hacivat_app::results::ConsoleResults::new(log.clone()));
        let id = Consoles::register(
            cx,
            ConsoleState {
                id: ConsoleId(0),
                tab,
                n,
                profile: Some(profile),
                client: hacivat_session::session::ClientId::DEFAULT,
                session: Some(session),
                editor: Some(editor.clone()),
                results: Some(results),
                sql: None,
                log,
                service: Some(sql_service),
            },
        );
        hacivat_app::exec_ui::attach(id, &editor, window, cx);
        ws.update(cx, |ws, cx| ws.open_registered_tab("settings", window, cx));
        id
    });
    vcx.run_until_parked();
    id
}

// ## m4-t14-explorer
/// Catalog snapshots for the explorer tests (`hacivat-meta`'s `fixture` is behind its
/// `test-support` feature, which this crate's tests do not enable): namespaces built through
/// the model's public API, published as data (Task 1a's `CatalogSnapshot` fields).
pub mod catalogs {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use hacivat_meta::name::{DialectId, FoldRule, IdentCtx, NameClass};
    use hacivat_meta::namespace::{NsMeta, Subtree};
    use hacivat_meta::props::{ColumnProps, GenericProps, Props, TableProps};
    use hacivat_meta::snapshot::ContainerKey;
    use hacivat_meta::{
        CatalogSnapshot, Level, LoadState, NamespaceSnapshot, NsKey, Obj, ObjFlags, ObjectKind,
        ServerFacts, ServerId,
    };
    use hacivat_proto::DbmsKind;

    fn dialect(d: DbmsKind) -> DialectId {
        match d {
            DbmsKind::MySql => DialectId::MySql,
            DbmsKind::MariaDb => DialectId::MariaDb,
            DbmsKind::Sqlite => DialectId::Sqlite,
            _ => DialectId::Postgres,
        }
    }

    /// Table `name` (server id `oid`) with `columns` `(name, type)`, ordinals from 1.
    pub fn table(name: &str, oid: Option<u32>, columns: &[(&str, &str)]) -> Subtree {
        let mut root = Obj::new(ObjectKind::Table, name)
            .with_props(Props::Table(Arc::new(TableProps::default())));
        if let Some(oid) = oid {
            root = root.with_server_id(ServerId::Oid(oid));
        }
        let mut t = Subtree::with_capacity(root, columns.len() + 1);
        for (i, (c, ty)) in columns.iter().enumerate() {
            t.add(
                t.root(),
                Obj::new(ObjectKind::Column, *c).with_props(Props::Column(Arc::new(ColumnProps {
                    ordinal: i as u32 + 1,
                    raw_type: Arc::from(*ty),
                    nullable: true,
                    ..Default::default()
                }))),
            );
        }
        t
    }

    /// A leaf object of `kind`.
    pub fn leaf(kind: ObjectKind, name: &str) -> Subtree {
        Subtree::new(Obj::new(kind, name))
    }

    /// An object of a kind this build does not know, with the server's raw kind text.
    pub fn unknown(name: &str, raw_kind: &str) -> Subtree {
        Subtree::new(
            Obj::new(ObjectKind::Unknown, name).with_props(Props::Generic(Arc::new(
                GenericProps {
                    raw_kind: Some(Arc::from(raw_kind)),
                    ..Default::default()
                },
            ))),
        )
    }

    /// Schema namespace `path` of `dbms` read at `Structure`, holding `objects`; `system` marks
    /// a built-in schema.
    pub fn schema(
        dbms: DbmsKind,
        path: &[&str],
        system: bool,
        objects: Vec<Subtree>,
    ) -> Arc<NamespaceSnapshot> {
        schema_at(dbms, path, system, Level::Structure, objects)
    }

    /// [`schema`] read at `level`.
    pub fn schema_at(
        dbms: DbmsKind,
        path: &[&str],
        system: bool,
        level: Level,
        objects: Vec<Subtree>,
    ) -> Arc<NamespaceSnapshot> {
        let name = path.last().copied().unwrap_or_default();
        let mut root = Obj::new(ObjectKind::Schema, name);
        if system {
            root = root.add_flags(ObjFlags::SYSTEM);
        }
        let mut tree = Subtree::new(root);
        for o in objects {
            let r = tree.root();
            tree.graft_under(r, o);
        }
        let d = dialect(dbms);
        let fold =
            FoldRule::for_names(d, &IdentCtx::new(d), NameClass::Table).unwrap_or(FoldRule::Exact);
        let meta = NsMeta {
            level,
            ..NsMeta::default()
        };
        Arc::new(
            NamespaceSnapshot::build(NsKey::schema(path.iter().copied()), dbms, fold, meta, tree)
                .expect("a valid test namespace"),
        )
    }

    /// Generation `generation` of a `dbms` catalog with `namespaces` and namespace `states`.
    pub fn catalog_gen(
        dbms: DbmsKind,
        generation: u64,
        namespaces: Vec<Arc<NamespaceSnapshot>>,
        states: Vec<(NsKey, LoadState)>,
    ) -> Arc<CatalogSnapshot> {
        let ns: BTreeMap<NsKey, Arc<NamespaceSnapshot>> = namespaces
            .into_iter()
            .map(|n| (n.key().clone(), n))
            .collect();
        let states: BTreeMap<ContainerKey, LoadState> = states
            .into_iter()
            .map(|(k, s)| (ContainerKey::Namespace(k), s))
            .collect();
        // T9's snapshot keeps lazy indexes of its own: start from an empty one and set the
        // data fields (none of the indexes is built before they are set).
        let mut snapshot = CatalogSnapshot::empty(Arc::new(ServerFacts::new(
            dbms,
            IdentCtx::new(dialect(dbms)),
        )));
        snapshot.generation = generation;
        snapshot.namespaces = Arc::new(ns);
        snapshot.states = Arc::new(states);
        Arc::new(snapshot)
    }

    /// Generation 1 of a `dbms` catalog with `namespaces`.
    pub fn catalog(
        dbms: DbmsKind,
        namespaces: Vec<Arc<NamespaceSnapshot>>,
    ) -> Arc<CatalogSnapshot> {
        catalog_gen(dbms, 1, namespaces, Vec::new())
    }

    /// One PostgreSQL schema `db.schema` with `tables` tables of `columns` columns each
    /// (`t00000`…, columns `c00`…), the explorer perf scale.
    pub fn wide_pg_schema(
        db: &str,
        schema_name: &str,
        tables: usize,
        columns: usize,
    ) -> Arc<NamespaceSnapshot> {
        let mut root = Subtree::with_capacity(
            Obj::new(ObjectKind::Schema, schema_name),
            tables * (columns + 1) + 1,
        );
        for t in 0..tables {
            let name = format!("t{t:05}");
            let tid = root.add(
                root.root(),
                Obj::new(ObjectKind::Table, name.as_str())
                    .with_server_id(ServerId::Oid(16_384 + t as u32))
                    .with_props(Props::Table(Arc::new(TableProps::default()))),
            );
            for c in 0..columns {
                root.add(
                    tid,
                    Obj::new(ObjectKind::Column, format!("c{c:02}").as_str()).with_props(
                        Props::Column(Arc::new(ColumnProps {
                            ordinal: c as u32 + 1,
                            raw_type: Arc::from("integer"),
                            nullable: true,
                            ..Default::default()
                        })),
                    ),
                );
            }
        }
        let meta = NsMeta {
            level: Level::Structure,
            ..NsMeta::default()
        };
        Arc::new(
            NamespaceSnapshot::build(
                NsKey::schema([db, schema_name]),
                DbmsKind::Postgres,
                FoldRule::Exact,
                meta,
                root,
            )
            .expect("a valid perf namespace"),
        )
    }
}

// ## m4-t24-live
/// The live explorer's test doubles (Task 24): a `CatalogSource` over the engine with Task 15's
/// fakes (no server, no keyring), cached namespaces, and a thread probe.
pub mod live {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::ThreadId;
    use std::time::Duration;

    use futures::future::BoxFuture;
    use hacivat_app::explorer::live::CatalogSource;
    use hacivat_introspect::engine::{
        Engine, EngineConfig, EngineLimits, Filters, LevelPolicy, MetaSource,
    };
    use hacivat_introspect::hub::{CacheMode, HubError, ProfileCatalog};
    use hacivat_introspect::scope::{CurrentCtx, parse_scope};
    use hacivat_introspect::testing::fake::{FakeIntrospector, FakeMetaSource, FakeObject};
    // ## m4-t24-live (fix round 2): the reporting wrapper's seam types.
    use hacivat_introspect::engine::Phase;
    use hacivat_introspect::filter::CompiledFilter;
    use hacivat_introspect::freshness::NsCheck;
    use hacivat_introspect::introspector::{
        FacetRows, IntroCaps, IntroError, Introspector, ServerIdentity, Staleness, report_progress,
    };
    use hacivat_introspect::pack::Mode;
    use hacivat_introspect::scope::NsInfo;
    use hacivat_meta::merge::NamespaceResult;
    use hacivat_meta::name::{DialectId, FoldRule, IdentCtx, NameClass};
    use hacivat_meta::namespace::{NsMeta, Subtree};
    use hacivat_meta::persist::{CacheStore, Encryption, RowKey, WriterId};
    use hacivat_meta::props::FacetKind;
    use hacivat_meta::props::{ColumnProps, Props, TableProps};
    use hacivat_meta::{
        Catalog, Level, Name, NamespaceSnapshot, NsKey, Obj, ObjectKind, ServerFacts, ServerId,
    };
    use hacivat_meta::{ObjectKey, StateMark};
    use hacivat_proto::{DbmsKind, ProfileId};
    use hacivat_session::meta::{MetaConn, MetaError};
    use hacivat_session::profile::Profile;
    use tokio_util::sync::CancellationToken;

    /// 2025-11-17 14:05 UTC, the cached namespaces' read time.
    pub const CACHED_AT_MS: i64 = 1_763_388_300_000;

    fn dialect(d: DbmsKind) -> DialectId {
        match d {
            DbmsKind::MySql => DialectId::MySql,
            DbmsKind::MariaDb => DialectId::MariaDb,
            DbmsKind::Sqlite => DialectId::Sqlite,
            _ => DialectId::Postgres,
        }
    }

    /// Schema `path` of `dbms` read at `Structure` on [`CACHED_AT_MS`], with tables `tables`
    /// (one column `id` each, OIDs from 20,000 on PostgreSQL, as `fake_tables` gives them).
    pub fn cached_schema(dbms: DbmsKind, path: &[&str], tables: &[&str]) -> NamespaceSnapshot {
        let name = path.last().copied().unwrap_or_default();
        let mut t = Subtree::new(Obj::new(ObjectKind::Schema, name));
        for (i, table) in tables.iter().enumerate() {
            let mut obj = Obj::new(ObjectKind::Table, *table)
                .with_props(Props::Table(Arc::new(TableProps::default())));
            if dbms == DbmsKind::Postgres {
                obj = obj.with_server_id(ServerId::Oid(20_000 + i as u32));
            }
            let id = t.add(t.root(), obj);
            t.add(
                id,
                Obj::new(ObjectKind::Column, "id").with_props(Props::Column(Arc::new(
                    ColumnProps {
                        ordinal: 1,
                        raw_type: Arc::from("integer"),
                        nullable: false,
                        ..Default::default()
                    },
                ))),
            );
        }
        let d = dialect(dbms);
        let fold =
            FoldRule::for_names(d, &IdentCtx::new(d), NameClass::Table).unwrap_or(FoldRule::Exact);
        let meta = NsMeta {
            level: Level::Structure,
            loaded_at_ms: CACHED_AT_MS,
            ..NsMeta::default()
        };
        NamespaceSnapshot::build(NsKey::schema(path.iter().copied()), dbms, fold, meta, t)
            .expect("a valid cached namespace")
    }

    /// Writes `namespaces` into the cache file at `path` (`key`: encrypted with it).
    pub fn write_cache(path: &Path, key: Option<[u8; 32]>, namespaces: &[NamespaceSnapshot]) {
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("the cache folder");
        let encryption = match key {
            Some(k) => Encryption::Row(RowKey::from_bytes(&k)),
            None => Encryption::None,
        };
        let mut store = CacheStore::open(path, encryption, WriterId(1))
            .expect("a cache store")
            .store;
        for ns in namespaces {
            store.save_namespace(ns).expect("saved");
        }
    }

    /// Tables `names` of the fake server (column `id`, OIDs from 20,000).
    pub fn fake_tables(names: &[&str]) -> Vec<FakeObject> {
        names
            .iter()
            .enumerate()
            .map(|(i, n)| FakeObject::table(n, &["id"]).with_oid(20_000 + i as u32))
            .collect()
    }

    /// A metadata source that records the threads it is called on.
    pub struct Probe {
        pub inner: Arc<FakeMetaSource>,
        pub threads: Arc<Mutex<Vec<ThreadId>>>,
    }

    impl MetaSource for Probe {
        fn acquire<'a>(
            &'a self,
            database: Option<Name>,
            cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<MetaConn, MetaError>> {
            self.threads
                .lock()
                .unwrap()
                .push(std::thread::current().id());
            self.inner.acquire(database, cancel)
        }
        fn user_in_transaction(&self) -> bool {
            self.inner.user_in_transaction()
        }
        fn released(&self) {
            self.inner.released();
        }
    }

    /// What a pass reports through the progress sink: its phase, done and the total.
    pub type Report = Arc<Mutex<Option<(Phase, u64, Option<u64>)>>>;

    /// The fake introspector, reporting a phase and counts through the engine's progress sink
    /// (`report_progress`, R-W3-12) before each pass, as the real introspectors do.
    pub struct Reporting {
        pub inner: FakeIntrospector,
        pub report: Report,
    }

    impl Introspector for Reporting {
        fn list_namespaces<'a>(
            &'a self,
            c: &'a mut MetaConn,
        ) -> BoxFuture<'a, Result<Vec<NsInfo>, IntroError>> {
            self.inner.list_namespaces(c)
        }

        fn introspect<'a>(
            &'a self,
            c: &'a mut MetaConn,
            ns: &'a NsKey,
            mode: Mode,
            level: Level,
            filter: &'a CompiledFilter,
            prev: Option<&'a NamespaceSnapshot>,
            cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<NamespaceResult, IntroError>> {
            let report = *self.report.lock().unwrap();
            let pass = self
                .inner
                .introspect(c, ns, mode, level, filter, prev, cancel);
            // Reported while the pass runs (inside the engine's sink scope), as a real pass does.
            Box::pin(async move {
                if let Some((phase, done, total)) = report {
                    report_progress(phase, done, total);
                }
                pass.await
            })
        }

        fn fragment<'a>(
            &'a self,
            c: &'a mut MetaConn,
            ns: &'a NsKey,
            keys: &'a [ObjectKey],
            level: Level,
            filter: &'a CompiledFilter,
            cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<NamespaceResult, IntroError>> {
            self.inner.fragment(c, ns, keys, level, filter, cancel)
        }

        fn stamps<'a>(
            &'a self,
            c: &'a mut MetaConn,
            keys: &'a [ObjectKey],
        ) -> BoxFuture<'a, Result<Vec<Option<StateMark>>, IntroError>> {
            self.inner.stamps(c, keys)
        }

        fn facet<'a>(
            &'a self,
            c: &'a mut MetaConn,
            ns: &'a NsKey,
            keys: &'a [ObjectKey],
            kind: FacetKind,
        ) -> BoxFuture<'a, Result<FacetRows, IntroError>> {
            self.inner.facet(c, ns, keys, kind)
        }

        fn check_state<'a>(
            &'a self,
            c: &'a mut MetaConn,
            keys: &'a [ObjectKey],
        ) -> BoxFuture<'a, Result<Vec<Staleness>, IntroError>> {
            self.inner.check_state(c, keys)
        }

        fn check_namespace<'a>(
            &'a self,
            c: &'a mut MetaConn,
            ns: &'a NsKey,
            snap: &'a NamespaceSnapshot,
        ) -> BoxFuture<'a, Result<NsCheck, IntroError>> {
            self.inner.check_namespace(c, ns, snap)
        }

        fn capabilities(&self) -> IntroCaps {
            self.inner.capabilities()
        }

        fn identity<'a>(
            &'a self,
            c: &'a mut MetaConn,
        ) -> BoxFuture<'a, Result<ServerIdentity, IntroError>> {
            self.inner.identity(c)
        }

        fn server_facts<'a>(
            &'a self,
            c: &'a mut MetaConn,
        ) -> BoxFuture<'a, Result<Option<ServerFacts>, IntroError>> {
            self.inner.server_facts(c)
        }
    }

    /// A `CatalogSource` over the engine with the fakes: one engine per profile, cached in a
    /// plaintext store under `dir`.
    pub struct FakeSource {
        pub rt: tokio::runtime::Handle,
        pub intro: FakeIntrospector,
        pub meta: Arc<FakeMetaSource>,
        pub dir: PathBuf,
        /// The schema the engine takes as current (what the user's session would report).
        pub current_schema: Option<String>,
        /// The threads `ensure`, `has_cache` and every metadata connection ran on.
        pub threads: Arc<Mutex<Vec<ThreadId>>>,
        pub ensures: AtomicU64,
        made: Mutex<HashMap<ProfileId, ProfileCatalog>>,
        // ## m4-t24-live (fix round 1)
        /// What the source did, in order: `ensure sensitive=<bool>`, `shutdown watched=<bool>`
        /// (whether [`FakeSource::watch`] existed when the store was closed).
        pub log: Mutex<Vec<String>>,
        /// What every pass reports through the engine's progress sink (R-W3-12) before it
        /// reads, when set.
        pub report: Report,
        /// A file whose presence `shutdown` records.
        pub watch: Mutex<Option<PathBuf>>,
    }

    impl FakeSource {
        pub fn new(rt: tokio::runtime::Handle, intro: FakeIntrospector, dir: PathBuf) -> Self {
            let meta = FakeMetaSource::new(intro.dbms);
            intro.link_meta(meta.clone());
            FakeSource {
                rt,
                intro,
                meta,
                dir,
                current_schema: Some("public".to_string()),
                threads: Arc::default(),
                ensures: AtomicU64::new(0),
                made: Mutex::new(HashMap::new()),
                log: Mutex::new(Vec::new()),
                report: Arc::default(),
                watch: Mutex::new(None),
            }
        }

        /// The cache file of `profile`.
        pub fn cache_path(&self, profile: ProfileId) -> PathBuf {
            self.dir.join(format!("{}.sqlite", profile.0))
        }

        /// The catalog made for `profile`, if any.
        pub fn made(&self, profile: ProfileId) -> Option<ProfileCatalog> {
            self.made.lock().unwrap().get(&profile).cloned()
        }

        fn note(&self) {
            self.threads
                .lock()
                .unwrap()
                .push(std::thread::current().id());
        }
    }

    impl CatalogSource for FakeSource {
        fn ensure(&self, profile: Arc<Profile>) -> BoxFuture<'_, Result<ProfileCatalog, HubError>> {
            Box::pin(async move {
                self.note();
                self.ensures.fetch_add(1, Ordering::SeqCst);
                self.log
                    .lock()
                    .unwrap()
                    .push(format!("ensure sensitive={}", profile.catalog_sensitive()));
                if let Some(pc) = self.made(profile.id) {
                    return Ok(pc);
                }
                let path = self.cache_path(profile.id);
                let opened = self
                    .rt
                    .spawn_blocking(move || {
                        std::fs::create_dir_all(path.parent().expect("a folder")).ok();
                        CacheStore::open(&path, Encryption::None, WriterId(2)).ok()
                    })
                    .await
                    .ok()
                    .flatten();
                let cache = opened.map(|o| Arc::new(Mutex::new(o.store)));
                let d = dialect(profile.engine);
                // As the hub does (T17 review I-2): a MySQL-family placeholder knows no
                // `lower_case_table_names` until the scope refresh reads the real facts.
                let mut ident = IdentCtx::new(d);
                if matches!(d, DialectId::MySql | DialectId::MariaDb) {
                    ident.lower_case_table_names = u8::MAX;
                }
                let catalog = Arc::new(Catalog::new(Arc::new(ServerFacts::new(
                    profile.engine,
                    ident,
                ))));
                let publisher = catalog.publisher().ok_or(HubError::Shutdown)?;
                let scope = parse_scope(if d == DialectId::Postgres { "@:*" } else { "*" }, d)
                    .expect("the scope parses");
                let database = profile.database.as_deref().map(Name::from);
                let current = CurrentCtx {
                    database: database.clone(),
                    schema: match profile.engine {
                        DbmsKind::Postgres => self.current_schema.as_deref().map(Name::from),
                        DbmsKind::Sqlite => Some(Name::from("main")),
                        _ => database,
                    },
                    ident: None,
                };
                let handle = Engine::start(EngineConfig {
                    profile: profile.id,
                    dbms: profile.engine,
                    meta: Arc::new(Probe {
                        inner: self.meta.clone(),
                        threads: self.threads.clone(),
                    }),
                    introspector: Arc::new(Reporting {
                        inner: self.intro.clone(),
                        report: self.report.clone(),
                    }),
                    catalog: catalog.clone(),
                    catalog_publisher: publisher,
                    cache,
                    levels: LevelPolicy::default(),
                    scope,
                    current,
                    filters: Filters::default(),
                    validate_every: None,
                    limits: EngineLimits {
                        save_debounce: Duration::from_millis(10),
                        bulk_window: Duration::from_millis(10),
                        fragment_window: Duration::from_millis(5),
                        busy_retry: Duration::from_millis(10),
                        ..EngineLimits::default()
                    },
                    runtime: self.rt.clone(),
                });
                let _ = handle.ready().await;
                let pc = ProfileCatalog {
                    catalog,
                    handle,
                    cache: CacheMode::Persistent {
                        encrypted: false,
                        rebuilt: None,
                    },
                };
                self.made.lock().unwrap().insert(profile.id, pc.clone());
                Ok(pc)
            })
        }

        fn shutdown(&self, profile: ProfileId) -> BoxFuture<'_, ()> {
            Box::pin(async move {
                self.note();
                let watched = self
                    .watch
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|p| p.exists());
                self.log
                    .lock()
                    .unwrap()
                    .push(format!("shutdown watched={watched}"));
                let gone = self.made.lock().unwrap().remove(&profile);
                if let Some(pc) = gone {
                    pc.handle.shutdown();
                    pc.handle.closed().await;
                }
            })
        }

        fn has_cache(&self, profile: ProfileId) -> bool {
            self.note();
            self.cache_path(profile).exists()
        }
    }

    // ## m5-t38b-catalog-on-connect
    /// A catalog source with no engine behind it: every profile opens an empty in-memory
    /// catalog whose handle is detached (`IntroHandle::detached`, the engine's test double), so
    /// a connect's on-connect reads nothing and opens no metadata connection. It says the cache
    /// is persistent (never written), so opening it toasts nothing; its catalog stays at
    /// generation 0, so a bound console shows "Loading catalog…" as before R-M5-102.
    pub struct NoMetadata;

    impl CatalogSource for NoMetadata {
        fn ensure(&self, profile: Arc<Profile>) -> BoxFuture<'_, Result<ProfileCatalog, HubError>> {
            let d = dialect(profile.engine);
            let catalog = Arc::new(Catalog::new(Arc::new(ServerFacts::new(
                profile.engine,
                IdentCtx::new(d),
            ))));
            let pc = ProfileCatalog {
                catalog: catalog.clone(),
                handle: hacivat_introspect::engine::IntroHandle::detached(catalog),
                // ## m5-t38b-fr1: the mode that toasts nothing (`live::opened`), as Task 15's
                // `FakeSource` answers. `MemoryOnly(CacheUnavailable)` would push
                // `model-cache-disabled-by-policy` at every connect of an opted-out test.
                cache: CacheMode::Persistent {
                    encrypted: false,
                    rebuilt: None,
                },
            };
            Box::pin(async move { Ok(pc) })
        }

        fn shutdown(&self, _: ProfileId) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }

        fn has_cache(&self, _: ProfileId) -> bool {
            false
        }
    }
}

// ## m5-t38b-catalog-on-connect
/// Opts the shell's explorer out of metadata introspection (ruling R-M5-102: a connect now
/// starts the catalog engine, which opens its own metadata connection through the fake
/// drivers). The catalog host's test seam (`explorer::live::set_source`) gets
/// [`live::NoMetadata`], so the drivers' scripted answers, connection counts and requests are
/// the user's sessions' alone. For the tests about the user's connections and runs (M2, M3,
/// the M4b script tabs), never for the catalog's own tests.
pub fn without_metadata(vcx: &VisualTestContext) {
    let source: std::sync::Arc<dyn hacivat_app::explorer::live::CatalogSource> =
        std::sync::Arc::new(live::NoMetadata);
    vcx.cx
        .update(|cx| hacivat_app::explorer::live::set_source(source, cx));
}

// ## m4b-t14-tabs
/// One route of [`shell_with_routes`]: (engine, host, fake).
pub type Route = (
    hacivat_proto::DbmsKind,
    &'static str,
    hacivat_driver::fake::FakeDriver,
);
/// The routed fakes, in route order.
pub type RoutedFakes = Vec<std::sync::Arc<hacivat_driver::fake::FakeDriver>>;
/// The fakes of one engine, by host.
type RoutedHosts = Vec<(
    &'static str,
    std::sync::Arc<hacivat_driver::fake::FakeDriver>,
)>;

/// A connections shell whose drivers send each connect to the `FakeDriver` of its target host
/// (one fake per connection, so a test can tell which connection a statement reached). Every
/// router dials itself (no socket, no DNS: hosts are IP literals). `routes` are (engine, host,
/// fake); the fakes come back in that order. Engines without a route get a plain fake.
pub fn shell_with_routes(
    cx: &mut TestAppContext,
    lang: &str,
    routes: Vec<Route>,
) -> (&'static mut VisualTestContext, RoutedFakes) {
    shell_with_routes_prepared(cx, lang, routes, |_| {})
}

/// [`shell_with_routes`]; `prepare` runs on the local paths before boot.
pub fn shell_with_routes_prepared(
    cx: &mut TestAppContext,
    lang: &str,
    routes: Vec<Route>,
    prepare: impl FnOnce(&LocalPaths),
) -> (&'static mut VisualTestContext, RoutedFakes) {
    routed_shell(cx, temp_root(), lang, routes, prepare)
}

/// [`shell_with_routes`] over `root` (a second launch over the first one's files).
pub fn shell_with_routes_at(
    cx: &mut TestAppContext,
    root: &Path,
    lang: &str,
    routes: Vec<Route>,
) -> (&'static mut VisualTestContext, RoutedFakes) {
    routed_shell(cx, root.to_path_buf(), lang, routes, |_| {})
}

fn routed_shell(
    cx: &mut TestAppContext,
    path: std::path::PathBuf,
    lang: &str,
    routes: Vec<Route>,
    prepare: impl FnOnce(&LocalPaths),
) -> (&'static mut VisualTestContext, RoutedFakes) {
    use hacivat_driver::fake::FakeDriver;
    use hacivat_driver::{Driver as _, DriverRegistry};
    use hacivat_proto::DbmsKind;

    /// Routes a connect by its target host.
    struct Routed {
        descriptor: hacivat_driver::DriverDescriptor,
        hosts: RoutedHosts,
    }

    impl hacivat_driver::Driver for Routed {
        fn descriptor(&self) -> &hacivat_driver::DriverDescriptor {
            &self.descriptor
        }
        fn connect(
            &self,
            req: hacivat_driver::DriverConnect,
        ) -> futures::future::BoxFuture<
            'static,
            Result<Box<dyn hacivat_driver::RawConn>, hacivat_driver::RawError>,
        > {
            let host = match &req.endpoint {
                hacivat_driver::Endpoint::Network { tls_host, .. } => tls_host.clone(),
                hacivat_driver::Endpoint::File { path, .. } => path.display().to_string(),
            };
            let fake = self
                .hosts
                .iter()
                .find(|(h, _)| host.contains(h))
                .map(|(_, f)| f.clone())
                .unwrap_or_else(|| panic!("no fake routes the host {host}"));
            hacivat_driver::Driver::connect(fake.as_ref(), req)
        }
    }

    let paths = LocalPaths::under(&path);
    paths.ensure_dirs().expect("test dirs");
    prepare(&paths);
    let mut fakes = Vec::new();
    let mut by_kind: Vec<(DbmsKind, RoutedHosts)> = Vec::new();
    for (kind, host, fake) in routes {
        let fake = std::sync::Arc::new(fake);
        fakes.push(fake.clone());
        match by_kind.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, hosts)) => hosts.push((host, fake)),
            None => by_kind.push((kind, vec![(host, fake)])),
        }
    }
    let mut drivers = DriverRegistry::new();
    for kind in [
        DbmsKind::Postgres,
        DbmsKind::MySql,
        DbmsKind::MariaDb,
        DbmsKind::Sqlite,
    ] {
        match by_kind.iter().find(|(k, _)| *k == kind) {
            Some((_, hosts)) if !hosts.is_empty() => {
                let mut descriptor = hosts[0].1.descriptor().clone();
                descriptor.caps.stream_injection = false;
                drivers.register(std::sync::Arc::new(Routed {
                    descriptor,
                    hosts: hosts.clone(),
                }));
            }
            _ => drivers.register(std::sync::Arc::new(FakeDriver::new(kind))),
        }
    }
    let mut boot = hacivat_app::connections::ConnectionsBoot::for_tests(&paths, drivers);
    let backend: std::sync::Arc<dyn hacivat_secrets::SecretBackend> =
        std::sync::Arc::new(hacivat_secrets::MemoryBackend::new());
    boot.secrets = std::sync::Arc::new(hacivat_secrets::SecretStore::new(Some(backend.clone())));
    let mut outcome = hacivat_settings::load(&paths.settings_toml());
    outcome.settings.ui.language = LanguagePref::Tag(lang.to_string());
    let mut startup = Startup::new(paths, outcome, OsLocale::default());
    startup.connections = Some(boot);
    let window = cx.update(|cx| {
        cx.set_global(TestSecretBackend(backend));
        cx.set_global(TextRegistry {
            enabled: true,
            frame: Vec::new(),
        });
        start(cx, startup, None).expect("open the workspace").into()
    });
    cx.executor().allow_parking();
    (finish(cx, window), fakes)
}
// ## m4b-t14-tabs

// ## m5-t00a-helpers (PF-5; m4b-ci-fix-2's lesson, made binding by the M5 keymap rules): a test
// presses a command's chord as the active keymap binds it, never a literal `cmd-` or `ctrl-`.
/// `key` with this platform's secondary modifier, as `simulate_keystrokes` takes it: `cmd-…`
/// on macOS, `ctrl-…` on Linux and Windows. For a command's chord prefer [`press_command`],
/// which reads the active keymap.
pub fn secondary(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("cmd-{key}")
    } else {
        format!("ctrl-{key}")
    }
}

/// Presses the active keymap's Workspace chord of `command` ([`chord_of`]) and lets it land.
/// Panics where this platform binds `command` to no Workspace chord.
#[track_caller]
pub fn press_command(vcx: &mut VisualTestContext, command: &str) {
    let chord = chord_of(vcx, command).unwrap_or_else(|| panic!("{command} has a chord here"));
    vcx.simulate_keystrokes(&chord);
    vcx.run_until_parked();
}

/// Asks to quit the way this platform's keyboard does: the keymap's quit chord (⌘Q on macOS,
/// Ctrl+Q on Linux). Windows binds none (Alt+F4 is the system's and goes through the window's
/// close), so there File > Exit runs `app.quit`, which a modal layer lets through too (P47).
#[track_caller]
pub fn press_quit(vcx: &mut VisualTestContext) {
    match chord_of(vcx, "app.quit") {
        Some(chord) => vcx.simulate_keystrokes(&chord),
        None => assert!(run(vcx, "app.quit"), "app.quit ran"),
    }
    vcx.run_until_parked();
}
