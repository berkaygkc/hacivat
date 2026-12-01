//! M3c Task 33: the editor find bar (UI-EDIT-22 without replace; R-M3-10; D-074; design/m3b-safe
//! surface 16). The matcher is built in the app over the original text (Turkish-tolerant classes
//! `[iIİı]` and accents; exact mode never folds a Turkish letter; whole words by SQL word
//! boundaries); the bar opens on ⌘F / Ctrl+F seeded from the selection, finds as you type from
//! where find started, steps with Enter / Shift+Enter, searches nothing for an invalid pattern,
//! cycles its controls with Tab, remembers Turkish-tolerant, and Escape returns the caret.
//!
//! Consoles are Task 1b's `register_test_console` (a real editor over a FakeDriver session).
//! Every wait is on a condition (`run_until_parked`, `wait_until`).

mod support;

use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};
use hacivat_app::console::find_bar::{self, FindOpts, RegexMatcher, build_matcher};
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_settings::FindTolerancePref;
use hacivat_ui_editor::{EditorView, FindMatcher};
use support::*;

// ---- the matcher ----------------------------------------------------------------------------

fn matcher(q: &str, o: FindOpts) -> RegexMatcher {
    build_matcher(q, o)
        .expect("the pattern compiles")
        .expect("a query")
}

fn tolerant() -> FindOpts {
    FindOpts {
        tolerant: true,
        ..FindOpts::default()
    }
}

fn exact() -> FindOpts {
    FindOpts::default()
}

fn words() -> FindOpts {
    FindOpts {
        words: true,
        ..FindOpts::default()
    }
}

/// Every match of `m` in `hay`, as text.
fn all<'a>(m: &RegexMatcher, hay: &'a str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(r) = m.find(hay, at) {
        at = r.end;
        out.push(&hay[r]);
    }
    out
}

#[test]
fn turkish_tolerant_matches_dotted_and_dotless_i() {
    let m = matcher("istanbul", tolerant());
    assert!(m.find("İSTANBUL", 0).is_some());
    assert!(m.find("ıstanbul", 0).is_some());
    assert!(m.find("Istanbul", 0).is_some());
    // A decomposed dotted capital (I + U+0307) is found whole.
    assert_eq!(all(&m, "I\u{307}stanbul'da"), ["I\u{307}stanbul"]);
    // The query's own dotted capital finds every i too.
    let m = matcher("İzmir", tolerant());
    assert_eq!(
        all(&m, "izmir IZMIR ızmır İzmir"),
        ["izmir", "IZMIR", "ızmır", "İzmir"]
    );
    // ALG UI-EDIT-22 test 1: four matches, three as whole words.
    assert_eq!(all(&matcher("id", tolerant()), "ID, İD, ıd, idx").len(), 4);
    let tw = FindOpts {
        words: true,
        ..tolerant()
    };
    assert_eq!(
        all(&matcher("id", tw), "ID, İD, ıd, idx"),
        ["ID", "İD", "ıd"]
    );
}

#[test]
fn turkish_tolerant_ignores_accents_and_match_case_keeps_the_case() {
    let m = matcher("musteri", tolerant());
    assert_eq!(
        all(&m, "müşteri MÜŞTERİ musteri"),
        ["müşteri", "MÜŞTERİ", "musteri"]
    );
    assert_eq!(
        all(&matcher("şehir", tolerant()), "sehir şehir"),
        ["sehir", "şehir"]
    );
    // Decomposed accents in the text are taken with their letter.
    assert_eq!(all(&m, "mu\u{308}s\u{327}teri"), ["mu\u{308}s\u{327}teri"]);
    // Match case: a lower i finds the dotless ı but no capital; a capital I finds İ.
    let mc = FindOpts {
        match_case: true,
        ..tolerant()
    };
    assert_eq!(all(&matcher("i", mc), "i ı I İ"), ["i", "ı"]);
    assert_eq!(all(&matcher("I", mc), "i ı I İ"), ["I", "İ"]);
}

#[test]
fn exact_mode_does_not_fold_turkish_letters() {
    let m = matcher("istanbul", exact());
    assert!(m.find("İSTANBUL", 0).is_none());
    assert!(m.find("ıstanbul", 0).is_none());
    // Plain case folding still applies (Match case is off).
    assert!(m.find("ISTANBUL", 0).is_some());
    assert!(matcher("musteri", exact()).find("müşteri", 0).is_none());
    assert_eq!(all(&matcher("i", exact()), "i ı I İ"), ["i", "I"]);
    let mc = FindOpts {
        match_case: true,
        ..exact()
    };
    assert!(matcher("istanbul", mc).find("Istanbul", 0).is_none());
}

#[test]
fn words_mode_uses_sql_word_boundaries() {
    let m = matcher("id", words());
    let hay = "id, user_id, id2, $id, (id), id$x, idx, x.id";
    assert_eq!(all(&m, hay), ["id", "id", "id"]);
    let found: Vec<usize> = {
        let mut out = Vec::new();
        let mut at = 0;
        while let Some(r) = m.find(hay, at) {
            at = r.end;
            out.push(r.start);
        }
        out
    };
    // `id`, `(id)` and `x.id`: `_`, digits, `$` and letters are word characters; `(`, `.` and
    // `,` are not.
    assert_eq!(found, [0, 24, 42]);
    // Words apply to a regular expression too.
    let rw = FindOpts {
        regex: true,
        words: true,
        ..FindOpts::default()
    };
    assert_eq!(all(&matcher(r"i\w", rw), "id idx id2"), ["id"]);
}

#[test]
fn a_tolerant_regex_rewrites_its_literal_letters_only() {
    let rt = FindOpts {
        regex: true,
        ..tolerant()
    };
    assert_eq!(
        all(&matcher(r"\bist\w+", rt), "İstanbul ıstakoz"),
        ["İstanbul", "ıstakoz"]
    );
    // A quantifier applies to the whole tolerant letter.
    assert_eq!(all(&matcher("i+", rt), "ıİi x"), ["ıİi"]);
    // Escapes, ranges, named groups and flags are left as written.
    assert_eq!(all(&matcher(r"\x69", rt), "ı i"), ["i"]);
    assert_eq!(all(&matcher("[a-c]+", rt), "abç"), ["ab"]);
    assert_eq!(all(&matcher("[iz]+", rt), "ızİ"), ["ızİ"]);
    assert_eq!(all(&matcher("(?P<isim>i)x", rt), "ıx"), ["ıx"]);
    assert_eq!(all(&matcher("(?i:i)", rt), "İ"), ["İ"]);
    assert_eq!(all(&matcher(r"\pL+", rt), "12ab"), ["ab"]);
    // Off: the regex is the user's.
    let r = FindOpts {
        regex: true,
        ..FindOpts::default()
    };
    assert!(matcher(r"\bist\w+", r).find("İstanbul", 0).is_none());
}

#[test]
fn an_invalid_regex_is_an_error_and_an_empty_query_searches_nothing() {
    let r = FindOpts {
        regex: true,
        ..FindOpts::default()
    };
    let e = build_matcher("(a", r).expect_err("an unclosed group");
    assert!(!e.is_empty() && !e.contains('\n'), "{e}");
    // Look-around is not supported by the engine: an error, never a panic.
    assert!(build_matcher("(?<=a)b", r).is_err());
    // The same text is a fine literal.
    assert!(matcher("(a", exact()).find("f(a)", 0).is_some());
    assert!(matches!(build_matcher("", r), Ok(None)));
}

