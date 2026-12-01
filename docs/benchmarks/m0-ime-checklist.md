# M0 IME checklist (manual, PO)

Run `cargo run -p spike-editor -- --file <any.sql>`, click into the window so it has focus, and type on line 1. One table per OS; copy the tables for Windows 11 and Ubuntu 24.04. The Observed and Pass/Fail columns are empty on purpose: the PO fills them in.

Host: ______ (OS version, input source versions, VM or bare metal)

## For every row, also check

1. Composition underline: the in-progress text is underlined while composing, and the underline disappears on commit.
2. Caret position: the caret sits at the end of the composition (or at the IME's chosen position inside it), never at the line start.
3. Candidate window placement: the candidate window sits directly under the composition, and follows it when the line scrolls or the window moves.
4. Mid-composition click-away (Review Focus 4): start a composition (for example `kanji`, do not commit), then click another app and come back. Match the native editor (TextEdit on macOS). The composition survives the round-trip, still owned by the IME, and the candidate list may reappear. Esc, Enter or the next keystroke acts on that composition only. The text must not be lost or duplicated, and the underline must be gone once the composition is committed.
5. The completion popup must not open during a composition.
6. CJK rows (Japanese and Chinese): right after each composition keystroke, before the next frame is drawn, the candidate window x is estimated from monospace character widths, not the exact shaped line. Watch whether the candidate window jumps or sits visibly misplaced (horizontally off the composition) and record it in Observed. **M1 `TextInput` (palette, settings fields):** `bounds_for_range` measures against the previous frame's shaped line, so right after a mark the composition's start x is exact but its width is stale until the next frame draws; check the candidate window does not visibly jump on that frame (Task 19).
7. Tab: press Tab outside a composition; a tab character must be inserted. **macOS: Pass (PO).**

## macOS (Apple M4 Pro, macOS 26.6.2)

| Input source | Input | Expected result | Observed | Pass/Fail |
|---|---|---|---|---|
| Turkish Q | `ğ` `ü` `ş` `ı` `ö` `ç` `İ` (the dedicated keys) | `ğüşıöçİ` |Correct (PO, 2026-11-12) | Pass |
| Turkish Q | `Shift+i` | `İ` (dotted capital) |Correct | Pass |
| Turkish Q | `i` | `i` (dotted lowercase) |Correct | Pass |
| Turkish Q | `ı` key, then `Shift+ı` | `ı`, then `I` |Correct | Pass |
| Turkish F | the F-layout keys for `ğüşıöçİ` | `ğüşıöçİ` |Correct | Pass |
| Turkish F | `Shift+i`, then `i` | `İ`, then `i` |Correct | Pass |
| US with dead keys (U.S. International) | `^` then `a` | `â` |Tested with ABC – Extended. Option+I then A gives `ʼa`. TextEdit gives the same, because Option+I is the horn dead key in this layout; the circumflex is Option+6. Matches native. | Pass (matches native) |
| US with dead keys | `` ` `` then `e` | `è` | Not run separately (see the dead-key row above) | Not run |
| US with dead keys | `^` then space | `^` | Not run separately | Not run |
| Japanese (Kotoeri) | type `kanji`, check the candidate window, commit with Enter | `漢字` (or the chosen candidate), candidate window under the caret |Live Conversion showed `感じ` inline; the list appears on Space (native behaviour). Candidate window directly under the composition. | Pass |
| Japanese (Kotoeri) | type `kanji`, press Escape | composition cancelled, no text left |First Esc reverts to `かんじ`, second Esc clears it. Same as native. | Pass |
| Chinese Pinyin | type `zhongwen`, pick the first candidate with Space or Enter | `中文`, candidate window under the caret |Not tested: the input source was not found on the PO's machine. Japanese covers the same IME path. | Not run |
| Any IME | start a composition, click away, return | see check 4 |Before the fix, the text was duplicated on Esc after returning. Fixed in fb106e7. The PO re-tested and the behaviour now matches TextEdit (no duplication). | Pass (after fix) |
| Any IME | in the editor, start a composition, click another app before the `HACIVAT_DEBUG_FOCUS_MOVE_MS` delay runs out (the focus then moves to the palette's query while the window is inactive), return | the composed text is in the editor once, not underlined; the focus is in the palette's query, which is empty, with no candidate window; typing there goes to the query only | Known gap 2 below. Not run by hand: R-PO-IME-1 makes the scripted traces the evidence (`ime_view.rs`, M5 Task 11). | Closed (scripted, M5) |

## Windows 11 (x86_64)

| Input source | Input | Expected result | Observed | Pass/Fail |
|---|---|---|---|---|
| Turkish Q | `ğüşıöçİ`, `Shift+i`, `i` | `ğüşıöçİ`, `İ`, `i` | | |
| Turkish F | the F-layout keys for `ğüşıöçİ`, `Shift+i`, `i` | `ğüşıöçİ`, `İ`, `i` | | |
| US with dead keys (US-International) | `^` then `a`; `` ` `` then `e` | `â`; `è` | | |
| Japanese (MS-IME) | type `kanji`, commit with Enter | `漢字`, candidate window under the caret | | |
| Chinese Pinyin | type `zhongwen`, commit | `中文`, candidate window under the caret | | |
| Any IME | start a composition, click away, return | see check 4 |Before the fix, the text was duplicated on Esc after returning. Fixed in fb106e7. The PO re-tested and the behaviour now matches TextEdit (no duplication). | Pass (after fix) |
| Any IME | start a composition, switch apps, let the focus move in the inactive window, return | as the macOS row: the text once, no composition left | **Not run; assumption.** GPUI's default `discard_marked_text` and `text_input_state_changed` are no-ops on Windows, so the window's owed discard does nothing there. A backend or input method that commits its composition on focus loss could insert the text again beside the editor's locally ended copy. Unverified until a Windows host exists (R-M3-7). | Not run |

## Ubuntu 24.04

| Input source | Input | Expected result | Observed | Pass/Fail |
|---|---|---|---|---|
| Turkish Q | `ğüşıöçİ`, `Shift+i`, `i` | `ğüşıöçİ`, `İ`, `i` | | |
| Turkish F | the F-layout keys for `ğüşıöçİ`, `Shift+i`, `i` | `ğüşıöçİ`, `İ`, `i` | | |
| US with dead keys (English US, intl. with dead keys) | `^` then `a`; `` ` `` then `e` | `â`; `è` | | |
| Japanese (Mozc via IBus or Fcitx5) | type `kanji`, commit with Enter | `漢字`, candidate window under the caret | | |
| Chinese Pinyin (IBus or Fcitx5) | type `zhongwen`, commit | `中文`, candidate window under the caret | | |
| Any IME | start a composition, click away, return | see check 4 |Before the fix, the text was duplicated on Esc after returning. Fixed in fb106e7. The PO re-tested and the behaviour now matches TextEdit (no duplication). | Pass (after fix) |
| Any IME | start a composition, switch apps, let the focus move in the inactive window, return | as the macOS row: the text once, no composition left | **Not run; assumption.** GPUI's default `discard_marked_text` and `text_input_state_changed` are no-ops on Linux (Wayland and X11), so the window's owed discard does nothing there. A backend or input method that (IBus or Fcitx5) commits its composition on focus loss could insert the text again beside the editor's locally ended copy. Unverified until a Linux host exists (R-M3-7). | Not run |

Pass criterion (spec section 6, M0): correct composition, caret and candidate window placement for Turkish Q, Turkish F, dead keys, and Japanese and Chinese IME.

## Known gaps (M0)

Both gaps fall under Review Focus 4.

- **In-window programmatic focus move during composition. CLOSED in M1 (2026-11-12).** The editor committed the marked text locally, but the IME kept its own copy of the composition, so the next IME delivery could land beside the committed text. Closed by two commits on the Hacivat zed fork, branch `hacivat/912159c`: `4858c09` (the FocusLost→discardMarkedText patch in gpui_macos) and `a1eaa20` (GPUI sends FocusLost then FocusGained on an input→input move, which it previously did not, since it sent FocusLost only on Some↔None transitions). The PO's re-test with `HACIVAT_DEBUG_FOCUS_MOVE_MS=3000` (settings search → palette) passed on 2026-11-12 after a first run failed without `a1eaa20`. See `m1.md`.
- **Focus move while the window is inactive. CLOSED in M5 (2026-12-01, Task 11, UI-EDIT-12), by a local fallback in the editor; no fork patch.** GPUI still delivers no blur for this, because it masks both focus paths of an inactive window (`crates/gpui/src/window.rs:3786-3796` at `e9dd32a`). But the frame that draws the move no longer registers the editor's input handler, so the platform does hear `FocusLost` (and the macOS carry discards). The editor now ends the composition itself, keeping its text once: in the frame that shows the move (the window still inactive), or on the return to the window when no frame of the editor showed it. The window then owes the platform a discard: the first text input focused in it once it is active again (the editor, another editor, or a `hacivat_ui` text input such as the palette's query) calls `Window::discard_marked_text` once, because an inactive window's input context may have kept its copy (fix round 1). A plain app switch is unchanged: the platform keeps the composition and commits it once on return. Evidence (R-PO-IME-1: scripted traces in CI, no manual row): `crates/ui/hacivat-ui-editor/tests/ime_view.rs` `focus_move_in_an_inactive_window_ends_the_composition`, `a_return_to_the_window_discards_the_platforms_copy_once` (the plan's `no_text_is_doubled_when_the_window_reactivates`, renamed), `a_move_no_editor_frame_showed_ends_the_composition_on_return`, `the_editor_focused_on_return_pays_the_discard_another_editor_owed`, `the_text_input_focused_on_return_pays_the_discard_the_editor_owed`, `a_read_only_end_in_the_active_window_owes_no_discard`. **Limits:** the test platform records but does not expose `FocusLost`/`FocusGained`, and cannot replay a composition the platform kept, so the platform side is the code reading above, not a trace. On return, the discard is sent in the first frame's focus listener; an input method that re-delivers its copy before that frame is not covered (unverified outside the clean room). If the focus leaves and comes back while the window is inactive and the editor is not drawn in between (out of the tree), the editor cannot see the move, and the composition stays open on return. ADR 0007 `## m5-t11`.

Not a gap: in ABC – Extended, Option+I is the horn dead key, so Option+I then A gives `ʼa`. That matches TextEdit. Circumflex in that layout is Option+6.
