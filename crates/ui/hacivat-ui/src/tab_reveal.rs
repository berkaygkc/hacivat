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

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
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

/// The pointer state behind a strip's reveal. Pure: the owner feeds it pointer events, starts
/// the timers it returns, and tells it each frame which tabs are shortened
/// ([`RevealMachine::set_eligible`]), where an armed reveal is promoted to shown.
///
/// ## m4b-demofix-2 fix round 1 (M1): a hover always arms (after the dwell, or at once while
/// the strip is warm); whether the tab is shortened is decided in the frame that draws it, so a
/// tab that becomes shortened while the pointer rests on it is still revealed.
#[derive(Debug, Default, Clone)]
pub struct RevealMachine {
    /// The tab under the pointer.
    hovered: Option<TabId>,
    /// The pointer is on the hovered tab's close button: nothing is revealed over it.
    over_close: bool,
    /// A press, a scroll or a key ended the reveal; it comes back only when the pointer
    /// enters a tab again.
    suppressed: bool,
    /// The hovered tab waited long enough (or the strip was warm): it is revealed in the
    /// first frame that finds it shortened.
    armed: bool,
    /// The tab whose title is revealed.
    shown: Option<TabId>,
    /// A reveal hid a moment ago (moving along the strip): the next one shows at once.
    warm: bool,
    dwell: u64,
    warm_seq: u64,
    /// How many reveals began (the layer's animation restarts with each).
    reveals: u64,
    // ## m4b-demofix-5 (M-b): a reveal that a frame hid because its tab was drawn whole, while
    // the pointer stayed on it and it stayed armed (a live window resize flips a tab between
    // shortened and whole). Shown again, it is the same reveal: the count is kept and the
    // layer does not grow again.
    lapsed: Option<TabId>,
    /// The reveal shown is a lapsed one shown again (drawn at its full width at once).
    resumed: bool,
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

    /// Whether the hovered tab is armed (revealed once a frame finds it shortened).
    pub fn armed(&self) -> bool {
        self.armed
    }

    // ## m4b-demofix-5 (M-b)
    /// Whether the reveal shown came back after a frame drew its tab whole (the pointer never
    /// left it): the layer is drawn at its full width, without growing again.
    pub fn resumed(&self) -> bool {
        self.shown.is_some() && self.resumed
    }

    /// The frame's shortened tabs: an armed hovered tab among them is revealed; a revealed
    /// tab no longer among them hides (and comes back if it is shortened again while armed).
    pub fn set_eligible(&mut self, eligible: &HashSet<TabId>) {
        if let Some(tab) = self.shown.filter(|t| !eligible.contains(t)) {
            self.shown = None;
            // ## m4b-demofix-5 (M-b): kept while the pointer stays on it, armed.
            self.lapsed = (self.hovered == Some(tab) && self.armed).then_some(tab);
        }
        if self.shown.is_none()
            && self.armed
            && !self.over_close
            && !self.suppressed
            && let Some(tab) = self.hovered.filter(|t| eligible.contains(t))
        {
            // ## m4b-demofix-5 (M-b): the same tab shown again is the same reveal.
            self.resumed = self.lapsed == Some(tab);
            if !self.resumed {
                self.reveals += 1;
            }
            self.lapsed = None;
            self.shown = Some(tab);
        }
    }

    /// Hides the reveal; a shown one leaves the strip warm for a moment.
    fn hide(&mut self, timers: &mut Vec<RevealTimer>) {
        // ## m4b-demofix-5 (M-b): a hidden reveal is over; the next one is new.
        self.lapsed = None;
        if self.shown.take().is_some() {
            self.warm = true;
            self.warm_seq += 1;
            timers.push(RevealTimer::Warm(self.warm_seq));
        }
    }

    /// Arms the hovered tab: at once while the strip is warm, else after the dwell.
    fn arm(&mut self, timers: &mut Vec<RevealTimer>) {
        self.dwell += 1;
        if self.warm {
            self.armed = true;
        } else {
            self.armed = false;
            timers.push(RevealTimer::Dwell(self.dwell));
        }
    }