#[test]
fn empty_matches_are_passed_over_and_lines_are_crlf_aware() {
    let r = FindOpts {
        regex: true,
        ..FindOpts::default()
    };
    assert!(matcher("^", r).find("a\nb", 0).is_none());
    assert_eq!(all(&matcher("a*", r), "baa"), ["aa"]);
    assert_eq!(all(&matcher("b$", r), "ab\r\nb"), ["b", "b"]);
    assert_eq!(all(&matcher("^b", r), "a\r\nb"), ["b"]);
}

// ---- the bar ---------------------------------------------------------------------------------

const TEXT: &str = "SELECT a FROM t;\nSELECT b FROM t WHERE a = 1;\n";

/// A shell with one console over `text`, its editor focused with the caret at `caret`.
fn console_with(
    cx: &mut TestAppContext,
    lang: &str,
    text: &str,
    caret: usize,
) -> (
    &'static mut VisualTestContext,
    ConsoleId,
    Entity<EditorView>,
) {
    let vcx = shell_with_connections(cx, lang);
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
        editor.update(cx, |v, cx| {
            v.set_text(text, cx);
            v.select_range(caret..caret, cx);
        });
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
    (vcx, id, editor)
}

fn main_range(vcx: &VisualTestContext, editor: &Entity<EditorView>) -> std::ops::Range<usize> {
    vcx.cx
        .read(|cx| editor.read(cx).snapshot().selection.main().range())
}

// ## m3c-t45 (controller fix, CI 44152258028 windows): used only by the unix tests.
#[cfg(unix)]
fn primary_f() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    }
}

fn is_open(vcx: &VisualTestContext, id: ConsoleId) -> bool {
    vcx.cx.read(|cx| find_bar::is_open(id, cx))
}

fn editor_has_focus(vcx: &VisualTestContext, editor: &Entity<EditorView>) -> bool {
    in_window(vcx, |window, cx| {
        editor.read(cx).focus_handle(cx).is_focused(window)
    })
}

#[cfg(unix)]
#[gpui::test]
fn primary_f_opens_the_bar_seeded_from_the_selection(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console_with(cx, "en", TEXT, 0);
    assert!(!is_open(vcx, id));
    in_window(vcx, |_, cx| {
        editor.update(cx, |v, cx| v.select_range(14..15, cx))
    });
    vcx.simulate_keystrokes(primary_f());
    vcx.run_until_parked();
    assert!(is_open(vcx, id), "{} opened the bar", primary_f());
    assert_eq!(
        vcx.cx.read(|cx| find_bar::query(id, cx)).as_deref(),
        Some("t")
    );
    // The selection is the current match; both `t`s of the text count ("from t" twice).
    assert_eq!(main_range(vcx, &editor), 14..15);
    let s = vcx.cx.read(|cx| editor.read(cx).find_status());
    assert!(s.active && s.total.is_some_and(|n| n >= 2), "{s:?}");
    // The explorer filter did not take the chord.
    let order = vcx.cx.read(|cx| find_bar::focus_order(id, cx));
    assert_eq!(
        focused(vcx),
        order.first().cloned(),
        "the field has the focus"
    );
}

#[cfg(unix)]
#[gpui::test]
fn escape_returns_the_caret(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console_with(cx, "en", TEXT, 3);
    vcx.simulate_keystrokes(primary_f());
    vcx.run_until_parked();
    assert!(is_open(vcx, id));
    // Typing finds from where find started: the first `a` after the caret.
    vcx.simulate_input("a");
    vcx.run_until_parked();
    assert_eq!(main_range(vcx, &editor), 7..8);
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    let second = TEXT[8..].find(" a ").unwrap() + 9;
    assert_eq!(main_range(vcx, &editor), second..second + 1);
    vcx.simulate_keystrokes("shift-enter");
    vcx.run_until_parked();
    assert_eq!(main_range(vcx, &editor), 7..8);
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(!is_open(vcx, id));
    assert_eq!(
        main_range(vcx, &editor),
        3..3,
        "the caret is back where find started"
    );
    assert!(editor_has_focus(vcx, &editor));
    assert!(!vcx.cx.read(|cx| editor.read(cx).find_status().active));
    // Opened again, the last query is there (selected) and steps from the caret.
    vcx.simulate_keystrokes(primary_f());
    vcx.run_until_parked();
    assert_eq!(
        vcx.cx.read(|cx| find_bar::query(id, cx)).as_deref(),
        Some("a")
    );
    // A caret the user moves stays where it is on Escape.
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| v.select_range(20..20, cx));
        let handle = vcx_order_first(id, cx);
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(!is_open(vcx, id));
    assert_eq!(main_range(vcx, &editor), 20..20);
}

// ## m3c-t45 (controller fix, CI 44152258028 windows): used only by the unix tests.
#[cfg(unix)]
fn vcx_order_first(id: ConsoleId, cx: &gpui::App) -> gpui::FocusHandle {
    find_bar::focus_order(id, cx)
        .first()
        .cloned()
        .expect("a field")
}

#[cfg(unix)]
#[gpui::test]
fn invalid_regex_searches_nothing(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console_with(cx, "en", TEXT, 3);
    vcx.simulate_keystrokes(primary_f());
    vcx.run_until_parked();
    in_window(vcx, |window, cx| find_bar::flip_toggle(id, 2, window, cx));
    assert!(vcx.cx.read(|cx| find_bar::options(id, cx)).unwrap().regex);
    vcx.simulate_input("(a");
    vcx.run_until_parked();
    let error = vcx.cx.read(|cx| find_bar::error(id, cx));
    assert!(error.is_some(), "the field says the pattern is invalid");
    let s = vcx.cx.read(|cx| editor.read(cx).find_status());
    assert_eq!((s.active, s.total), (true, Some(0)), "nothing is searched");
    assert_eq!(main_range(vcx, &editor), 3..3, "the caret did not move");
    // Stepping does nothing either.
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert_eq!(main_range(vcx, &editor), 3..3);
    // The drawn count is the ink "Invalid pattern" (no red; NOTES M3c-11).
    assert_eq!(
        text_of(vcx, "find-count-text").as_deref(),
        Some("Invalid pattern")
    );
    // Closing the group makes it valid again.
    vcx.simulate_input(")");
    vcx.run_until_parked();
    assert!(vcx.cx.read(|cx| find_bar::error(id, cx)).is_none());
    assert_eq!(main_range(vcx, &editor), 7..8);
}

