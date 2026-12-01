//! Embedded keymap data: default keymaps, presets, layout overlays and AltGr tables (UI-EDIT-13).
//!
//! The data lives in `keymaps/` next to this crate and is compiled in, so Settings and CI read
//! the same tables (F11). The model (parsing, resolution, checks) is `hacivat_ui_core::keymap`.

use hacivat_ui_core::keymap::{
    AltGrTable, AltGrTables, Collision, KeyboardLayoutId, Keymap, KeymapDiag, KeymapPlatform,
};
// ## m5-t01b (R-M5-18, C4)
use hacivat_ui_core::keymap::{AcceptedOptionChord, chord_string, parse_chord};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};

/// The keymap presets, in the order Settings lists them.
pub const PRESETS: [&str; 2] = ["hacivat", "datagrip"];

// ## m5-t01b fix round 1 (M6)
/// The layout IDs a Mac keyboard maps to (`layout_id_from_platform`): what an accepted Option
/// chord's `produces` and `yield_on` may name.
pub const MAC_LAYOUT_IDS: [&str; 6] = ["us", "tr-q", "tr-f", "de", "fr", "pl"];

const DEFAULT_MACOS: &str = include_str!("../keymaps/default-macos.toml");
const DEFAULT_WINDOWS: &str = include_str!("../keymaps/default-windows.toml");
const DEFAULT_LINUX: &str = include_str!("../keymaps/default-linux.toml");

const PRESET_HACIVAT: &str = include_str!("../keymaps/presets/hacivat.toml");
const PRESET_DATAGRIP: &str = include_str!("../keymaps/presets/datagrip.toml");

/// Layout overlays: `(layout id, file)`. `us` has no overlay: its base layer needs no help.
const LAYOUTS: [(&str, &str); 5] = [
    ("tr-q", include_str!("../keymaps/layouts/tr-q.toml")),
    ("tr-f", include_str!("../keymaps/layouts/tr-f.toml")),
    ("de", include_str!("../keymaps/layouts/de.toml")),
    ("fr", include_str!("../keymaps/layouts/fr.toml")),
    ("pl", include_str!("../keymaps/layouts/pl.toml")),
];

const ALTGR: [&str; 5] = [
    include_str!("../keymaps/altgr/tr-q.toml"),
    include_str!("../keymaps/altgr/tr-f.toml"),
    include_str!("../keymaps/altgr/de.toml"),
    include_str!("../keymaps/altgr/fr.toml"),
    include_str!("../keymaps/altgr/pl.toml"),
];

fn preset_text(preset: &str) -> Option<&'static str> {
    match preset {
        "hacivat" => Some(PRESET_HACIVAT),
        "datagrip" => Some(PRESET_DATAGRIP),
        _ => None,
    }
}

/// Loads the keymap for `platform`: the platform defaults, then `preset`, the layout overlays
/// and the optional `user` keymap file text. An unknown preset name adds a `Parse` diagnostic
/// and loads the defaults only.
pub fn load(
    platform: KeymapPlatform,
    preset: &str,
    user: Option<&str>,
) -> (Keymap, Vec<KeymapDiag>) {
    let default = match platform {
        KeymapPlatform::MacOs => DEFAULT_MACOS,
        KeymapPlatform::Windows => DEFAULT_WINDOWS,
        KeymapPlatform::Linux => DEFAULT_LINUX,
    };
    let ids: Vec<KeyboardLayoutId> = LAYOUTS
        .iter()
        .map(|(id, _)| KeyboardLayoutId((*id).to_string()))
        .collect();
    let overlays: Vec<(&KeyboardLayoutId, &str)> = ids
        .iter()
        .zip(LAYOUTS.iter())
        .map(|(id, (_, text))| (id, *text))
        .collect();
    let (preset_text, unknown) = match preset_text(preset) {
        Some(text) => (text, false),
        None => ("", true),
    };
    let (mut km, mut diags) = Keymap::from_sources(platform, default, preset_text, &overlays, user);
    // ## m5-t01b (R-M5-18, C4): an accepted Option chord stands down where it types a character
    // the layout needs (its overlay carries the command there).
    if platform == KeymapPlatform::MacOs {
        let rows = accepted_option_chords(preset);
        diags.extend(accepted_option_chord_diags(&rows));
        apply_accepted_option_chords(&mut km, &rows);
    }
    if unknown {
        diags.push(KeymapDiag::Parse {
            source: hacivat_ui_core::keymap::BindingSource::Preset,
            line: 0,
            message: format!("unknown keymap preset `{preset}`"),
        });
    }
    (km, diags)
}

/// The embedded AltGr tables (TR-Q, TR-F, DE, FR, PL), used at runtime by Settings and in CI.
pub fn layouts_altgr() -> AltGrTables {
    AltGrTables(ALTGR.iter().map(|t| AltGrTable::parse(t)).collect())
}

