//! The workspace shell (Task 13): runtime language and theme switches, layers, registered tab
//! content, the key-capture hook, layout restore and startup diagnostics. Line 4 of the full test
//! set runs it with `scene-check` and `pseudo`.

mod support;

use std::time::Duration;

use gpui::{Focusable as _, TestAppContext};
use hacivat_app::theme_pref::theme_mode_for;
use hacivat_l10n::{LoadDiag, ids};
use hacivat_settings::ThemePref;
use hacivat_ui::l10n::{EnglishDefaults, UiTextProvider as _};
use hacivat_ui::panes::Axis;
use hacivat_ui::toast::ToastKind;
use hacivat_ui_core::gpui_surface::WindowAppearance;
use hacivat_ui_core::theme::{LIGHT, Theme, ThemeMode};
use support::*;

#[gpui::test]
fn switching_language_rerenders_without_restart(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    assert_eq!(palette_label(vcx), "Search or run a command");
    switch_to(vcx, "tr");
    vcx.run_until_parked();
    assert_eq!(palette_label(vcx), "Ara veya komut çalıştır");
    assert_eq!(panel_title(vcx), "GEZGİN");
}

#[gpui::test]
fn two_rapid_switches_last_wins(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    switch_to(vcx, "tr");
    switch_to(vcx, "en");
    vcx.run_until_parked();
    assert_eq!(palette_label(vcx), "Search or run a command");
}

#[gpui::test]
fn toast_rerenders_after_language_switch(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    push_toast(vcx, ids::hv::STATUS_NO_CONNECTION.id, ToastKind::Info);
    assert_eq!(toast_texts(vcx), ["No connection"]);
    switch_to(vcx, "tr");
    vcx.run_until_parked();
    assert_eq!(toast_texts(vcx), ["Bağlantı yok"]);
}

#[gpui::test]
fn dialog_rerenders_after_language_switch(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    open_dialog_ids(
        vcx,
        ids::hv::CAPSULE_NO_CONNECTION.id,
        ids::hv::EXPLORER_EMPTY.id,
    );
    assert_eq!(
        (dialog_title(vcx), dialog_body(vcx)),
        ("No connection".into(), "No connections yet".into())
    );
    switch_to(vcx, "tr");
    vcx.run_until_parked();
    assert_eq!(
        (dialog_title(vcx), dialog_body(vcx)),
        ("Bağlantı yok".into(), "Henüz bağlantı yok".into())
    );
    assert_eq!(layer_ids(vcx), ["dialog"]);
}

#[gpui::test]
fn theme_switch_is_live(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    apply(vcx, ThemePref::Light);
    vcx.run_until_parked();
    assert_eq!(root_bg(vcx), LIGHT.colors.ground.to_hsla());
    assert_eq!(vcx.read(|cx| Theme::get(cx).mode), ThemeMode::Light);
}

#[test]
fn system_theme_follows_appearance() {
    assert_eq!(
        theme_mode_for(ThemePref::System, WindowAppearance::VibrantLight),
        ThemeMode::Light
    );
    assert_eq!(
        theme_mode_for(ThemePref::Dark, WindowAppearance::Light),
        ThemeMode::Dark
    );
}

#[cfg(feature = "scene-check")]
#[gpui::test]
fn one_filled_badge_holds(cx: &mut TestAppContext) {
    use hacivat_ui_core::named_rules::assert_one_filled_badge;
    use hacivat_ui_core::theme::DARK;
    let vcx = shell_demo(cx);
    vcx.update(|w, _| assert_one_filled_badge(w, DARK.colors.cp_fill.to_hsla(), true));
    let vcx = shell(cx, "en");
    vcx.update(|w, _| assert_one_filled_badge(w, DARK.colors.cp_fill.to_hsla(), false));
}

#[gpui::test]
fn layout_round_trips_through_workspace_json(cx: &mut TestAppContext) {
    let root = temp_root();
    let vcx = shell_at(cx, root.as_path(), "en");
    workspace(vcx).update_in(vcx, |w, win, cx| {
        w.split_focused(Axis::Horizontal, win, cx);
        w.new_console_tab(win, cx);
    });
    vcx.executor().advance_clock(Duration::from_millis(600));
    vcx.run_until_parked();
    let before = layout(vcx);
    assert_eq!(before.0.panes.len(), 2);
    close_all_windows(vcx);
    let vcx2 = shell_at(cx, root.as_path(), "en");
    assert_eq!(layout(vcx2), before); // layout() = (PaneTree, TileLayout)
}

#[gpui::test]
fn corrupt_overlay_keeps_language_and_reports_diag(cx: &mut TestAppContext) {
    let root = temp_root();
    write(
        root.as_path().join("config/locales/tr/hacivat-ui.ftl"),
        "hv-explorer-empty = Bağlantı yok gibi\n!!junk\n",
    );
    let vcx = shell_at(cx, root.as_path(), "tr");
    assert_eq!(panel_title(vcx), "GEZGİN");
    assert_eq!(explorer_empty(vcx), "Bağlantı yok gibi");
    assert_eq!(
        l10n_diags(vcx)
            .iter()
            .filter(|d| matches!(d, LoadDiag::Junk { .. }))
            .count(),
        1
    );
}

#[cfg(feature = "pseudo")]
#[gpui::test]
fn every_label_in_shell_is_from_fluent_or_exempt(cx: &mut TestAppContext) {
    use hacivat_ui::text::TextSource;
    let vcx = shell(cx, "en-XA");
    enable_registry(vcx);
    vcx.run_until_parked();
    let f = registry_frame(vcx);
    let fluent: Vec<_> = f
        .iter()
        .filter(|r| r.source == TextSource::Fluent)
        .collect();
    assert!(fluent.len() >= 10, "{}", fluent.len());
    for r in fluent {
        assert!(
            r.text.starts_with('[') && r.text.ends_with(']'),
            "{}: {}",
            r.path,
            r.text
        );
    }
    assert!(f.iter().any(|r| r.text == "[HACIVAT]")); // the brand is wrapped but not transformed (F6)
}

#[gpui::test]
fn layers_escape_pops_topmost_and_restores_focus(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    let base = focus_test_input(vcx); // a TextInput inside a test-registered tab
    push_test_layer(vcx, "a", "LayerA");
    let a_focus = focused(vcx);
    push_test_layer(vcx, "b", "LayerB");
    assert_eq!(
        context_stack(vcx).0,
        ["Workspace", "Test", "LayerA", "LayerB"]
    );
    vcx.simulate_keystrokes("escape");
    assert_eq!(layer_ids(vcx), ["a"]);
    assert_eq!(focused(vcx), a_focus);
    vcx.simulate_keystrokes("escape");
    assert!(layer_ids(vcx).is_empty());
    assert_eq!(focused(vcx), Some(base));
}

