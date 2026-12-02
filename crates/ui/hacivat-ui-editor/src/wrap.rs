// ## m5-t01b-seams
//! Soft wrap in the view (UI-EDIT-07, -05 step 7, -08 step 2; D-071; Task 12b): vertical moves
//! by visual rows, continuation rows in hit-testing, layout and the gutter, over
//! `hacivat_text::display`'s wrap map. Off by default and never in a reduced tier (R-M5-42).
//!
//! ## m5-t12b: the bodies (ADR 0007 `## m5-t12b`).
//!
//! - **The switch.** [`WrapState::on`] starts from `EditorConfig::soft_wrap` (D-071: off); a
//!   changed setting sets it again; `editor.toggle_soft_wrap` flips it for this editor and says
//!   so. Wrap is *active* only in tier 0: in Reduced mode (R-M5-42) the status reads
//!   [`SoftWrap::Suspended`] and the command says why.
//! - **The rows.** While active, the view keeps the document's `WrapMap` at a text version and
//!   a width ([`prepare`]): built in one pass over the bytes on the first frame or at a new
//!   width (wrap is off past 4 MB, so at most a few milliseconds), followed through every
//!   commit ([`on_commit`]: only the lines an edit touched are estimated again), and corrected
//!   by every frame for the lines it lays out. Nothing per keystroke is O(document) but the
//!   height map's prefix sums over the wrapped lines.
//! - **The height map** is `HeightMap::Wrapped` with the folds' hidden lines ([`height_map`],
//!   cached by version, fold and wrap generations, lines and row height); folds hide whole
//!   logical lines, wrapped or not.
//! - **The Still Focus Rule** (R-DF-8). A frame whose wrap differs from the last frame's (the
//!   command, the setting, a resized pane, a tier change) puts the caret's row back where the
//!   last frame drew it, when it drew it ([`pin_of`]); otherwise the top line stays and its
//!   wrap row resets (UI-EDIT-08's edge case).
//! - **Vertical moves** go by visual rows with the goal column kept ([`vertical`]): the rows of
//!   the lines passed are wrapped from the text, the x of a painted row comes from the frame,
//!   any other from its cells.
//! - **A wrap point** belongs to the row it starts: the caret, a zero-length diagnostic and the
//!   IME position at it are drawn at the continuation row's start. A click past a row's end
//!   stays on that row (its last grapheme boundary).

use std::ops::Range;
use std::sync::Arc;

use hacivat_text::display::{HeightMap, LineWrap, WrapConfig, WrapMap, wrap_line};
use hacivat_text::{ChangeDesc, Snapshot, TextBuffer, UserEvent};
use hacivat_ui_core::gpui_surface::{Context, Window};

use crate::commands::{map_ranges, message, say, select_set};
use crate::config::Tier;
use crate::view::{EditorEvent, EditorView};

/// The room a row keeps right of its text: the scrollbar track and one cell for the caret.
const RIGHT_ROOM_PX: f32 = 8.0;

/// Whether long lines wrap in an editor (the status bar's segment reads it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SoftWrap {
    #[default]
    Off,
    On,
    /// On, but the document is in Reduced mode (a large file), where nothing wraps.
    Suspended,
}

/// (text version, fold generation, wrap generation, lines, row height bits).
type HeightKey = (u64, u64, u64, u32, u64);

/// Soft wrap's state in `EditorView`.
#[derive(Debug, Default)]
pub struct WrapState {
    /// The editor's switch.
    pub(crate) on: bool,
    /// The document's rows at a text version, while wrap is active.
    map: Option<(u64, WrapMap)>,
    /// The height map at a [`HeightKey`].
    height: Option<(HeightKey, HeightMap)>,
    /// The wrap the last frame laid out with (`None` inside: off); `None` before the first.
    pub(crate) laid: Option<Option<WrapConfig>>,
}

/// Wrap is on and the tier allows it.
pub(crate) fn active(v: &EditorView) -> bool {
    v.wrap.on && v.tier.tier == Tier::Full
}

/// The status bar's reading.
pub(crate) fn status(v: &EditorView) -> SoftWrap {
    match (v.wrap.on, active(v)) {
        (false, _) => SoftWrap::Off,
        (true, true) => SoftWrap::On,
        (true, false) => SoftWrap::Suspended,
    }
}

/// The cells a row holds in a text area `view_w` wide (from the text's left inset) at
/// `advance`: the scrollbar's track and the caret keep their room.
pub(crate) fn cols_for(view_w: f32, advance: f32) -> u32 {
    if advance <= 0.0 {
        return 1;
    }
    (((view_w - RIGHT_ROOM_PX) / advance).floor() - 1.0).max(1.0) as u32
}

/// The wrap of the frame being laid out at `cols` cells, the map built when it is missing, of
/// another text or of another width; `None` (and no map) while wrap is not active.
pub(crate) fn prepare(v: &mut EditorView, cols: u32) -> Option<WrapConfig> {
    if !active(v) {
        v.wrap.map = None;
        v.wrap.height = None;
        return None;
    }
    let cfg = WrapConfig::new(cols, v.config.tab_size);
    let snap = v.model.snapshot();
    let fresh = v
        .wrap
        .map
        .as_ref()
        .is_some_and(|(at, m)| *at == snap.version && m.config() == cfg);
    if !fresh {
        v.wrap.map = Some((snap.version, WrapMap::build(&snap.buffer, cfg)));
        v.wrap.height = None;
    }
    Some(cfg)
}

