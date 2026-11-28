// ## m4b-demofix-2 (F12, R-DF-2)
//! The hover reveal of a shortened tab's full title (PO demo F12, ruling R-DF-2).
//!
//! When the pointer rests on an inactive tab whose title the strip shortened (ellipsized or
//! collapsed to its icon), the tab's full title is drawn on a floating layer over the strip,
//! anchored to the tab's left edge (its right edge where the window would cut it), growing
//! from the tab's width to the full title's. The layer is paint only: it takes no pointer
//! events and never changes the strip's layout, so the tab under the pointer, its neighbours
//! and its close button stay where they were, and a click lands on the tab.
//!
//! [`RevealMachine`] is the pointer state machine; the strip holds one per pane in keyed state
//! ([`Reveal`]) and draws the layer.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use hacivat_ui_core::gpui_surface::{Bounds, Context, FocusHandle, Pixels, Subscription};

use crate::panes::TabId;

/// How long the pointer rests on a shortened tab before its title is revealed (a tooltip's
/// delay, shorter than GPUI's 500 ms tooltip so the reveal comes first).
pub const REVEAL_DWELL: Duration = Duration::from_millis(300);
/// After a reveal hides as the pointer leaves its tab, the next shortened tab the pointer
/// reaches within this time is revealed at once (moving along the strip).
pub const REVEAL_WARM: Duration = Duration::from_millis(300);
/// How long the layer takes to grow from the tab's width to the full title's (DESIGN.md
/// Motion: under the 240 ms state duration, ease-out).
pub const REVEAL_GROW: Duration = Duration::from_millis(120);

/// A timer the machine asks its owner to start; it reports back with the same value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevealTimer {
    /// [`REVEAL_DWELL`], then [`RevealMachine::dwell_elapsed`].
    Dwell(u64),
    /// [`REVEAL_WARM`], then [`RevealMachine::warm_elapsed`].
    Warm(u64),
}

/// The pointer state behind a strip's reveal. Pure: the owner feeds it pointer events and
/// starts the timers it returns.
#[derive(Debug, Default, Clone)]
pub struct RevealMachine {
    /// The tab under the pointer.
    hovered: Option<TabId>,
    /// The pointer is on the hovered tab's close button: nothing is revealed over it.
    over_close: bool,
    /// A press, a scroll or a key ended the reveal; it comes back only when the pointer
    /// enters a tab again.
    suppressed: bool,
    /// The tab whose title is revealed.
    shown: Option<TabId>,
    /// A reveal hid a moment ago (moving along the strip): the next one shows at once.
    warm: bool,
    dwell: u64,
    warm_seq: u64,
    /// How many reveals began (the layer's animation restarts with each).
    reveals: u64,
    /// The tabs a reveal is drawn for (their titles are shortened), from the last frame.
    eligible: HashSet<TabId>,
}

impl RevealMachine {
    /// The tab whose title is revealed.
    pub fn shown(&self) -> Option<TabId> {
        self.shown
    }

    /// How many reveals began (a new one restarts the layer's growth).
    pub fn reveals(&self) -> u64 {
        self.reveals
    }

    /// Sets the tabs whose titles are shortened (drawn this frame).
    pub fn set_eligible(&mut self, eligible: HashSet<TabId>) {
        self.eligible = eligible;
        if self.shown.is_some_and(|t| !self.eligible.contains(&t)) {
            self.shown = None;
        }
    }

    fn show(&mut self, tab: TabId) {
        if self.shown != Some(tab) {
            self.reveals += 1;
        }
        self.shown = Some(tab);
    }

    /// Hides the reveal; a shown one leaves the strip warm for a moment.
    fn hide(&mut self) -> Option<RevealTimer> {
        self.shown.take()?;
        self.warm = true;
        self.warm_seq += 1;
        Some(RevealTimer::Warm(self.warm_seq))
    }

    /// The pointer entered `tab`.
    pub fn enter(&mut self, tab: TabId) -> Option<RevealTimer> {
        self.hovered = Some(tab);
        self.over_close = false;
        self.suppressed = false;
        self.dwell += 1;
        if !self.eligible.contains(&tab) {
            // A tab drawn whole reveals nothing; one shown elsewhere goes.
            return self.hide();
        }
        if self.shown.is_some() || self.warm {
            self.show(tab);
            return None;
        }
        Some(RevealTimer::Dwell(self.dwell))
    }

    /// The pointer left `tab`.
    pub fn leave(&mut self, tab: TabId) -> Option<RevealTimer> {
        if self.hovered == Some(tab) {
            self.hovered = None;
            self.over_close = false;
            self.dwell += 1;
        }
        if self.shown == Some(tab) {
            return self.hide();
        }
        None
    }

