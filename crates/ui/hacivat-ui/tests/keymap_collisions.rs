//! UI-EDIT-13 CI gate: AltGr collisions, bare-Option chords on macOS, and per-layout
//! reachability, over every shipped preset (F12, F27).

use hacivat_ui::keymaps::{PRESETS, accepted_altgr_shadowing, layouts_altgr, load, shift_level};
// ## m5-t01b
use hacivat_ui::keymaps::accepted_option_chords;
use hacivat_ui_core::keymap::{
    Collision, KeyboardLayoutId, Keymap, KeymapPlatform, altgr_collisions, option_only_printables,
    unreachable_chords,
};

const ALL_PLATFORMS: [KeymapPlatform; 3] = [
    KeymapPlatform::MacOs,
    KeymapPlatform::Windows,
    KeymapPlatform::Linux,
];

/// The "hacivat" preset with one extra user chord bound to a made-up command.
fn with_extra(platform: KeymapPlatform, chord: &str) -> Keymap {
    let user = format!(
        "[[binding]]\nchord = \"{chord}\"\ncommand = \"test.extra\"\ncontext = \"Workspace\"\n"
    );
    let (km, diags) = load(platform, "hacivat", Some(&user));
    assert!(diags.is_empty(), "{diags:?}");
    km
}

#[test]
fn every_preset_has_exactly_its_accepted_altgr_collisions() {
    for preset in PRESETS {
        for p in [KeymapPlatform::Windows, KeymapPlatform::Linux] {
            assert_eq!(
                altgr_collisions(&load(p, preset, None).0, &layouts_altgr()),
                accepted_altgr_shadowing(preset),
                "{preset} {p:?}"
            );
        }
    }
}

#[test]
fn hacivat_preset_accepts_no_shadowing_and_datagrip_names_polish_s() {
    assert!(accepted_altgr_shadowing("hacivat").is_empty());
    assert!(accepted_altgr_shadowing("datagrip").contains(&Collision {
        chord: "ctrl-alt-s".into(),
        layout: "pl".into(),
        produces: 'ś'
    }));
}

#[test]
fn adding_ctrl_alt_l_fails_naming_polish_l_stroke() {
    let km = with_extra(KeymapPlatform::Windows, "ctrl-alt-l");
    let c = altgr_collisions(&km, &layouts_altgr());
    assert!(c.iter().any(|c| c.layout == "pl" && c.produces == 'ł'));
}

// ## m5-t01b (named exception; R-M5-18, controller ruling C4): was
// `mac_defaults_never_use_bare_option_on_printable`. A macOS chord with bare Option on a
// printable key is allowed only as an `[[accepted_option_chord]]` row of its preset (⇧⌥F in
// "hacivat"), exactly as AltGr collisions are listed per preset.
#[test]
fn option_only_printables_equal_the_accepted_option_chords() {
    for preset in PRESETS {
        assert_eq!(
            option_only_printables(&load(KeymapPlatform::MacOs, preset, None).0),
            accepted_option_chords(preset)
                .iter()
                .map(|r| r.chord.clone())
                .collect::<Vec<_>>(),
            "{preset}"
        );
    }
    assert_eq!(
        accepted_option_chords("hacivat")
            .iter()
            .map(|r| r.chord.as_str())
            .collect::<Vec<_>>(),
        ["alt-shift-f"]
    );
    // DataGrip binds Reformat to ⌥⌘L, so it accepts none.
    assert!(accepted_option_chords("datagrip").is_empty());
    // A second bare Option chord fails until it is listed.
    let km = with_extra(KeymapPlatform::MacOs, "alt-z");
    assert_eq!(option_only_printables(&km), ["alt-shift-f", "alt-z"]);
}

#[test]
fn known_altgr_facts() {
    let t = layouts_altgr();
    assert_eq!(t.get("tr-q", 'q'), Some('@'));
    assert_eq!(t.get("de", 'm'), Some('µ'));
    assert_eq!(t.get("pl", 'l'), Some('ł'));
    assert_eq!(t.get("pl", 's'), Some('ś'));
}

/// Asserts the complete AltGr layer of `layout`: every listed key types exactly the listed
/// characters (sorted), and no other key in ASCII or the Turkish/Latin key caps types any.
fn assert_altgr_set(layout: &str, expected: &[(char, &str)]) {
    let t = layouts_altgr();
    let mut domain: Vec<char> = (0x20u8..0x7f)
        .map(char::from)
        .filter(|c| !c.is_ascii_uppercase())
        .collect();
    domain.extend("çşğüöıéèàê°²§".chars());
    for key in domain {
        let mut want: Vec<char> = expected
            .iter()
            .filter(|(k, _)| {
                hacivat_ui_core::keymap::normalize_char(*k)
                    == hacivat_ui_core::keymap::normalize_char(key)
            })
            .flat_map(|(_, v)| v.chars())
            .collect();
        want.sort_unstable();
        assert_eq!(
            t.get_all(layout, key, false),
            want.as_slice(),
            "{layout} key {key:?}"
        );
    }
}

