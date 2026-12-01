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
    // ## m5-t12a (named exception, the P-M3b-37 precedent): the find bar's replace row
    // (`design/m5-language/NOTES.md` surface 6 and Q16): Replace, Replace all, Preserve case.
    "replace",
    "replace-all",
    "case-upper",
];
// ## xtb-t4-marks: Hacivat's own icons (`assets/icons/hacivat/NOTICE.md`).
macro_rules! bundled {
    ($dir:literal: $($n:literal),* $(,)?) => {
        &[$((
            concat!("icons/", $dir, "/", $n, ".svg"),
            include_bytes!(concat!("../assets/icons/", $dir, "/", $n, ".svg")) as &[u8],
        )),*]
    };
}

/// Hacivat's own icons.
const HACIVAT_ICONS: &[(&str, &[u8])] = bundled!["hacivat": "hv-mark"];

// ## xtb-logos (PO ruling R-EX-10); ## m4b-explorer-2 (R-EX-11): the database engines'
// official marks as single-colour silhouettes (Simple Icons' CC0 redraws;
// `assets/icons/engines/NOTICE.md`: provenance, edits, trademark notices).
const ENGINE_LOGOS: &[(&str, &[u8])] = bundled![
    "engines": "postgresql",
    "mysql",
    "mariadb",
    "sqlite",
];

/// Serves the bundled icons under `icons/lucide/<name>.svg`, `icons/hacivat/<name>.svg` and
/// `icons/engines/<name>.svg`.
pub struct BundledAssets;

impl BundledAssets {
    fn all() -> impl Iterator<Item = &'static (&'static str, &'static [u8])> {
        ICONS
            .iter()
            .chain(HACIVAT_ICONS.iter())
            .chain(ENGINE_LOGOS.iter())
    }
}