#[cfg(unix)]
#[gpui::test]
fn keyboard_loop_through_the_bar(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console_with(cx, "en", TEXT, 0);
    vcx.simulate_keystrokes(primary_f());
    vcx.run_until_parked();
    vcx.simulate_input("FROM");
    vcx.run_until_parked();
    let order = vcx.cx.read(|cx| find_bar::focus_order(id, cx));
    assert_eq!(order.len(), 9);
    assert_eq!(focused(vcx), Some(order[0].clone()));
    // Tab walks field → four toggles → previous → next → Select all → close.
    for (i, want) in order.iter().enumerate().skip(1) {
        vcx.simulate_keystrokes("tab");
        vcx.run_until_parked();
        assert_eq!(focused(vcx), Some(want.clone()), "stop {i}");
    }
    // Back to Whole words with Shift+Tab, and Space presses it.
    for _ in 0..6 {
        vcx.simulate_keystrokes("shift-tab");
    }
    vcx.run_until_parked();
    assert_eq!(focused(vcx), Some(order[2].clone()));
    // A press is a key down and its key up (GPUI's keyboard click).
    vcx.simulate_keystrokes("space");
    vcx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("space").unwrap(),
    });
    vcx.run_until_parked();
    assert!(vcx.cx.read(|cx| find_bar::options(id, cx)).unwrap().words);
    // The editor's find chords work in the field: ⌘G / F3 steps.
    in_window(vcx, |window, cx| window.focus(&order[0], cx));
    vcx.run_until_parked();
    let before = main_range(vcx, &editor);
    let next = if cfg!(target_os = "macos") {
        "cmd-g"
    } else {
        "f3"
    };
    vcx.simulate_keystrokes(next);
    vcx.run_until_parked();
    assert_ne!(
        main_range(vcx, &editor),
        before,
        "{next} stepped from the field"
    );
    assert_eq!(
        focused(vcx),
        Some(order[0].clone()),
        "the field keeps the focus"
    );
    // Escape from any control closes the bar and gives the editor the focus.
    in_window(vcx, |window, cx| window.focus(&order[8], cx));
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(!is_open(vcx, id));
    assert!(editor_has_focus(vcx, &editor));
}

// ## m4b-demofix-4 (F18 fix round 1)
/// A palette opened from the find field keeps listing the find rows once a query is typed
/// (they were read for the palette's own field and dropped), and Find next runs in the bar.
#[cfg(unix)]
#[gpui::test]
fn the_palette_over_the_find_field_lists_and_runs_the_find_rows(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console_with(cx, "en", TEXT, 0);
    vcx.simulate_keystrokes(primary_f());
    vcx.run_until_parked();
    vcx.simulate_input("FROM");
    vcx.run_until_parked();
    assert!(is_open(vcx, id));
    let before = main_range(vcx, &editor);
    assert!(run(vcx, "workspace.command_palette"));
    vcx.run_until_parked();
    vcx.simulate_input("find next");
    vcx.run_until_parked();
    let palette = vcx
        .cx
        .read(hacivat_app::commands::palette::open_palette_view)
        .expect("the palette is open");
    let rows: Vec<String> = vcx.cx.read(|cx| {
        palette
            .read(cx)
            .items()
            .iter()
            .map(|i| i.id.to_string())
            .collect()
    });
    assert!(
        rows.iter().any(|r| r == "editor.find_next"),
        "listed: {rows:?}"
    );
    in_window(vcx, |_, cx| {
        palette.update(cx, |_, cx| {
            cx.emit(hacivat_ui::palette::PaletteEvent::Confirmed(
                "editor.find_next".into(),
            ))
        })
    });
    vcx.run_until_parked();
    assert_ne!(main_range(vcx, &editor), before, "Find next stepped");
}

#[cfg(unix)]
#[gpui::test]
fn select_all_occurrences_from_the_bar(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console_with(cx, "en", TEXT, 0);
    vcx.simulate_keystrokes(primary_f());
    vcx.run_until_parked();
    vcx.simulate_input("from");
    vcx.run_until_parked();
    let chord = if cfg!(target_os = "macos") {
        "ctrl-cmd-g"
    } else {
        "ctrl-shift-l"
    };
    vcx.simulate_keystrokes(chord);
    vcx.run_until_parked();
    let n = vcx
        .cx
        .read(|cx| editor.read(cx).snapshot().selection.ranges().len());
    assert_eq!(n, 2, "both FROMs are selected");
    assert!(editor_has_focus(vcx, &editor), "the carets take the keys");
    assert!(is_open(vcx, id), "the bar stays open");
}

#[gpui::test]
fn turkish_tolerant_is_on_in_turkish_and_remembered(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console_with(cx, "tr", TEXT, 0);
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| v.run_command("editor.find", window, cx));
    });
    vcx.run_until_parked();
    assert!(is_open(vcx, id));
    assert!(
        vcx.cx
            .read(|cx| find_bar::options(id, cx))
            .unwrap()
            .tolerant
    );
    in_window(vcx, |window, cx| find_bar::flip_toggle(id, 3, window, cx));
    let pref = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::AppState>()
            .settings
            .editor
            .find_turkish_tolerant
    });
    assert_eq!(pref, FindTolerancePref::Off);
    // Closed and opened again, it stays off.
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| v.run_command("editor.find_close", window, cx));
    });
    vcx.run_until_parked();
    assert!(!is_open(vcx, id), "editor.find_close closes the bar");
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| v.run_command("editor.find", window, cx));
    });
    vcx.run_until_parked();
    assert!(
        !vcx.cx
            .read(|cx| find_bar::options(id, cx))
            .unwrap()
            .tolerant
    );
}

#[gpui::test]
fn turkish_tolerant_is_off_in_english(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console_with(cx, "en", TEXT, 0);
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| v.run_command("editor.find", window, cx));
    });
    vcx.run_until_parked();
    assert!(
        !vcx.cx
            .read(|cx| find_bar::options(id, cx))
            .unwrap()
            .tolerant
    );
}