    /// The pointer entered `tab`.
    pub fn enter(&mut self, tab: TabId) -> Vec<RevealTimer> {
        let mut timers = Vec::new();
        self.hovered = Some(tab);
        self.over_close = false;
        self.suppressed = false;
        // Another tab's reveal shows: it goes, and this one follows at once.
        self.hide(&mut timers);
        self.arm(&mut timers);
        timers
    }

    /// The pointer left `tab`.
    pub fn leave(&mut self, tab: TabId) -> Vec<RevealTimer> {
        let mut timers = Vec::new();
        if self.hovered == Some(tab) {
            self.hovered = None;
            self.over_close = false;
            self.armed = false;
            self.dwell += 1;
            // ## m4b-demofix-5 (M-b)
            self.lapsed = None;
        }
        if self.shown == Some(tab) {
            self.hide(&mut timers);
        }
        timers
    }

    /// The pointer moved onto (`over`) or off `tab`'s close button.
    pub fn close_hover(&mut self, tab: TabId, over: bool) -> Vec<RevealTimer> {
        let mut timers = Vec::new();
        if over {
            self.over_close = true;
            self.armed = false;
            self.dwell += 1;
            // ## m4b-demofix-5 (M-b)
            self.lapsed = None;
            if self.shown == Some(tab) {
                self.hide(&mut timers);
            }
            return timers;
        }
        self.over_close = false;
        if self.hovered == Some(tab) && !self.suppressed {
            self.arm(&mut timers);
        }
        timers
    }

    /// A press, a scroll, a key or a focus change: the reveal goes and stays away until the
    /// pointer enters a tab again. Whether anything changed.
    pub fn dismiss(&mut self) -> bool {
        let changed = self.shown.is_some() || self.warm || self.armed;
        self.shown = None;
        // ## m4b-demofix-5 (M-b)
        self.lapsed = None;
        self.warm = false;
        self.armed = false;
        self.suppressed = true;
        self.dwell += 1;
        changed
    }

    /// The dwell started by `seq` ended: the hovered tab is armed. Whether that changed
    /// anything (the owner redraws, and the frame decides whether it shows).
    pub fn dwell_elapsed(&mut self, seq: u64) -> bool {
        if seq != self.dwell
            || self.hovered.is_none()
            || self.over_close
            || self.suppressed
            || self.armed
        {
            return false;
        }
        self.armed = true;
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
/// anchored), whether each title was shortened, and the focus when the reveal showed (a focus
/// change ends it).
#[doc(hidden)]
pub struct Reveal {
    #[doc(hidden)]
    pub machine: RevealMachine,
    /// Each tab's border box.
    // ## m4b-demofix-5 (M-a): the bounds alone (a `closing` flag beside them was never read).
    #[doc(hidden)]
    pub bounds: HashMap<TabId, Bounds<Pixels>>,
    // ## m4b-demofix-2 fix round 1 (C1): eligibility from the labels' own truncation.
    /// Each title's label sets its cell to whether it drew ellipsized.
    #[doc(hidden)]
    pub truncated: HashMap<TabId, Rc<Cell<bool>>>,
    /// The width each inactive two-part title's row was laid out at (narrower than its head's
    /// floor plus its tail: wrapped out of sight).
    #[doc(hidden)]
    pub rows: HashMap<TabId, f32>,
    /// How many reveals had begun when the focus was read, and the focus then.
    #[doc(hidden)]
    pub focus: Option<(u64, Option<FocusHandle>)>,
    #[doc(hidden)]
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
            truncated: HashMap::new(),
            rows: HashMap::new(),
            focus: None,
            _keys: Some(keys),
        }
    }

    /// The cell `tab`'s title label reports its truncation in.
    pub fn truncation_of(&mut self, tab: TabId) -> Rc<Cell<bool>> {
        self.truncated.entry(tab).or_default().clone()
    }