    /// The pointer moved onto (`over`) or off `tab`'s close button.
    pub fn close_hover(&mut self, tab: TabId, over: bool) -> Option<RevealTimer> {
        if over {
            self.over_close = true;
            self.dwell += 1;
            if self.shown == Some(tab) {
                return self.hide();
            }
            return None;
        }
        self.over_close = false;
        if self.hovered != Some(tab) || self.suppressed || !self.eligible.contains(&tab) {
            return None;
        }
        self.dwell += 1;
        if self.warm {
            self.show(tab);
            return None;
        }
        Some(RevealTimer::Dwell(self.dwell))
    }

    /// A press, a scroll, a key or a focus change: the reveal goes and stays away until the
    /// pointer enters a tab again. Whether anything changed.
    pub fn dismiss(&mut self) -> bool {
        let changed = self.shown.is_some() || self.warm;
        self.shown = None;
        self.warm = false;
        self.suppressed = true;
        self.dwell += 1;
        changed
    }

    /// The dwell started by `seq` ended. Whether the reveal now shows.
    pub fn dwell_elapsed(&mut self, seq: u64) -> bool {
        let Some(tab) = self.hovered else {
            return false;
        };
        if seq != self.dwell
            || self.over_close
            || self.suppressed
            || self.shown.is_some()
            || !self.eligible.contains(&tab)
        {
            return false;
        }
        self.show(tab);
        true
    }

    /// The warm moment started by `seq` ended.
    pub fn warm_elapsed(&mut self, seq: u64) {
        if seq == self.warm_seq {
            self.warm = false;
        }
    }
}

/// A strip's reveal: the machine, the tabs' bounds in the last frame (where the layer is
/// anchored), and the focus when the reveal showed (a focus change ends it).
pub struct Reveal {
    pub machine: RevealMachine,
    /// Each tab's bounds and whether its close button was drawn in them.
    pub bounds: HashMap<TabId, (Bounds<Pixels>, bool)>,
    /// The width each inactive two-part title was laid out at.
    pub titles: HashMap<TabId, f32>,
    /// How many reveals had begun when the focus was read, and the focus then.
    pub focus: Option<(u64, Option<FocusHandle>)>,
    pub _keys: Option<Subscription>,
}

impl Reveal {
    /// A reveal that any keystroke in the app dismisses (keyboard focus moves never sit
    /// under a reveal, R-T22-2).
    pub fn new(cx: &mut Context<Reveal>) -> Reveal {
        let keys = cx.observe_keystrokes(|r: &mut Reveal, _, _, cx| {
            if r.machine.dismiss() {
                cx.notify();
            }
        });
        Reveal {
            machine: RevealMachine::default(),
            bounds: HashMap::new(),
            titles: HashMap::new(),
            focus: None,
            _keys: Some(keys),
        }
    }

    /// Starts `timer`; its end feeds the machine and redraws on a change.
    pub fn start(timer: Option<RevealTimer>, cx: &mut Context<Reveal>) {
        let Some(timer) = timer else {
            return;
        };
        let wait = match timer {
            RevealTimer::Dwell(_) => REVEAL_DWELL,
            RevealTimer::Warm(_) => REVEAL_WARM,
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |r, cx| match timer {
                RevealTimer::Dwell(seq) => {
                    if r.machine.dwell_elapsed(seq) {
                        cx.notify();
                    }
                }
                RevealTimer::Warm(seq) => r.machine.warm_elapsed(seq),
            });
        })
        .detach();
    }
}