#[gpui::test]
fn registered_tab_content_renders_and_titles_follow_language(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    register_test_tab(vcx, "test", ids::hv::PANEL_EXPLORER.id); // title TextFn from the ID
    workspace(vcx).update_in(vcx, |w, win, cx| w.open_registered_tab("test", win, cx));
    assert_eq!(tab_title(vcx), "EXPLORER");
    assert!(vcx.debug_bounds("test-tab-content").is_some());
    workspace(vcx).update_in(vcx, |w, win, cx| w.open_registered_tab("test", win, cx));
    assert_eq!(tab_count(vcx), 2); // Console 1 + one test tab, not two
    switch_to(vcx, "tr");
    vcx.run_until_parked();
    assert_eq!(tab_title(vcx), "GEZGİN");
}

#[gpui::test]
fn key_capture_hook_runs_before_children(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    let input = focus_test_input(vcx);
    let seen = install_recording_hook(vcx, "ctrl-j"); // returns true only for ctrl-j
    vcx.simulate_keystrokes("ctrl-j");
    assert_eq!(
        seen.take(),
        vec![("ctrl-j".to_string(), vec!["Workspace", "Test"])]
    );
    assert_eq!(input_value(vcx, &input), "");
    vcx.simulate_input("x");
    assert_eq!(input_value(vcx, &input), "x");
}

#[gpui::test]
fn invalid_settings_value_shows_toast(cx: &mut TestAppContext) {
    let root = temp_root();
    write(
        root.as_path().join("config/settings.toml"),
        "[ui]\ntheme = 3\n",
    );
    let vcx = shell_at(cx, root.as_path(), "en");
    let t = toast_texts(vcx);
    assert_eq!(t.len(), 1);
    assert!(
        t[0].starts_with("Some settings could not be read") && t[0].contains("ui.theme"),
        "{}",
        t[0]
    );
}

#[test]
fn english_defaults_match_l10n_for_every_hui_message() {
    let (e, l) = (EnglishDefaults::new(), l10n_en());
    for id in message_ids_in(&workspace_file("locales/en/hui.ftl")) {
        assert_eq!(
            e.text(&id, &sample_ui_args(&id)).to_string(),
            l.t_dynamic(&id, sample_arg_values(&id)),
            "{id}"
        ); // samples: counts = 2, text vars = "x"
    }
}

// ---- fix round 1 -----------------------------------------------------------------------------

fn settings_file(root: &std::path::Path) -> String {
    std::fs::read_to_string(root.join("config/settings.toml")).unwrap_or_default()
}

#[gpui::test(iterations = 20)]
fn rapid_setting_changes_persist_the_last_value(cx: &mut TestAppContext) {
    use hacivat_app::shell::update_settings;
    use hacivat_settings::LanguagePref;
    let root = temp_root();
    let vcx = shell_at(cx, root.as_path(), "en");
    // ## m5-t01c fix round 2 (R-M5-46 revised, named exception): the shell starts in "en" (set
    // in memory by the harness, so the writer's base is "en"); ending on "en" would change
    // nothing against that base and write nothing, so the changes end on "tr".
    vcx.cx.update(|cx| {
        for tag in ["tr", "en", "tr", "en", "en", "tr"] {
            update_settings(cx, |s| s.ui.language = LanguagePref::Tag(tag.to_string()));
        }
    });
    vcx.run_until_parked();
    let file = settings_file(root.as_path());
    assert!(file.contains("language = \"tr\""), "{file}");
}

// ## m5-t01c fix round 2 (R-M5-46 revised): the writer's base advances after each write, and a
// key the user did not change is never written.
#[gpui::test]
fn the_settings_writer_writes_changes_back_and_keeps_hand_edits(cx: &mut TestAppContext) {
    use hacivat_app::shell::update_settings;
    use hacivat_settings::{KeymapPreset, LanguagePref};
    let root = temp_root();
    let vcx = shell_at(cx, root.as_path(), "en");
    // A → B, written; then B → A, written back (the base moved to B).
    for tag in ["tr", "en"] {
        vcx.cx.update(|cx| {
            update_settings(cx, |s| s.ui.language = LanguagePref::Tag(tag.to_string()));
        });
        vcx.run_until_parked();
        let file = settings_file(root.as_path());
        assert!(file.contains(&format!("language = \"{tag}\"")), "{file}");
    }
    // A hand edit while the app runs survives a save of another setting.
    let path = root.join("config/settings.toml");
    let edited = settings_file(root.as_path()).replace("[ui]", "[ui]\ntheme = \"light\" # by hand");
    std::fs::write(&path, &edited).unwrap();
    vcx.cx.update(|cx| {
        update_settings(cx, |s| s.keymap.preset = KeymapPreset::Datagrip);
    });
    vcx.run_until_parked();
    let file = settings_file(root.as_path());
    assert!(file.contains("theme = \"light\" # by hand"), "{file}");
    assert!(file.contains("preset = \"datagrip\""), "{file}");
}

#[gpui::test]
fn a_layout_change_survives_a_close_within_the_debounce(cx: &mut TestAppContext) {
    let root = temp_root();
    let vcx = shell_at(cx, root.as_path(), "en");
    workspace(vcx).update_in(vcx, |w, win, cx| w.split_focused(Axis::Vertical, win, cx));
    let before = layout(vcx);
    assert_eq!(before.0.panes.len(), 2);
    close_all_windows(vcx); // no clock advance: the 500 ms debounce has not run
    let vcx2 = shell_at(cx, root.as_path(), "en");
    assert_eq!(layout(vcx2), before);
}

#[gpui::test]
fn a_layout_change_is_written_when_the_app_quits(cx: &mut TestAppContext) {
    let root = temp_root();
    let vcx = shell_at(cx, root.as_path(), "en");
    workspace(vcx).update_in(vcx, |w, win, cx| w.toggle_explorer(win, cx));
    let path = root.as_path().join("data/workspace.json");
    assert!(!path.exists());
    cx.quit();
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("\"explorer_visible\": false"), "{saved}");
}

