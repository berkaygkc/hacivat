//! Bundled SVG icons, served to GPUI by `app::run_app` (`Application::with_assets`).

use std::borrow::Cow;

use anyhow::Result;
use gpui::{AssetSource, SharedString};

macro_rules! lucide {
    ($($n:literal),* $(,)?) => {
        &[$((
            concat!("icons/lucide/", $n, ".svg"),
            include_bytes!(concat!("../assets/icons/lucide/", $n, ".svg")) as &[u8],
        )),*]
    };
}

/// Lucide v0.460.0 (ISC) icons: the harman mock set, then the M1 shell set (window controls,
/// menus, toasts, settings, keymap, panes).
const ICONS: &[(&str, &[u8])] = lucide![
    "lock",
    "arrow-left-right",
    "chevrons-up-down",
    "search",
    "layout-panel-left",
    "moon",
    "sun",
    "database",
    "cylinder",
    "layers",
    "table-properties",
    "table-2",
    "eye",
    "square-function",
    "list-ordered",
    "radio",
    "chevron-right",
    "chevron-down",
    "chevron-left",
    "file-code-2",
    "x",
    "play",
    "list-tree",
    "align-left",
    "columns-2",
    "calendar",
    "brackets",
    "key-round",
    "check",
    "filter",
    "arrow-down",
    "sigma",
    "copy",
    "download",
    "trash-2",
    "file-diff",
    "undo-2",
    "panel-right",
    "shield-check",
    "languages",
    "git-commit-horizontal",
    // M1 shell.
    "menu",
    "minus",
    "square",
    "plus",
    "settings",
    "info",
    "triangle-alert",
    "circle-check",
    "ellipsis",
    "keyboard",
    "rows-2",
    "panel-left",
    // M2a connections (Task 1).
    "lock-open",
    "rotate-cw",
    "clipboard-paste",
    "plug",
    "unplug",
    "pencil",
    "external-link",
    "route",
    "circle-alert",
    "circle-x",
    "folder-open",
    "file-key",
    // ## m2b-t24-shots: the M2b connection icons (`key-round` is above).
    "file-up",
    "arrow-right",
    // ## m2b-t24-shots (fix round 1): Pin and Replace pin (NOTES M2b surface 5).
    "fingerprint",
    // ## m3a-t01b-seams: the M3a query surfaces (`design/m3a-query/NOTES.md`, "Icons"): the
    // Output tab, Skipped, Scroll to end, Clear, clipboard unavailable, Cancelled, Copied.
    "scroll-text",
    "skip-forward",
    "arrow-down-to-line",
    "eraser",
    "clipboard-x",
    "ban",
    "copy-check",
    // ## m3b-t01b-seams (P-M3b-37): the M3b icons not bundled yet (`play`, `filter` and `sigma`
    // are above): Pin (result tabs, history), Sort (`arrow-up-down`) and Freeze (`snowflake`).
    "pin",
    "arrow-up-down",
    "snowflake",
    // ## m3b-t01b-seams (controller ruling RC-4): the M3b mocks' icons: History, the countdown
    // (`timer`), waiting (`hourglass`), single-session (`users`), hidden columns (`eye-off`),
    // Terminate (`octagon-x`) and the idle-transaction toast (`clock`).
    "history",
    "timer",
    "hourglass",
    "users",
    "eye-off",
    "octagon-x",
    "clock",
    // ## m3c-t31-multi (controller ruling 8, a named exception like RC-4): the M3c find
    // toggles and the ascending sort (Tasks 33 and 36 draw them).
    "arrow-up",
    "case-sensitive",
    "whole-word",
    "regex",
    // ## m4-t01b-seams (named exception, the P-M3b-37 precedent): the M4 explorer kinds
    // (column, foreign key, trigger, type, schema), the Built-in group, the DDL view's source
    // caption and Open in console, and Refresh (`design/m4-explorer/NOTES.md`).
    "columns-3",
    "link",
    "zap",
    "type",
    "folder-tree",
    "library",
    "server",
    "terminal",
    "refresh-cw",
    // ## m4b-t01b-seams (named exception, the P-M3b-37 precedent): the M4b script workspace's
    // folder and Markdown note rows (`design/m4b-scripts/NOTES.md`, "New primitives").
    "folder",
    "file-text",
    // ## xtb-t2-toolbar: the explorer toolbar's Locate and Collapse all.
    "locate-fixed",
    "chevrons-down-up",
];
// ## xtb-t4-marks: Hacivat's own icons (`assets/icons/hacivat/NOTICE.md`): the mark and the
// four engine marks, drawn for Hacivat.
macro_rules! hacivat {
    ($($n:literal),* $(,)?) => {
        &[$((
            concat!("icons/hacivat/", $n, ".svg"),
            include_bytes!(concat!("../assets/icons/hacivat/", $n, ".svg")) as &[u8],
        )),*]
    };
}