#[cfg(unix)]
#[gpui::test]
fn f6_enters_the_open_bar_first(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console_with(cx, "en", TEXT, 0);
    vcx.simulate_keystrokes(primary_f());
    vcx.run_until_parked();
    in_window(vcx, |window, cx| {
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
    assert!(run(vcx, "workspace.focus_notification"));
    vcx.run_until_parked();
    let order = vcx.cx.read(|cx| find_bar::focus_order(id, cx));
    assert_eq!(
        focused(vcx),
        Some(order[0].clone()),
        "F6 entered the find field"
    );
    // From the bar (no error bar, no toast) it goes back to the editor.
    assert!(run(vcx, "workspace.focus_notification"));
    vcx.run_until_parked();
    assert!(editor_has_focus(vcx, &editor));
}

// ---- fix round 1 ------------------------------------------------------------------------------

/// I2: a long Turkish-tolerant literal (the 1,000-byte seed) compiles and finds; a literal
/// query is never "invalid" (past the size limit it falls back to the plain literal).
#[test]
fn a_long_tolerant_literal_compiles_and_never_fails() {
    let seed = "istanbul ".repeat(112);
    let seed = &seed[..1_000];
    let hay = format!("x {} y", seed.replace('i', "İ"));
    let m = matcher(seed, tolerant());
    assert!(
        m.find(&hay, 0).is_some(),
        "the 1,000-letter seed finds its dotted form"
    );
    let huge = "i".repeat(find_bar::TOLERANT_MAX + 1);
    let m = build_matcher(&huge, tolerant()).expect("a literal never fails");
    let m = m.expect("a query");
    assert!(m.find(&huge, 0).is_some());
    // Longer than the tolerant bound: the plain literal.
    assert!(m.find(&"İ".repeat(find_bar::TOLERANT_MAX + 1), 0).is_none());
}

/// M5: whole words with a greedy regex skips a rejected word run at once (linear, and still
/// right).
#[test]
fn whole_words_with_a_greedy_regex() {
    let rw = FindOpts {
        regex: true,
        words: true,
        ..FindOpts::default()
    };
    assert_eq!(all(&matcher("[a-z]+", rw), "abc1 de fg_h ij"), ["de", "ij"]);
    let long = format!("{}1 ok", "a".repeat(200_000));
    let at = std::time::Instant::now();
    assert_eq!(all(&matcher("[a-z]+", rw), &long), ["ok"]);
    assert!(at.elapsed().as_secs() < 5, "{:?}", at.elapsed());
}

/// M6: a class range ending in an escape is copied whole by the tolerant rewrite.
#[test]
fn a_tolerant_class_range_ending_in_an_escape() {
    let rt = FindOpts {
        regex: true,
        ..tolerant()
    };
    // Match case is off: the range takes the capitals too.
    assert_eq!(all(&matcher(r"[a-\x7A]+", rt), "ab7AZ"), ["ab", "AZ"]);
    let rc = FindOpts {
        match_case: true,
        ..rt
    };
    assert_eq!(all(&matcher(r"[a-\x7A]+", rc), "abAZ"), ["ab"]);
}

/// I1 and I3 through the bar: typing searches nothing on the UI thread (the selection moves
/// only once the background answers), and each keystroke is one undo-selection step.
#[cfg(unix)]
#[gpui::test]
fn typing_in_the_field_steps_off_the_ui_thread_once_per_key(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console_with(cx, "en", TEXT, 0);
    vcx.simulate_keystrokes(primary_f());
    vcx.run_until_parked();
    // Inside one update: the query is set and nothing has moved yet.
    let moved_at_once = in_window(vcx, |window, cx| {
        find_bar::set_query(id, "F", window, cx);
        editor.read(cx).snapshot().selection.main().range()
    });
    assert_eq!(moved_at_once, 0..0, "no step ran on the UI thread");
    vcx.run_until_parked();
    assert_eq!(main_range(vcx, &editor), 9..10);
    vcx.simulate_input("R");
    vcx.run_until_parked();
    vcx.simulate_input("O");
    vcx.run_until_parked();
    assert_eq!(main_range(vcx, &editor), 9..12);
    // Three keys, three selection changes: three undo-selection steps back to the origin.
    let undo = |vcx: &VisualTestContext| {
        in_window(vcx, |window, cx| {
            editor.update(cx, |v, cx| {
                v.run_command("editor.undo_selection", window, cx)
            });
        });
        vcx.run_until_parked();
    };
    undo(vcx);
    assert_eq!(main_range(vcx, &editor), 9..11);
    undo(vcx);
    assert_eq!(main_range(vcx, &editor), 9..10);
    undo(vcx);
    assert_eq!(main_range(vcx, &editor), 0..0);
}

/// M11: with Regular expression on, a seed is escaped (it searches the selected text).
#[cfg(unix)]
#[gpui::test]
fn a_regex_seed_is_escaped(cx: &mut TestAppContext) {
    let text = "SELECT f(a) FROM t;\n";
    let (vcx, id, editor) = console_with(cx, "en", text, 0);
    vcx.simulate_keystrokes(primary_f());
    vcx.run_until_parked();
    in_window(vcx, |window, cx| find_bar::flip_toggle(id, 2, window, cx));
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            v.select_range(7..11, cx);
            v.run_command("editor.find", window, cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.cx.read(|cx| find_bar::query(id, cx)).as_deref(),
        Some(r"f\(a\)")
    );
    assert!(vcx.cx.read(|cx| find_bar::error(id, cx)).is_none());
    assert_eq!(main_range(vcx, &editor), 7..11);
}

/// M10: the find pasteboard (injected here) is written on a committed search (Enter, close),
/// never per keystroke; without an installed one nothing is written.
#[cfg(unix)]
#[gpui::test]
fn the_find_pasteboard_is_written_on_commit_only(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;
    let (vcx, id, _editor) = console_with(cx, "en", TEXT, 0);
    let written: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = written.clone();
    vcx.cx.update(|cx| {
        find_bar::install_find_pasteboard(
            cx,
            Rc::new(|_| Some("FROM".to_string())),
            Rc::new(move |q: &str, _| sink.borrow_mut().push(q.to_string())),
        );
    });
    // Opened unseeded with no earlier query: the pasteboard's query.
    vcx.simulate_keystrokes(primary_f());
    vcx.run_until_parked();
    assert_eq!(
        vcx.cx.read(|cx| find_bar::query(id, cx)).as_deref(),
        Some("FROM")
    );
    // The seeded query is selected: Right puts the caret after it.
    vcx.simulate_keystrokes("right");
    vcx.simulate_input(" t");
    vcx.run_until_parked();
    assert_eq!(
        vcx.cx.read(|cx| find_bar::query(id, cx)).as_deref(),
        Some("FROM t")
    );
    assert!(written.borrow().is_empty(), "typing writes nothing");
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert_eq!(*written.borrow(), ["FROM t"]);
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert_eq!(*written.borrow(), ["FROM t", "FROM t"]);
}

/// The status bar says how many of how many past the cap (the sentence's numbers).
#[cfg(unix)]
#[gpui::test]
fn select_all_past_the_cap_says_both_numbers(cx: &mut TestAppContext) {
    let text = "ab ".repeat(10_500);
    let (vcx, id, editor) = console_with(cx, "en", &text, 0);
    vcx.simulate_keystrokes(primary_f());
    vcx.run_until_parked();
    vcx.simulate_input("ab");
    vcx.run_until_parked();
    let chord = if cfg!(target_os = "macos") {
        "ctrl-cmd-g"
    } else {
        "ctrl-shift-l"
    };
    vcx.simulate_keystrokes(chord);
    vcx.run_until_parked();
    let n = vcx
        .cx
        .read(|cx| editor.read(cx).snapshot().selection.ranges().len());
    assert_eq!(n, 10_000);
    let said = vcx
        .cx
        .read(|cx| hacivat_ui_editor::commands::status_message(editor.read(cx)))
        .map(|s| s.replace(['\u{2068}', '\u{2069}'], ""));
    assert_eq!(
        said.as_deref(),
        Some("Selected the first 10,000 of 10,500 matches")
    );
    let _ = id;
}

/// ALG UI-EDIT-22 test 3 (the matcher): every `INSERT` of a 20 MB script is found within 200 ms
/// (release build, `HACIVAT_PERF=1`), exact and Turkish-tolerant, as a whole word too.
#[test]
#[ignore = "perf"]
fn matching_20_mb_under_200ms() {
    if std::env::var_os("HACIVAT_PERF").is_none() {
        return;
    }
    let line = "INSERT INTO müşteri (id, şehir) VALUES (1, 'İzmir');\n";
    let text = line.repeat(20 * (1 << 20) / line.len());
    let n = text.len() / line.len();
    for (name, o) in [
        ("exact", exact()),
        ("tolerant", tolerant()),
        (
            "tolerant words",
            FindOpts {
                words: true,
                ..tolerant()
            },
        ),
    ] {
        let at = std::time::Instant::now();
        let m = matcher("insert", o);
        let mut count = 0;
        let mut from = 0;
        while let Some(r) = m.find(&text, from) {
            from = r.end;
            count += 1;
        }
        let took = at.elapsed();
        println!("find perf: {name} over 20 MB {took:?}");
        assert_eq!(count, n, "{name}");
        assert!(took.as_millis() < 200, "{name}: {took:?}");
    }
}

// ## m3c-t33-find (fix round 1, I1)
/// Typing in the field over the 20 MB script: the UI thread's share of each keystroke (the
/// matcher's compile, the new count's start, the step's start) stays far under a frame, with
/// Turkish-tolerant whole words on (release build, `HACIVAT_PERF=1`).
#[cfg(unix)]
#[gpui::test]
#[ignore = "perf"]
fn typing_in_the_field_over_20_mb(cx: &mut TestAppContext) {
    if std::env::var_os("HACIVAT_PERF").is_none() {
        return;
    }
    let line = "INSERT INTO müşteri (id, şehir) VALUES (1, 'İzmir');\n";
    let text = line.repeat(20 * (1 << 20) / line.len());
    let (vcx, id, _editor) = console_with(cx, "tr", &text, 0);
    vcx.simulate_keystrokes(primary_f());
    vcx.run_until_parked();
    in_window(vcx, |window, cx| find_bar::flip_toggle(id, 1, window, cx));
    vcx.run_until_parked();
    let mut took = Vec::new();
    for q in ["n", "nt", "nto", "into", "into ", "into m", "into mu"] {
        let at = std::time::Instant::now();
        in_window(vcx, |window, cx| find_bar::set_query(id, q, window, cx));
        took.push(at.elapsed());
        vcx.run_until_parked();
    }
    let worst = took.iter().max().copied().unwrap_or_default();
    println!("find perf: keystroke on the UI thread over 20 MB {took:?}, worst {worst:?}");
    assert!(worst.as_millis() < 16, "{worst:?}");
}

// ## m3c-po (PO M3c-08)
/// macOS ⌘E "Use Selection for Find": the selection becomes the bar's query and goes to the find
/// pasteboard (injected here; tests never touch the system's), while the bar stays closed and
/// the editor keeps the focus and its selection. The next find step opens the bar on that
/// query. Off macOS (no standard chord) the palette command does the same. With Regular
/// expression on, the query is the escaped text; the pasteboard gets the text itself.
#[gpui::test]
fn use_selection_for_find_seeds_the_closed_bar(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;
    let text = "SELECT f(a) FROM t;\nSELECT f(a), t FROM t;\n";
    let (vcx, id, editor) = console_with(cx, "en", text, 0);
    let written: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = written.clone();
    vcx.cx.update(|cx| {
        find_bar::install_find_pasteboard(
            cx,
            Rc::new(|_| None),
            Rc::new(move |q: &str, _| sink.borrow_mut().push(q.to_string())),
        );
    });
    let use_selection = |vcx: &mut VisualTestContext| {
        if cfg!(target_os = "macos") {
            vcx.simulate_keystrokes("cmd-e");
        } else {
            in_window(vcx, |window, cx| {
                editor.update(cx, |v, cx| {
                    v.run_command("editor.use_selection_for_find", window, cx)
                });
            });
        }
        vcx.run_until_parked();
    };
    in_window(vcx, |_, cx| {
        editor.update(cx, |v, cx| v.select_range(17..18, cx))
    });
    use_selection(vcx);
    assert!(!is_open(vcx, id), "the bar stays closed");
    assert_eq!(
        vcx.cx.read(|cx| find_bar::query(id, cx)).as_deref(),
        Some("t")
    );
    assert_eq!(*written.borrow(), ["t"]);
    assert!(editor_has_focus(vcx, &editor));
    assert_eq!(main_range(vcx, &editor), 17..18);
    // A caret seeds nothing.
    in_window(vcx, |_, cx| {
        editor.update(cx, |v, cx| v.select_range(3..3, cx))
    });
    use_selection(vcx);
    assert_eq!(
        vcx.cx.read(|cx| find_bar::query(id, cx)).as_deref(),
        Some("t")
    );
    assert_eq!(written.borrow().len(), 1);
    // The next find step opens the bar on the seeded query.
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| v.run_command("editor.find_next", window, cx));
    });
    vcx.run_until_parked();
    assert!(is_open(vcx, id));
    assert_eq!(
        vcx.cx.read(|cx| find_bar::query(id, cx)).as_deref(),
        Some("t")
    );
    // Regular expression on (the bar is open): the query is escaped and the editor finds it.
    in_window(vcx, |window, cx| find_bar::flip_toggle(id, 2, window, cx));
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| v.select_range(7..11, cx));
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    use_selection(vcx);
    assert_eq!(
        vcx.cx.read(|cx| find_bar::query(id, cx)).as_deref(),
        Some(r"f\(a\)")
    );
    assert!(vcx.cx.read(|cx| find_bar::error(id, cx)).is_none());
    assert_eq!(written.borrow().last().map(String::as_str), Some("f(a)"));
}