    /// Starts `timers`; each one's end feeds the machine and redraws on a change.
    pub fn start(timers: Vec<RevealTimer>, cx: &mut Context<Reveal>) {
        for timer in timers {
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

    fn set(tabs: &[u32]) -> HashSet<TabId> {
        tabs.iter().map(|&t| TabId(t)).collect()
    }

    fn dwell(timers: &[RevealTimer]) -> u64 {
        match timers {
            [.., RevealTimer::Dwell(seq)] => *seq,
            other => panic!("a dwell, not {other:?}"),
        }
    }

    /// A frame in which `eligible` are shortened.
    fn frame(m: &mut RevealMachine, eligible: &[u32]) -> Option<TabId> {
        m.set_eligible(&set(eligible));
        m.shown()
    }

    #[test]
    fn a_shortened_tab_is_revealed_after_the_dwell() {
        let mut m = RevealMachine::default();
        let seq = dwell(&m.enter(TabId(1)));
        assert_eq!(frame(&mut m, &[1, 2]), None, "not before the dwell");
        assert!(m.dwell_elapsed(seq));
        assert_eq!(frame(&mut m, &[1, 2]), Some(TabId(1)));
        assert_eq!(m.reveals(), 1);
    }

    #[test]
    fn a_tab_drawn_whole_reveals_nothing() {
        let mut m = RevealMachine::default();
        let seq = dwell(&m.enter(TabId(1)));
        assert!(m.dwell_elapsed(seq));
        assert_eq!(frame(&mut m, &[2]), None);
    }

    /// M1: a tab that becomes shortened while the pointer rests on it is revealed then.
    #[test]
    fn a_tab_shortened_after_the_pointer_came_is_still_revealed() {
        let mut m = RevealMachine::default();
        let seq = dwell(&m.enter(TabId(1)));
        assert_eq!(frame(&mut m, &[]), None);
        assert!(m.dwell_elapsed(seq));
        assert_eq!(frame(&mut m, &[]), None, "whole");
        assert_eq!(frame(&mut m, &[1]), Some(TabId(1)), "shortened now");
        assert_eq!(frame(&mut m, &[]), None, "whole again");
        assert_eq!(frame(&mut m, &[1]), Some(TabId(1)), "and back");
    }

    // ## m4b-demofix-5 (M-b)
    /// A hovered tab that flips between shortened and whole (a live window resize) keeps its
    /// reveal: shown again, the count is the same and the layer does not grow again. A reveal
    /// after the pointer left and came back is a new one.
    #[test]
    fn a_tab_flipping_whole_and_back_under_the_pointer_keeps_its_reveal() {
        let mut m = RevealMachine::default();
        let seq = dwell(&m.enter(TabId(1)));
        assert!(m.dwell_elapsed(seq));
        assert_eq!(frame(&mut m, &[1]), Some(TabId(1)));
        assert_eq!((m.reveals(), m.resumed()), (1, false));
        for _ in 0..3 {
            assert_eq!(frame(&mut m, &[]), None, "whole");
            assert_eq!(frame(&mut m, &[1]), Some(TabId(1)), "shortened again");
            assert_eq!((m.reveals(), m.resumed()), (1, true), "the same reveal");
        }
        // The pointer leaves and comes back (at once: the strip is warm): a new reveal, which
        // grows.
        m.leave(TabId(1));
        m.enter(TabId(1));
        assert_eq!(frame(&mut m, &[1]), Some(TabId(1)));
        assert_eq!((m.reveals(), m.resumed()), (2, false));
        // A press while it is whole ends it: shown again after a new hover, it is new.
        assert_eq!(frame(&mut m, &[]), None);
        m.dismiss();
        let seq = dwell(&m.enter(TabId(1)));
        m.dwell_elapsed(seq);
        assert_eq!(frame(&mut m, &[1]), Some(TabId(1)));
        assert_eq!((m.reveals(), m.resumed()), (3, false));
    }

    #[test]
    fn leaving_before_the_dwell_reveals_nothing() {
        let mut m = RevealMachine::default();
        let seq = dwell(&m.enter(TabId(1)));
        m.leave(TabId(1));
        assert!(!m.dwell_elapsed(seq));
        assert_eq!(frame(&mut m, &[1]), None);
        // A stale dwell from an earlier hover never reveals the next one early.
        let first = dwell(&m.enter(TabId(1)));
        m.leave(TabId(1));
        let second = dwell(&m.enter(TabId(1)));
        assert!(!m.dwell_elapsed(first));
        assert!(m.dwell_elapsed(second));
    }

    #[test]
    fn the_next_tab_is_revealed_at_once_while_one_shows() {
        // Either order of the two hover events in one pointer move.
        for leave_first in [true, false] {
            let mut m = RevealMachine::default();
            let seq = dwell(&m.enter(TabId(1)));
            m.dwell_elapsed(seq);
            frame(&mut m, &[1, 2]);
            if leave_first {
                assert!(matches!(m.leave(TabId(1))[..], [RevealTimer::Warm(_)]));
                assert!(
                    !m.enter(TabId(2))
                        .iter()
                        .any(|t| matches!(t, RevealTimer::Dwell(_))),
                    "no dwell"
                );
            } else {
                m.enter(TabId(2));
                m.leave(TabId(1));
            }
            assert_eq!(
                frame(&mut m, &[1, 2]),
                Some(TabId(2)),
                "leave first: {leave_first}"
            );
            assert_eq!(m.reveals(), 2);
        }
    }

    #[test]
    fn the_strip_cools_after_the_warm_moment() {
        let mut m = RevealMachine::default();
        let seq = dwell(&m.enter(TabId(1)));
        m.dwell_elapsed(seq);
        frame(&mut m, &[1, 2]);
        let [RevealTimer::Warm(w)] = m.leave(TabId(1))[..] else {
            panic!("warm");
        };
        m.warm_elapsed(w);
        dwell(&m.enter(TabId(2)));
        assert_eq!(
            frame(&mut m, &[1, 2]),
            None,
            "a cold strip waits for the dwell again"
        );
    }

    #[test]
    fn the_close_button_is_never_under_a_reveal() {
        let mut m = RevealMachine::default();
        let seq = dwell(&m.enter(TabId(1)));
        m.dwell_elapsed(seq);
        frame(&mut m, &[1]);
        m.close_hover(TabId(1), true);
        assert_eq!(frame(&mut m, &[1]), None, "the close button shows");
        // Back on the title: at once (the strip is warm).
        m.close_hover(TabId(1), false);
        assert_eq!(frame(&mut m, &[1]), Some(TabId(1)));
        // A dwell that ends while the pointer is on the close button arms nothing.
        let mut m = RevealMachine::default();
        let seq = dwell(&m.enter(TabId(1)));
        m.close_hover(TabId(1), true);
        assert!(!m.dwell_elapsed(seq));
        assert_eq!(frame(&mut m, &[1]), None);
    }

    #[test]
    fn a_press_scroll_or_key_dismisses_until_the_pointer_enters_again() {
        let mut m = RevealMachine::default();
        let seq = dwell(&m.enter(TabId(1)));
        m.dwell_elapsed(seq);
        frame(&mut m, &[1, 2]);
        assert!(m.dismiss());
        assert_eq!(frame(&mut m, &[1, 2]), None);
        assert!(!m.dwell_elapsed(seq));
        // Not warm: the next tab waits for its dwell.
        let seq = dwell(&m.enter(TabId(2)));
        assert_eq!(frame(&mut m, &[1, 2]), None);
        assert!(m.dwell_elapsed(seq));
        assert_eq!(frame(&mut m, &[1, 2]), Some(TabId(2)));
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
