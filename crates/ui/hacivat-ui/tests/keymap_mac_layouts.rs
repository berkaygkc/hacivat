// ## m4b-demofix-8 (F27, R-DF-10)
//! CI gate (PO demo F27, ruling R-DF-10): every macOS default chord can be pressed on the five
//! Mac layouts Hacivat ships overlays for (Turkish Q, Turkish F, German, French, Polish) and on
//! the two legacy Turkish ones, and the chord the palette and the menus show is one the user can
//! press there and that arrives. Fix round 1 (R-DF-10a): an overlay chord never shares a key
//! with a destructive default (⌘Q, ⌘W, ⌘⌫) and never names a key that the `ı`/`i` folding
//! confuses with another.
//!
//! GPUI names a macOS key press by what its key types under Command, with Option ignored and
//! Shift folded into the shifted character (`gpui_macos::events::parse_keystroke`, simulated by
//! [`reported`]). A chord on a character the layout reaches only with Option (`[` is ⌥8 on
//! Turkish Q) never arrives; R-DF-10 gives it a per-layout alternative on the same physical key.
//!
//! **Layout data.** Each table is one row per level over 48 keys in US-key order ([`US_KEYS`]:
//! the ANSI keys, plus the ISO key beside the left Shift as `§`), read with `UCKeyTranslate`
//! (`kUCKeyActionDown`; dead keys as their accent) from the macOS 26.6 keyboard layout data
//! (`kTISPropertyUnicodeKeyLayoutData`) of the input source named in `source`, on 2026-11-30.
//! `cmd` and `cmd_shift` are the Command and Command+Shift levels, which GPUI reads.

use hacivat_ui::keymaps::{PRESETS, load, shift_level};
use hacivat_ui_core::gpui_surface::{Keystroke, Modifiers};
use hacivat_ui_core::keymap::{
    ContextStack, KeyPress, KeyboardLayoutId, Keymap, KeymapPlatform, NormKey, Resolution,
    chord_string, display_chord, normalize, normalize_char, parse_chord,
};

/// The US key each table column is (the ISO key as `§`).
const US_KEYS: &str = "`1234567890-=qwertyuiop[]\\asdfghjkl;'§zxcvbnm,./";

/// One Mac layout's levels (module docs).
struct MacLayout {
    /// Hacivat's layout ID (`layout_id_from_platform`).
    layout: &'static str,
    /// The macOS input source the levels were read from.
    #[allow(dead_code, reason = "the citation of the data")]
    source: &'static str,
    base: &'static str,
    shift: &'static str,
    cmd: &'static str,
    cmd_shift: &'static str,
}