/// The cubic Bézier easing `p` (`[x1, y1, x2, y2]`, CSS `cubic-bezier`) at progress `x`.
pub fn cubic_bezier(p: [f32; 4], x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let [x1, y1, x2, y2] = p;
    let at = |a: f32, b: f32, t: f32| {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    };
    // x(t) is monotonic for 0 <= x1, x2 <= 1: bisect for the t that gives x.
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..32 {
        let mid = (lo + hi) / 2.0;
        if at(x1, x2, mid) < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at(y1, y2, (lo + hi) / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(eligible: &[u32]) -> RevealMachine {
        let mut m = RevealMachine::default();
        m.set_eligible(eligible.iter().map(|&t| TabId(t)).collect());
        m
    }

    fn dwell(timer: Option<RevealTimer>) -> u64 {
        match timer {
            Some(RevealTimer::Dwell(seq)) => seq,
            other => panic!("a dwell, not {other:?}"),
        }
    }

    #[test]
    fn a_shortened_tab_is_revealed_after_the_dwell() {
        let mut m = machine(&[1, 2]);
        let seq = dwell(m.enter(TabId(1)));
        assert_eq!(m.shown(), None, "not before the dwell");
        assert!(m.dwell_elapsed(seq));
        assert_eq!(m.shown(), Some(TabId(1)));
        assert_eq!(m.reveals(), 1);
    }

    #[test]
    fn a_tab_drawn_whole_reveals_nothing() {
        let mut m = machine(&[2]);
        assert_eq!(m.enter(TabId(1)), None, "no dwell for a full title");
        assert_eq!(m.shown(), None);
    }

    #[test]
    fn leaving_before_the_dwell_reveals_nothing() {
        let mut m = machine(&[1]);
        let seq = dwell(m.enter(TabId(1)));
        assert_eq!(m.leave(TabId(1)), None);
        assert!(!m.dwell_elapsed(seq));
        assert_eq!(m.shown(), None);
        // A stale dwell from an earlier hover never reveals the next one early.
        let first = dwell(m.enter(TabId(1)));
        m.leave(TabId(1));
        let second = dwell(m.enter(TabId(1)));
        assert!(!m.dwell_elapsed(first));
        assert!(m.dwell_elapsed(second));
    }

    #[test]
    fn the_next_tab_is_revealed_at_once_while_one_shows() {
        // Either order of the two hover events in one pointer move.
        for leave_first in [true, false] {
            let mut m = machine(&[1, 2]);
            let seq = dwell(m.enter(TabId(1)));
            assert!(m.dwell_elapsed(seq));
            if leave_first {
                assert!(matches!(m.leave(TabId(1)), Some(RevealTimer::Warm(_))));
                assert_eq!(m.enter(TabId(2)), None, "no dwell");
            } else {
                assert_eq!(m.enter(TabId(2)), None, "no dwell");
                m.leave(TabId(1));
            }
            assert_eq!(m.shown(), Some(TabId(2)), "leave first: {leave_first}");
            assert_eq!(m.reveals(), 2);
        }
    }

    #[test]
    fn the_strip_cools_after_the_warm_moment() {
        let mut m = machine(&[1, 2]);
        let seq = dwell(m.enter(TabId(1)));
        m.dwell_elapsed(seq);
        let Some(RevealTimer::Warm(w)) = m.leave(TabId(1)) else {
            panic!("warm");
        };
        m.warm_elapsed(w);
        assert!(matches!(m.enter(TabId(2)), Some(RevealTimer::Dwell(_))));
        assert_eq!(m.shown(), None, "a cold strip waits for the dwell again");
    }

    #[test]
    fn the_close_button_is_never_under_a_reveal() {
        let mut m = machine(&[1]);
        let seq = dwell(m.enter(TabId(1)));
        m.dwell_elapsed(seq);
        m.close_hover(TabId(1), true);
        assert_eq!(m.shown(), None, "the close button shows where it was");
        // Back on the title: at once (the strip is warm).
        assert_eq!(m.close_hover(TabId(1), false), None);
        assert_eq!(m.shown(), Some(TabId(1)));
        // A dwell that ends while the pointer is on the close button reveals nothing.
        let mut m = machine(&[1]);
        let seq = dwell(m.enter(TabId(1)));
        m.close_hover(TabId(1), true);
        assert!(!m.dwell_elapsed(seq));
    }

    #[test]
    fn a_press_scroll_or_key_dismisses_until_the_pointer_enters_again() {
        let mut m = machine(&[1, 2]);
        let seq = dwell(m.enter(TabId(1)));
        m.dwell_elapsed(seq);
        assert!(m.dismiss());
        assert_eq!(m.shown(), None);
        assert!(!m.dwell_elapsed(seq));
        // Not warm: the next tab waits for its dwell.
        let seq = dwell(m.enter(TabId(2)));
        assert!(m.dwell_elapsed(seq));
    }

    #[test]
    fn a_tab_that_stops_being_shortened_loses_its_reveal() {
        let mut m = machine(&[1]);
        let seq = dwell(m.enter(TabId(1)));
        m.dwell_elapsed(seq);
        m.set_eligible(HashSet::new());
        assert_eq!(m.shown(), None);
    }

    #[test]
    fn the_ease_out_curve_starts_fast_and_lands_on_its_end() {
        let ease = [0.16, 1.0, 0.3, 1.0];
        assert!(cubic_bezier(ease, 0.0).abs() < 1e-3);
        assert!((cubic_bezier(ease, 1.0) - 1.0).abs() < 1e-3);
        assert!(cubic_bezier(ease, 0.25) > 0.6, "ease-out");
        let mut last = 0.0;
        for i in 0..=20 {
            let y = cubic_bezier(ease, i as f32 / 20.0);
            assert!(y + 1e-4 >= last, "monotonic");
            last = y;
        }
    }
}