// ## m5-t12a
// Replace (UI-EDIT-22 replace half; design/m5-language surface 6): the replace row, the
// replacement template (groups in regex mode only), Preserve case, the Turkish-tolerant rule
// (D-074, the find's own), one undo group, the read-only refusal and the Still Focus Rule.

mod replace_t12a {
    use super::*;
    use hacivat_app::console::find_bar::{TemplateReplacer, build_replacer, preserve_case};

    fn regex() -> FindOpts {
        FindOpts {
            regex: true,
            ..FindOpts::default()
        }
    }

    /// The replacement of the first match of `query` in `hay`.
    fn replaced(query: &str, o: FindOpts, template: &str, hay: &str) -> Option<String> {
        let m = matcher(query, o);
        let r: TemplateReplacer = build_replacer(&m, template, o, false);
        let at = m.find(hay, 0)?;
        r.text_for(hay, at)
    }

    /// The active keymap's chord of `command` in `context`, as `simulate_keystrokes` takes it
    /// (the M5 keymap rule: never a literal `cmd-` or `ctrl-`).
    fn chord_in(vcx: &VisualTestContext, command: &str, context: &str) -> String {
        let km = active_keymap(vcx);
        km.keymap
            .bindings_for(command, &km.layout)
            .into_iter()
            .find(|b| b.context == context)
            .map(|b| hacivat_ui_core::keymap::chord_string(&b.chord))
            .unwrap_or_else(|| panic!("{command} has a {context} chord"))
    }

    fn press(vcx: &mut VisualTestContext, command: &str, context: &str) {
        let chord = chord_in(vcx, command, context);
        vcx.simulate_keystrokes(&chord);
        vcx.run_until_parked();
    }

    fn text(vcx: &VisualTestContext, editor: &Entity<EditorView>) -> String {
        vcx.cx.read(|cx| {
            let b = editor.read(cx).snapshot().buffer;
            b.slice(0..b.len_bytes()).into_owned()
        })
    }

    fn undo(vcx: &mut VisualTestContext, editor: &Entity<EditorView>) {
        in_window(vcx, |window, cx| {
            editor.update(cx, |v, cx| v.run_command("editor.undo", window, cx));
        });
        vcx.run_until_parked();
    }

    /// ⌥⌘F / Ctrl+H from the editor, then the query and the replacement typed.
    fn open_replace(vcx: &mut VisualTestContext, id: ConsoleId, query: &str, with: &str) {
        press(vcx, "editor.replace", "Editor");
        assert!(is_open(vcx, id) && vcx.cx.read(|cx| find_bar::replace_shown(id, cx)));
        in_window(vcx, |window, cx| find_bar::set_query(id, query, window, cx));
        vcx.cx.update(|cx| find_bar::set_replacement(id, with, cx));
        vcx.run_until_parked();
    }

    fn note(vcx: &VisualTestContext) -> Option<String> {
        let _ = full_frame(vcx);
        text_of(vcx, "replace-note-text").map(|s| s.replace(['\u{2068}', '\u{2069}'], ""))
    }

