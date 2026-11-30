// ## m4b-demofix-8 (F27, R-DF-10)
//! CI gate (PO demo F27, ruling R-DF-10): every macOS default chord can be pressed on the five
//! Mac layouts Hacivat ships overlays for (Turkish Q, Turkish F, German, French, Polish), and the
//! chord the palette and the menus show is one the user can press there.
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

const MAC_LAYOUTS: [MacLayout; 5] = [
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

/// The problems of `km` on `l`: each `(command, context)` of a default chord that no chord
/// applying on `l` can reach, and each command whose shown chord cannot be pressed there.
fn problems(km: &Keymap, l: &MacLayout) -> Vec<String> {
    let id = KeyboardLayoutId(l.layout.into());
    let mut out = Vec::new();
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
        if !shown.chord.iter().all(|p| pressable(l, p)) {
            let s = format!(
                "{}: {} shows `{}`, which needs Option",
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
    assert_eq!(failing, ["tr-q", "tr-f", "de"]);
    // And the generic fold chord alone would fail on Turkish Q.
    let fold = parse_chord("alt-cmd-[").unwrap();
    assert!(!dispatchable(layout("tr-q"), &fold[0]));
    assert!(dispatchable(layout("pl"), &fold[0]));
}

/// R-DF-10's chords for fold and unfold: the keys right of P, as each layout names them, shown
/// first (the palette, the menus); Polish (a US base layer) keeps `[` and `]`.
#[test]
fn fold_and_unfold_take_the_keys_right_of_p() {
    let km = load(KeymapPlatform::MacOs, "hacivat", None).0;
    for (id, fold, unfold) in [
        ("tr-q", "⌥⌘Ğ", "⌥⌘Ü"),
        ("tr-f", "⌥⌘Q", "⌥⌘W"),
        ("de", "⌥⌘Ü", "⌥⌘+"),
        ("fr", "⌥⌘^", "⌥⌘$"),
        ("pl", "⌥⌘[", "⌥⌘]"),
        ("us", "⌥⌘[", "⌥⌘]"),
    ] {
        let l = KeyboardLayoutId(id.into());
        let shown = |cmd: &str| display_chord(&km.bindings_for(cmd, &l)[0].chord, km.platform());
        assert_eq!(shown("editor.fold"), fold, "{id}");
        assert_eq!(shown("editor.unfold"), unfold, "{id}");
        // The physical key right of P (and the one after it) is what GPUI reports there.
        if let Some(mac) = MAC_LAYOUTS.iter().find(|m| m.layout == id) {
            let (_, ch) = reported(mac, column('['), true, false);
            let bound = km
                .bindings_for("editor.fold", &l)
                .first()
                .map(|b| b.chord[0].key);
            assert_eq!(bound, Some(NormKey::Char(normalize_char(ch))), "{id}");
        }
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
