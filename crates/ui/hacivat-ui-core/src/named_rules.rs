//! Paint-level checks of DESIGN.md's named rules (R12), behind the `scene-check` feature: they
//! read `Window::rendered_scene()`, which only GPUI's `bench-support` provides. Release builds
//! never enable it (`AdapterFeatureInProduct`).

#[cfg(feature = "scene-check")]
use gpui::{Bounds, Hsla, Pixels, Rgba, Window, px};

/// Number of solid quads in the last rendered frame whose fill equals `color` (within 1/255 per
/// RGBA channel). Counts what was painted, not which helper painted it: gradients, borders and
/// glyphs never count.
#[cfg(feature = "scene-check")]
pub fn count_solid_quads(window: &Window, color: Hsla) -> usize {
    let want = Rgba::from(color);
    window
        .rendered_scene()
        .quads
        .iter()
        .filter_map(|quad| quad.background.as_solid())
        .filter(|fill| same_rgba(Rgba::from(*fill), want))
        .count()
}

// ## m4b-demofix-13 (PO demo F32)
/// Every quad of the last rendered frame as `(bounds in logical px, solid fill, border
/// colour)`: what was really painted, for a check that a treatment shows in the app's own paint
/// path (the marked Choose…), not only in a debug selector. GPUI paints an element's fill
/// before its children and its border after them, as two quads with the same bounds.
#[cfg(feature = "scene-check")]
pub fn painted_quads(window: &Window) -> Vec<(Bounds<Pixels>, Option<Hsla>, Hsla)> {
    let scale = window.scale_factor();
    window
        .rendered_scene()
        .quads
        .iter()
        .map(|quad| {
            let b = quad.bounds;
            (
                Bounds::new(
                    gpui::point(px(b.origin.x.0 / scale), px(b.origin.y.0 / scale)),
                    gpui::size(px(b.size.width.0 / scale), px(b.size.height.0 / scale)),
                ),
                quad.background.as_solid(),
                quad.border_color,
            )
        })
        .collect()
}

/// Whether two colours are the same within 1/255 per RGBA channel.
#[cfg(feature = "scene-check")]
pub fn same_color(a: Hsla, b: Hsla) -> bool {
    same_rgba(Rgba::from(a), Rgba::from(b))
}

/// The One Filled Badge rule: exactly one `cp_fill` quad when the capsule shows production,
/// none otherwise; panics with the count (`cp-fill quads: N`).
#[cfg(feature = "scene-check")]
pub fn assert_one_filled_badge(window: &Window, cp_fill: Hsla, expect_production: bool) {
    let count = count_solid_quads(window, cp_fill);
    let expected = usize::from(expect_production);
    assert!(
        count == expected,
        "One Filled Badge rule: cp-fill quads: {count} (expected {expected})"
    );
}

// ## xtb-t2-toolbar
/// The solid quads of the last frame filled with `color` that lie inside `within` (logical px),
/// in logical px. The explorer header's check: no `panel` slab behind the filter in light.
#[cfg(feature = "scene-check")]
pub fn solid_quads_within(
    window: &Window,
    color: Hsla,
    within: Bounds<Pixels>,
) -> Vec<Bounds<Pixels>> {
    let want = Rgba::from(color);
    let scale = window.scale_factor();
    window
        .rendered_scene()
        .quads
        .iter()
        .filter(|quad| {
            quad.background
                .as_solid()
                .is_some_and(|fill| same_rgba(Rgba::from(fill), want))
        })
        .map(|quad| {
            let b = quad.bounds;
            Bounds::new(
                gpui::point(px(b.origin.x.0 / scale), px(b.origin.y.0 / scale)),
                gpui::size(px(b.size.width.0 / scale), px(b.size.height.0 / scale)),
            )
        })
        .filter(|b| contains(within, *b))
        .collect()
}

// ## m2a-t21-shots
/// A quad wider and taller than this (logical px) is badge-sized; the 7 px environment marks
/// (NOTES "NEW primitives") are not badges.
#[cfg(feature = "scene-check")]
const BADGE_MIN_PX: f32 = 8.0;

/// The `cp_fill` quads of the last frame, split by the title-bar capsule: those painted inside
/// `capsule` (logical px), and the badge-sized ones outside it. In the light theme `red` equals
/// `cp_fill`, so the 7 px production marks in dialogs and the explorer match the colour; they are
/// neither inside the capsule nor badge-sized, so they never count (T21 ruling).
#[cfg(feature = "scene-check")]
pub fn filled_badges(
    window: &Window,
    cp_fill: Hsla,
    capsule: Option<Bounds<Pixels>>,
) -> (usize, usize) {
    let want = Rgba::from(cp_fill);
    let scale = window.scale_factor();
    let (mut inside, mut outside) = (0, 0);
    for quad in &window.rendered_scene().quads {
        let Some(fill) = quad.background.as_solid() else {
            continue;
        };
        if !same_rgba(Rgba::from(fill), want) {
            continue;
        }
        let b = quad.bounds;
        let logical = Bounds::new(
            gpui::point(px(b.origin.x.0 / scale), px(b.origin.y.0 / scale)),
            gpui::size(px(b.size.width.0 / scale), px(b.size.height.0 / scale)),
        );
        if capsule.is_some_and(|c| contains(c, logical)) {
            inside += 1;
        } else if f32::from(logical.size.width) > BADGE_MIN_PX
            && f32::from(logical.size.height) > BADGE_MIN_PX
        {
            outside += 1;
        }
    }
    (inside, outside)
}