/// KBDTUQ (kbdtuq.dll 10.0.25393.1), AltGr layer incl. dead keys. `ı` folds onto `i`.
#[test]
fn kbdtuq_altgr_set_is_complete() {
    assert_altgr_set(
        "tr-q",
        &[
            ('"', "<"),
            ('*', "\\"),
            ('-', "|"),
            ('0', "}"),
            ('1', ">"),
            ('2', "£"),
            ('3', "#"),
            ('4', "$"),
            ('5', "½"),
            ('7', "{"),
            ('8', "["),
            ('9', "]"),
            ('<', "|"),
            ('a', "æ"),
            ('e', "€"),
            ('q', "@"),
            ('s', "ß"),
            ('t', "₺"),
            ('ı', "i"),
            (',', "`"),
            ('ü', "~"),
            ('ğ', "¨"),
            ('ş', "´"),
        ],
    );
    // No AltGr character on 6 (the old table had 3/4 fractions there).
    assert_eq!(layouts_altgr().get("tr-q", '6'), None);
}

/// KBDTUF (kbdtuf.dll 10.0.25393.1), AltGr layer incl. dead keys. `ı` and `i` fold together.
#[test]
fn kbdtuf_altgr_set_is_complete() {
    assert_altgr_set(
        "tr-f",
        &[
            ('+', "¬"),
            (',', "\u{ad}"),
            ('-', "|"),
            ('.', "÷"),
            ('/', "\\"),
            ('0', "}"),
            ('1', "¹"),
            ('2', "²"),
            ('3', "#"),
            ('4', "¼"),
            ('5', "½"),
            ('6', "¾"),
            ('7', "{"),
            ('8', "["),
            ('9', "]"),
            ('<', "|"),
            ('b', "×"),
            ('d', "¥"),
            ('e', "€"),
            ('f', "@"),
            ('h', "ø"),
            ('i', "ß"),
            ('ı', "¶"),
            ('j', "«"),
            ('p', "£"),
            ('s', "µ"),
            ('t', "₺"),
            ('u', "æ"),
            ('v', "¢"),
            ('ö', "»"),
            ('q', "¨"),
            ('w', "~"),
            ('x', "`"),
            ('y', "´"),
        ],
    );
}

#[test]
fn datagrip_ctrl_alt_s_is_reported_on_turkish_f_too() {
    let km = load(KeymapPlatform::Windows, "datagrip", None).0;
    let c = altgr_collisions(&km, &layouts_altgr());
    assert!(c.contains(&Collision {
        chord: "ctrl-alt-s".into(),
        layout: "tr-f".into(),
        produces: 'µ'
    }));
    // ## m3b-t01b-seams (named exception, P-M3b-T1b-2): DataGrip's `ctrl-alt-shift-j` (Select
    // all occurrences) types `<` on TR-F, accepted in the preset.
    assert!(c.contains(&Collision {
        chord: "ctrl-alt-shift-j".into(),
        layout: "tr-f".into(),
        produces: '<'
    }));
    // ## m5-t01b (named exception): DataGrip's Reformat Code, `ctrl-alt-l`, types `ł` on PL.
    assert_eq!(c.len(), 5, "{c:?}");
}

#[test]
fn shift_levels_come_from_the_klc_data() {
    let level = |l: &str| shift_level(&KeyboardLayoutId(l.into()));
    assert!(level("tr-f").contains(&'>') && level("tr-f").contains(&'*'));
    assert!(level("tr-q").contains(&'>') && level("tr-q").contains(&'/'));
    assert!(level("fr").contains(&'1') && !level("fr").contains(&','));
}

#[test]
fn default_chords_are_reachable_on_every_layout() {
    for preset in PRESETS {
        for p in ALL_PLATFORMS {
            let km = load(p, preset, None).0;
            for l in ["us", "tr-q", "tr-f", "de", "fr", "pl"] {
                let l = KeyboardLayoutId(l.into());
                assert!(
                    unreachable_chords(&km, &l, &shift_level(&l)).is_empty(),
                    "{preset} {p:?} {l:?}"
                );
            }
        }
    }
}

#[test]
fn azerty_digit_without_overlay_is_unreachable() {
    let km = with_extra(KeymapPlatform::Windows, "alt-2");
    let fr = KeyboardLayoutId("fr".into());
    assert_eq!(
        unreachable_chords(&km, &fr, &shift_level(&fr)),
        vec!["alt-2".to_string()]
    );
}