#[gpui::test]
fn an_inconsistent_workspace_json_is_set_aside(cx: &mut TestAppContext) {
    let root = temp_root();
    write(
        root.as_path().join("data/workspace.json"),
        "{\"version\": 1, \"tiles\": {\"explorer_w\": 1.0}, \"oops\": true}",
    );
    let vcx = shell_at(cx, root.as_path(), "en");
    assert_eq!(tab_count(vcx), 1);
    let set_aside: Vec<String> = std::fs::read_dir(root.as_path().join("data"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("workspace.json.corrupt-"))
        .collect();
    assert_eq!(set_aside.len(), 1, "{set_aside:?}");
}

#[gpui::test]
fn restored_tiles_are_clamped_to_the_window(cx: &mut TestAppContext) {
    let root = temp_root();
    let vcx = shell_at(cx, root.as_path(), "en");
    workspace(vcx).update_in(vcx, |w, win, cx| w.new_console_tab(win, cx));
    close_all_windows(vcx);
    let path = root.as_path().join("data/workspace.json");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"editor_h\": 322.0", "\"editor_h\": 100000.0");
    std::fs::write(&path, text).unwrap();
    let vcx2 = shell_at(cx, root.as_path(), "en");
    let (_, tiles) = layout(vcx2);
    assert!(
        tiles.editor_h < 2000.0 && tiles.editor_h >= 120.0,
        "{}",
        tiles.editor_h
    );
    assert_eq!(tab_count(vcx2), 2);
}

#[gpui::test]
fn session_overrides_never_write_settings(cx: &mut TestAppContext) {
    use hacivat_app::shell::update_settings;
    use hacivat_app::{SessionOverrides, Startup, start};
    use hacivat_l10n::OsLocale;
    use hacivat_settings::LocalPaths;
    let root = temp_root();
    let paths = LocalPaths::under(root.as_path());
    paths.ensure_dirs().unwrap();
    let outcome = hacivat_settings::load(&paths.settings_toml());
    let overrides = SessionOverrides {
        theme: Some(ThemePref::Light),
        language: Some("tr".to_string()),
    };
    let startup = Startup::with_overrides(paths, outcome, OsLocale::default(), &overrides);
    cx.update(|cx| {
        start(cx, startup, None).unwrap();
        stop_core_runtime_at_test_end(cx);
        assert_eq!(Theme::get(cx).mode, ThemeMode::Light);
        update_settings(cx, |s| s.ui.theme = ThemePref::Dark);
    });
    cx.run_until_parked();
    assert!(!root.as_path().join("config/settings.toml").exists());
}

// ## m3b-ci (controller fix): the empty explorer's filter placeholder ellipsizes. CI run
// 44051024805 (Linux) found it clipped in the pseudo locales: Linux fonts are wider, so the
// text ran past the field. The same happens on any platform once the explorer is dragged
// narrow, which this checks: at the narrowest explorer the placeholder is cut with an
// ellipsis, never clipped.
#[gpui::test]
fn the_explorer_filter_placeholder_ellipsizes_in_a_narrow_explorer(cx: &mut TestAppContext) {
    let root = temp_root();
    let vcx = shell_at(cx, root.as_path(), "en");
    workspace(vcx).update_in(vcx, |w, win, cx| w.new_console_tab(win, cx));
    close_all_windows(vcx);
    let path = root.as_path().join("data/workspace.json");
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("\"explorer_w\": 276.0"), "{saved}");
    std::fs::write(
        &path,
        saved.replace("\"explorer_w\": 276.0", "\"explorer_w\": 120.0"),
    )
    .unwrap();
    let vcx2 = shell_at(cx, root.as_path(), "en");
    assert_eq!(layout(vcx2).1.explorer_w, 120.0);
    enable_registry(vcx2);
    let frame = registry_frame(vcx2);
    let filter = frame
        .iter()
        .find(|r| r.path.ends_with("#explorer-filter"))
        .expect("the explorer filter is drawn");
    assert_eq!(filter.text.as_ref(), "Filter connections");
    assert!(filter.truncated, "{filter:?}");
    assert!(!filter.clipped, "{filter:?}");
}

// ## demofix-1 (PO demo F7): a seam can be found and grabbed.
/// Every tile seam is an 8 px band with a visible grip on its middle (`text-3`), and the seam
/// the pointer is on shows a 2 px `blue` line; a drag from the band moves the seam.
#[gpui::test]
fn every_seam_has_a_visible_grip_and_a_hover_line(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    use hacivat_app::shell::tiles::{GRIP_LONG_PX, GRIP_SHORT_PX, SEAM_GRAB_PX};
    let vcx = shell(cx, "en");
    vcx.run_until_parked();
    for (name, vertical) in [("explorer", true), ("connection", false), ("editor", false)] {
        let band = vcx
            .debug_bounds(Box::leak(format!("seam-grab-{name}").into_boxed_str()))
            .unwrap_or_else(|| panic!("the {name} seam's band"));
        let grip = vcx
            .debug_bounds(Box::leak(format!("seam-grip-{name}").into_boxed_str()))
            .unwrap_or_else(|| panic!("the {name} seam's grip"));
        let (across, along) = if vertical {
            (band.size.width, (grip.size.width, grip.size.height))
        } else {
            (band.size.height, (grip.size.height, grip.size.width))
        };
        assert_eq!(f32::from(across), SEAM_GRAB_PX, "{name}");
        assert_eq!(
            (f32::from(along.0), f32::from(along.1)),
            (GRIP_SHORT_PX, GRIP_LONG_PX),
            "{name}"
        );
        assert!(
            band.contains(&grip.center()),
            "{name}: the grip on its band"
        );
    }
    #[cfg(feature = "scene-check")]
    {
        use hacivat_app::shell::tiles::SEAM_HOT_PX;
        let (text_3, blue) = vcx.update(|_, cx| {
            let c = &hacivat_ui_core::theme::Theme::get(cx).tokens.colors;
            (
                gpui::Rgba::from(c.text_3.to_hsla()),
                gpui::Rgba::from(c.blue.to_hsla()),
            )
        });
        let fills = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, _| {
                let s = window.scale_factor();
                window
                    .rendered_scene()
                    .quads
                    .iter()
                    .filter_map(|q| {
                        let fill = gpui::Rgba::from(q.background.as_solid()?);
                        Some((fill, q.bounds.size.width.0 / s, q.bounds.size.height.0 / s))
                    })
                    .collect::<Vec<_>>()
            })
        };
        let same = |a: gpui::Rgba, b: gpui::Rgba| {
            [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.a, b.a)]
                .iter()
                .all(|(x, y)| (x - y).abs() <= 1.0 / 255.0)
        };
        let before = fills(vcx);
        let grips = before
            .iter()
            .filter(|q| {
                same(q.0, text_3)
                    && (q.1 - GRIP_LONG_PX).abs().min((q.2 - GRIP_LONG_PX).abs()) < 0.5
            })
            .count();
        assert_eq!(grips, 3, "a text-3 grip per seam");
        // The pointer on the editor seam: its line shows, blue and 2 px tall.
        let band = vcx.debug_bounds("seam-grab-editor").unwrap();
        vcx.simulate_mouse_move(band.center(), None::<MouseButton>, Modifiers::none());
        vcx.run_until_parked();
        let after = fills(vcx);
        assert!(
            after
                .iter()
                .any(|q| same(q.0, blue) && (q.2 - SEAM_HOT_PX).abs() < 0.5 && q.1 > 100.0),
            "the hover line"
        );
    }
    // A drag from the band (away from its centre line) moves the seam.
    let band = vcx.debug_bounds("seam-grab-editor").unwrap();
    let before = layout(vcx).1.editor_h;
    let from = point(band.center().x, band.top() + px(1.0));
    let to = point(from.x, from.y + px(60.0));
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    let after = layout(vcx).1.editor_h;
    assert!((after - before - 60.0).abs() < 4.0, "{before} -> {after}");
    // Fix round 1 (m5): the same seam from the keyboard, through the palette's commands.
    use hacivat_app::commands::registry::RESULTS_STEP_PX;
    assert!(run(vcx, "workspace.results_smaller"), "the command ran");
    vcx.run_until_parked();
    assert_eq!(layout(vcx).1.editor_h, after + RESULTS_STEP_PX);
    assert!(run(vcx, "workspace.results_larger"), "the command ran");
    assert!(run(vcx, "workspace.results_larger"), "the command ran");
    vcx.run_until_parked();
    assert_eq!(layout(vcx).1.editor_h, after - RESULTS_STEP_PX);
}
// ## demofix-1