/// Hacivat's own icons.
const HACIVAT_ICONS: &[(&str, &[u8])] = hacivat![
    "hv-mark",
    "engine-postgresql",
    "engine-mysql",
    "engine-mariadb",
    "engine-sqlite",
];

/// Serves the bundled icons under `icons/lucide/<name>.svg` and `icons/hacivat/<name>.svg`.
pub struct BundledAssets;

impl AssetSource for BundledAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .chain(HACIVAT_ICONS.iter())
            .find(|(p, _)| *p == path)
            .map(|(_, b)| Cow::Borrowed(*b)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .chain(HACIVAT_ICONS.iter())
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_icons_include_m1_set() {
        for n in [
            "menu", "minus", "square", "copy", "settings", "ellipsis", "keyboard",
        ] {
            assert!(
                BundledAssets
                    .load(&format!("icons/lucide/{n}.svg"))
                    .unwrap()
                    .is_some(),
                "{n}"
            );
        }
    }

    // ## m3a-t01b-seams
    #[test]
    fn bundled_icons_include_the_m3a_set() {
        for n in [
            "scroll-text",
            "skip-forward",
            "arrow-down-to-line",
            "eraser",
            "clipboard-x",
            "ban",
            "copy-check",
        ] {
            let svg = BundledAssets
                .load(&format!("icons/lucide/{n}.svg"))
                .unwrap()
                .unwrap_or_else(|| panic!("{n} is bundled"));
            let text = std::str::from_utf8(&svg).unwrap();
            // The set's modifications (NOTICE.md): no licence comment or class, 1.6 strokes.
            assert!(text.starts_with("<svg"), "{n}");
            assert!(text.contains("stroke-width=\"1.6\""), "{n}");
            assert!(!text.contains("class="), "{n}");
        }
    }

    // ## xtb-t4-marks
    /// Our engine marks are bundled, listed, single-colour strokes (`currentColor`, no fill
    /// colour, no embedded image) on the 16×16 grid.
    #[test]
    fn bundled_icons_include_the_engine_marks() {
        let listed = BundledAssets.list("icons/hacivat/").unwrap();
        for n in ["postgresql", "mysql", "mariadb", "sqlite"] {
            let path = format!("icons/hacivat/engine-{n}.svg");
            assert!(listed.iter().any(|p| p.as_ref() == path), "{n} listed");
            let svg = BundledAssets
                .load(&path)
                .unwrap()
                .unwrap_or_else(|| panic!("{n} is bundled"));
            let text = std::str::from_utf8(&svg).unwrap();
            assert!(text.starts_with("<svg"), "{n}");
            assert!(text.contains("viewBox=\"0 0 16 16\""), "{n}");
            assert!(text.contains("stroke=\"currentColor\""), "{n}");
            assert!(text.contains("fill=\"none\""), "{n}");
            assert!(!text.contains("<image"), "{n}");
            assert!(!text.contains('#'), "{n}: no colour literal");
        }
        assert!(
            BundledAssets
                .load("icons/hacivat/hv-mark.svg")
                .unwrap()
                .is_some()
        );
    }
}