    /// ALG UI-EDIT-22 test 2 and its edge cases: `$1` is a group in regex mode only (literal
    /// text outside it); `$$` is a dollar; `$&` and `$0` the match; `${n}` and `${name}` a
    /// group; a two-digit reference takes two digits only while that group exists; a reference
    /// to a group the pattern lacks stays as written.
    #[test]
    fn replacement_templates_expand_groups_in_regex_mode_only() {
        let hay = "customer_id, order_id";
        assert_eq!(
            replaced(r"(\w+)_id", regex(), "$1Id", hay).as_deref(),
            Some("customerId")
        );
        assert_eq!(
            replaced("_id", FindOpts::default(), "$1Id", hay).as_deref(),
            Some("$1Id"),
            "outside regex mode `$1` is text"
        );
        assert_eq!(
            replaced(r"(\w+)_id", regex(), "$$1 $& $0", hay).as_deref(),
            Some("$1 customer_id customer_id")
        );
        assert_eq!(
            replaced(r"(?P<t>\w+)_id", regex(), "${t}.${1}x", hay).as_deref(),
            Some("customer.customerx")
        );
        assert_eq!(
            replaced(r"(\w+)_id", regex(), "$10 $9 ${nope} $", hay).as_deref(),
            Some("customer0 $9 ${nope} $")
        );
        let twelve = r"(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)(l)";
        assert_eq!(
            replaced(twelve, regex(), "$12$1", "abcdefghijkl").as_deref(),
            Some("la")
        );
        // A group that took no part is empty.
        assert_eq!(
            replaced("(x)?(y)", regex(), "[$1$2]", "y").as_deref(),
            Some("[y]")
        );
        // A range that is not a match of the query is never replaced.
        let m = matcher(r"(\w+)_id", regex());
        let r = build_replacer(&m, "$1", regex(), false);
        assert_eq!(r.text_for(hay, 0..5), None);
        assert_eq!(r.text_for(hay, 0..11).as_deref(), Some("customer"));
    }

    /// Preserve case (off by default): the match's capitals, ASCII casing only (the editor's
    /// case rule: no locale's `i` mapping). R-M5-63: a replacement with a non-ASCII cased
    /// letter is inserted exactly as typed, never half re-cased.
    #[test]
    fn preserve_case_follows_the_match() {
        assert_eq!(preserve_case("NAME", "full_name"), "FULL_NAME");
        assert_eq!(preserve_case("name", "Full_Name"), "full_name");
        assert_eq!(preserve_case("Name", "full_name"), "Full_name");
        assert_eq!(preserve_case("nAME", "Full"), "full");
        assert_eq!(preserve_case("_1", "Abc"), "Abc");
        // A Turkish match, an ASCII replacement: it follows the match.
        assert_eq!(preserve_case("MÜŞTERİ", "customer_no"), "CUSTOMER_NO");
        assert_eq!(preserve_case("Müşteri", "customer"), "Customer");
        // A replacement with a non-ASCII cased letter: as typed, whatever the match.
        assert_eq!(preserve_case("MÜŞTERİ", "müşteri_no"), "müşteri_no");
        assert_eq!(preserve_case("NAME", "isim_ş"), "isim_ş");
        assert_eq!(preserve_case("name", "İsim"), "İsim");
        assert_eq!(preserve_case("id", "İd"), "İd");
        // Non-letters beyond ASCII are not cased and do not count.
        assert_eq!(preserve_case("NAME", "total_€"), "TOTAL_€");
        let m = matcher("name", FindOpts::default());
        let r = build_replacer(&m, "full_name", FindOpts::default(), true);
        assert_eq!(r.text_for("NAME", 0..4).as_deref(), Some("FULL_NAME"));
    }

    /// `$1` is a group in regex mode only, end to end: Replace all through the bar (⌥⌘↵ /
    /// Ctrl+Alt+Enter from the replace field) is one undo group, the note says how many and
    /// which key undoes them, and the placeholder says how to write a group.
    #[gpui::test]
    fn regex_groups_only_in_regex_mode(cx: &mut TestAppContext) {
        let (vcx, id, editor) = console_with(cx, "en", "customer_id, order_id\n", 0);
        press(vcx, "editor.replace", "Editor");
        in_window(vcx, |window, cx| find_bar::flip_toggle(id, 2, window, cx));
        vcx.run_until_parked();
        assert!(
            full_frame(vcx)
                .iter()
                .any(|t| t.text.as_ref() == "Replace ($1 for a group)"),
            "the regex placeholder"
        );
        in_window(vcx, |window, cx| {
            find_bar::set_query(id, r"(\w+)_id", window, cx)
        });
        vcx.cx
            .update(|cx| find_bar::set_replacement(id, "$1Id", cx));
        vcx.run_until_parked();
        let order = vcx.cx.read(|cx| find_bar::replace_focus_order(id, cx));
        assert_eq!(focused(vcx), Some(order[1].clone()), "the replace field");
        press(vcx, "editor.replace_all", "FindBar");
        assert_eq!(text(vcx, &editor), "customerId, orderId\n");
        let said = note(vcx).expect("the note");
        assert!(
            said.starts_with("Replaced 2 · ") && said.ends_with(" undoes all"),
            "{said}"
        );
        undo(vcx, &editor);
        assert_eq!(
            text(vcx, &editor),
            "customer_id, order_id\n",
            "one undo group"
        );
        assert_eq!(note(vcx), None, "the note went with the text");
        // Regular expression off: `$1` is text.
        in_window(vcx, |window, cx| find_bar::flip_toggle(id, 2, window, cx));
        in_window(vcx, |window, cx| find_bar::set_query(id, "_id", window, cx));
        vcx.run_until_parked();
        press(vcx, "editor.replace_all", "FindBar");
        assert_eq!(text(vcx, &editor), "customer$1Id, order$1Id\n");
    }