const MAC_LAYOUTS: [MacLayout; 7] = [
    MacLayout {
        layout: "tr-q",
        source: "com.apple.keylayout.Turkish-QWERTY-PC (\"Turkish Q\")",
        base: "<1234567890*-qwertyuıopğü,asdfghjklşi\"zxcvbnmöç.",
        shift: ">!'^+%&/()=?_QWERTYUIOPĞÜ;ASDFGHJKLŞİéZXCVBNMÖÇ:",
        cmd: "<1234567890*-qwertyuıopğü,asdfghjklşi\"zxcvbnmöç.",
        cmd_shift: "<1234567890*-qwertyuıopğü,asdfghjklşi\"zxcvbnmöç.",
    },
    MacLayout {
        layout: "tr-f",
        source: "com.apple.keylayout.Turkish-Standard (\"Turkish F\")",
        base: "<1234567890/-fgğıodrnhpqwxuieaütkmlyş+jövcçzsb.,",
        shift: ">!\"^$%&'()=?_FGĞIODRNHPQWXUİEAÜTKMLYŞ*JÖVCÇZSB:;",
        cmd: "<1234567890/-fgğıodrnhpqwxuieaütkmlyş+jövcçzsb.,",
        cmd_shift: "<1234567890/-fgğıodrnhpqwxuieaütkmlyş+jövcçzsb.,",
    },
    MacLayout {
        layout: "de",
        source: "com.apple.keylayout.German (\"German\")",
        base: "<1234567890ß´qwertzuiopü+#asdfghjklöä^yxcvbnm,.-",
        shift: ">!\"§$%&/()=?`QWERTZUIOPÜ*'ASDFGHJKLÖÄ°YXCVBNM;:_",
        cmd: "<1234567890ß´qwertzuiopü+#asdfghjklöä^yxcvbnm,.-",
        cmd_shift: ">1234567890/`qwertzuiopü*^asdfghjklöä°yxcvbnm;:_",
    },
    MacLayout {
        layout: "fr",
        source: "com.apple.keylayout.French (\"French\")",
        base: "<&é\"'(§è!çà)-azertyuiop^$`qsdfghjklmù@wxcvbn,;:=",
        shift: ">1234567890°_AZERTYUIOP¨*£QSDFGHJKLM%#WXCVBN?./+",
        cmd: "<&é\"'(§è!çà)-azertyuiop^$`qsdfghjklmù@wxcvbn,;:=",
        cmd_shift: ">1234567890°_AZERTYUIOP¨*£QSDFGHJKLM%#WXCVBN?./+",
    },
    MacLayout {
        layout: "pl",
        source: "com.apple.keylayout.PolishPro (\"Polish\")",
        base: "`1234567890-=qwertyuiop[]\\asdfghjkl;'§zxcvbnm,./",
        shift: "~!@#$%^&*()_+QWERTYUIOP{}|ASDFGHJKL:\"£ZXCVBNM<>?",
        cmd: "`1234567890-=qwertyuiop[]\\asdfghjkl;'§zxcvbnm,./",
        cmd_shift: "`1234567890-=qwertyuiop[]\\asdfghjkl;'§zxcvbnm,./",
    },
    // ## m4b-demofix-8 fix round 1 (m12): the legacy Turkish layouts, read the same way.
    MacLayout {
        layout: "tr-f",
        source: "com.apple.keylayout.Turkish (\"Turkish F – Legacy\")",
        base: "w1234567890xqfgğıodrnhp;>=uieaütkmlyş§jövcçzsb.,",
        shift: "W!*\"'(/)_%:XQFGĞIODRNHP$<+UİEAÜTKMLYŞ±JÖVCÇZSB?-",
        cmd: "w1234567890xqfgğıodrnhp;>=uieaütkmlyş§jövcçzsb.,",
        cmd_shift: "w1234567890xqfgğıodrnhp;>=uieaütkmlyş§jövcçzsb.,",
    },
    MacLayout {
        layout: "us",
        source: "com.apple.keylayout.Turkish-QWERTY (\"Turkish Q – Legacy\")",
        base: "`1234567890-=qwertyuiop[]\\asdfghjkl;'§zxcvbnm,./",
        shift: "~!@#$%^&*()_+QWERTYUIOP{}|ASDFGHJKL:\"±ZXCVBNM<>?",
        cmd: "`1234567890-=qwertyuiop[]\\asdfghjkl;'§zxcvbnm,./",
        cmd_shift: "`1234567890-=qwertyuiop[]\\asdfghjkl;'§zxcvbnm,./",
    },
];

/// macOS's own window chords (fix round 2, m-3): Hide, Minimize, Hide Others. An overlay never
/// sits beside them either.
const SYSTEM: [(&str, &str); 3] = [
    ("cmd-h", "macOS Hide"),
    ("cmd-m", "macOS Minimize"),
    ("alt-cmd-h", "macOS Hide Others"),
];

/// Commands whose default chord loses work or the window (R-DF-10a): an overlay alternative
/// never sits on the same key with only Option or Shift added.
const DESTRUCTIVE: [&str; 5] = [
    "app.quit",
    "workspace.close_tab",
    "editor.delete_line",
    "editor.delete_to_line_start",
    "input.delete_to_line_start",
];

/// The column of US key `us`.
fn column(us: char) -> usize {
    US_KEYS.chars().position(|c| c == us).expect("a US key")
}

fn at(level: &str, key: usize) -> char {
    level.chars().nth(key).expect("48 keys per level")
}