/// The One Filled Badge rule scoped to the title-bar capsule (`capsule`, logical px; `None` when
/// no capsule was painted): exactly one `cp_fill` quad inside it when it shows production, none
/// otherwise, and no badge-sized `cp_fill` quad anywhere else. Panics with both counts.
#[cfg(feature = "scene-check")]
pub fn assert_one_filled_badge_in(
    window: &Window,
    cp_fill: Hsla,
    expect_production: bool,
    capsule: Option<Bounds<Pixels>>,
) {
    let (inside, outside) = filled_badges(window, cp_fill, capsule);
    let expected = usize::from(expect_production);
    assert!(
        inside == expected && outside == 0,
        "One Filled Badge rule: cp-fill quads in the capsule: {inside} (expected {expected}); \
         badge-sized cp-fill quads outside it: {outside}"
    );
}

// ## inputnav-1 (PO demo finding F2)
/// The focus rings of the last frame that their clip cuts, as `(ring, clip)` in logical px.
///
/// A ring is [`crate::theme::focus_outline`]'s outer shadow: a hard (unblurred, not inset)
/// drop shadow in `blue`. Drawn whole inside its content mask, it shows all four edges at the
/// same 1 px width; a clip that crosses it (a scroll body whose full-width field touches its
/// sides: F2, the Attach dialog's Database field) cuts the edges it crosses, or all of the ring
/// on that side.
#[cfg(feature = "scene-check")]
pub fn clipped_focus_rings(window: &Window, blue: Hsla) -> Vec<(Bounds<Pixels>, Bounds<Pixels>)> {
    let want = Rgba::from(blue);
    let scale = window.scale_factor();
    let logical = |b: Bounds<gpui::ScaledPixels>| {
        Bounds::new(
            gpui::point(px(b.origin.x.0 / scale), px(b.origin.y.0 / scale)),
            gpui::size(px(b.size.width.0 / scale), px(b.size.height.0 / scale)),
        )
    };
    window
        .rendered_scene()
        .shadows
        .iter()
        .filter(|s| s.inset == 0 && s.blur_radius.0 == 0.0 && same_rgba(Rgba::from(s.color), want))
        .map(|s| (logical(s.bounds), logical(s.content_mask.bounds)))
        .filter(|(ring, clip)| !contains(*clip, *ring))
        .collect()
}

/// Whether `inner` lies inside `outer`, with half a pixel of slack for rounding.
#[cfg(feature = "scene-check")]
fn contains(outer: Bounds<Pixels>, inner: Bounds<Pixels>) -> bool {
    let slack = px(0.5);
    inner.left() >= outer.left() - slack
        && inner.top() >= outer.top() - slack
        && inner.right() <= outer.right() + slack
        && inner.bottom() <= outer.bottom() + slack
}

/// Equal within 1/255 per channel, so an `Hsla` round trip never decides the count.
#[cfg(feature = "scene-check")]
fn same_rgba(a: Rgba, b: Rgba) -> bool {
    const TOLERANCE: f32 = 1.0 / 255.0;
    [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.a, b.a)]
        .iter()
        .all(|(x, y)| (x - y).abs() <= TOLERANCE)
}

#[cfg(all(test, feature = "scene-check"))]
mod tests {
    use super::*;

    fn rgba(r: f32, g: f32, b: f32, a: f32) -> Rgba {
        Rgba { r, g, b, a }
    }

    #[test]
    fn colours_within_one_step_per_channel_match() {
        let base = rgba(0.5, 0.25, 0.75, 1.0);
        assert!(same_rgba(base, base));
        assert!(same_rgba(base, rgba(0.5 + 0.9 / 255.0, 0.25, 0.75, 1.0)));
        assert!(same_rgba(base, rgba(0.5, 0.25, 0.75, 1.0 - 0.9 / 255.0)));
    }

    #[test]
    fn colours_two_steps_apart_in_any_channel_differ() {
        let base = rgba(0.5, 0.25, 0.75, 1.0);
        assert!(!same_rgba(base, rgba(0.5 + 2.0 / 255.0, 0.25, 0.75, 1.0)));
        assert!(!same_rgba(base, rgba(0.5, 0.25 - 2.0 / 255.0, 0.75, 1.0)));
        assert!(!same_rgba(base, rgba(0.5, 0.25, 0.75 + 2.0 / 255.0, 1.0)));
        assert!(!same_rgba(base, rgba(0.5, 0.25, 0.75, 1.0 - 2.0 / 255.0)));
    }
}