    /// D-074: the replace matches are the find's, so Turkish-tolerant replaces İ, I, ı and i
    /// alike only while the toggle is on, which it is by default for a Turkish UI only.
    #[gpui::test]
    fn tolerant_replace_only_for_tr(cx: &mut TestAppContext) {
        let doc = "İSTANBUL ıstanbul Istanbul istanbul\n";
        let (vcx, id, editor) = console_with(cx, "tr", doc, 0);
        open_replace(vcx, id, "istanbul", "ankara");
        assert!(
            vcx.cx
                .read(|cx| find_bar::options(id, cx))
                .unwrap()
                .tolerant
        );
        press(vcx, "editor.replace_all", "FindBar");
        assert_eq!(text(vcx, &editor), "ankara ankara ankara ankara\n");
        undo(vcx, &editor);
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert!(!is_open(vcx, id));
        // English: the toggle is off when the bar opens, and plain case folding never reaches
        // the dotted or dotless i.
        switch_to(vcx, "en");
        vcx.run_until_parked();
        in_window(vcx, |window, cx| {
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        open_replace(vcx, id, "istanbul", "ankara");
        assert!(
            !vcx.cx
                .read(|cx| find_bar::options(id, cx))
                .unwrap()
                .tolerant
        );
        press(vcx, "editor.replace_all", "FindBar");
        assert_eq!(text(vcx, &editor), "İSTANBUL ıstanbul ankara ankara\n");
    }

    /// `EditorConfig::read_only` refuses (the row says why, its buttons do nothing, the focus
    /// stays in the find field); a console on a read-only connection is not a read-only editor
    /// and replaces.
    #[gpui::test]
    fn replace_refused_in_a_read_only_editor(cx: &mut TestAppContext) {
        let (vcx, id, editor) = console_with(cx, "en", "a x a\n", 0);
        in_window(vcx, |_, cx| {
            editor.update(cx, |v, cx| {
                v.set_config(
                    hacivat_ui_editor::EditorConfig {
                        read_only: true,
                        ..*v.config()
                    },
                    cx,
                );
            });
        });
        press(vcx, "editor.replace", "Editor");
        assert!(vcx.cx.read(|cx| find_bar::replace_shown(id, cx)));
        let order = vcx.cx.read(|cx| find_bar::focus_order(id, cx));
        assert_eq!(
            focused(vcx),
            Some(order[0].clone()),
            "the find field keeps it"
        );
        in_window(vcx, |window, cx| find_bar::set_query(id, "a", window, cx));
        vcx.cx.update(|cx| find_bar::set_replacement(id, "b", cx));
        vcx.run_until_parked();
        press(vcx, "editor.replace_all", "FindBar");
        let _ = full_frame(vcx);
        click(vcx, "button-replace-all");
        click(vcx, "button-replace-one");
        assert_eq!(text(vcx, &editor), "a x a\n");
        assert_eq!(
            note(vcx).as_deref(),
            Some("This editor is read-only, so nothing can be replaced here.")
        );
        // The chevron is disabled: a click leaves the row as it is.
        click(vcx, "find-replace-toggle");
        assert!(vcx.cx.read(|cx| find_bar::replace_shown(id, cx)));
        // ## m5-t12a fix round 1 (m7, I1): Preserve case is disabled too, and so is the
        // command.
        click(vcx, "replace-preserve-case");
        assert!(!vcx.cx.read(|cx| find_bar::preserve_case_on(id, cx)));
        assert!(!run(vcx, "editor.replace_all"), "Replace all is disabled");

        // A read-only connection's console: its editor is writable, so replace works.
        let p = hacivat_session::profile::Profile {
            read_only: true,
            ..test_profile("orders-ro", None, "10.0.0.6")
        };
        let profile = add_profile(vcx, p.clone());
        let (session, _fake) = test_session(vcx, p);
        let ro_conn = register_test_console(vcx, profile, session);
        let editor2 = vcx.cx.read(|cx| {
            Consoles::get(cx, ro_conn)
                .and_then(|s| s.editor.clone())
                .expect("an editor")
        });
        in_window(vcx, |window, cx| {
            editor2.update(cx, |v, cx| v.set_text("a x a\n", cx));
            let handle = editor2.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        vcx.run_until_parked();
        open_replace(vcx, ro_conn, "a", "b");
        press(vcx, "editor.replace_all", "FindBar");
        assert_eq!(text(vcx, &editor2), "b x b\n");
    }

    /// The Still Focus Rule (R-DF-8): showing the replace row grows the bar downwards; the find
    /// field stays where it was, also when the chevron hides the row again (the chevron keeps
    /// the focus a click gave it, so the focus never rests on a control that is gone).
    #[gpui::test]
    fn the_replace_row_grows_away_from_the_find_field(cx: &mut TestAppContext) {
        let (vcx, id, editor) = console_with(cx, "en", TEXT, 0);
        in_window(vcx, |window, cx| {
            editor.update(cx, |v, cx| v.run_command("editor.find", window, cx));
        });
        vcx.run_until_parked();
        let _ = full_frame(vcx);
        let field = vcx.debug_bounds("find-field").expect("the find field");
        let bar = vcx.debug_bounds("find-bar").expect("the bar");
        assert_eq!(f32::from(bar.size.height), 32.0);
        assert!(vcx.debug_bounds("replace-row").is_none());
        // ⌥⌘F / Ctrl+H from the find field shows the row.
        press(vcx, "editor.replace", "Editor");
        let _ = full_frame(vcx);
        assert_eq!(
            vcx.debug_bounds("find-field"),
            Some(field),
            "the find field never moves"
        );
        let grown = vcx.debug_bounds("find-bar").expect("the bar");
        assert_eq!(grown.origin, bar.origin);
        assert_eq!(f32::from(grown.size.height), 64.0);
        let row = vcx.debug_bounds("replace-row").expect("the replace row");
        assert_eq!(
            row.origin.y,
            bar.origin.y + bar.size.height,
            "under the find row"
        );
        let replace_field = vcx
            .debug_bounds("replace-field")
            .expect("the replace field");
        assert_eq!(replace_field.origin.x, field.origin.x, "the fields line up");
        // The chevron hides it.
        let rep = vcx.cx.read(|cx| find_bar::replace_focus_order(id, cx));
        assert_eq!(
            focused(vcx),
            Some(rep[1].clone()),
            "the replace field had it"
        );
        click(vcx, "find-replace-toggle");
        let _ = full_frame(vcx);
        assert!(!vcx.cx.read(|cx| find_bar::replace_shown(id, cx)));
        assert_eq!(vcx.debug_bounds("find-field"), Some(field));
        assert_eq!(
            f32::from(vcx.debug_bounds("find-bar").unwrap().size.height),
            32.0
        );
        assert_eq!(focused(vcx), Some(rep[0].clone()), "on the chevron");
        // `editor.find` on the open bar keeps the row as it is (no jump).
        let order = vcx.cx.read(|cx| find_bar::focus_order(id, cx));
        in_window(vcx, |window, cx| window.focus(&order[0], cx));
        press(vcx, "editor.replace", "Editor");
        assert!(vcx.cx.read(|cx| find_bar::replace_shown(id, cx)));
        in_window(vcx, |window, cx| {
            editor.update(cx, |v, cx| v.run_command("editor.find", window, cx));
        });
        vcx.run_until_parked();
        assert!(vcx.cx.read(|cx| find_bar::replace_shown(id, cx)));
    }

    /// The keys: Enter in the replace field replaces the current match and selects the next
    /// (each its own undo group); ⌥⌘↵ / Ctrl+Alt+Enter replaces every match (one group); in
    /// the window's Tab order the chevron comes right before the find field, and the find
    /// row's close is followed by the replace field, Preserve case (off), Replace and Replace
    /// all.
    #[gpui::test]
    fn replace_keys_and_tab_order(cx: &mut TestAppContext) {
        let (vcx, id, editor) = console_with(cx, "en", "a x a x a\n", 0);
        open_replace(vcx, id, "a", "bb");
        assert!(
            !vcx.cx.read(|cx| find_bar::preserve_case_on(id, cx)),
            "off by default"
        );
        assert_eq!(
            main_range(vcx, &editor),
            0..1,
            "find selected the first match"
        );
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();
        assert_eq!(text(vcx, &editor), "bb x a x a\n");
        assert_eq!(main_range(vcx, &editor), 5..6);
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();
        assert_eq!(text(vcx, &editor), "bb x bb x a\n");
        undo(vcx, &editor);
        undo(vcx, &editor);
        assert_eq!(text(vcx, &editor), "a x a x a\n");
        press(vcx, "editor.replace_all", "FindBar");
        assert_eq!(text(vcx, &editor), "bb x bb x bb\n");
        undo(vcx, &editor);
        assert_eq!(text(vcx, &editor), "a x a x a\n");
        // Tab order.
        let find = vcx.cx.read(|cx| find_bar::focus_order(id, cx));
        let rep = vcx.cx.read(|cx| find_bar::replace_focus_order(id, cx));
        let _ = full_frame(vcx);
        let order = tab_order(vcx);
        assert_consecutive(&order, &[("chevron", &rep[0]), ("find field", &find[0])]);
        assert_consecutive(
            &order,
            &[
                ("close", &find[8]),
                ("replace field", &rep[1]),
                ("Preserve case", &rep[2]),
                ("Replace", &rep[3]),
                ("Replace all", &rep[4]),
            ],
        );
        // Tab walks it from the find row's close.
        in_window(vcx, |window, cx| window.focus(&find[8], cx));
        for (i, want) in rep.iter().enumerate().skip(1) {
            vcx.simulate_keystrokes("tab");
            vcx.run_until_parked();
            assert_eq!(focused(vcx), Some(want.clone()), "replace stop {i}");
        }
        // Escape from the replace row closes the bar and gives the editor the focus.
        in_window(vcx, |window, cx| window.focus(&rep[1], cx));
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert!(!is_open(vcx, id));
        assert!(editor_has_focus(vcx, &editor));
    }

    /// Shift+Tab in the find and replace fields moves the focus backwards (M3c left it in the
    /// find field: its handle was a Tab stop twice, through the input and a wrapper, and GPUI's
    /// step back from the later copy landed on the earlier one). Tab still moves forwards, and
    /// the editor's own Shift+Tab is still `editor.outdent`.
    #[gpui::test]
    fn shift_tab_leaves_the_find_fields_backwards(cx: &mut TestAppContext) {
        let (vcx, id, editor) = console_with(cx, "en", "a x a\n", 0);
        open_replace(vcx, id, "a", "b");
        let find = vcx.cx.read(|cx| find_bar::focus_order(id, cx));
        let rep = vcx.cx.read(|cx| find_bar::replace_focus_order(id, cx));
        let step = |vcx: &mut VisualTestContext, from: &gpui::FocusHandle, key: &str| {
            in_window(vcx, |window, cx| window.focus(from, cx));
            vcx.run_until_parked();
            vcx.simulate_keystrokes(key);
            vcx.run_until_parked();
            focused(vcx)
        };
        assert_eq!(
            step(vcx, &find[0], "shift-tab"),
            Some(rep[0].clone()),
            "to the chevron"
        );
        assert_eq!(
            step(vcx, &find[0], "tab"),
            Some(find[1].clone()),
            "to Match case"
        );
        assert_eq!(
            step(vcx, &rep[1], "shift-tab"),
            Some(find[8].clone()),
            "to close"
        );
        assert_eq!(
            step(vcx, &rep[1], "tab"),
            Some(rep[2].clone()),
            "to Preserve case"
        );
        assert_eq!(
            step(vcx, &find[1], "shift-tab"),
            Some(find[0].clone()),
            "back in"
        );
        // In the editor Shift+Tab outdents and keeps the focus.
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        in_window(vcx, |_, cx| {
            editor.update(cx, |v, cx| {
                v.set_text("    a\n", cx);
                v.select_range(5..5, cx);
            })
        });
        vcx.simulate_keystrokes("shift-tab");
        vcx.run_until_parked();
        assert!(editor_has_focus(vcx, &editor));
        let outdented = text(vcx, &editor);
        assert!(
            outdented.ends_with("a\n") && outdented.len() < 6,
            "{outdented:?}"
        );
    }

    // ## m5-t12a fix round 1

    /// Types a line break at the end of `editor`'s text: an earlier edit, which ⌘Z must undo
    /// after a Replace all that changed nothing.
    fn earlier_edit(vcx: &mut VisualTestContext, editor: &Entity<EditorView>) {
        let end = text(vcx, editor).len();
        in_window(vcx, |window, cx| {
            editor.update(cx, |v, cx| {
                v.select_range(end..end, cx);
                v.run_command("editor.newline", window, cx);
            });
        });
        vcx.run_until_parked();
    }

    /// I1: Replace all is disabled while there is nothing to replace (no match; a `^` query,
    /// whose zero-length matches find passes over too): its key edits nothing and says nothing.
    /// With matches that all read as the replacement already, it runs and says "Nothing to
    /// replace" without the undo hint, and ⌘Z then undoes the earlier edit.
    #[gpui::test]
    fn replace_all_with_nothing_to_change_edits_nothing_and_never_says_replaced(
        cx: &mut TestAppContext,
    ) {
        let (vcx, id, editor) = console_with(cx, "en", "a x a", 0);
        earlier_edit(vcx, &editor);
        open_replace(vcx, id, "zz", "b");
        assert!(!run(vcx, "editor.replace_all"), "no match: disabled");
        press(vcx, "editor.replace_all", "FindBar");
        assert_eq!(text(vcx, &editor), "a x a\n");
        assert_eq!(note(vcx), None);
        // A `^`: zero-length matches only.
        in_window(vcx, |window, cx| find_bar::flip_toggle(id, 2, window, cx));
        in_window(vcx, |window, cx| find_bar::set_query(id, "^", window, cx));
        vcx.run_until_parked();
        assert!(
            !run(vcx, "editor.replace_all"),
            "zero-length only: disabled"
        );
        press(vcx, "editor.replace_all", "FindBar");
        assert_eq!(text(vcx, &editor), "a x a\n");
        assert_eq!(note(vcx), None, "no undo hint");
        // Every match already reads as the replacement.
        in_window(vcx, |window, cx| find_bar::flip_toggle(id, 2, window, cx));
        in_window(vcx, |window, cx| find_bar::set_query(id, "a", window, cx));
        vcx.cx.update(|cx| find_bar::set_replacement(id, "a", cx));
        vcx.run_until_parked();
        press(vcx, "editor.replace_all", "FindBar");
        assert_eq!(text(vcx, &editor), "a x a\n");
        assert_eq!(
            note(vcx).as_deref(),
            Some("Nothing to replace: no match would change.")
        );
        undo(vcx, &editor);
        assert_eq!(text(vcx, &editor), "a x a", "⌘Z undid the earlier edit");
    }

    /// Minor 6: a CRLF document with Turkish letters, a regex Replace all, then undo: the text
    /// is byte-exact each way (the line breaks and the multi-byte letters untouched).
    #[gpui::test]
    fn a_crlf_turkish_document_replaces_and_undoes_byte_exact(cx: &mut TestAppContext) {
        let doc = "İl ş\r\nşehir İl\r\nyok\r\n";
        let (vcx, id, editor) = console_with(cx, "en", doc, 0);
        press(vcx, "editor.replace", "Editor");
        in_window(vcx, |window, cx| find_bar::flip_toggle(id, 2, window, cx));
        in_window(vcx, |window, cx| {
            find_bar::set_query(id, r"ş(\w*)", window, cx)
        });
        vcx.cx.update(|cx| find_bar::set_replacement(id, "S$1", cx));
        vcx.run_until_parked();
        press(vcx, "editor.replace_all", "FindBar");
        assert_eq!(
            text(vcx, &editor).as_bytes(),
            "İl S\r\nSehir İl\r\nyok\r\n".as_bytes()
        );
        let said = note(vcx).expect("the note");
        assert!(said.starts_with("Replaced 2 · "), "{said}");
        undo(vcx, &editor);
        assert_eq!(text(vcx, &editor).as_bytes(), doc.as_bytes());
    }
}