// ## m4b-demofix-5 (F21, F22, R-DF-4): pane splits have a draggable divider and a 120 px floor.

/// The ratio of the split at `path` (`PaneTree::node_at`).
fn split_ratio(vcx: &gpui::VisualTestContext, path: &[bool]) -> f32 {
    match layout(vcx).0.node_at(path) {
        Some(hacivat_ui::panes::PaneNode::Split { ratio, .. }) => *ratio,
        other => panic!("no split at {path:?}: {other:?}"),
    }
}

/// The bounds the last frame drew `selector` at.
fn drawn(vcx: &mut gpui::VisualTestContext, selector: &str) -> gpui::Bounds<gpui::Pixels> {
    vcx.debug_bounds(Box::leak(selector.to_string().into_boxed_str()))
        .unwrap_or_else(|| panic!("`{selector}` is drawn"))
}

/// Presses at `from`, moves to `to` with the button held, and releases there.
fn drag(
    vcx: &mut gpui::VisualTestContext,
    from: gpui::Point<gpui::Pixels>,
    to: gpui::Point<gpui::Pixels>,
) {
    use gpui::{Modifiers, MouseButton};
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
}

/// After "Split right" the seam between the two panes is a tile seam's divider: an 8 px band
/// centred on it with the grip on its middle. Dragging it moves the seam live, stops where
/// either pane would be under 120 px, never moves the focus, and the ratio is saved. The
/// palette's "Pane: larger / smaller" move it from the keyboard.
#[gpui::test]
fn a_split_has_a_divider_that_drags_and_keeps_each_pane_at_120_px(cx: &mut TestAppContext) {
    use gpui::{point, px};
    use hacivat_app::commands::registry::PANE_STEP_PX;
    use hacivat_app::shell::tiles::{GRIP_LONG_PX, GRIP_SHORT_PX, SEAM_GRAB_PX};
    use hacivat_ui::panes::MIN_PANE_PX;
    let root = temp_root();
    let vcx = shell_at(cx, root.as_path(), "en");
    assert!(
        !run(vcx, "workspace.pane_wider"),
        "one pane: nothing to resize"
    );
    assert!(run(vcx, "workspace.split_right"));
    let split = drawn(vcx, "pane-split-pane-root");
    let band = drawn(vcx, "seam-grab-pane-root");
    let grip = drawn(vcx, "seam-grip-pane-root");
    let w = f32::from(split.size.width);
    assert_eq!(f32::from(band.size.width), SEAM_GRAB_PX);
    assert_eq!(band.size.height, split.size.height);
    assert_eq!(
        (f32::from(grip.size.width), f32::from(grip.size.height)),
        (GRIP_SHORT_PX, GRIP_LONG_PX)
    );
    assert!(band.contains(&grip.center()), "the grip on its band");
    // Centred on the 1 px seam right of the first pane.
    let seam = f32::from(split.left()) + 0.5 * w + 0.5;
    assert!(
        (f32::from(band.center().x) - seam).abs() < 0.5,
        "{band:?} {seam}"
    );
    // A press on the band's left edge (over the first pane) is the divider's, not the pane's:
    // the second pane keeps the focus, and so does its content.
    let focused = layout(vcx).0.focused;
    let focus = in_window(vcx, |window, cx| window.focused(cx));
    let first = 0.5 * w;
    let from = point(band.left() + px(1.0), band.center().y);
    drag(vcx, from, point(from.x + px(100.0), from.y));
    let moved = split_ratio(vcx, &[]) * w;
    assert!((moved - (first + 100.0)).abs() < 4.0, "{first} -> {moved}");
    assert_eq!(layout(vcx).0.focused, focused, "the pane focus stays");
    assert_eq!(in_window(vcx, |window, cx| window.focused(cx)), focus);
    // The floor on either side.
    let band = drawn(vcx, "seam-grab-pane-root");
    drag(
        vcx,
        band.center(),
        point(split.right() - px(10.0), band.center().y),
    );
    let right = w - 1.0 - split_ratio(vcx, &[]) * w;
    assert!((right - MIN_PANE_PX).abs() < 0.01, "{right}");
    let band = drawn(vcx, "seam-grab-pane-root");
    drag(
        vcx,
        band.center(),
        point(split.left() + px(3.0), band.center().y),
    );
    let left = split_ratio(vcx, &[]) * w;
    assert!((left - MIN_PANE_PX).abs() < 0.01, "{left}");
    // The keyboard: the focused (second) pane grows and shrinks by a step, within the floor.
    assert!(run(vcx, "workspace.pane_wider"));
    assert!(
        (split_ratio(vcx, &[]) * w - left).abs() < 0.01,
        "at its widest already"
    );
    assert!(run(vcx, "workspace.pane_narrower"));
    let after = split_ratio(vcx, &[]) * w;
    assert!((after - (left + PANE_STEP_PX)).abs() < 0.01, "{after}");
    // The ratio is saved like every other layout change.
    vcx.executor().advance_clock(Duration::from_millis(600));
    vcx.run_until_parked();
    let before = layout(vcx);
    close_all_windows(vcx);
    let vcx2 = shell_at(cx, root.as_path(), "en");
    assert_eq!(layout(vcx2), before);
}