impl AssetSource for BundledAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(Self::all()
            .find(|(p, _)| *p == path)
            .map(|(_, b)| Cow::Borrowed(*b)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(Self::all()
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

    // ## xtb-logos (R-EX-10); ## m4b-explorer-2 (R-EX-11)
    /// The engines' official marks are bundled and listed as single-colour silhouettes (one
    /// path in the brand's colour, the Simple Icons `hex`), sized by their `viewBox` alone (GPUI
    /// draws them at the exact pixel size asked), and no embedded raster image or script rides
    /// along.
    #[test]
    fn bundled_icons_include_the_engine_logos() {
        let listed = BundledAssets.list("icons/engines/").unwrap();
        assert_eq!(listed.len(), 4, "no other engine file: {listed:?}");
        for (n, colour) in [
            ("postgresql", "#4169E1"),
            ("mysql", "#4479A1"),
            ("mariadb", "#003545"),
            ("sqlite", "#003B57"),
        ] {
            let path = format!("icons/engines/{n}.svg");
            assert!(listed.iter().any(|p| p.as_ref() == path), "{n} listed");
            let svg = BundledAssets
                .load(&path)
                .unwrap()
                .unwrap_or_else(|| panic!("{n} is bundled"));
            let text = std::str::from_utf8(&svg).unwrap();
            assert!(text.contains("<svg"), "{n}");
            assert!(text.contains(colour), "{n}: its own colour {colour}");
            assert!(!text.contains("currentColor"), "{n}: never tinted");
            assert!(!text.contains("<image") && !text.contains("<script"), "{n}");
            // ## xtb-fr2: nothing outside the file is referenced (only `#id` fragments).
            assert_eq!(svg_unsafe(text), None, "{n}");
            // ## m4b-explorer-2 (R-EX-11): one path, one colour, no root size.
            assert_eq!(text.matches("<path").count(), 1, "{n}: one silhouette");
            assert_eq!(text.matches("fill=").count(), 1, "{n}: one colour");
            for multi in ["<linearGradient", "<radialGradient", "stroke=", "<g"] {
                assert!(!text.contains(multi), "{n}: {multi}");
            }
            assert!(
                !text.contains(" width=") && !text.contains(" height="),
                "{n}"
            );
        }
        assert!(
            BundledAssets
                .load("icons/hacivat/hv-mark.svg")
                .unwrap()
                .is_some()
        );
    }

    // ## xtb-fr2
    /// What a bundled SVG must not carry: a script, an embedded document, or a reference to
    /// anything outside the file (a link, an external `xlink:href`, a `url(..)` that is no
    /// `#id` fragment). `None` when it is clean.
    fn svg_unsafe(text: &str) -> Option<String> {
        let lower = text.to_ascii_lowercase();
        for bad in [
            "<script",
            "foreignobject",
            "<image",
            "href=\"http",
            "url(http",
        ] {
            if lower.contains(bad) {
                return Some(bad.to_string());
            }
        }
        for attr in ["xlink:href=\"", "href=\""] {
            for (i, _) in lower.match_indices(attr) {
                if !lower[i + attr.len()..].starts_with('#') {
                    return Some(lower[i..(i + 40).min(lower.len())].to_string());
                }
            }
        }
        for (i, _) in lower.match_indices("url(") {
            let rest = lower[i + 4..].trim_start_matches(['\'', '"', ' ']);
            if !rest.starts_with('#') {
                return Some(lower[i..(i + 40).min(lower.len())].to_string());
            }
        }
        None
    }

    #[test]
    fn the_svg_safety_check_rejects_outside_references() {
        for bad in [
            r#"<svg><a href="http://x.test/"><path d="M0 0"/></a></svg>"#,
            r#"<svg><use xlink:href="other.svg#p"/></svg>"#,
            r#"<svg><foreignObject><div/></foreignObject></svg>"#,
            r#"<svg><path style="fill:url(http://x.test/g)"/></svg>"#,
            r#"<svg><path style="fill:url('pattern.svg')"/></svg>"#,
            r#"<svg><script>1</script></svg>"#,
        ] {
            assert!(svg_unsafe(bad).is_some(), "{bad}");
        }
        let ok = r##"<svg><use xlink:href="#p"/><path style="fill:url(#g)"/></svg>"##;
        assert_eq!(svg_unsafe(ok), None);
    }

    /// The bounding box of SVG path data (control points included; an arc by its end point),
    /// for checking that a crop keeps the whole drawing.
    fn path_bounds(d: &str) -> (f32, f32, f32, f32) {
        let b = d.as_bytes();
        let mut i = 0;
        let skip = |i: &mut usize| {
            while *i < b.len() && (b[*i] == b' ' || b[*i] == b',' || b[*i] == b'\n') {
                *i += 1;
            }
        };
        let num = |i: &mut usize| -> f32 {
            skip(i);
            let start = *i;
            if b[*i] == b'-' || b[*i] == b'+' {
                *i += 1;
            }
            let mut dot = false;
            while *i < b.len() && (b[*i].is_ascii_digit() || (b[*i] == b'.' && !dot)) {
                dot |= b[*i] == b'.';
                *i += 1;
            }
            d[start..*i].parse().unwrap()
        };
        let flag = |i: &mut usize| -> f32 {
            skip(i);
            *i += 1;
            f32::from(b[*i - 1] - b'0')
        };
        let more = |i: &mut usize| {
            let mut j = *i;
            skip(&mut j);
            j < b.len() && (b[j].is_ascii_digit() || b[j] == b'-' || b[j] == b'.')
        };
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        let mut pt = |x: f32, y: f32| {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        };
        let (mut cx, mut cy, mut sx, mut sy) = (0.0, 0.0, 0.0, 0.0);
        loop {
            skip(&mut i);
            if i >= b.len() {
                break;
            }
            let cmd = b[i] as char;
            i += 1;
            let rel = cmd.is_ascii_lowercase();
            let mut first = true;
            while first || more(&mut i) {
                // Relative coordinates count from the point the segment starts at.
                let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
                match cmd.to_ascii_uppercase() {
                    'M' | 'L' | 'T' => {
                        (cx, cy) = (num(&mut i) + ox, num(&mut i) + oy);
                        if cmd.eq_ignore_ascii_case(&'m') && first {
                            (sx, sy) = (cx, cy);
                        }
                    }
                    'H' => cx = num(&mut i) + ox,
                    'V' => cy = num(&mut i) + oy,
                    'C' | 'S' | 'Q' => {
                        let n = if cmd.eq_ignore_ascii_case(&'c') { 3 } else { 2 };
                        for _ in 0..n {
                            (cx, cy) = (num(&mut i) + ox, num(&mut i) + oy);
                            pt(cx, cy);
                        }
                    }
                    'A' => {
                        num(&mut i);
                        num(&mut i);
                        num(&mut i);
                        flag(&mut i);
                        flag(&mut i);
                        (cx, cy) = (num(&mut i) + ox, num(&mut i) + oy);
                    }
                    'Z' => {
                        (cx, cy) = (sx, sy);
                        break;
                    }
                    other => panic!("path command {other}"),
                }
                pt(cx, cy);
                first = false;
            }
        }
        (x0, y0, x1, y1)
    }

    /// The MySQL dolphin's crop keeps the whole dolphin, tail included: the `viewBox` holds the
    /// path's bounds (the wordmark's subpaths are removed, not cut off by the crop).
    #[test]
    fn the_mysql_crop_holds_the_whole_dolphin() {
        let svg = BundledAssets
            .load("icons/engines/mysql.svg")
            .unwrap()
            .unwrap();
        let text = std::str::from_utf8(&svg).unwrap();
        let attr = |name: &str| {
            let at = text.find(&format!("{name}=\"")).unwrap() + name.len() + 2;
            &text[at..at + text[at..].find('"').unwrap()]
        };
        let vb: Vec<f32> = attr("viewBox")
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        let (x0, y0, x1, y1) = path_bounds(attr(" d"));
        // The tail's tip touches the icon's own edge (x 24); f32 sums land a hair off it.
        let e = 1e-3;
        assert!(
            x0 >= vb[0] - e
                && y0 >= vb[1] - e
                && x1 <= vb[0] + vb[2] + e
                && y1 <= vb[1] + vb[3] + e,
            "path {:?} outside the viewBox {vb:?}",
            (x0, y0, x1, y1)
        );
        // The wordmark (the letters, below y 13) is gone, not hidden.
        assert!(y1 < 13.6, "{y1}");
    }
}