/// The wrap the map holds for the current text (`None`: off, or not built yet).
pub(crate) fn current(v: &EditorView) -> Option<WrapConfig> {
    if !active(v) {
        return None;
    }
    let version = v.model.snapshot().version;
    v.wrap
        .map
        .as_ref()
        .filter(|(at, _)| *at == version)
        .map(|(_, m)| m.config())
}

/// The rows of `line` at `cfg` (one row without it).
pub(crate) fn line_wrap(
    buf: &TextBuffer,
    line: u32,
    cfg: Option<&WrapConfig>,
    tab_size: u8,
) -> LineWrap {
    match cfg {
        Some(c) => wrap_line(buf, line, c),
        None => LineWrap::unwrapped(buf.line_range(line as usize, false), tab_size),
    }
}

/// Layout measured `rows` rows for `line`.
pub(crate) fn measure(v: &mut EditorView, line: u32, rows: u32) {
    if let Some((_, m)) = v.wrap.map.as_mut() {
        m.measure(line, rows);
    }
}

/// Wraps `line` of `buf` now and records its rows; `None` while wrap is not active.
pub(crate) fn measure_line(v: &mut EditorView, buf: &TextBuffer, line: u32) -> Option<LineWrap> {
    let cfg = current(v)?;
    if line as usize >= buf.len_lines() {
        return None;
    }
    let lw = wrap_line(buf, line, &cfg);
    measure(v, line, lw.rows());
    Some(lw)
}

/// Measures the lines above `line` until `rows` rows are measured (the hidden ones of `map`
/// skipped), so a placement that reaches back that far uses exact rows.
pub(crate) fn measure_above(
    v: &mut EditorView,
    buf: &TextBuffer,
    map: &HeightMap,
    line: u32,
    rows: u32,
) {
    if current(v).is_none() {
        return;
    }
    let mut got = 0;
    let mut l = line;
    while l > 0 && got < rows {
        l = map.visible_line(l - 1);
        if let Some(lw) = measure_line(v, buf, l) {
            got += lw.rows();
        } else {
            break;
        }
    }
}

/// The height map with the wrapped rows and the `hidden` lines (cached); `None` while wrap is
/// not active for the current text.
pub(crate) fn height_map(
    v: &mut EditorView,
    lines: u32,
    line_height: f64,
    hidden: &[Range<u32>],
) -> Option<HeightMap> {
    let version = v.model.snapshot().version;
    let fold_gen = v.fold.folds.generation();
    let (at, map) = v.wrap.map.as_ref().filter(|_| active(v))?;
    if *at != version {
        return None;
    }
    let key = (
        version,
        fold_gen,
        map.generation(),
        lines,
        line_height.to_bits(),
    );
    if let Some((k, h)) = &v.wrap.height
        && *k == key
    {
        return Some(h.clone());
    }
    let h = map.height_map(line_height, hidden);
    v.wrap.height = Some((key, h.clone()));
    Some(h)
}

/// Follows a committed text change from `prev` to `snap`: the map applies it (or is dropped, to
/// be built again, when it was not made to the map's text).
pub(crate) fn on_commit(
    v: &mut EditorView,
    prev: &Snapshot,
    snap: &Snapshot,
    desc: &ChangeDesc,
    text_changed: bool,
) {
    if !text_changed {
        return;
    }
    let Some((at, map)) = v.wrap.map.as_mut() else {
        return;
    };
    let fits = *at == prev.version
        && desc.len_old() == prev.buffer.len_bytes()
        && desc.len_new() == snap.buffer.len_bytes();
    if fits {
        map.apply(&prev.buffer, &snap.buffer, desc);
        *at = snap.version;
    } else {
        v.wrap.map = None;
    }
    v.wrap.height = None;
}

/// Turns wrap on or off for this editor.
pub(crate) fn set_on(v: &mut EditorView, on: bool, cx: &mut Context<EditorView>) {
    if v.wrap.on == on {
        return;
    }
    v.wrap.on = on;
    v.wrap.map = None;
    v.wrap.height = None;
    cx.emit(EditorEvent::StatusChanged);
    cx.notify();
}

/// `editor.toggle_soft_wrap`: flips this editor's switch and says what it is now (in Reduced
/// mode it changes nothing and says that nothing wraps there).
// ## m5-t12b fix round 1 (minor): in Reduced mode the switch does not move (nothing would
// show it) and the message says so.
pub(crate) fn toggle(v: &mut EditorView, _: &mut Window, cx: &mut Context<EditorView>) {
    if v.tier.tier != Tier::Full {
        let text = message(cx, "hv-editor-soft-wrap-reduced", &[]);
        say(v, text, cx);
        return;
    }
    set_on(v, !v.wrap.on, cx);
    let id = if v.wrap.on {
        "hv-editor-soft-wrap-on"
    } else {
        "hv-editor-soft-wrap-off"
    };
    let text = message(cx, id, &[]);
    say(v, text, cx);
}