/// Nested splits each get their own divider; dragging the inner one leaves the outer one.
#[gpui::test]
fn nested_splits_each_have_their_own_divider(cx: &mut TestAppContext) {
    use gpui::{point, px};
    use hacivat_ui::panes::MIN_PANE_PX;
    let vcx = shell(cx, "en");
    // pane 0 | (pane 1 over pane 2).
    assert!(run(vcx, "workspace.split_right"));
    assert!(run(vcx, "workspace.split_down"));
    let outer = drawn(vcx, "pane-split-pane-root");
    let inner = drawn(vcx, "pane-split-pane-1");
    let band = drawn(vcx, "seam-grab-pane-1");
    assert_eq!(
        band.size.width, inner.size.width,
        "the inner seam runs across its split"
    );
    let h = f32::from(inner.size.height);
    let ratio = split_ratio(vcx, &[]);
    drag(
        vcx,
        band.center(),
        point(band.center().x, band.center().y + px(40.0)),
    );
    let top = split_ratio(vcx, &[true]) * h;
    assert!((top - (0.5 * h + 40.0)).abs() < 2.0, "{top}");
    assert_eq!(split_ratio(vcx, &[]), ratio, "the outer seam stays");
    // The outer one, dragged to the right edge, leaves the stacked panes 120 px.
    let band = drawn(vcx, "seam-grab-pane-root");
    drag(
        vcx,
        band.center(),
        point(outer.right() - px(2.0), band.center().y),
    );
    let w = f32::from(outer.size.width);
    let right = w - 1.0 - split_ratio(vcx, &[]) * w;
    assert!((right - MIN_PANE_PX).abs() < 0.01, "{right}");
}

/// R-DF-4: "Split right" and "Split down" are refused where a half of the focused pane would be
/// under 120 px, and allowed again when the window grows. A seam or divider drag ends when the
/// window goes inactive.
#[gpui::test]
fn a_split_is_refused_where_a_half_would_be_under_120_px(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px, size};
    // The centre column is 1163 px: three halvings leave the focused pane 143 px.
    let vcx = shell(cx, "en");
    for _ in 0..3 {
        assert!(run(vcx, "workspace.split_right"));
    }
    assert!(!run(vcx, "workspace.split_right"), "refused at the floor");
    assert_eq!(layout(vcx).0.panes.len(), 4);
    // The 322 px editor tile is split down once; its lower half (160 px) is not.
    assert!(run(vcx, "workspace.split_down"));
    assert!(!run(vcx, "workspace.split_down"), "refused at the floor");
    assert_eq!(layout(vcx).0.panes.len(), 5);
    // The direct call is refused too (the command's body checks the same room).
    workspace(vcx).update_in(vcx, |w, win, cx| w.split_focused(Axis::Vertical, win, cx));
    assert_eq!(layout(vcx).0.panes.len(), 5);
    // A wider window has room for another split right of the focused pane.
    vcx.simulate_resize(size(px(2400.0), px(900.0)));
    vcx.run_until_parked();
    assert!(run(vcx, "workspace.split_right"), "room again");
    // A drag ends when the window goes inactive: a later move with the button down moves
    // nothing.
    in_window(vcx, |window, _| window.activate_window());
    vcx.run_until_parked();
    let band = drawn(vcx, "seam-grab-pane-root");
    vcx.simulate_mouse_down(band.center(), MouseButton::Left, Modifiers::none());
    vcx.deactivate_window();
    let ratio = split_ratio(vcx, &[]);
    vcx.simulate_mouse_move(
        point(band.center().x + px(80.0), band.center().y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.run_until_parked();
    assert_eq!(split_ratio(vcx, &[]), ratio, "the drag ended");
}

/// A shell (with the app's consoles, over a fake driver) restored from a `workspace.json` with
/// `n` panes side by side, the last focused.
fn shell_with_panes_side_by_side(
    cx: &mut TestAppContext,
    n: u32,
) -> &'static mut gpui::VisualTestContext {
    use hacivat_driver::fake::FakeDriver;
    use hacivat_proto::DbmsKind;
    use hacivat_ui::panes::{PaneId, PaneTree, TabId};
    let mut panes = PaneTree::new(TabId(0));
    let mut last = PaneId(0);
    for tab in 1..n {
        last = panes.split(last, Axis::Horizontal, TabId(tab));
    }
    let tabs: Vec<_> = (0..n)
        .map(|n| serde_json::json!({"id": n, "kind": "console", "n": n + 1}))
        .collect();
    let value = serde_json::json!({
        "tiles": serde_json::to_value(hacivat_app::shell::TileLayout::default()).unwrap(),
        "panes": serde_json::to_value(&panes).unwrap(),
        "tabs": tabs,
    });
    let vcx = shell_with_fake_prepared(
        cx,
        "en",
        FakeDriver::new(DbmsKind::Postgres),
        move |paths| {
            hacivat_settings::workspace_state::save(
                &paths.workspace_json(),
                hacivat_app::shell::workspace::WORKSPACE_STATE_VERSION,
                &value,
            )
            .expect("workspace.json");
        },
    );
    assert_eq!(
        layout(vcx).0.panes.len(),
        n as usize,
        "the layout was restored"
    );
    vcx
}

/// The explorer's right edge as the last frame drew it (its seam's band is centred on the
/// 1 px seam right of it).
fn drawn_explorer_w(vcx: &mut gpui::VisualTestContext) -> f32 {
    f32::from(drawn(vcx, "seam-grab-explorer").center().x) - 0.5
}