// ## inputnav-1
/// The contexts of focused views that are not text fields (the editor, the result grid, the
/// explorer tree): their bindings resolve only while their own view has the focus, or, where a
/// find field carries their context (the editor's and the grid's find bars), they stand down
/// for the field (`find_bar::ROUTED`, the grid's disabled commands). A `TextInput` chord may
/// also be bound there.
// ## m5-t01b (named exception): the completion popup's contexts sit inside the editor (Task 7
// pushes them on the editor's focus), so they are live only while the editor has the focus.
const BESIDE_FIELDS: [&str; 6] = [
    "Editor",
    "Grid",
    "Explorer",
    "ExplorerTree",
    "CompletionOpen",
    "CompletionSelected",
];

/// `TextInput` chords also bound in a context that stays live while a text field has the
/// focus (the workspace, a tab, a dialog or palette layer): the dispatcher sees the key first,
/// so the field would never get it. `(platform, chord, other command, other context)`.
fn shadowed_field_chords(km: &Keymap) -> Vec<(String, String, String)> {
    use hacivat_ui::input::keys::TEXT_INPUT_CONTEXT;
    let field: Vec<_> = km
        .bindings()
        .iter()
        .filter(|b| b.context == TEXT_INPUT_CONTEXT)
        .collect();
    km.bindings()
        .iter()
        .filter(|b| b.context != TEXT_INPUT_CONTEXT && !BESIDE_FIELDS.contains(&b.context.as_str()))
        .filter(|b| field.iter().any(|f| f.chord[0] == b.chord[0]))
        .map(|b| {
            (
                hacivat_ui_core::keymap::chord_string(&b.chord),
                b.command.clone(),
                b.context.clone(),
            )
        })
        .collect()
}

#[test]
fn text_field_chords_are_never_taken_by_a_live_outer_context() {
    for preset in PRESETS {
        for p in ALL_PLATFORMS {
            let km = load(p, preset, None).0;
            assert!(
                km.bindings().iter().any(|b| b.context == "TextInput"),
                "{preset} {p:?} has the field rows"
            );
            assert_eq!(shadowed_field_chords(&km), Vec::new(), "{preset} {p:?}");
        }
    }
}

#[test]
fn a_workspace_chord_over_a_field_key_is_caught() {
    let km = with_extra(KeymapPlatform::MacOs, "alt-left");
    assert_eq!(
        shadowed_field_chords(&km),
        vec![(
            "alt-left".to_string(),
            "test.extra".to_string(),
            "Workspace".to_string()
        )]
    );
    // A two-key chord that starts with a field key shadows it too (the first press waits).
    let km = with_extra(KeymapPlatform::Windows, "home x");
    assert_eq!(shadowed_field_chords(&km).len(), 1);
}

// ## m5-t01b

/// The M5 chords (R-M5-18) on Windows and Linux: in "hacivat" none holds Ctrl+Alt on a key
/// that types an AltGr character on TR-Q, TR-F, DE, FR or PL (incl. the Shift+AltGr layer);
/// in "datagrip" the only new collision is Reformat's `ctrl-alt-l` on PL, accepted.
#[test]
fn m5_chords_pass_the_altgr_collision_table() {
    const M5: [&str; 14] = [
        "editor.complete",
        "editor.reformat",
        "editor.next_problem",
        "editor.prev_problem",
        "editor.show_info",
        "editor.replace",
        "editor.replace_all",
        "editor.toggle_soft_wrap",
        "console.show_problems",
        "editor.complete_accept",
        "editor.complete_accept_replace",
        "editor.complete_dismiss",
        "editor.complete_select_next",
        "editor.complete_select_prev",
    ];
    for preset in PRESETS {
        for p in [KeymapPlatform::Windows, KeymapPlatform::Linux] {
            let km = load(p, preset, None).0;
            let m5_chords: Vec<String> = km
                .bindings()
                .iter()
                .filter(|b| M5.contains(&b.command.as_str()))
                .map(|b| hacivat_ui_core::keymap::chord_string(&b.chord))
                .collect();
            assert!(m5_chords.len() >= 15, "{preset} {p:?}: {m5_chords:?}");
            let mine: Vec<Collision> = altgr_collisions(&km, &layouts_altgr())
                .into_iter()
                .filter(|c| m5_chords.contains(&c.chord))
                .collect();
            let want: Vec<Collision> = if preset == "datagrip" {
                vec![Collision {
                    chord: "ctrl-alt-l".into(),
                    layout: "pl".into(),
                    produces: 'ł',
                }]
            } else {
                Vec::new()
            };
            assert_eq!(mine, want, "{preset} {p:?}");
        }
    }
}

#[test]
fn datagrip_accepts_ctrl_alt_l_on_polish() {
    assert!(accepted_altgr_shadowing("datagrip").contains(&Collision {
        chord: "ctrl-alt-l".into(),
        layout: "pl".into(),
        produces: 'ł'
    }));
}