/// When the wrap of the frame being laid out (`now`) differs from the last frame's:
/// `Some(Some(dy))` with the caret row's top below the text area's top in that last frame
/// when it drew the caret, `Some(None)` when it did not; `None` when nothing changed (or on
/// the first frame).
pub(crate) fn pin_of(v: &EditorView, now: Option<WrapConfig>) -> Option<Option<f32>> {
    let laid = v.wrap.laid?;
    if laid == now {
        return None;
    }
    let snap = v.model.snapshot();
    let Some(layout) = v.layout.as_ref().filter(|l| l.version() == snap.version) else {
        return Some(None);
    };
    let head = snap.selection.main().head;
    let area = layout.rows().bounds;
    let dy = layout
        .point_for_offset(head)
        .map(|p| p.y)
        .filter(|y| *y >= area.top() && *y < area.bottom())
        .map(|y| f32::from(y - area.top()));
    Some(dy)
}

/// A vertical move of `n` visual rows (negative: up) at every range, the goal column kept
/// (UI-EDIT-05 step 7); a fold is stepped over. At the text's edges the move ends at its start
/// or end (or a folded tail's header's end).
pub(crate) fn vertical(
    v: &mut EditorView,
    n: isize,
    extend: bool,
    cfg: WrapConfig,
    cx: &mut Context<EditorView>,
) {
    let snap = v.model.snapshot();
    let buf = snap.buffer.clone();
    let total = u32::try_from(buf.len_lines()).unwrap_or(u32::MAX);
    // The folds' hidden lines (the rows come from the text below, not from the map's
    // estimates).
    let hidden: Arc<[Range<u32>]> = if v.fold.folds.folded().is_empty() {
        Arc::from([])
    } else {
        crate::fold_gutter::hidden(v)
    };
    let map = HeightMap::chunked(total, 1.0, &hidden);
    let end = if total > 0 && map.is_hidden(total - 1) {
        buf.line_range(map.visible_line(total - 1) as usize, false)
            .end
    } else {
        buf.len_bytes()
    };
    let layout = v.layout.as_ref().filter(|l| l.version() == snap.version);
    let advance = v
        .layout
        .as_ref()
        .map(|l| l.advance)
        .filter(|a| *a > 0.0)
        .unwrap_or(1.0);
    // ## m5-t12b fix round 1 (minor): the lines' rows by line (a page passes many).
    let wraps: std::cell::RefCell<std::collections::HashMap<u32, Arc<LineWrap>>> =
        std::cell::RefCell::default();
    let wrap_of = |line: u32| -> Arc<LineWrap> {
        if let Some(w) = wraps.borrow().get(&line) {
            return w.clone();
        }
        let w = Arc::new(wrap_line(&buf, line, &cfg));
        wraps.borrow_mut().insert(line, w.clone());
        w
    };
    // The x of `at` from its row's left edge (its hanging indent included).
    let x_of = |at: usize| -> f32 {
        if let Some(l) = layout
            && let Some(x) = l.x_for_offset(at)
        {
            return (f64::from(f32::from(x)) - l.origin_x) as f32;
        }
        let line = u32::try_from(buf.byte_to_line(at)).unwrap_or(0);
        wrap_of(line).point_of(&buf, at).1 as f32 * advance
    };
    // The offset at x on row `k` of `line`.
    let offset_at = |line: u32, k: u32, x: f32| -> usize {
        if let Some(l) = layout
            && let Some(at) = l.offset_on_row(line, k as usize, x)
        {
            return at;
        }
        let col = (x / advance).round().max(0.0) as u32;
        wrap_of(line).offset_at(&buf, k, col)
    };
    // The visual row `n` rows from `(line, k)`, or the edge passed.
    let step = |line: u32, k: u32| -> Result<(u32, u32), usize> {
        let (mut line, mut k) = (line, k);
        for _ in 0..n.unsigned_abs() {
            if n > 0 {
                if k + 1 < wrap_of(line).rows() {
                    k += 1;
                    continue;
                }
                let next = map.next_visible(line + 1);
                if next >= total {
                    return Err(end);
                }
                (line, k) = (next, 0);
            } else {
                if k > 0 {
                    k -= 1;
                    continue;
                }
                if line == 0 {
                    return Err(0);
                }
                let prev = map.visible_line(line - 1);
                (line, k) = (prev, wrap_of(prev).rows() - 1);
            }
        }
        Ok((line, k))
    };
    let next = map_ranges(v, |now| {
        let line = u32::try_from(buf.byte_to_line(now.head)).unwrap_or(0);
        let k = wrap_of(line).row_of(now.head);
        now.moved_to_goal(extend, x_of, |goal| match step(line, k) {
            Ok((l, k)) => offset_at(l, k, goal),
            Err(edge) => edge,
        })
    });
    let event = if extend {
        UserEvent::Select
    } else {
        UserEvent::Move
    };
    select_set(v, next, event, cx);
}