/// A shrunk window draws the explorer narrower so the panes keep 120 px (fix round 1, I-3),
/// without changing the saved width (fix round 2, N-2); a window too small for that too keeps
/// every pane 120 px, the panes past the centre column's edge clipped, never squeezed (gpui
/// sets a window's minimum size only at open, so it cannot grow to fit them), and the focused
/// pane, cut off, hands the focus (the keyboard's too) to the nearest pane in view with a toast
/// (R-T22-2). "Focus next pane" then cycles through the panes in view only (N-1).
#[gpui::test]
fn panes_keep_120_px_when_the_window_is_too_narrow_for_them(cx: &mut TestAppContext) {
    use gpui::{px, size};
    use hacivat_app::console::Consoles;
    use hacivat_ui::panes::{MIN_PANE_PX, PaneId};
    // Six panes (725 px at the floor) fit a 960 px window once the explorer gives way.
    let vcx = shell_with_panes_side_by_side(cx, 6);
    vcx.simulate_resize(size(px(960.0), px(600.0)));
    vcx.run_until_parked();
    assert_eq!(
        drawn_explorer_w(vcx),
        960.0 - 1.0 - (6.0 * MIN_PANE_PX + 5.0),
        "the explorer gave way"
    );
    assert_eq!(
        layout(vcx).1.explorer_w,
        276.0,
        "the saved width is the user's"
    );
    assert!(toast_texts(vcx).is_empty(), "the focused pane is in view");
    // The toasts are the app's: one window at a time.
    close_all_windows(vcx);
    // Eight (967 px) do not: they keep 120 px each, and the focus moves into view.
    let vcx = shell_with_panes_side_by_side(cx, 8);
    let last = layout(vcx).0.focused;
    assert_eq!(last, PaneId(7), "the last pane is focused");
    // Pane 4 (the nearest in view once the window shrinks) shows a console with an editor.
    {
        use hacivat_app::console::view::fixtures;
        use hacivat_proto::EnvTag;
        use hacivat_ui::panes::TabId;
        add_profile(
            vcx,
            test_profile("orders-dev", Some(EnvTag::Dev), "10.0.4.11"),
        );
        let id = profile_id(vcx, "orders-dev");
        with_ws(vcx, |w, _, cx| assert!(w.focus_tab(TabId(4), cx)));
        let tab = in_window(vcx, |window, cx| {
            fixtures::open(id, "SELECT 1;", window, cx)
        })
        .expect("a console tab");
        wait_until(vcx, "the fixture console", |vcx| {
            vcx.cx.read(|cx| Consoles::by_tab(cx, tab)).is_some()
        });
        with_ws(vcx, |w, _, cx| assert!(w.focus_tab(TabId(7), cx)));
        vcx.run_until_parked();
    }
    vcx.simulate_resize(size(px(960.0), px(600.0)));
    vcx.run_until_parked();
    let mut path = String::from("pane-root");
    let mut left = drawn(vcx, "pane-split-pane-root").left();
    for _ in 0..7 {
        let band = drawn(vcx, &format!("seam-grab-{path}"));
        let pane = f32::from(band.center().x - left) - 0.5;
        assert!(pane >= MIN_PANE_PX - 0.5, "{path}: a pane {pane} px wide");
        left = band.center().x + px(0.5);
        path = if path == "pane-root" {
            "pane-1".to_string()
        } else {
            format!("{path}1")
        };
    }
    let focused = layout(vcx).0.focused;
    assert_ne!(focused, last, "the focus left the clipped pane");
    let tile = drawn(vcx, "editor-tile");
    let in_tile = |vcx: &mut gpui::VisualTestContext, pane: PaneId| {
        let at = drawn(vcx, &format!("pane-{}", pane.0));
        at.left() >= tile.left() - px(0.5) && at.right() <= tile.right() + px(0.5)
    };
    assert!(
        in_tile(vcx, focused),
        "the focused pane is inside the editor tile"
    );
    assert_eq!(
        toast_texts(vcx),
        ["The focused pane no longer fits the window: the focus moved to a pane in view."]
    );
    // ## m4b-demofix-5 fix round 2 (N-5): the keyboard went with it, to the console editor of
    // the pane now focused.
    let keyboard_on_editor = |vcx: &gpui::VisualTestContext| {
        let tab = workspace(vcx)
            .read_with(vcx, |w, _| w.active_tab())
            .expect("a tab");
        let editor = vcx.cx.read(|cx| {
            Consoles::by_tab(cx, tab)
                .and_then(|id| Consoles::get(cx, id))
                .and_then(|c| c.editor.clone())
        });
        let Some(editor) = editor else {
            return false;
        };
        let handle = vcx.cx.read(|cx| editor.focus_handle(cx));
        in_window(vcx, |window, _| handle.is_focused(window))
    };
    wait_until(
        vcx,
        "the focused pane's editor to take the keyboard",
        |vcx| keyboard_on_editor(vcx),
    );
    // ## m4b-demofix-5 fix round 2 (N-1): "Focus next pane" goes round the panes in view and
    // wraps to the first, never to a clipped one.
    let visible: Vec<PaneId> = (0..8).map(PaneId).filter(|p| in_tile(vcx, *p)).collect();
    assert!(visible.len() >= 2 && visible.len() < 8, "{visible:?}");
    let at = visible.iter().position(|p| *p == focused).expect("in view");
    for step in 1..=visible.len() + 1 {
        assert!(run(vcx, "workspace.focus_next_pane"));
        let want = visible[(at + step) % visible.len()];
        assert_eq!(layout(vcx).0.focused, want, "step {step}");
    }
    assert_eq!(toast_texts(vcx).len(), 1, "no toast from the cycle");
    stop_core_runtime_test(cx);
}

