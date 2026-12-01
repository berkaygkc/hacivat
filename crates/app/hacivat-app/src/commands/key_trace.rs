//! ## m4b-keytrace (F30): an opt-in key trace on stderr, for keys that act differently on a real
//! Mac than under the test platform (Cmd+Q doing nothing in the PO's app).
//!
//! Off unless the process starts with `HACIVAT_KEY_TRACE=1`; then every key down that reaches
//! Hacivat gets a line at each step it passes (the keystroke interceptor, the workspace's
//! capture listener, the keymap), and so do the menu commands, `request_quit` and its guard.
//! When off, each site costs one load of a `OnceLock`; nothing is formatted.
//!
//! No typed text is written: a key pressed without Cmd or Ctrl that types a character shows as
//! `<text>`, and the typed character (`key_char`) is shown only under Cmd or Ctrl.

use std::sync::OnceLock;
use std::time::Instant;

use hacivat_ui_core::gpui_surface::Keystroke;

/// The variable that turns the trace on (`1`).
pub const KEY_TRACE_ENV: &str = "HACIVAT_KEY_TRACE";

/// When the trace started, while it is on.
static STARTED: OnceLock<Option<Instant>> = OnceLock::new();

/// Whether the trace is on (read once, at the first call).
pub fn on() -> bool {
    STARTED
        .get_or_init(|| {
            std::env::var_os(KEY_TRACE_ENV)
                .is_some_and(|v| v == "1")
                .then(Instant::now)
        })
        .is_some()
}

/// Writes one trace line (nothing while the trace is off). Use [`ktrace!`], which formats only
/// when the trace is on.
pub fn line(args: std::fmt::Arguments<'_>) {
    if let Some(Some(started)) = STARTED.get() {
        eprintln!("[keytrace {:>8}ms] {args}", started.elapsed().as_millis());
    }
}

/// Writes a trace line when the trace is on; formats nothing when it is off.
macro_rules! ktrace {
    ($($arg:tt)*) => {
        if $crate::commands::key_trace::on() {
            $crate::commands::key_trace::line(format_args!($($arg)*));
        }
    };
}
pub(crate) use ktrace;

/// A keystroke as the trace shows it: its modifiers and key (`cmd-"q"`), plus the typed
/// character under Cmd or Ctrl. A key that types text (no Cmd, no Ctrl) is `<text>`.
pub fn key(k: &Keystroke) -> String {
    let m = &k.modifiers;
    let mut out = String::new();
    for (held, name) in [
        (m.control, "ctrl-"),
        (m.alt, "alt-"),
        (m.shift, "shift-"),
        (m.platform, "cmd-"),
        (m.function, "fn-"),
    ] {
        if held {
            out.push_str(name);
        }
    }
    let chord = m.platform || m.control;
    let text = k.key.chars().count() == 1 || k.key == "space";
    if text && !chord {
        out.push_str("<text>");
        return out;
    }
    out.push_str(&format!("{:?}", k.key));
    if chord {
        out.push_str(&format!(" key_char={:?}", k.key_char));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_text_is_never_shown() {
        let k = |s: &'static str| Keystroke::parse(s).unwrap();
        assert_eq!(key(&k("a")), "<text>");
        assert_eq!(key(&k("shift-a")), "shift-<text>");
        assert_eq!(key(&k("alt-a")), "alt-<text>");
        assert_eq!(key(&k("space")), "<text>");
        assert_eq!(key(&k("cmd-q")), "cmd-\"q\" key_char=None");
        assert_eq!(key(&k("ctrl-c")), "ctrl-\"c\" key_char=None");
        assert_eq!(key(&k("enter")), "\"enter\"");
        assert_eq!(key(&k("shift-tab")), "shift-\"tab\"");
    }
}
