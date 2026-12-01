//! Per-layout reachability (F27) and platform layout-ID mapping.

use super::altgr::AltGrTables;
use super::normalize::normalize_char;
use super::parse::chord_string;
use super::{KeyboardLayoutId, Keymap, NormKey};

/// Chords that a user on `layout` cannot press as written.
///
/// A chord is unreachable when its key character needs Shift on that layout (`shift_level`),
/// the chord has no Shift, and the keymap has no overlay alternative for the same command in
/// the same context on that layout. The result is canonical chord text, in binding order.
pub fn unreachable_chords(
    km: &Keymap,
    layout: &KeyboardLayoutId,
    shift_level: &[char],
) -> Vec<String> {
    // ## m4b-demofix-8 fix round 1 (m11): on macOS GPUI reports a Shift chord on a symbol as the
    // symbol it types with the Shift taken off (⇧⌘7 on Turkish Q arrives as `cmd-/`), so the
    // generic chord is reached; the Mac layouts' own gate is `hacivat-ui`
    // `tests/keymap_mac_layouts.rs` (R-DF-10).
    if km.platform() == super::KeymapPlatform::MacOs {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for b in km.bindings().iter().filter(|b| b.when_layout.is_none()) {
        let needs_shift = b.chord.iter().any(|p| {
            !p.mods.shift && matches!(p.key, NormKey::Char(c) if shift_level.contains(&c))
        });
        if !needs_shift {
            continue;
        }
        let has_overlay = km.bindings().iter().any(|o| {
            o.when_layout.as_ref() == Some(layout)
                && o.command == b.command
                && o.context == b.context
        });
        let s = chord_string(&b.chord);
        if !has_overlay && !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

// ## m5-t01b (carry T5-m, review I4.6)
/// The characters a layout types only at one modifier level (AltGr or Shift+AltGr on Windows
/// and Linux, Option or Shift+Option on macOS) and on neither its base nor its Shift level. A
/// chord on such a character cannot be pressed as written on that layout: the level's modifier
/// would be part of the press (AltGr text passes through; GPUI names a macOS key by what it
/// types under Command, with Option ignored).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LayerTable {
    only: Vec<char>,
}

impl LayerTable {
    /// What a level types (`typed`) minus what the base and Shift levels type (`elsewhere`),
    /// both normalized like a key; white space and control characters are never chord keys.
    pub fn new(
        typed: impl IntoIterator<Item = char>,
        elsewhere: impl IntoIterator<Item = char>,
    ) -> Self {
        let elsewhere: Vec<char> = elsewhere.into_iter().map(normalize_char).collect();
        let mut only: Vec<char> = typed
            .into_iter()
            .map(normalize_char)
            .filter(|c| !c.is_whitespace() && !c.is_control() && !elsewhere.contains(c))
            .collect();
        only.sort_unstable();
        only.dedup();
        LayerTable { only }
    }

    /// The AltGr level of `layout` from the KLC-derived tables (Windows and Linux): what AltGr
    /// and Shift+AltGr type there, minus the table's key caps, the layout's `shift_level` and
    /// the ASCII letters and digits (base keys on every supported layout).
    pub fn altgr(tables: &AltGrTables, layout: &str, shift_level: &[char]) -> Self {
        let Some(table) = tables.0.iter().find(|t| t.layout() == layout) else {
            return LayerTable::default();
        };
        let ascii = ('a'..='z').chain('0'..='9');
        LayerTable::new(
            table.typed(),
            table
                .key_names()
                .chain(shift_level.iter().copied())
                .chain(ascii),
        )
    }

    /// The characters only this level types, normalized and sorted.
    pub fn chars(&self) -> &[char] {
        &self.only
    }

    /// Whether `c` (normalized) is typed only at this level.
    pub fn contains(&self, c: char) -> bool {
        self.only.binary_search(&c).is_ok()
    }
}

// ## m5-t01b (carry T5-m, review I4.6)
/// Chords that a user on `layout` cannot press as written because a key character is typed
/// only at `level` there (AltGr from the KLC tables on Windows and Linux, Option from the Mac
/// layout tables on macOS), and the keymap has no overlay alternative for the same command in
/// the same context on that layout. A binding that yields on `layout` is left out. The result
/// is canonical chord text, in binding order.
pub fn unreachable_chords_at_level(
    km: &Keymap,
    layout: &KeyboardLayoutId,
    level: &LayerTable,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for b in km
        .bindings()
        .iter()
        .filter(|b| b.when_layout.is_none() && !km.yields(b, layout))
    {
        let behind_level = b
            .chord
            .iter()
            .any(|p| matches!(p.key, NormKey::Char(c) if level.contains(c)));
        if !behind_level {
            continue;
        }
        let has_overlay = km.bindings().iter().any(|o| {
            o.when_layout.as_ref() == Some(layout)
                && o.command == b.command
                && o.context == b.context
        });
        let s = chord_string(&b.chord);
        if !has_overlay && !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// Maps a platform keyboard layout ID to a keymap layout ID (`"us" | "tr-q" | "tr-f" | "de" |
/// "fr" | "pl"`); anything unknown is `"us"`.
///
/// Accepts macOS input source IDs (`com.apple.keylayout.Turkish-QWERTY-PC`), Windows KLIDs
/// (`0000041F` is Turkish Q, `0001041F` Turkish F) and Linux XKB names (`tr`, `tr(f)`).
pub fn layout_id_from_platform(id: &str) -> KeyboardLayoutId {
    let id = id.trim().to_ascii_lowercase();
    let known = if let Some(name) = id.strip_prefix("com.apple.keylayout.") {
        mac_layout(name)
    } else if id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        windows_layout(&id)
    } else {
        xkb_layout(&id)
    };
    KeyboardLayoutId(known.unwrap_or("us").to_string())
}

fn mac_layout(name: &str) -> Option<&'static str> {
    // ## m4b-demofix-8 (F27, R-DF-10): the Turkish IDs as macOS names them (its input source
    // list, macOS 26): `Turkish-QWERTY-PC` is "Turkish Q", `Turkish-Standard` "Turkish F",
    // `Turkish` "Turkish F – Legacy" (it was read as Q), and `Turkish-QWERTY` "Turkish Q –
    // Legacy", whose punctuation (`[ ] / ,`) is the US base layer: no overlay, so `us`.
    match name {
        "turkish-qwerty-pc" => return Some("tr-q"),
        "turkish-standard" | "turkish" => return Some("tr-f"),
        _ => {}
    }
    match name {
        "german" | "german-din-2137" => Some("de"),
        "french" | "french-pc" => Some("fr"),
        "polish" | "polishpro" => Some("pl"),
        _ => None,
    }
}

fn windows_layout(klid: &str) -> Option<&'static str> {
    match klid {
        "0000041f" => Some("tr-q"),
        "0001041f" => Some("tr-f"),
        "00000407" => Some("de"),
        "0000040c" => Some("fr"),
        "00000415" => Some("pl"),
        _ => None,
    }
}

fn xkb_layout(name: &str) -> Option<&'static str> {
    let (base, variant) = match name.split_once(['(', '+', ':']) {
        Some((b, v)) => (b, v.trim_end_matches(')')),
        None => (name, ""),
    };
    match (base, variant) {
        ("tr", "f") => Some("tr-f"),
        ("tr", _) => Some("tr-q"),
        ("de", _) => Some("de"),
        ("fr", _) => Some("fr"),
        ("pl", _) => Some("pl"),
        _ => None,
    }
}