// ## m4b-demofix-5 fix round 2 (N-2)
/// A window shrunk and grown back draws the user's sizes again, and a layout saved while it is
/// shrunk keeps them: the room the panes take in a small window is never saved.
#[gpui::test]
fn a_shrunk_window_never_saves_the_room_it_gives_the_panes(cx: &mut TestAppContext) {
    use gpui::{px, size};
    use hacivat_ui::panes::{MIN_PANE_PX, PaneId, PaneTree, TabId};
    // Six columns side by side, the last split into four stacked panes: 725 px wide and
    // 483 px tall at the floor, more than the default 322 px editor tile.
    let root = temp_root();
    let mut panes = PaneTree::new(TabId(0));
    let mut last = PaneId(0);
    for tab in 1..6 {
        last = panes.split(last, Axis::Horizontal, TabId(tab));
    }
    for tab in 6..9 {
        last = panes.split(last, Axis::Vertical, TabId(tab));
    }
    let tabs: Vec<_> = (0..9)
        .map(|n| serde_json::json!({"id": n, "kind": "console", "n": n + 1}))
        .collect();
    let value = serde_json::json!({
        "tiles": serde_json::to_value(hacivat_app::shell::TileLayout::default()).unwrap(),
        "panes": serde_json::to_value(&panes).unwrap(),
        "tabs": tabs,
    });
    let paths = hacivat_settings::LocalPaths::under(root.as_path());
    paths.ensure_dirs().unwrap();
    hacivat_settings::workspace_state::save(
        &paths.workspace_json(),
        hacivat_app::shell::workspace::WORKSPACE_STATE_VERSION,
        &value,
    )
    .unwrap();
    let vcx = shell_at(cx, root.as_path(), "en");
    let user = layout(vcx).1;
    assert_eq!((user.explorer_w, user.editor_h), (276.0, 322.0));
    let tall = 4.0 * MIN_PANE_PX + 3.0;
    // Drawn: the editor tile tall enough for the stacked panes.
    let tile_h =
        |vcx: &mut gpui::VisualTestContext| f32::from(drawn(vcx, "editor-tile").size.height);
    assert_eq!(tile_h(vcx), tall);
    // Shrunk: the explorer gives way too.
    vcx.simulate_resize(size(px(960.0), px(700.0)));
    vcx.run_until_parked();
    assert_eq!(
        drawn_explorer_w(vcx),
        960.0 - 1.0 - (6.0 * MIN_PANE_PX + 5.0)
    );
    assert_eq!(tile_h(vcx), tall);
    // A save now (a new tab is a layout change) keeps the user's sizes.
    workspace(vcx).update_in(vcx, |w, win, cx| w.new_console_tab(win, cx));
    vcx.executor().advance_clock(Duration::from_millis(600));
    vcx.run_until_parked();
    let saved = std::fs::read_to_string(paths.workspace_json()).unwrap();
    assert!(saved.contains("\"explorer_w\": 276.0"), "{saved}");
    assert!(saved.contains("\"editor_h\": 322.0"), "{saved}");
    assert_eq!(layout(vcx).1, user);
    // Grown back: the user's explorer width is drawn again.
    vcx.simulate_resize(size(px(1440.0), px(900.0)));
    vcx.run_until_parked();
    assert_eq!(drawn_explorer_w(vcx), 276.0);
    assert_eq!(layout(vcx).1, user);
}

// ## m4b-demofix-5 pre-merge (M-1, M-2)
/// A shell restored with six columns, the last split into four stacked panes (the editor tile
/// is drawn 483 px tall, its saved size stays the default 322 px).
fn shell_with_stacked_panes(cx: &mut TestAppContext) -> &'static mut gpui::VisualTestContext {
    use hacivat_ui::panes::{PaneId, PaneTree, TabId};
    let root = temp_root();
    let mut panes = PaneTree::new(TabId(0));
    let mut last = PaneId(0);
    for tab in 1..6 {
        last = panes.split(last, Axis::Horizontal, TabId(tab));
    }
    for tab in 6..9 {
        last = panes.split(last, Axis::Vertical, TabId(tab));
    }
    let tabs: Vec<_> = (0..9)
        .map(|n| serde_json::json!({"id": n, "kind": "console", "n": n + 1}))
        .collect();
    let value = serde_json::json!({
        "tiles": serde_json::to_value(hacivat_app::shell::TileLayout::default()).unwrap(),
        "panes": serde_json::to_value(&panes).unwrap(),
        "tabs": tabs,
    });
    let paths = hacivat_settings::LocalPaths::under(root.as_path());
    paths.ensure_dirs().unwrap();
    hacivat_settings::workspace_state::save(
        &paths.workspace_json(),
        hacivat_app::shell::workspace::WORKSPACE_STATE_VERSION,
        &value,
    )
    .unwrap();
    let vcx = shell_at(cx, root.as_path(), "en");
    assert_eq!(layout(vcx).1.editor_h, 322.0);
    assert_eq!(f32::from(drawn(vcx, "editor-tile").size.height), 483.0);
    vcx
}

/// A shaky click (2 px of jitter) on a tile seam or a pane divider moves and saves nothing.
#[gpui::test]
fn a_shaky_click_on_a_seam_saves_nothing(cx: &mut TestAppContext) {
    use gpui::{point, px};
    let vcx = shell_with_stacked_panes(cx);
    let before = layout(vcx);
    for band in [
        "seam-grab-editor",
        "seam-grab-explorer",
        "seam-grab-pane-root",
    ] {
        let at = drawn(vcx, band).center();
        drag(vcx, at, point(at.x + px(1.0), at.y + px(1.5)));
        assert_eq!(layout(vcx), before, "{band}");
    }
    // Past the dead zone the seam moves.
    let at = drawn(vcx, "seam-grab-explorer").center();
    drag(vcx, at, point(at.x + px(3.0), at.y));
    assert_eq!(layout(vcx).1.explorer_w, before.1.explorer_w + 3.0);
}