/// What GPUI reports for key `key` of `l` pressed with Command (`cmd`) and Shift (`shift`):
/// the Shift flag it keeps and the key's character (`parse_keystroke`: under Command the
/// Command levels; Shift stays only on an ASCII lower-case letter, otherwise the shifted
/// character stands for it). These five layouts never force the Command level without Command
/// (their `a` key types ASCII).
fn reported(l: &MacLayout, key: usize, cmd: bool, shift: bool) -> (bool, char) {
    let (plain, shifted) = if cmd {
        let c = at(l.cmd, key);
        let both = at(l.cmd_shift, key);
        let shifted = if both != c {
            both
        } else if c.to_ascii_uppercase() != c {
            c.to_ascii_uppercase()
        } else {
            at(l.shift, key)
        };
        (c, shifted)
    } else {
        (at(l.base, key), at(l.shift, key))
    };
    match shift {
        false => (false, plain),
        true if plain.is_ascii_lowercase() => (true, plain),
        true => (false, shifted),
    }
}

/// Whether some key of `l` arrives as `p` (the resolver also takes a symbol chord pressed with
/// an extra Shift on a layout where the symbol needs it, `shift_level`).
fn dispatchable(l: &MacLayout, p: &KeyPress) -> bool {
    let NormKey::Char(c) = p.key else {
        return true;
    };
    let shifted = shift_level(&KeyboardLayoutId(l.layout.into()));
    (0..US_KEYS.chars().count()).any(|key| {
        [false, true].into_iter().any(|shift| {
            let (flag, ch) = reported(l, key, p.mods.cmd, shift);
            normalize_char(ch) == c
                && (flag == p.mods.shift || (flag && !p.mods.shift && shifted.contains(&c)))
        })
    })
}

/// Whether the user can press `p` as shown on `l`: its character is on the base or the Shift
/// level (never only behind Option).
fn pressable(l: &MacLayout, p: &KeyPress) -> bool {
    let NormKey::Char(c) = p.key else {
        return true;
    };
    l.base
        .chars()
        .chain(l.shift.chars())
        .any(|ch| normalize_char(ch) == c)
}

/// The keys of `l` that arrive as character `c` under Command (more than one when the `ı`/`i`
/// folding joins two keys).
fn keys_of(l: &MacLayout, c: char) -> Vec<usize> {
    (0..US_KEYS.chars().count())
        .filter(|&key| normalize_char(at(l.cmd, key)) == c)
        .collect()
}

