//! The workspace shell (Task 13): runtime language and theme switches, layers, registered tab
//! content, the key-capture hook, layout restore and startup diagnostics. Line 4 of the full test
//! set runs it with `scene-check` and `pseudo`.

mod support;

use std::time::Duration;

use gpui::TestAppContext;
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
    vcx.cx.update(|cx| {
        for tag in ["tr", "en", "tr", "en", "tr", "en"] {
            update_settings(cx, |s| s.ui.language = LanguagePref::Tag(tag.to_string()));
        }
    });
    vcx.run_until_parked();
    let file = settings_file(root.as_path());
    assert!(file.contains("language = \"en\""), "{file}");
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
        !run(vcx, "workspace.pane_larger"),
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
    assert!(run(vcx, "workspace.pane_larger"));
    assert!(
        (split_ratio(vcx, &[]) * w - left).abs() < 0.01,
        "at its widest already"
    );
    assert!(run(vcx, "workspace.pane_smaller"));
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

/// A restored layout too wide for a shrunk window keeps every pane 120 px: the panes past the
/// centre column's edge are clipped, never squeezed (gpui sets a window's minimum size only at
/// open, so it cannot grow to fit them).
#[gpui::test]
fn panes_keep_120_px_when_the_window_is_too_narrow_for_them(cx: &mut TestAppContext) {
    use gpui::{px, size};
    use hacivat_ui::panes::{MIN_PANE_PX, PaneId, PaneTree, TabId};
    let root = temp_root();
    // Six panes side by side (725 px at the floor) in a 960 px window (a 683 px centre).
    let mut panes = PaneTree::new(TabId(0));
    let mut last = PaneId(0);
    for tab in 1..6 {
        last = panes.split(last, Axis::Horizontal, TabId(tab));
    }
    let tabs: Vec<_> = (0..6)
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
    assert_eq!(layout(vcx).0.panes.len(), 6, "the layout was restored");
    vcx.simulate_resize(size(px(960.0), px(600.0)));
    vcx.run_until_parked();
    let mut path = String::from("pane-root");
    let mut left = drawn(vcx, "pane-split-pane-root").left();
    for _ in 0..5 {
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
}
// ## m4b-demofix-5