/// Where the panes' room holds the editor tile taller than its saved size, a "Results:
/// larger" step it absorbs, and a seam drag back to where it was drawn, save nothing.
#[gpui::test]
fn a_step_or_drag_the_panes_room_absorbs_saves_nothing(cx: &mut TestAppContext) {
    use gpui::{point, px};
    let vcx = shell_with_stacked_panes(cx);
    assert!(run(vcx, "workspace.results_larger"));
    assert_eq!(layout(vcx).1.editor_h, 322.0, "the step is absorbed");
    assert_eq!(f32::from(drawn(vcx, "editor-tile").size.height), 483.0);
    // Down 10 px and back: the drawn size is where it started, the saved one too.
    let at = drawn(vcx, "seam-grab-editor").center();
    let below = point(at.x, at.y + px(10.0));
    {
        use gpui::{Modifiers, MouseButton};
        vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(below, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(layout(vcx).1.editor_h, 493.0, "dragged down");
        vcx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
    }
    assert_eq!(layout(vcx).1.editor_h, 322.0, "back where it began");
    // A real step still moves it.
    assert!(run(vcx, "workspace.results_smaller"));
    assert_eq!(layout(vcx).1.editor_h, 523.0);
}

// ## m4b-demofix-5 fix round 1 (I-1)
/// A slow leftward drag of a divider, 1 to 8 px a step, over real editor consoles: the steps
/// that land on the left pane's scrollbar track (a hitbox that blocks the pointer) still move
/// the seam, the seam keeps the pointer's offset from the press, and the release over the
/// track ends the drag. The tile seams follow the same listeners.
#[gpui::test]
fn a_slow_drag_over_an_editor_scrollbar_track_follows_the_pointer(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    use hacivat_app::console::Consoles;
    use hacivat_app::console::view::fixtures;
    use hacivat_driver::fake::FakeDriver;
    use hacivat_proto::{DbmsKind, EnvTag};
    // The left pane shows a real editor console (its scrollbar track runs down its right
    // edge, beside the divider); the right pane is a new console.
    let vcx = shell_with_fake_prepared(cx, "en", FakeDriver::new(DbmsKind::Postgres), |_| {});
    add_profile(
        vcx,
        test_profile("orders-dev", Some(EnvTag::Dev), "10.0.4.11"),
    );
    let id = profile_id(vcx, "orders-dev");
    let text = "SELECT id, name FROM orders WHERE id = 1;\n".repeat(400);
    let tab =
        in_window(vcx, |window, cx| fixtures::open(id, &text, window, cx)).expect("a console tab");
    wait_until(vcx, "the fixture console", |vcx| {
        vcx.cx.read(|cx| Consoles::by_tab(cx, tab)).is_some()
    });
    assert!(run(vcx, "workspace.split_right"));
    for _ in 0..3 {
        in_window(vcx, |window, _| hacivat_ui::frame::force_frame(window));
        vcx.run_until_parked();
    }
    let split = drawn(vcx, "pane-split-pane-root");
    let w = f32::from(split.size.width);
    let band = drawn(vcx, "seam-grab-pane-root");
    let start = split_ratio(vcx, &[]) * w;
    let mut at = point(band.center().x + px(2.0), band.center().y);
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    let mut moved = 0.0;
    for step in (1..=8).cycle().take(24) {
        at.x -= px(step as f32);
        moved += step as f32;
        vcx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        let now = split_ratio(vcx, &[]) * w;
        // ## m4b-demofix-5 pre-merge (M-1): nothing moves within 3 px of the press.
        let want = if moved < 3.0 { 0.0 } else { moved };
        assert!(
            (now - (start - want)).abs() < 0.01,
            "after {moved} px the seam is {} px left, not {}",
            start - now,
            want
        );
    }
    // The release lands over the left pane's track, 6 px left of the seam.
    let release = point(at.x - px(8.0), at.y);
    vcx.simulate_mouse_up(release, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    let ended = split_ratio(vcx, &[]);
    vcx.simulate_mouse_move(
        point(release.x - px(40.0), release.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.run_until_parked();
    assert_eq!(split_ratio(vcx, &[]), ended, "the release ended the drag");
    // A tile seam: the editor / results seam dragged up in small steps keeps its offset.
    let band = drawn(vcx, "seam-grab-editor");
    let before = layout(vcx).1.editor_h;
    let mut at = point(band.center().x, band.center().y + px(3.0));
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    for step in [1.0, 3.0, 8.0, 2.0, 6.0] {
        at.y -= px(step);
        vcx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
    }
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(layout(vcx).1.editor_h, before - 20.0);
    stop_core_runtime_test(cx);
}

// ## m4b-demofix-5 fix round 1 (I-4)
/// Two splits before a frame measures the first: the second reads the size the first gave
/// the new pane, and is refused where its halves would be under 120 px (with a toast).
#[gpui::test]
fn a_second_split_before_a_frame_is_refused_at_the_floor(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    // The centre column is 1163 px: three halvings leave 143 px, which a fourth cannot split.
    workspace(vcx).update_in(vcx, |w, win, cx| {
        for _ in 0..4 {
            w.split_focused(Axis::Horizontal, win, cx);
        }
    });
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.panes.len(), 4, "the fourth split was refused");
    assert_eq!(
        toast_texts(vcx),
        ["No room for another pane: each keeps 120 px."]
    );
}

// ## m4b-demofix-5 fix round 1 (I-5)
/// In `(A over B) | (C over D)` every divider is reached from the keyboard: from A, "wider"
/// and "narrower" move the column divider, "taller" and "shorter" A's own.
#[gpui::test]
fn every_divider_of_a_two_by_two_layout_is_reached_from_the_keyboard(cx: &mut TestAppContext) {
    use hacivat_app::commands::registry::PANE_STEP_PX;
    use hacivat_ui::panes::PaneId;
    let vcx = shell(cx, "en");
    assert!(run(vcx, "workspace.split_right"));
    assert!(run(vcx, "workspace.split_down"));
    with_ws(vcx, |w, win, cx| {
        assert!(w.focus_tab(hacivat_ui::panes::TabId(0), cx));
        w.split_focused(Axis::Vertical, win, cx);
        assert!(w.focus_tab(hacivat_ui::panes::TabId(0), cx));
    });
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.focused, PaneId(0), "A is focused");
    let columns = f32::from(drawn(vcx, "pane-split-pane-root").size.width);
    let column = f32::from(drawn(vcx, "pane-split-pane-0").size.height);
    let (outer, inner) = (split_ratio(vcx, &[]), split_ratio(vcx, &[false]));
    assert!(run(vcx, "workspace.pane_wider"));
    let wider = split_ratio(vcx, &[]) * columns;
    assert!(
        (wider - (outer * columns + PANE_STEP_PX)).abs() < 0.5,
        "{wider}"
    );
    assert_eq!(split_ratio(vcx, &[false]), inner, "A's own divider stays");
    assert!(run(vcx, "workspace.pane_narrower"));
    assert!((split_ratio(vcx, &[]) * columns - outer * columns).abs() < 0.5);
    assert!(run(vcx, "workspace.pane_shorter"));
    let shorter = split_ratio(vcx, &[false]) * column;
    assert!(
        (shorter - (inner * column - PANE_STEP_PX)).abs() < 0.5,
        "{shorter}"
    );
    assert!(run(vcx, "workspace.pane_taller"));
    assert!((split_ratio(vcx, &[false]) * column - inner * column).abs() < 0.5);
}

// ## m4b-demofix-5 fix round 1 (M-5)
/// A split chord refused at the floor says why.
#[gpui::test]
fn a_refused_split_chord_says_why(cx: &mut TestAppContext) {
    use hacivat_ui_core::keymap::KeymapPlatform;
    let user = "[[binding]]\nchord=\"ctrl-alt-f9\"\ncommand=\"workspace.split_right\"\ncontext=\"Workspace\"";
    let vcx = shell_with_keymap(cx, KeymapPlatform::Linux, "us", Some(user));
    for _ in 0..3 {
        assert!(run(vcx, "workspace.split_right"));
    }
    assert!(toast_texts(vcx).is_empty());
    vcx.simulate_keystrokes("ctrl-alt-f9");
    vcx.run_until_parked();
    assert_eq!(layout(vcx).0.panes.len(), 4);
    assert_eq!(
        toast_texts(vcx),
        ["No room for another pane: each keeps 120 px."]
    );
}
// ## m4b-demofix-5