/// The problems of `km` on `l`: each `(command, context)` of a default chord that no chord
/// applying on `l` can reach; each command whose shown chord cannot be pressed there or never
/// arrives (fix round 1, m11); and each overlay chord of `l` on a key `ı`/`i` folding joins
/// to another, or on the key of a destructive default (R-DF-10a).
fn problems(km: &Keymap, l: &MacLayout) -> Vec<String> {
    let id = KeyboardLayoutId(l.layout.into());
    let mut out = Vec::new();
    for o in km
        .bindings()
        .iter()
        .filter(|o| o.when_layout.as_ref() == Some(&id))
    {
        for p in &o.chord {
            // The physical keys of the press: a named key is itself (fix round 2, m-3), a
            // character the keys that type it under Command.
            let keys: Vec<NormKey> = match p.key {
                NormKey::Named(_) => vec![p.key],
                NormKey::Char(c) => {
                    let keys = keys_of(l, c);
                    if keys.len() > 1 {
                        out.push(format!(
                            "{}: overlay `{}` ({}) names {} keys",
                            l.layout,
                            chord_string(&o.chord),
                            o.command,
                            keys.len()
                        ));
                    }
                    keys.into_iter()
                        .map(|k| NormKey::Char(at(l.cmd, k)))
                        .collect()
                }
            };
            let same_key = |q: &KeyPress| match q.key {
                NormKey::Named(_) => keys.contains(&q.key),
                NormKey::Char(qc) => keys_of(l, qc)
                    .into_iter()
                    .any(|k| keys.contains(&NormKey::Char(at(l.cmd, k)))),
            };
            let neighbours = km
                .bindings()
                .iter()
                .filter(|d| {
                    DESTRUCTIVE.contains(&d.command.as_str())
                        && d.when_layout.as_ref().is_none_or(|w| *w == id)
                })
                .map(|d| (d.chord.clone(), d.command.clone()))
                .chain(
                    SYSTEM
                        .iter()
                        .map(|(c, name)| (parse_chord(c).expect("a chord"), (*name).to_string())),
                );
            for (chord, what) in neighbours {
                let [q] = chord.as_slice() else {
                    continue;
                };
                if q.mods.cmd == p.mods.cmd && q.mods.ctrl == p.mods.ctrl && same_key(q) {
                    out.push(format!(
                        "{}: overlay `{}` ({}) shares a key with `{}` ({})",
                        l.layout,
                        chord_string(&o.chord),
                        o.command,
                        chord_string(&chord),
                        what
                    ));
                }
            }
        }
    }
    for b in km.bindings().iter().filter(|b| b.when_layout.is_none()) {
        let reached = km
            .bindings()
            .iter()
            .filter(|a| a.command == b.command && a.context == b.context)
            .filter(|a| a.when_layout.as_ref().is_none_or(|w| *w == id))
            .any(|a| a.chord.iter().all(|p| dispatchable(l, p)));
        if !reached {
            out.push(format!(
                "{}: `{}` ({} in {}) never arrives",
                l.layout,
                chord_string(&b.chord),
                b.command,
                b.context
            ));
        }
        let shown = &km.bindings_for(&b.command, &id)[0];
        if !shown
            .chord
            .iter()
            .all(|p| pressable(l, p) && dispatchable(l, p))
        {
            let s = format!(
                "{}: {} shows `{}`, which needs Option or never arrives",
                l.layout,
                b.command,
                chord_string(&shown.chord)
            );
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out
}

fn layout(id: &str) -> &'static MacLayout {
    MAC_LAYOUTS
        .iter()
        .find(|l| l.layout == id)
        .expect("a Mac layout")
}

#[test]
fn the_tables_have_every_key_on_every_level() {
    let n = US_KEYS.chars().count();
    assert_eq!(n, 48);
    for l in &MAC_LAYOUTS {
        for level in [l.base, l.shift, l.cmd, l.cmd_shift] {
            assert_eq!(level.chars().count(), n, "{}", l.layout);
        }
    }
    // The PO's facts (F27): on Turkish Q the key right of P types `ğ`; `[` is not on it.
    let right_of_p = column('[');
    assert_eq!(at(layout("tr-q").base, right_of_p), 'ğ');
    assert!(!layout("tr-q").base.contains('['));
    assert!(!layout("tr-q").shift.contains('['));
}

#[test]
fn mac_default_chords_are_typable_on_every_mac_layout() {
    for preset in PRESETS {
        let km = load(KeymapPlatform::MacOs, preset, None).0;
        for l in &MAC_LAYOUTS {
            assert_eq!(problems(&km, l), Vec::<String>::new(), "{preset}");
        }
    }
}

/// The gate bites: a chord on `@` (⌥Q on Turkish Q and F, ⌥L on German; on French's base level
/// and Polish's Shift level) is reported on exactly the layouts that need Option for it.
#[test]
fn a_chord_behind_option_fails_the_gate_on_those_layouts() {
    let user =
        "[[binding]]\nchord = \"cmd-@\"\ncommand = \"test.extra\"\ncontext = \"Workspace\"\n";
    let (km, diags) = load(KeymapPlatform::MacOs, "hacivat", Some(user));
    assert!(diags.is_empty(), "{diags:?}");
    let failing: Vec<&str> = MAC_LAYOUTS
        .iter()
        .filter(|l| !problems(&km, l).is_empty())
        .map(|l| l.layout)
        .collect();
    // The last `tr-f` is "Turkish F – Legacy" (`@` is ⌥G there).
    assert_eq!(failing, ["tr-q", "tr-f", "de", "tr-f"]);
    // And the generic fold chord alone would fail on Turkish Q.
    let fold = parse_chord("alt-cmd-[").unwrap();
    assert!(!dispatchable(layout("tr-q"), &fold[0]));
    assert!(dispatchable(layout("pl"), &fold[0]));
}

/// R-DF-10's chords for fold and unfold: the keys right of P, as each layout names them, shown
/// first (the palette, the menus); Polish (a US base layer) keeps `[` and `]`. R-DF-10a: on
/// Turkish F those keys are Q and W, beside ⌘Q (quit) and ⌘W (close tab), so it takes macOS's
/// own localization of `[` (`ğ`) and, since its `]` (`ı`) folds onto `i`, Turkish Q's `ü`.
#[test]
fn fold_and_unfold_take_the_keys_right_of_p() {
    let km = load(KeymapPlatform::MacOs, "hacivat", None).0;
    for (id, fold, unfold, physical) in [
        ("tr-q", "⌥⌘Ğ", "⌥⌘Ü", true),
        ("tr-f", "⌥⌘Ğ", "⌥⌘Ü", false),
        ("de", "⌥⌘Ü", "⌥⌘+", true),
        ("fr", "⌥⌘^", "⌥⌘$", true),
        ("pl", "⌥⌘[", "⌥⌘]", true),
        ("us", "⌥⌘[", "⌥⌘]", true),
    ] {
        let l = KeyboardLayoutId(id.into());
        let shown = |cmd: &str| display_chord(&km.bindings_for(cmd, &l)[0].chord, km.platform());
        assert_eq!(shown("editor.fold"), fold, "{id}");
        assert_eq!(shown("editor.unfold"), unfold, "{id}");
        // The physical key right of P (and the one after it) is what GPUI reports there.
        for mac in MAC_LAYOUTS.iter().filter(|m| m.layout == id && physical) {
            for (us, command) in [('[', "editor.fold"), (']', "editor.unfold")] {
                let (_, ch) = reported(mac, column(us), true, false);
                let bound = km.bindings_for(command, &l).first().map(|b| b.chord[0].key);
                assert_eq!(bound, Some(NormKey::Char(normalize_char(ch))), "{id} {us}");
            }
        }
    }
    // The physical rule on Turkish F would sit beside ⌘Q and ⌘W: the gate refuses it.
    let tr_f = layout("tr-f");
    assert_eq!(at(tr_f.cmd, column('[')), 'q');
    assert_eq!(at(tr_f.cmd, column(']')), 'w');
}

/// R-DF-10a's gate: an overlay chord on the key of ⌘Q, or on `ı` (which folds onto `i`, two
/// keys on Turkish F), is reported.
#[test]
fn an_overlay_beside_a_destructive_chord_or_on_a_folded_key_fails_the_gate() {
    let default = "[[binding]]\nchord = \"cmd-q\"\ncommand = \"app.quit\"\ncontext = \"Workspace\"\n\
                   [[binding]]\nchord = \"cmd-backspace\"\n\
                   command = \"editor.delete_to_line_start\"\ncontext = \"Editor\"\n";
    let tr_f = KeyboardLayoutId("tr-f".into());
    for (chord, want) in [
        ("alt-cmd-q", "shares a key with `cmd-q` (app.quit)"),
        ("alt-cmd-ı", "names 2 keys"),
        // A named key is compared by identity (fix round 2, m-3).
        (
            "alt-cmd-backspace",
            "shares a key with `cmd-backspace` (editor.delete_to_line_start)",
        ),
        // macOS's own Minimize.
        ("alt-cmd-m", "shares a key with `cmd-m` (macOS Minimize)"),
    ] {
        let overlay = format!(
            "[[binding]]\nchord = \"{chord}\"\ncommand = \"editor.fold\"\ncontext = \"Editor\"\n"
        );
        let (km, diags) = Keymap::from_sources(
            KeymapPlatform::MacOs,
            default,
            "",
            &[(&tr_f, &overlay)],
            None,
        );
        assert!(diags.is_empty(), "{diags:?}");
        let found = problems(&km, layout("tr-f"));
        assert!(found.iter().any(|p| p.contains(want)), "{chord}: {found:?}");
    }
}

/// The whole path on Turkish Q: GPUI's keystroke for ⌥⌘ and the key right of P normalizes and
/// resolves to Fold in the editor; the key after it to Unfold.
#[test]
fn option_command_g_breve_folds_on_turkish_q() {
    let km = load(KeymapPlatform::MacOs, "hacivat", None).0;
    let tr_q = KeyboardLayoutId("tr-q".into());
    let stack = ContextStack(vec!["Workspace", "Console", "Editor"]);
    for (key, command) in [("ğ", "editor.fold"), ("ü", "editor.unfold")] {
        let stroke = Keystroke {
            modifiers: Modifiers {
                alt: true,
                platform: true,
                ..Modifiers::none()
            },
            key: key.into(),
            key_char: None,
        };
        let press = normalize(&stroke).expect("a key press");
        assert_eq!(
            km.resolve(&stack, &[], &press, &tr_q, false),
            Resolution::Command(command.into()),
            "{key}"
        );
        // On a US layout the same character is no chord.
        assert_eq!(
            km.resolve(&stack, &[], &press, &KeyboardLayoutId("us".into()), false),
            Resolution::PassThrough,
            "{key}"
        );
    }
}
