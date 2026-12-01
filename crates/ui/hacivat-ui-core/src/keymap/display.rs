//! Shortcut labels (UI-EDIT-13 step 6).

use super::{KeyPress, KeymapPlatform, NamedKey, NormKey};

fn named_label(n: NamedKey, mac: bool) -> String {
    let (glyph, word) = match n {
        NamedKey::Enter => ("↩", "Enter"),
        NamedKey::Escape => ("⎋", "Esc"),
        NamedKey::Tab => ("⇥", "Tab"),
        NamedKey::Backspace => ("⌫", "Backspace"),
        NamedKey::Delete => ("⌦", "Delete"),
        NamedKey::Insert => ("Insert", "Insert"),
        NamedKey::Space => ("Space", "Space"),
        NamedKey::Up => ("↑", "Up"),
        NamedKey::Down => ("↓", "Down"),
        NamedKey::Left => ("←", "Left"),
        NamedKey::Right => ("→", "Right"),
        NamedKey::Home => ("↖", "Home"),
        NamedKey::End => ("↘", "End"),
        NamedKey::PageUp => ("⇞", "PageUp"),
        NamedKey::PageDown => ("⇟", "PageDown"),
        NamedKey::F(n) => return format!("F{n}"),
    };
    if mac { glyph } else { word }.to_string()
}

#[expect(
    clippy::disallowed_methods,
    reason = "a key cap, not human text: the Unicode case mapping of one layout letter (ğ → Ğ), \
              checked to map back; `ı`/`İ` never reach here (normalized to `i`)"
)]
fn key_label(key: NormKey, mac: bool) -> String {
    match key {
        // ## m4b-demofix-8 (F27, R-DF-10): a layout letter is shown as its key cap, upper case
        // (`⌥⌘Ğ`, `⌥⌘Ü`), as macOS prints it in menus; a letter whose upper case is not one
        // character that lowers back to it (`ß`, the micro sign `µ`) stays as it is.
        NormKey::Char(c) => {
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(u), None) if u.to_lowercase().eq(std::iter::once(c)) => u.to_string(),
                _ => c.to_string(),
            }
        }
        NormKey::Named(n) => named_label(n, mac),
    }
}

/// The label of a chord for display: macOS uses the glyphs `⌃⌥⇧⌘` followed by the key
/// (`⇧⌘P`); Windows and Linux use English modifier names joined with `+` (`Ctrl+Shift+7`),
/// as printed on keyboards. Presses of a multi-key chord are separated by a space.
pub fn display_chord(chord: &[KeyPress], platform: KeymapPlatform) -> String {
    let mac = platform == KeymapPlatform::MacOs;
    let cmd_name = if platform == KeymapPlatform::Windows {
        "Win"
    } else {
        "Super"
    };
    let presses: Vec<String> = chord
        .iter()
        .map(|p| {
            let key = key_label(p.key, mac);
            if mac {
                let mut s = String::new();
                for (on, glyph) in [
                    (p.mods.ctrl, '⌃'),
                    (p.mods.alt, '⌥'),
                    (p.mods.shift, '⇧'),
                    (p.mods.cmd, '⌘'),
                ] {
                    if on {
                        s.push(glyph);
                    }
                }
                s + &key
            } else {
                let mut parts: Vec<&str> = Vec::new();
                for (on, name) in [
                    (p.mods.ctrl, "Ctrl"),
                    (p.mods.alt, "Alt"),
                    (p.mods.shift, "Shift"),
                    (p.mods.cmd, cmd_name),
                ] {
                    if on {
                        parts.push(name);
                    }
                }
                parts.push(&key);
                parts.join("+")
            }
        })
        .collect();
    presses.join(" ")
}