#[derive(Deserialize)]
struct ShiftFile {
    shift_level: Option<String>,
}

/// Base-layer characters that need Shift on `layout` (`shift_level` of its overlay file); empty
/// for a layout without an overlay such as `us`.
pub fn shift_level(layout: &KeyboardLayoutId) -> Vec<char> {
    LAYOUTS
        .iter()
        .find(|(id, _)| *id == layout.0)
        .and_then(|(_, text)| toml::from_str::<ShiftFile>(text).ok())
        .and_then(|f| f.shift_level)
        .map(|s| s.chars().collect())
        .unwrap_or_default()
}

#[derive(Deserialize)]
struct PresetFile {
    #[serde(default)]
    accepted_altgr_shadowing: Vec<Accepted>,
    // ## m5-t01b (R-M5-18, C4)
    #[serde(default)]
    accepted_option_chord: Vec<AcceptedOption>,
}

// ## m5-t01b (R-M5-18, C4)
#[derive(Deserialize)]
struct AcceptedOption {
    chord: String,
    context: String,
    command: String,
    ruling: String,
    #[serde(default)]
    produces: HashMap<String, String>,
    #[serde(default)]
    yield_on: Vec<String>,
}

#[derive(Deserialize)]
struct Accepted {
    chord: String,
    layout: String,
    produces: String,
}

/// The AltGr collisions `preset` knowingly accepts (`[[accepted_altgr_shadowing]]` in its
/// file, F12), sorted like `altgr_collisions`. Empty for an unknown preset.
pub fn accepted_altgr_shadowing(preset: &str) -> Vec<Collision> {
    let Some(text) = preset_text(preset) else {
        return Vec::new();
    };
    let Ok(file) = toml::from_str::<PresetFile>(text) else {
        return Vec::new();
    };
    let mut out: Vec<Collision> = file
        .accepted_altgr_shadowing
        .into_iter()
        .filter_map(|a| {
            let mut it = a.produces.chars();
            let produces = it.next().filter(|_| it.next().is_none())?;
            Some(Collision {
                chord: a.chord,
                layout: a.layout,
                produces,
            })
        })
        .collect();
    out.sort_by(|a, b| (&a.layout, &a.chord, a.produces).cmp(&(&b.layout, &b.chord, b.produces)));
    out
}

// ## m5-t01b (R-M5-18, controller ruling C4)
/// The macOS Option chords `preset` knowingly accepts (`[[accepted_option_chord]]` in its file),
/// in file order, chords in canonical spelling. Empty for an unknown preset; a row whose chord
/// does not parse or whose `produces` value is not one character is left out (CI compares this
/// list with `option_only_printables`, so a broken row fails there).
pub fn accepted_option_chords(preset: &str) -> Vec<AcceptedOptionChord> {
    let Some(text) = preset_text(preset) else {
        return Vec::new();
    };
    let Ok(file) = toml::from_str::<PresetFile>(text) else {
        return Vec::new();
    };
    file.accepted_option_chord
        .into_iter()
        .filter_map(|row| {
            let chord = chord_string(&parse_chord(&row.chord).ok()?);
            let mut produces = BTreeMap::new();
            for (layout, typed) in row.produces {
                let mut it = typed.chars();
                let c = it.next().filter(|_| it.next().is_none())?;
                produces.insert(layout, c);
            }
            Some(AcceptedOptionChord {
                chord,
                context: row.context,
                command: row.command,
                ruling: row.ruling,
                produces,
                yield_on: row.yield_on.into_iter().map(KeyboardLayoutId).collect(),
            })
        })
        .collect()
}

// ## m5-t01b fix round 1 (M6)
/// A `Parse` diagnostic (source `Preset`) for every layout an accepted Option chord row names
/// in `yield_on` or `produces` that is not a Mac layout ID ([`MAC_LAYOUT_IDS`]): such a row
/// would yield nowhere, or record what nothing types. `load` logs them with the others.
pub fn accepted_option_chord_diags(rows: &[AcceptedOptionChord]) -> Vec<KeymapDiag> {
    let mut out = Vec::new();
    for row in rows {
        let unknown = row
            .yield_on
            .iter()
            .map(|l| l.0.as_str())
            .chain(row.produces.keys().map(String::as_str))
            .filter(|l| !MAC_LAYOUT_IDS.contains(l));
        for layout in unknown {
            out.push(KeymapDiag::Parse {
                source: hacivat_ui_core::keymap::BindingSource::Preset,
                line: 0,
                message: format!(
                    "accepted Option chord `{}` names unknown layout `{layout}`",
                    row.chord
                ),
            });
        }
    }
    out
}

// ## m5-t01b (R-M5-18, C4)
/// Stands each accepted Option chord down on its `yield_on` layouts (`Keymap::yield_on`): there
/// the chord types its character, and the layout's overlay (`layouts/<id>.toml`) binds the
/// command to ⌥⌘L. `load` applies the preset's rows on macOS.
pub fn apply_accepted_option_chords(km: &mut Keymap, rows: &[AcceptedOptionChord]) {
    for row in rows {
        let Ok(chord) = parse_chord(&row.chord) else {
            continue;
        };
        for layout in &row.yield_on {
            km.yield_on(&chord, &row.context, &row.command, layout);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hacivat_ui_core::keymap::{
        ContextStack, KeyPress, Mods, NormKey, Resolution, altgr_collisions, parse_chord,
    };

    const ALL: [KeymapPlatform; 3] = [
        KeymapPlatform::MacOs,
        KeymapPlatform::Windows,
        KeymapPlatform::Linux,
    ];

    fn layout(id: &str) -> KeyboardLayoutId {
        KeyboardLayoutId(id.into())
    }

    #[test]
    fn shipped_data_loads_without_diagnostics() {
        for p in ALL {
            for preset in PRESETS {
                let (km, diags) = load(p, preset, None);
                assert!(diags.is_empty(), "{p:?} {preset}: {diags:?}");
                assert!(!km.bindings().is_empty());
            }
        }
    }

    #[test]
    fn unknown_preset_is_diagnosed() {
        let (_, diags) = load(KeymapPlatform::Windows, "emacs", None);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn every_altgr_table_is_populated() {
        let tables = layouts_altgr();
        let ids: Vec<&str> = tables.0.iter().map(AltGrTable::layout).collect();
        assert_eq!(ids, vec!["tr-q", "tr-f", "de", "fr", "pl"]);
        for l in ["tr-q", "tr-f", "de", "fr", "pl"] {
            assert!(
                tables.get(l, '7').is_some() || tables.get(l, 'a').is_some(),
                "{l}"
            );
        }
    }

    #[test]
    fn m1_default_bindings_per_platform() {
        let cmd = |p| {
            let (km, _) = load(p, "hacivat", None);
            move |command: &str| -> Vec<String> {
                km.bindings()
                    .iter()
                    .filter(|b| b.command == command)
                    .map(|b| hacivat_ui_core::keymap::chord_string(&b.chord))
                    .collect()
            }
        };
        let mac = cmd(KeymapPlatform::MacOs);
        let win = cmd(KeymapPlatform::Windows);
        let lin = cmd(KeymapPlatform::Linux);
        assert_eq!(mac("workspace.command_palette"), ["cmd-k"]);
        assert_eq!(win("workspace.command_palette"), ["ctrl-k"]);
        assert_eq!(mac("workspace.open_settings"), ["cmd-,"]);
        assert_eq!(win("workspace.close_tab"), ["ctrl-w", "ctrl-f4"]);
        assert_eq!(lin("workspace.close_tab"), ["ctrl-w"]);
        assert_eq!(mac("workspace.next_tab"), ["ctrl-tab"]);
        assert_eq!(mac("workspace.prev_tab"), ["ctrl-shift-tab"]);
        // ## m4b-demofix-8 fix round 1 (m11): no macOS French `cmd-shift-1` row (GPUI reports
        // ⇧⌘& as `cmd-1`).
        assert_eq!(mac("workspace.toggle_explorer"), ["cmd-1"]);
        assert_eq!(win("workspace.toggle_explorer"), ["alt-1", "alt-shift-1"]);
        assert_eq!(mac("app.quit"), ["cmd-q"]);
        assert!(win("app.quit").is_empty());
        assert_eq!(lin("app.quit"), ["ctrl-q"]);
    }

    // ## m4b-demofix-4 (R-DF-6, PO demo F16)
    /// History recall is off the window managers' `ctrl-alt-up`/`-down`: `ctrl-cmd-up`/`-down`
    /// on macOS, `alt-up`/`-down` on Windows and Linux, in the Editor context only, in every
    /// preset; no other Editor row uses those chords, and a text field's own `alt-up`/`-down`
    /// (macOS) still resolves to the field.
    #[test]
    fn history_recall_chords_are_off_the_window_managers() {
        let us = layout("us");
        let press = |s: &str| -> KeyPress { parse_chord(s).unwrap()[0] };
        let editor = ContextStack(vec!["Workspace", "Editor"]);
        for p in ALL {
            let (older, newer) = match p {
                KeymapPlatform::MacOs => ("ctrl-cmd-up", "ctrl-cmd-down"),
                _ => ("alt-up", "alt-down"),
            };
            for preset in PRESETS {
                let (km, _) = load(p, preset, None);
                for (chord, command) in [
                    (older, "editor.history_prev"),
                    (newer, "editor.history_next"),
                ] {
                    assert_eq!(
                        km.resolve(&editor, &[], &press(chord), &us, false),
                        Resolution::Command(command.into()),
                        "{p:?} {preset} {chord}"
                    );
                    let rows: Vec<&str> = km
                        .bindings()
                        .iter()
                        .filter(|b| {
                            b.context == "Editor"
                                && hacivat_ui_core::keymap::chord_string(&b.chord)
                                    == hacivat_ui_core::keymap::chord_string(
                                        &parse_chord(chord).unwrap(),
                                    )
                        })
                        .map(|b| b.command.as_str())
                        .collect();
                    assert_eq!(rows, [command], "{p:?} {preset} {chord}");
                }
                for old in ["ctrl-alt-up", "ctrl-alt-down"] {
                    assert_ne!(
                        km.resolve(&editor, &[], &press(old), &us, false),
                        Resolution::Command("editor.history_prev".into()),
                        "{p:?} {preset} {old}"
                    );
                }
            }
        }
        let (mac, _) = load(KeymapPlatform::MacOs, "hacivat", None);
        let field = ContextStack(vec!["Workspace", "TextInput"]);
        assert_eq!(
            mac.resolve(&field, &[], &press("alt-up"), &us, false),
            Resolution::Command("input.move_line_start".into())
        );
    }

    #[test]
    fn datagrip_preset_swaps_palette_and_settings() {
        let (km, _) = load(KeymapPlatform::Windows, "datagrip", None);
        let ws = ContextStack(vec!["Workspace"]);
        let press = |s: &str| -> KeyPress { parse_chord(s).unwrap()[0] };
        let us = layout("us");
        assert_eq!(
            km.resolve(&ws, &[], &press("ctrl-shift-a"), &us, false),
            Resolution::Command("workspace.command_palette".into())
        );
        assert_eq!(
            km.resolve(&ws, &[], &press("ctrl-k"), &us, false),
            Resolution::PassThrough
        );
        assert_eq!(
            km.resolve(&ws, &[], &press("ctrl-alt-s"), &us, false),
            Resolution::Command("workspace.open_settings".into())
        );
        let (mac, _) = load(KeymapPlatform::MacOs, "datagrip", None);
        assert_eq!(
            mac.resolve(&ws, &[], &press("cmd-shift-a"), &us, false),
            Resolution::Command("workspace.command_palette".into())
        );
    }

    #[test]
    fn french_alt_shift_1_opens_the_explorer_and_polish_altgr_s_types() {
        let (km, _) = load(KeymapPlatform::Windows, "datagrip", None);
        let ws = ContextStack(vec!["Workspace"]);
        let press = |s: &str| -> KeyPress { parse_chord(s).unwrap()[0] };
        assert_eq!(
            km.resolve(&ws, &[], &press("alt-shift-1"), &layout("fr"), false),
            Resolution::Command("workspace.toggle_explorer".into())
        );
        // The overlay chord belongs to FR only.
        assert_eq!(
            km.resolve(&ws, &[], &press("alt-shift-1"), &layout("us"), false),
            Resolution::PassThrough
        );
        // AltGr+S on PL arrives as ctrl+alt+s with the typed character: text, not a command.
        let altgr_s = KeyPress {
            mods: Mods {
                ctrl: true,
                alt: true,
                ..Mods::default()
            },
            key: NormKey::Char('s'),
            typed: Some('ś'),
        };
        assert_eq!(
            km.resolve(&ws, &[], &altgr_s, &layout("pl"), false),
            Resolution::PassThrough
        );
    }

    #[test]
    fn shift_level_reads_the_overlay_files() {
        assert!(shift_level(&layout("fr")).contains(&'1'));
        assert!(shift_level(&layout("tr-q")).contains(&'/'));
        assert!(shift_level(&layout("us")).is_empty());
    }

    // ## m5-t01b fix round 1 (M6)
    #[test]
    fn an_accepted_option_row_naming_an_unknown_layout_is_diagnosed() {
        for preset in PRESETS {
            assert!(accepted_option_chord_diags(&accepted_option_chords(preset)).is_empty());
        }
        let mut row = accepted_option_chords("hacivat")[0].clone();
        row.yield_on = vec![layout("pl"), layout("polish")];
        row.produces.insert("tr".into(), 'Ï');
        let diags = accepted_option_chord_diags(&[row]);
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert!(diags.iter().all(|d| matches!(
            d,
            KeymapDiag::Parse { message, .. } if message.contains("unknown layout")
        )));
    }

    #[test]
    fn macos_datagrip_has_no_collisions_to_accept() {
        let (km, _) = load(KeymapPlatform::MacOs, "datagrip", None);
        assert!(altgr_collisions(&km, &layouts_altgr()).is_empty());
    }
}
