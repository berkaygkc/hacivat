# ADR 0007 — Editor and grid

- Status: Accepted
- Date: 2026-11-14
- Scope: M3a (UI-EDIT-01 to -23, HV-GRID-01 to -05, -10, -16; R-M3-10, -11, -22, -36 to -38, -49)

## Context

M3a adds the SQL console's editor and the result grid, both written for Hacivat on GPUI (Zed's
GPL editor crates are never read or used):

- `hacivat-text`: a headless text core (rope buffer, change sets, anchors, selections, the
  editing model, IME state, display layout), with no GPUI dependency;
- `hacivat-ui-editor`: the editor view and its element, over a `LanguageService` the app
  provides (`hacivat-sql-editor`);
- `hacivat-ui-grid`: a database-agnostic grid model, one custom element with layered regions,
  the view, and a virtual list, over a `GridDataSource` (the app's result adapter).

Several tasks paint into the same editor element in the same wave, so the seams between them
are fixed before the work starts.

## Rule

Each M3a task that makes a choice in this area appends one section headed
`## m3a-tNN — <topic>` (append-only; a choice made in a fix round goes into the same task's
section before re-review). A section states the choice, the alternatives it rejected, and the
tests or bench numbers that hold it. Sections: Task 1b (seams), Task 19 (the shape-cache key),
Task 20 (the fast-scroll thresholds), Task 24 (the off-thread analysis, R-M3-22), Task 28 (the
preview rule).

## m3a-t01b — seams

**Editor seams with exact signatures and module-owned state (P11).** The element calls each
painting module through one function whose signature Task 1b fixed, and each module owns a state
struct that `EditorView` holds:

| Module | Seam (called from) | State | Fills it |
|---|---|---|---|
| `gutter` | `paint(&GutterCtx, ..)` (`element::paint_frame`); `GutterCtx` carries the frame's `&Snapshot` and `current_statement: Option<Range<u32>>` | — | Task 28 |
| `marks` | `add(.., &ChangeLog, &Snapshot)` (`add_exec_marks`), `set_state`, `clear`, `on_commit(.., &Committed, &ChangeLog, &Snapshot)` (`apply_committed`), `prepaint(&MarkStore, &GutterCtx, ..) -> MarkHitboxes` (`prepaint_frame`: hit targets need prepaint), `paint(&MarkStore, &GutterCtx, &FrameLayout, &MarkHitboxes, ..)` (`paint_frame`) | `MarkStore` | Task 28 |
| `preview` | `on_update(&mut EditorView, Refresh, ..)` (`apply_committed`, a landed analysis through `LanguageService::on_update`, `set_doc_context`), `on_composition(&mut BandState, bool)` (`EditorView::composition_changed`), `current_statement(&BandState, &Snapshot)`, `paint_band(&BandState, &VisibleRows, &Snapshot, ..)` (`paint_frame`), `set_override` | `BandState` | Task 28 |
| `scrollbar` | `paint(&ScrollbarCtx, &MarkStore, ..)` (`paint_frame`); `ScrollbarCtx` carries the `&Snapshot` and the current statement | — | Task 28 |
| `a11y` | `role(&A11yState, &A11yFrame) -> Option<Role>`, `write_info(.., &mut accesskit::Node)`, `synthetic_children(.., &mut A11ySubtreeBuilder)` (the `EditorElement`'s `a11y_role`, `write_a11y_info`, `a11y_synthetic_children` hooks; `A11yFrame` = snapshot, label, config, tier, focus, built in `request_layout` only while `window.is_a11y_active()`, the label re-read only when the UI-text generation changes); `announce(&A11yState, text)` (`EditorView::announce`) queues for the live-region child | `A11yState` (a shared handle; `A11yNodes { pending, .. }`) | Task 29 |
| `large_file` | `tier_for(..)`, `update` (`apply_committed`), `banner(&TierState, ..) -> Option<AnyElement>` (`render`) | `TierState` | Task 29 |
| `ime` | `on_focus`, `on_blur` (the view's focus subscriptions), `after_commit(.., &Committed, UserEvent, ..)` (`apply_committed`), `on_frame` (`prepaint_frame`); the view's `composition_changed` for mark/unmark, and `apply_committed` for the `Committed` of `ImeCore::mark`/`commit` | `InputState` | Task 27 |
| `clipboard` | paste and copy entry points | `PasteState` | Task 27 |
| `commands` | the 45-command table; `overlay(&EditorView, ..) -> Option<AnyElement>` (`render`: the context menu); undo/redo through `apply_committed(c, UserEvent::Undo / Redo, cx)`; `EditorEvent::ContextMenuOpened { at }` | `CommandState` (`tab_moves_focus`, the open menu), `EditorView::command_state() -> &CommandState` | Task 25 |

Fix round 1 of Task 1b added the snapshot, layout, label/config/tier and current-statement
parameters, the refresh, banner, focus/blur/after-commit/frame seams and the two new state
structs, and wired every call site in `view.rs` and `element.rs` (bodies are no-ops), because
the first cut gave the modules no way to map a byte to a line and no call point for the preview
query, the focus rule or the banner. The view also sets `FocusedEditor` on focus.

Round 2 added three things. **`EditorView::apply_committed(c, event, cx)` is the one entry for
every `Committed`**: `commit(Transaction)` calls it after `EditorModel::dispatch`, and undo/redo
and the IME's mark/commit, which produce a `Committed` without a view transaction, call it
directly, so the marks, the service, the tier, the preview and the input handler always hear of
an edit. **Accessibility goes through element hooks**: the GPUI fork builds nodes only from
`Element::a11y_role`/`write_a11y_info` (before the element's prepaint) and
`a11y_synthetic_children` (after it), so the text area is a custom `EditorElement` whose hooks
call the `a11y` seams; `announce` queues its text for a polite live-region child. **The context
menu has a host**: `commands::overlay`, drawn by the view, and `CommandState` read by reference
(it may hold an entity). The element also gained the prepaint seam for the gutter's hit
targets.

`EditorView`'s public methods delegate in one line (`add_exec_marks` → `marks::add(&mut
self.marks, ..)`). Task 19 owns every call site in `view.rs` and `element.rs`; Tasks 27 to 29
own only their modules, so the parallel tasks never edit the same file. The band's state is
`BandState` because `PreviewState` is already the service's verdict enum. Rejected: methods on
`EditorView` filled by each task (three tasks editing `view.rs` in one wave). Task 1b's bodies
paint nothing and change nothing (`MarkStore`'s bookkeeping works, so the app can be written
against it).

**The language service fails closed.** `LanguageService::exec_preview` returns
`Option<ExecPreview>`; the editor's default service (`FailClosedService`) and Task 1b's
`SqlLanguageService` never preview or offer a range (`fail_closed_service_never_previews_a_range`),
so Run cannot run text the user was not shown.

**`hacivat-text` stays headless.** `check-deps` rule `TextCoreNotHeadless` fails the build when
`hacivat-text` reaches `hacivat-ui-core` or `gpui`, so the text core's tests run without a
window and the editing model can be fuzzed.

**Commands and keys.** The editor, grid and console key rows are bound in Task 1b's keymap
blocks before their commands exist (a binding to an unregistered command does nothing); the
app's `keymap_commands_are_registered` test accepts exactly the ids in its `M3A_PENDING` list (68
ids; `every_m3a_pending_id_is_bound` keeps it honest), and the M3a gate (Task 37) requires that
list empty (controller ruling). Every keymap `grid.*` id must be in `hacivat_ui_grid::GRID_COMMANDS`
and every `editor.*` id in `hacivat_ui_editor::commands()`, so a typo in a row fails a test. GPUI's key parser has no Break key, so `exec.cancel` is `cmd-.` on macOS (on French
⇧⌘; arrives as `cmd-.`: m4b-demofix-8 fix round 1 dropped the dead `cmd-shift-.` row) and `ctrl-f2` on Windows and Linux (and in the DataGrip preset); the
`ctrl-break` row of R-M3-38 is not bound. The Edit menu group shows only once `editor.*`
commands are registered, and its clipboard items carry no key equivalent, so the menu never
takes `cmd-c`/`cmd-v` from a focused text input.

<!-- ## m4b-demofix-8 (F27, R-DF-10) -->**Chords behind Option on Mac layouts (PO ruling R-DF-10,
2026-11-30, demo F27).** GPUI names a macOS key press by the character its key types under
Command (`gpui_macos` `parse_keystroke`: the Command level of the layout; Option never changes
the key; Shift gives the shifted character), not by key code, and the dispatcher matches chords on
that character. So a default chord on a character a layout types only with Option can never be
pressed there: on Turkish Q `[` is ⌥8, and `alt-cmd-[` (Fold) never arrives. VS Code dispatches by
key code instead, so its ⌥⌘[ is the key right of P, which types `ğ` on Turkish Q. Hacivat cannot
see key codes (GPUI's `Keystroke` has none) and gets the same result with data: each such default
has a macOS alternative in the layout's overlay on the same physical key as on a US keyboard,
named by what that key types under Command there (Fold/Unfold: `ğ`/`ü` on Turkish Q, `ü`/`+` on
German, `^`/`$` on French; Polish, a US base layer, keeps `[`/`]`).
**R-DF-10a (controller ruling, fix round 1):** the physical rule yields, when the physical key's
plain ⌘ chord is destructive (⌘Q quit, ⌘W close tab, ⌘⌫ delete), to macOS's own key-equivalent
localization of the layout (AppKit's, which GPUI's `gpui_macos/src/keyboard.rs` table mirrors).
On Turkish F the keys right of P are Q and W, so ⌥⌘Q/⌥⌘W would sit one Option away from quit
and close tab; AppKit localizes `[` to `ğ` and `]` to `ı`. `ğ` is taken; `ı` is not, because chord
matching folds `ı` onto `i` and ⌥⌘ı would fire from the `i` key too, so Unfold takes `ü`, Turkish
Q's key and a base-level letter on Turkish F: both Turkish layouts read ⌥⌘Ğ/⌥⌘Ü. The trade-off:
on Turkish F the chords are mnemonic and safe rather than positional.
A macOS overlay never adds Shift to a symbol (fix round 1): GPUI reports ⇧⌘7 on Turkish Q as
`cmd-/`, so such a row never fired and its hint was untrue; the generic chord is shown.
`bindings_for` lists the overlay first, so the palette, the menus (whose key equivalents GPUI does
not localize) and every shortcut hint show ⌥⌘Ğ, with a layout letter shown upper case. The
macOS IDs follow macOS's own names: `Turkish-QWERTY-PC` is Turkish Q, `Turkish-Standard` and the
legacy `Turkish` are Turkish F, the legacy `Turkish-QWERTY` (US punctuation) is `us`. CI:
`hacivat-ui` `tests/keymap_mac_layouts.rs` holds the five layouts' base, Shift, Command and
Command+Shift levels and the two legacy Turkish ones (read with `UCKeyTranslate` from macOS
26.6's layout data), simulates what GPUI reports, and fails when a macOS default chord cannot
arrive on a layout, when the chord shown for a command needs Option or never arrives, when an
overlay chord shares a key with a destructive default (⌘Q, ⌘W, ⌘⌫: a named key by identity,
a character by the physical keys that type it) or with macOS's ⌘H, ⌘M, ⌥⌘H, or when it names
a key the `ı`/`i` folding joins to another. There is no keymap viewer yet (the keymap is edited as files); when
one comes it must list `bindings_for(command, layout)`.

**App seams.** A console tab's view comes from the `console_view` hook (built once per tab, its
root takes the content area as the M2 home does), its decoration (title, environment mark, the
1 px production hairline) from `tab_decor`, the results tile from `results_view`; closing a tab
and quitting ask `tab_close_guard` and `quit_guard`, which may defer (the guard later calls
`Workspace::force_close_tab` or quits). Every empty or stub hook keeps today's rendering, so the
M1 and M2 shots do not move.

## m3a-t19 — the shape-cache key

**Choice.** The editor element shapes each visible row with `WindowTextSystem::shape_line` and
keeps the result in its own LRU (`layout_cache.rs`, at most 4,096 shaped lines or 32 MB
estimated), keyed `(text_hash, runs_hash, font_size_bits, column_window)`:

- `text_hash` is XXH3-64 (`twox-hash`, R-M3-4) of the text that was shaped: the row's text with
  tabs expanded to spaces at their stops, or a long line's window. The key is the **content**,
  never a line index or a version, so an edit reshapes only the rows whose text changed (one per
  typed character), a row moved by an edit above it is still a hit, and scrolling back finds the
  rows shaped on the way down.
- `runs_hash` covers every run's length, font (italic comments, ligatures off), colour,
  background and underline. **Colours are in the key** because the pin's `ShapedLine` keeps its
  decoration runs private: a cached shape cannot be repainted in another colour. A theme switch
  therefore reshapes the visible rows only (about 35 at 600 px); GPUI's frame cache still holds
  the font layout underneath.
- `column_window` is the 512-column window a long line (more than 10,000 columns or 64 KB) is
  shaped through, its start stepping by 128 columns (the M0 spike's `column_window`, ported with
  its tests); columns are UTF-16 units from the line's start, so finding the window's bytes is
  O(log n). x outside the window is the column × the monospace advance.
- A control character is a chip of its own (its `control_name` label, shaped at 11 px under the
  same cache), so a row is a short list of pieces; the ten gutter digits are shaped once per
  font size and ink (`DigitCache`, an app global: shapes belong to the text system).

**Rejected.** The spike's cache keyed by line index with a per-line version table (the table is
spliced in O(n) on every edit, and a row moved by an edit misses); GPUI's two-frame
`LineLayoutCache` alone (scrolling back past two frames reshapes everything); a colour-free key
with recolouring at paint (not possible through the pin's public API).

**Held by.** `one_line_reshaped_per_typed_character` (50k lines: exactly one shape per typed
character), `scrolling_back_hits_the_cache_95_percent`, `theme_switch_reshapes_only_visible_lines`
(shapes = painted rows), `long_line_shapes_a_window` (100k characters: never more than 640
characters shaped, and the window follows the caret), `the_key_changes_with_text_colour_size_and_window_only`,
`digits_are_shaped_once_per_size_and_ink`, `column_window_*` (`tests/element.rs`,
`src/layout_cache.rs`).

**Also decided here.** Rows are painted relative to a `ScrollAnchor` (line and offset into it;
the 6 px top padding is a negative offset at the top), so a million rows stay pixel-exact, and
an edit above the view re-pins the anchor; the view reveals the main caret only after a commit
that changed the selection or edited at the caret. The code area and the gutter share one `panel`
ground (NOTES surface 1 and the approved mock; the plan's `ground` plus a `gutter` fill and a
1 px seam predate the mocks). The caret blinks at 530 ms (GPUI exposes no platform rate at the
pin), restarts on every input, and stops solid after 10 s idle and under reduced motion.

**Review round 1.**

- **A hit is verified, never trusted on the hash** (a safety choice). XXH3-64 is not
  collision-resistant: a birthday search over a free comment suffix is about 2^32 work. Two
  lines with one key would show the first line's glyphs for the second, and a pasted
  `DROP TABLE users; -- …` could be drawn over `DROP TABLE trash; -- …`: the line shown would
  not be the line that runs (the wrong-range anti-goal). A hit counts only when the stored text
  *and* runs equal the ones asked for; anything else is a miss that replaces the entry
  (`LayoutStats::collisions`). The cost is one comparison over bytes that were just hashed.
  Held by `a_key_collision_is_a_miss_never_the_other_lines_glyphs`, which forces one key for
  two lines.
- **The executable comment's inlay well is the element's, not a run background.** At the pin,
  run backgrounds paint only through `ShapedLine::paint_background`. A class with `well`
  (`ExecComment`) now opens a well over its bytes, kept apart from the token classes: it inks
  only the bytes no token claims, so code inside keeps its colours whatever the marks' order
  or priority (`resolve_classes`). The well is painted before the band and the selection, the
  row's full height, in `seam_soft`. Task 24 marks the whole `/*! … */` as `ExecComment` and
  the tokens inside with their own classes. Held by
  `an_executable_comment_sits_on_its_well_under_the_selection` (scene) and
  `a_well_never_erases_the_ink_of_the_code_inside_it`.
- **A long line's window always covers the viewport.** It is 512 columns, or the viewport
  plus one 128-column step when the viewport is wider (`column_window_covers_a_viewport_wider_than_the_cap`).
- **Accessibility in a cached embedding is unverified.** The fork's
  `reuse_prepaint`/`reuse_paint` carry no accessibility state, so on a frame where the cached
  editor is not prepainted again, its node may be missing. Task 29 (the node) and Task 32 (the
  console host's `cached()` embedding) own the test.
- **A right click's pointer** is readable through `EditorView::context_menu_point` only while
  its `editor.context_menu` runs: Task 25 opens the menu there, and at the caret for the
  keyboard.

## m3a-t20 — fast-scroll thresholds and the grid's text cache

**Fast-scroll (R-M3-12).** The grid paints in fast-scroll mode while the scroll moves more than
**40 rows per frame** (`element::FAST_SCROLL_ROWS_PER_FRAME`; a thumb jump or drag step counts as
infinite for one frame). The velocity is `ScrollState::velocity_rows_per_frame`: the rows the user
moved the view between two frames, from the frame's coalesced deltas, with follow-tail snaps,
shrink clamps, resizes and re-runs left out, so a stream never trips it on a still view. In a
fast-scroll frame:
- cached shapes paint as usual;
- an uncached cell whose text is all printable ASCII within 24 characters is shaped at full
  quality;
- any other uncached cell paints its **ASCII-safe prefix of at most 24 characters followed by
  `…`** (the prefix stops before the first character that is not printable ASCII, so it shapes in
  the primary font with no fallback, and the ellipsis says the value goes on); the prefix and its
  ellipsis are cut further to the cell when needed;
- a text with no such prefix, or whose prefix would end at a number's group separator (a digit
  before NBSP, NNBSP or `’`: `12 345` in `fr` or `sv` would read `12…`), paints the **skeleton
  bar** instead;
- chips are skipped;
- the body shapes at most **150 layouts** (`FAST_SHAPES_PER_FRAME`; a miss needs room for two),
  spent **row by row from the top** so whole rows read, and a cell past the budget paints the
  **skeleton bar**: no body cell is ever blank;
- the header is never in fast-scroll: it paints its full-quality shape (cached, or shaped on its
  own budget), so a column that scrolls into view during a drag shows its real name.

(Fix round 1 of the review: the first cut spent the budget column by column and left skipped
cells blank, so a thumb drag blanked most of the grid for its whole length; a prefix without an
ellipsis could read as a different value, `12 345` as `12`.) **Recovery:** a frame that painted anything below full
quality asks for the next frame (`Window::on_next_frame`); that frame is full quality as soon as
the velocity is back under the threshold, so the full-quality frame follows one frame (≈ 8 ms at
120 Hz) after the scroll slows, inside the plan's 100 ms. No timer and no hysteresis.
Rejected: a 100 ms quality timer (a still view would show prefixes for up to 100 ms); hysteresis
on the threshold (no measured flicker to cure). The B1 fling peaks near 5 rows per frame at
120 Hz, so B1 itself never enters fast-scroll; thumb drags and very fast flings do. Tests:
`fast_scroll_caps_shapes_per_frame`, `a_thumb_jump_is_fast_for_one_frame`,
`quality_frame_within_100ms_of_slowing`, `slow_scrolling_is_full_quality`,
`a_sustained_drag_leaves_no_blank_cell_and_no_degraded_header`, `the_fast_budget_is_spent_row_major`,
`the_header_is_never_fast_scroll`, `fast_prefixes_end_in_an_ellipsis_and_grouped_numbers_are_skeletons`.

**The text cache.** The M0 spike's frame-LRU, keyed `(content hash, font id, size bits, colour
class, width bucket)`, 50,000 entries, eviction by frame generation down to 7/8 of the capacity,
never evicting the current frame. It holds bare `LineLayout`s with a colour class per piece and
paints them through `LineLayout::paint` with a one-run decoration built on the stack: a cached
`ShapedLine` would carry a 32-run inline decoration buffer (about 3 KB each, 150 MB at capacity),
and the colour applied at paint time means a theme switch recolours every cached shape and
reshapes none (this needed `DecorationRun` and `LineLayout` in `gpui_surface`, a two-name
re-export). The content hash is a word-at-a-time multiplicative hash; each entry keeps its source
text and a hit compares it, so a collision is a miss, never the wrong string
(`a_content_hash_collision_is_a_miss_never_the_wrong_text` forces one under each of the three
keys). Width buckets are 4 px: an untruncated shape is cached once for every width it fits (`FULL_WIDTH`), a truncated one
is cut for its bucket's narrowest width, so it fits every column width in the bucket. The lookup
order is untruncated, this bucket, then (fast-scroll) the prefix. A scale change clears the cache.
Before shaping, a cell's text is capped at `ceil(col_px / min_advance_px) + 2` grapheme clusters
(the narrowest advance of ten narrow characters in the role's font); a shape wider than its cell
is ellipsized at the last cluster boundary that fits with `…` (binary search). Row numbers paint
digit by digit from ten cached digit layouts at the tabular advance, so scrolling shapes no row
number. **Allocations:** a cache hit allocates nothing; the paint path counts its own allocation
sites (`FrameStats::cell_allocs`: one per shaped layout, one per new entry, one per debug record),
and a frame of hits counts 0 (`cache_hits_allocate_nothing`). A counting global allocator would
also see GPUI's internals, but it needs `unsafe`, which the workspace denies outside
`hacivat-ui-core/src/platform`.

**Visible controls.** `\n` → `↵`, `\t` → `→`, other C0 controls and DEL → their control pictures,
C1 controls → `⟨U+0085⟩`, the bidi controls → named chips (`⟨RLO⟩`, the Trojan Source defence),
each painted as a chip (Fragment Mono 11 `text-2` on a `seam-soft` well, radius 3); the cell's text
is unchanged, so a copy keeps the real characters.

## m3a-t28 — the preview rule

**The rule.** The Run preview band draws only what the language service said Run would execute,
for the exact text on screen (R-M3-8, UI-EDIT-21). `preview::plan` returns a band only when the
service's last answer was asked at the frame's text version; an answer of another version, a
`None` (no analysis of this version), a `Nothing`, a range past the text's end or off a
character boundary all draw no band. The band asks `exec_preview(Execute1)` 50 ms after the last
change or selection move (the selections when there are any, else the carets, as Run asks),
and at once when an analysis lands or the document context changes (unless the timer is
pending). Between an edit and the next answer there is no band: a band rebased through the edit
would be a range the service never vouched for. The two exceptions: the chooser's hover override
(`set_preview_override`, D-011) wins over the service, and while an IME composition is open the
band is frozen at its last answer, mapped through the composition's edits as a container range
(it asks again after the commit; a mapping that fails draws nothing).

**Fix round 1 (review: Critical 1 and 2, Important 3).** An answer is keyed to where it was asked
as well as to the version: `plan`, `status_message` and `current_statement` use it only while
`asked_at == exec_at(snap)` (the carets and selections, built by the one `exec_at` that
`editor.run` also uses). A selection-only commit keeps the version, so without this a caret move,
or a key repeat faster than 50 ms, kept the old statement's band while ⌘↵ would send the new
one; now nothing is drawn until the new position's answer. A context change drops the answer. A
mapped (composition) answer is drawn only while frozen and is dropped when the composition
ends; the freeze keeps an answer only when it was current when the composition began (no query
pending), whichever comes first, `composition_changed(true)` or the first marked text. A text
change clears the chooser's override. **Rejected:** keeping the old band until the new answer
(it is about another place) and asking synchronously on every move (the 50 ms debounce stays).
**Held by:** `a_caret_move_hides_the_old_band_until_the_new_answer` (looks before the timer, also
through three moves 30 ms apart), `a_context_change_drops_the_old_answer`,
`a_text_change_clears_the_chooser_override`, `chooser_override_wins_and_composition_freezes`
(no band right after the composition ends) and
`a_composition_begun_while_a_query_is_pending_shows_no_band`; the mutation "ignore `asked_at`"
fails the first.

**Rejected:** rebasing the last answer through every edit until the next one arrives (fewer
frames without a band, but a range nobody resolved: the §2.3 anti-goal); drawing from the
service's statement spans instead of its preview (the editor's split is not what runs, D-06);
drawing a choices count for `AskPreselected` from a guess (`ExecPreview` has no count; the hint
is left out until the seam carries it).

**Geometry and hues** (design/m3a-query/NOTES.md surfaces 3 and 5, binding over the plan): a
line a unit owns (only blanks and its terminator outside it) gets the full-row band, `blue_tint`
at .55 (dark) or .8 (light) of its alpha, from the gutter's edge to the right edge; a shared line
gets the exact tint over the unit's characters, without the terminator. Uncertain and
no-connection previews take the neutral `hover` fill. Gutter bars are 1 px at x = 4 (`blue`;
dashed `text_2` uncertain; `text_3` no connection; x = 2 beside an executed bar; a 2 px gap
between the units of a separate-statements selection). Marks: Failed is the ink alert glyph,
Cancelling a hollow amber square, Running the amber run marker after 50 ms (no spinner, no
ambient motion); no state is red.

**Marks.** Container ranges rebased from the submitting version through the `ChangeLog`
(`TooOld` and `Deleted` drop the mark); a mark is stale when an edit landed inside it or at its
edges, also between submission and `add_exec_marks`. A mark one edit deleted is a tombstone for
64 text transactions, keyed by where its text was and the text's XXH3 hash; an edit that puts
the same text back at that place (undo) restores it with its state. The 1 Hz repaint is
scheduled from paint, so a window that is not painted schedules nothing, and it stops when no
mark is running or cancelling.

**Held by:** `tests/preview.rs` (`every_preview_state_renders`,
`stale_service_answer_draws_no_band`, `the_chooser_override_replaces_the_band`),
`preview::tests::chooser_override_wins_and_composition_freezes`, `tests/marks.rs` (cases 1–5,
staleness, rebasing, tombstones, the timer, the end-of-line collision) and `tests/gutter_scene.rs`
(bars, band alphas, the exact tint, glyph geometry, no red, the scrollbar track); seven
mutations (the version check, staleness, tombstones, the timer stop, the collision rule, the
track's hit target, the 50 ms grace) each fail their test.

## m3a-t24 — off-thread analysis and the preview rule

**Choice (R-M3-22).** `hacivat-sql-editor`'s `SqlLanguageService` never lexes on the UI thread,
with one named exception (m4b-demofix-6, R-DF-11; "F13, round 2" below): for the Run preview
only, a document of at most 6 KiB keeps a second copy on the UI thread, relexed
incrementally in the commit and built on the first ask, never on `open`. It is bounded by the
cap and by a 2 ms budget (two commits over it demote the document for a while), and it falls
back to the worker path below. For each open document, `open` starts two tasks:

- **The worker** runs on the GPUI background executor. It is fed by a `tokio::sync::watch` that
  holds only the latest job: the version, an O(1) clone of the snapshot's rope, and the console's
  SQL context.
  - It builds `SqlDocument::from_chunks(&RopeChunks(buffer), ctx, flavor)`. That is the one copy
    of the text, and it is made here.
  - It computes the execution split, the client and `COPY` regions, the tokens inside running
    executable comments, and the statement spans.
  - It publishes the result on a second `watch`.
  - One analysis runs at a time. Jobs that arrive meanwhile collapse into the newest
    (latest wins).
- **A foreground task** stores each published analysis and calls the editor's `on_update`
  notifier from its own task, so the notifier never re-enters a call of the trait.

`change` does two things: it records the `ChangeDesc` (at most 256 are kept) and replaces the
job. It lexes nothing and copies no text.

**Which analysis answers what.**

| Reader | Uses | When the analysis is older |
|---|---|---|
| Highlighting | the latest analysis | Rebased through the editor's `ChangeLog` as `RangeKind::Content`. The visible range is mapped back conservatively, then each mark is mapped forward. A token an edit touched paints plain until the next analysis. An analysis older than the log paints nothing. |
| Statement spans | the latest analysis | Mapped through the recorded changes as containers. A statement an edit touched is `Heuristic` until the next analysis. An unknown chain gives no spans. |
| Token oracle, Run preview, `doc_snapshot` | only an analysis of exactly the editor's version, made under the current SQL context | — |

A new `set_sql_context` bumps a generation and re-analyses. Until the new analysis lands, no
preview, token words or `doc_snapshot` come from the old dialect. A connected console whose SQL
context was never set has no preview, and Run analyses its own snapshot. `ClientFlavor::None`
takes the dialect's own client (`effective_flavor`): psql for PostgreSQL, mysql for MySQL and
MariaDB, sqlite3 for SQLite. So a PostgreSQL console never splits without psql's rules.

**The preview rule (R-M3-8, R-M3-24).** `exec_preview` asks `exec_range::resolve` the same
question Run asks, **in execution mode**, with Run's policy for the action and the console's
remembered chooser kind (`set_remembered_kind`).

| Execution's answer | Preview |
|---|---|
| Runs units M3a sends | `Units`, with exactly those ranges |
| Asks | `AskPreselected`, with the ranges of the candidate the chooser opens on |
| Nothing at the caret | `Nothing` |
| `Ambiguous` | `Uncertain` |
| An unsupported client command | `Uncertain` |
| A `COPY … FROM STDIN` or verbatim unit | `Uncertain` |

For an `Uncertain` preview, editor mode is asked only to find the ranges to draw in neutral. A
disconnected console gets `NoConnection` with the same ranges.

So the preview draws a range as runnable only when it is the range Run sends, by construction.
In the common case this costs one resolve on the UI thread.

A statement span is `Exact` only when the editor split is certain there and the execution split
holds the same certain statement.

**Rejected.**
- **Mapping editor mode's answer, with a certainty check per unit** (the plan's wording). It is
  correct only through Task 13's agreement of the two modes, and it costs a lookup per unit of a
  whole-script candidate. The rule above is true without that agreement. The tests still check
  the agreement for every runnable preview.
- **Lexing on the keystroke frame.** It breaks B3 at 2 MB (R-M3-22). Rejected for every
  reader but one: the Run preview of a document of at most 6 KiB, which fits the keystroke
  budget there (m4b-demofix-6, "F13, round 2").
- **Highlight spans precomputed for the whole document.** That is O(document) memory per
  analysis; marks are built per visible range from `Lexed::tokens_in`.

**Costs.**
- The preview never calls the PostgreSQL parser oracle, because a blocking parse is not UI work.
  A region Task 23 resolves through the oracle therefore previews `Uncertain`.
- Colours come from the whole-text lexing. Past a client command, `COPY` rows or a client
  delimiter they can differ from the split, for example when a quote in `COPY` rows colours the
  SQL after them. This is cosmetic: Run uses the split.

**Held by.** `tests/preview_truth.rs`:
- `preview_equals_execution_for_exact_items` and `preview_follows_the_remembered_kind` (512
  cases by default, 1,000,000 each in the task's run): every runnable preview equals execution's
  answer and editor mode's answer, and offline previews keep the geometry.
- `exact_statement_spans_are_what_execution_runs`.
- `heuristic_boundary_previews_uncertain`, `unsupported_commands_and_copy_never_preview_as_runnable`
  and `stale_snapshot_never_yields_a_preview`.

`tests/worker.rs`:
- `worker_result_equals_a_fresh_document_after_random_edits` (10⁴ edits on PostgreSQL, 2,000 each
  on MySQL and SQLite).
- `change_never_lexes_on_the_calling_thread`.
- `doc_snapshot_is_exact_and_under_the_consoles_context` and
  `postgres_never_analyses_without_its_client_flavor`.

`tests/highlight.rs`: `touched_range_paints_plain_until_the_next_analysis` and
`an_analysis_older_than_the_log_paints_nothing`.

`tests/budget.rs` (perf): `change()` p95 ≤ 0.5 ms, the preview p95 ≤ 2 ms, and one viewport's
decorations p95 ≤ 1 ms on 50,000 lines.

**Fix round 1 (review of m3a-t24).**
- **Selections off the UI thread (I1).** Resolving a selection lexes and splits the selected
  text, about 23 ms for 1.2 MB in release; 64 KiB took 1.3 ms. A selection whose total length
  exceeds 32 KiB (`SYNC_SELECTION_LIMIT`, chosen so the UI-thread work stays under the 1 ms rule
  of §5.4) is therefore not resolved on the UI thread:
  - `exec_preview` answers `None`, so no band is drawn, and posts the question to the
    document's preview worker, which is latest-wins like the analysis worker;
  - the answer is cached under the key (version, context generation, `ExecAt`, action,
    remembered kind), served only for an equal key, and the editor is notified when it lands;
  - shorter selections and every caret still resolve synchronously, within 2 ms;
  - a refused selection is drawn from execution's own answer (both modes answer a selection
    alike), so it is never lexed twice.
- **Setters notify (I2).** `set_sql_context` and `set_remembered_kind` take `cx`. When the value
  changes they call `cx.defer` with the editor's notifier, so a band drawn under the old context
  or preselection is asked again. They never call it synchronously.
- **A worker panic is contained (M1).** `catch_unwind` wraps each analysis and each preview. A
  panic publishes nothing for that version, so there is no preview and no `doc_snapshot`
  (fail closed), and the worker keeps running.
- **Gutter statements (M2).** Every statement from the earliest change onwards is `Heuristic`
  until the next analysis, because lexer state flows forward.
- **Client flavor (M3).** `effective_flavor` always applies the dialect's own client. An explicit
  mismatched flavor, such as PostgreSQL with mysql's rules, is replaced.
- **Closed documents (M6).** A closed document ignores the setters and `on_update` until it is
  opened again.
- **Perf fixture.** The perf fixture is now 2.8 MB: 50,000 lines, 12,500 statements.

## m3a-t29 — editor accessibility node and large-file tiers

**The node is the focusable column, not the text element.** GPUI gives the platform focus to the
node of the element that tracks the focus (`div.rs`: `set_focusable`/`set_focus`), and the
editor's focus is tracked by the view's root column. A node on the inner `EditorElement` (the
round-2 seam above) would never be focused, so assistive technology would announce the whole
window instead of the text. Task 29 moves the declaration to the column: `render` calls
`a11y::declare`, which (only while `window.is_a11y_active()`) gives it role
`MultilineTextInput` and an `a11y_synthetic_children` closure that writes the label, the T1
description, read-only, the text selection, the window's `TextRun`s and the polite live region.
`EditorElement` no longer has accessibility hooks.

**Cached embedding.** The fork's `reuse_prepaint`/`reuse_paint` carry no accessibility state, so
a reused cached view drops out of the tree. `a11y::embed(editor, style, window)` caches the
editor only while no assistive technology is attached; the console host (Task 32) embeds with
it. A fork carry that skips view reuse while accessibility is active would fix every cached view
(the grid included); it is a controller decision.

**Keys and the window.** Line keys follow line-start anchors (`Bias::After`, `MapMode::TrackDel`)
rebased through the change log at build time only (nothing per keystroke); a line takes the
first anchor inside it; keys are never reused; the log running out starts the keys over. A
window is rebuilt only when the text version, its lines or a long caret line's exposed part
change. A line longer than 64 KB exposes 64 KB (around the caret on the caret's line; the end
of the text is a position on its last line). The default window exposes at most 256 KB in all,
the lines nearest the caret first; its AccessKit run nodes are built with it and reused while it
is. The live region is named and valued (Windows and Linux announce the name, macOS the value)
and leaves the tree after a 3 s hold on the executor clock, or at the first frame without
assistive technology, so a subtree re-entering the tree never reads an old status again.

**Tiers.** T0 up to 4 MB and a 64 KB longest line; T1 above, never T2 in M3a. The tier state
records which limit caused T1 (accumulated while in T1); back to T0 once each caused limit is
below 80 % of itself and the other is within itself (exact integer comparison), and the banner's
copy follows the cause. Sizes in the banner come from the host's `large_file::SizeText` (format
locale); the fallback is an unformatted decimal.

## m3b-t31 — multi-cursor

**One selection set, every edit per range.** The M3a `SelectionSet` already held many ranges;
Task 31 makes every command act on all of them in one transaction (one undo group): typing
(`ImeCore::commit` replaces every range outside a composition), Enter, Tab, the deletes, the
moves and the clipboard. Edits that would overlap (two deletions reaching into each other)
merge. Ranges merge by the M3a rule after every change. The main range is the last one added
(a caret added, the next occurrence, the head's line of a box): Escape collapses to it, the
platform's selection and the IME's marked range are its, and **Run follows it** (controller
ruling 2): `preview::exec_at` asks for the main range only, so the band and Run agree.

**Occurrences are byte-exact.** Case- and Turkish-exact matching needs no casing at all
(INV-3): `İ`, `I`, `ı` and `i` are four letters. From a caret the word under it is selected
first (the language service's words in the view), and a search that began that way matches
whole words only (UI-EDIT-05 step 5); a range selected by hand matches as a substring. The bit
is the view's (`CommandState::whole_word_at`, the model's commit count after the search's own
selection: any other selection change ends it). The search reads the rope in 64 KB windows,
never the whole document at once. Select all occurrences stops at 10,000 ranges, the asked-from
one always kept and main, and counts every occurrence (`select_all_occurrences_with`) for Task
33's "first 10,000 of N".

**Column selection counts display cells.** `column_selection` uses the display model's widths
(a tab to the next stop, wide characters and emoji 2, a visible control 1). A tab or a wide
character the box cuts is taken whole; a line shorter than the box gets a caret at its end
(NOTES surface 14; the spec's "skip short rows" is superseded by the approved mock). The mouse:
Option-drag on macOS, Ctrl+Alt-drag elsewhere; Option/Alt-click adds a caret.

**Selection history beside the text's.** `EditorModel` keeps the selection before every
selection-only commit (at most 100 sets and 100,000 ranges), each with the version it is for;
`undo_selection` restores the newest, mapped through the change log (an entry the log no longer
reaches is dropped), as a selection-only commit that records nothing. Text commits add no
entry, so typing is never many steps, and the stacks survive it. One gesture is one entry: a
pointer press opens a gesture (`begin_selection_gesture`) that its drag's changes join, ended by
the release, a move without the button or a blur; select all occurrences is one commit.

**IME: mirror only in plain text (R-M3-64).** A composition opened with several carets is
mirrored: every update and the commit replace every marked range in one transaction, the
platform's range moving the mirrors by the same distances (a mirror that would overlap another
target, or that an outside edit deleted, leaves). The platform sees the main caret's marked
text only; the underline is painted at every caret. Before the first mark the view asks the
token oracle (`TokenOracle::in_string_or_comment`; the SQL adapter answers from its tokens:
strictly inside a string or a comment, or at the end of a line comment or of an unterminated
one). Only a known "outside" for every caret mirrors: when any caret is inside one, or the
oracle does not know (no analysis at this version, as right after typing a quote), the other
carets collapse first and the composition goes to the main caret, said once as a transient
status sentence that holds while the composition is open. A fallback composition the platform
cancels (an empty mark) gives the collapsed carets back.

**Clipboard pieces and the hash fallback.** Copy writes one metadata piece per range, the
pieces joined with the dominant line ending (line-wise pieces carry their own break). Paste
cuts the text into pieces only when the metadata describes it exactly; when the platform
dropped the metadata, an app-wide copy record (the XXH3-128 of the text and its pieces) still
applies while the clipboard holds exactly the copied text, whoever put it there: the same bytes
copied in another app are taken for Hacivat's copy (accepted, review M9). N pieces into N carets
go one each; otherwise text of exactly N lines (a trailing break aside) goes one line per caret;
anything else goes whole to every caret, line-wise (above the caret's line) when every piece
is a whole line.

**Linux primary selection.** 100 ms after a selection change a non-empty main selection is
written to the primary selection (a generation counter debounces; nothing while composing); a
middle click pastes it at the pointer without moving the selections, its text through the
paste's background half (the size refusal before anything is built, then normalising). The
primary read itself is synchronous: the fork has no asynchronous one (fork carry). Both are
`#[cfg(target_os = "linux")]` at the platform calls; the rest compiles everywhere.

**Status.** `EditorStatus::carets` is new; `selected_chars` covers every range, counted with the
rope's char index (O(k log n)) and cached by the model's commit count, so a frame reads it in
O(1) (ledger 207).

## m3b-t32 — folding

**Lines, not bytes.** A fold keeps its first line (the header) and hides the lines after it to
the line its range ends on; when only blanks stand before the range's end on that line (a
block's closing `)` or `END` at the start of its line) that line stays visible. The folded
header composes into one visual line (`compose_folded`: the header's text, then a placeholder
the element draws as the "⋯ n lines" inlay). UI-EDIT-07 step 2's byte model (the last line's
tail after the placeholder) is not needed by NOTES surface 15, which draws the header line and
the inlay only. Every range spans at least two lines and hides one (`MIN_FOLD_LINES`):
<!-- ## m4b-demofix-8 (F26, R-DF-9) -->PO ruling R-DF-9 (2026-11-30, demo F26) overrides NOTES
M3c-43's three lines, as in VS Code, so a two-line statement and the spec's two-line `--`
comment fold. At two lines a block whose closing `)` or `END` starts the second line hides
nothing and is no range.

**Through edits.** A folded range maps with its start biased after and its end before (text
typed at the start goes above the fold, whose header stays its header; text typed at the end
stays outside it, so Enter or a key before a block's visible closing `)` or `END` never joins
the fold: fix round 1); an edit inside it keeps it; one edit deleting all of it drops it. An edit that deletes the header drops it: the
range's first character (a block's `(`, a statement's first token) or the header line's break
(joining the first hidden line, deleting the header line). `prune` then drops a fold left on
fewer than two lines (R-DF-9) or hiding none. This replaces UI-EDIT-10 step 4's reconciliation after a reparse: the
fold goes at the edit, not at the next edit inside it, and needs no candidate list (the
language service's answer may be mapped from an older analysis and could not tell a fresh
"none" from a late one). **Undo does not restore a dropped fold:** the fold set is view state,
not text, and is not in the history.

**Cost per commit** (fix round 1). Each fold keeps its header and last line. `map` leaves the
folds before the change alone, shifts the ones after it, and maps those around it in one sorted
pass of the change's mapper; `prune` reads the text only for the folds the change reached (the
others shift by its line delta) and checks nesting with a stack; `reveal_selection` binary-
searches the sorted caret lines. With 3,000 folds a one-caret keystroke costs about 40 µs
(map, prune and reveal), a 1,000-caret keystroke about 3.5 ms, a 1,000-caret reveal about
0.1 ms (release). The height map is cached by version, fold generation, line count and row
height; one decoration request spans rows whose hidden gaps are under 64 KB, so Fold all asks
once per frame.

**The chunked height map.** `HeightMap::Chunked` keeps the hidden runs sorted and merged with a
prefix sum of hidden lines; `y_of`, `line_at_y` (through the visible row) and `row_of` are one
binary search over the runs (28 ns a pair at 50,000 lines and 1,000 folds, budget 5 µs).
Without a fold the editor builds the uniform map, so the M3a paths are unchanged. The element
walks visible lines only (`next_visible`), a row over a fold is its header, and decorations are
asked per run of rows between folds, never for hidden bytes. The scroll anchor a new fold hid
re-pins onto the fold's header (`ScrollAnchor::snap_visible`).

**A caret never hides.** Folding moves a range end on a hidden line to its header's end; a
selection end that lands on a hidden line (go to line, an error position, undo) opens the folds
hiding it unless the range holds the fold whole (select all keeps the folds); a vertical move
counts a fold as one row. Run at a caret on a folded statement's header resolves the statement
as before; the band and the gutter bar collapse onto the header's row.

**Marks in a fold.** A mark whose glyph line is hidden paints on the fold's header row; the
row shows the one that most needs the user (NOTES M3c-7): a cancel not answered > failed >
running > cancelling > queued > cancelled > skipped > done > stale. The app encodes "awaiting
an answer" as a running mark and "rolled back" through its label (NOTES ruling 31), so they
rank as those states until `ExecMarkState` grows the arms. A failure inside says where: "failed
inside the fold · line 9" with its SQLSTATE chip. Range bars collapse onto the header's row.

**Candidates** (`hacivat-sql-editor::folds`, worker side, once per analysis): statements from
their first token to their terminator, parenthesised groups (to before the `)`), `BEGIN … END`,
`CASE … END`, `IF … END IF` and `LOOP … END LOOP` (a `BEGIN` before `;` or
`TRANSACTION`/`WORK`/… is a transaction command; an `IF` is a block only once its `THEN` comes;
a `CASE` open at a `;` is closed only by `END CASE`), dollar-quoted bodies (their text lexed
again, so the PL/pgSQL blocks inside fold), block comments, runs of `--` comment lines (a blank
line ends one), and `-- region`/`-- endregion` pairs. Not yet: `INSERT … VALUES` rows and a
MySQL procedure's `BEGIN … END` under a client `DELIMITER` (M5 lexer work). The service maps the
latest analysis's ranges through the edits since with the fold's own mapping (`map_fold`); the
editor asks once per version and again when an analysis lands (`fold_gutter::on_analysis`).
Folding and unfolding are said in the editor's polite live region, and a folded header's text
run carries "n lines folded" as its description; the chevrons' AccessKit buttons and keyboard
focus are Task 34's. No default chord: the four commands are palette
rows (controller ruling 7).

## m3b-t35 — grid model

M3c Task 35 (HV-GRID-02 frozen, -05 multi-rect, -06): the view map the grid paints, keys and
hit-tests through; frozen columns; grow and shrink; edge autoscroll; auto-fit and per-type
widths.

**`ViewMap` (the API Task 36 sorts through).** The three variants of Task 1b stay; `Permuted`
and `Filtered` gain an `index: ViewIndex` field, the inverse (model row → view row) that makes
`model_to_view` O(1) (1M-row permutation: model→view→model under 50 ns, the perf line). Build
the maps with `ViewMap::permuted(order, tail_from, loaded)` and `ViewMap::filtered(rows,
source_loaded)`: they build the index (O(n), so Task 36 calls `permuted` on the background
executor with its sort and publishes the result with `GridView::set_view_map`). Match variants
with `..`. The index is a cache: it never decides `==` or `Hash`; it has no public
constructor (fix round 1), so the two builders are the only way to make one and no map builds
its index on the UI thread by accident; every hit is checked against the order, and a miss is
trusted only when the index was built from the same `Arc` (it keeps a `Weak` to it, so the
allocation cannot be reused), so an index moved into another map scans, never answers wrong. A
sparse filter (few kept rows of a huge source; a dense table only up to 16 entries per kept row
or 64 Ki) gets a sorted `(model, view)` table instead (O(log n)), and a filter keeps its kept
rows sorted for counts. `ViewMap` is `Send + Sync` (a compile-time check). Other helpers:
`ViewMap::with_loaded` (rows appended after a sort join its unsorted tail), `is_identity`,
`shows`, `count_shown` (how many of a model range it shows, without mapping).

**A late publish (T36 carry).** `set_view_map` has no generation guard: a sort that finishes
after a re-run would put the old order on the new rows. Task 36 checks the result's generation
before it calls `set_view_map` (or adds a checked variant).

**Selection under a map (digest 04 R15).** The focus, the anchor and the row set are model
rows; rectangles are view rows. `Selection::on_view_map_changed` (called by `set_view_map`)
clears the rectangles, keeps the focus and the row and column sets, and selects the focus cell
alone where the new map shows it when nothing else is left (a focus a filter hides selects
nothing and stays for the next key). Copy (`normalize_for_copy`) takes a row set as the view
rows that show it (rows a filter hides drop out); the copy region is in view rows, which Task
36's copy translates back. The counts never map rows (fix round 1, I5): `cell_count_in` counts
a row set with `count_shown` (a sort's is its length clipped to the loaded rows, a filter's a
binary search in its sorted kept rows) and builds view runs only when rectangles share the
selection with a row set; `size_in` gives the strip's `rows × cols` of one piece the same way.
The rectangles are counted by a sweep down the rows with a segment tree over the compressed
column edges, O(k log k) for k ranges (T37's 10,000 one-cell ranges count in well under a
millisecond). Every Shift-extend of rows under a sort or a filter takes the rows **as
shown**: `extend_rows_to_in` (the gutter, the row drag, Select row) and `extend_to` from a row
piece (Shift+arrow, Page, ⌘↓, Shift+click on a cell after a gutter click; fix round 1, I1) make
a whole-width rectangle of view rows (`cols: 0..u32::MAX`, which later extends keep whole),
because a model row range would select other rows than the user extended over; one row stays a
model row piece. An anchor the map hides makes the extend a click (M1).

**The grid and the map.** `GridView::set_view_map` stores the map (a sort's follows the loaded
rows), updates the selection and asks for a frame. **A re-run drops the map** (new rows have no
order); Task 36 publishes a new one. The frame paints view row `r` with the cells of
`view_to_model(r)`; the gutter numbers view rows; a filter's kept rows are all the grid
scrolls over; clicks, drags and keys turn view rows into model rows through the map; the
selection boxes of a row set under a map are the runs of view rows near the view that hold it.

**Frozen columns.** `ColumnLayout` keeps the count the user set (`frozen`) and the count the
frame shows (`frozen_shown`: at most those leaving `MIN_WIDTH` of the body to scroll,
`fit_frozen` per frame), so a narrow pane keeps scrolling columns and widening it brings the
frozen ones back. `left_x` keeps its meaning, but `ScrollState` gets a viewport of the body less
the frozen width and a content of `scroll_width()` (the columns after the frozen ones), so a
column scrolled into view comes out from under the frozen ones and a frozen column never
scrolls. The element paints the body and the header in two segments, each with the same layers
and its own (disjoint) clip: the frozen columns (unshifted, clipped to the frozen width), then
the scrolling ones (shifted by `left_x`, clipped right of it), with a 1 px `seam-strong` edge on
the last frozen column (NOTES M3c-21: no glyph). Nothing frozen is one segment, pixel for pixel
M3a's frame. Both segments share the fast-scroll budget, frozen cells first (the columns kept in
view are the last to fall back to skeleton bars), and the kept column buffer, so a frame of
cache hits still allocates nothing.
`grid.freeze` freezes up to the focus column and emits `FrozenChanged`; when that would leave
less than `MIN_WIDTH` to scroll it emits `FreezeRefused` and the app says why in a notice
(`hv-grid-freeze-refused`; fix round 1, M3). `grid.unfreeze` unfreezes; the host sets a count
with `GridView::set_frozen` (no event). A re-run with the same columns keeps the count.
`frozen_shown` is O(frozen) (nothing frozen: O(1)).

**Grow and shrink.** Cell → row segment → row → all, and back, at the focus. The row segment is
the focus row across the **pane** holding the focus: the frozen columns, or every column after
them (ruling 2 as the controller changed it in fix round 1: it never depends on the horizontal
scroll). It is skipped when it is the cell or the whole row, so with nothing frozen the ladder
is cell → row → all. The row step is a model row piece, so it follows the data through a
re-sort. Any other shape grows to everything and shrinks to the focus cell.

**Multi-rect.** ⌘/Ctrl-click and -drag add a range (M3a's pieces); the Excel copy rule and its
refusal are unchanged. `Selection::ranges` counts pieces; the app's strip says "Selection 2
ranges · 10 cells" (`hv-strip-ranges`) for more than one.

**Edge autoscroll while still (ledger 213).** While a cell or row drag rests past the body's
edge, a 16 ms timer on the GPUI executor (in the grid's window) does what a move to the resting
pointer would: scroll by the distance, capped at 40 rows (and, for a cell drag only, 120 px
sideways; a row drag in the gutter scrolls only up and down), then extend. It stops (fix round
1, I2, I3):
- when the pointer comes back inside, or the mouse button goes up;
- when the grid loses the focus (an `on_blur` hook, and a focus check on every tick) or the
  window is deactivated (`observe_window_activation`); the drag ends there, a resize reporting
  the width it reached;
- when a tick changes neither the scroll nor the selection (the result's end, or a side that
  cannot scroll). This bounds a lost mouse-up: the timer runs at most to the end of the loaded
  rows, then stops; a later move with the button still down starts it again.

A tick that changes nothing repaints nothing, and a tick allocates only when the selection
moves (it extends only when the cell under the pointer is not already the focus).

**Auto-size.** The initial size bounds a column's data width by its kind (`width_bounds`: flags
≤ 96 px, numbers ≤ 240, timestamps, UUIDs and binary ≤ 320, text and JSON ≤ 480; the header
still widens past them, up to 320). `grid.auto_fit` (selected whole columns, else the focus
column) and a double-click on a header's right edge queue an auto-fit: measured from the same
samples inside the same 240-cell frame budget, up to 2,000 px, outliers trimmed as M3a's
`fit_width` does; the width counts as the user's (even when it did not change, so a pending
initial size never overrides it) and a change is reported as `ColumnResized`. The fast-scroll
thresholds are unchanged.

**Keys (fix round 1, I4).** The datagrip preset binds Extend / Shrink selection in a grid,
`ctrl-w` / `ctrl-shift-w` [Grid] on Windows and Linux, as the Task 1b note deferred to Task 35:
with a grid innermost ctrl-w grows the selection instead of closing the tab (P-M3b-21);
elsewhere it still closes the tab. Ctrl-only letter chords: no AltGr collision on any CI layout.

**Resize.** The hovered header edge shows a 1 px `text-2` handle; while dragging, the guide is
dashed; the view draws the width tag under the header ("136 px · Drag to resize ·
double-click to fit", `hv-grid-width` + `hv-grid-resize-tip`) while hovering or dragging an
edge, on the side of the edge with room (right of an edge in the grid's left half, else left of
it), so it never hangs over a neighbouring pane (fix round 1, M4). Frozen headers carry the
tooltip `hv-grid-frozen-tip`. The labels are `GridLabels`'
`frozen_tip`, `resize_tip` and `width`.

## m3b-t36 — local sort

M3c Task 36 (HV-GRID-07, R-M3-70; NOTES surface 18, M3c-19, M3c-20): a result grid sorts its
fetched rows on this computer, by the column's database collation, off the UI thread; the copy
follows the order shown.

**Comparisons (`hacivat-values::valfmt::compare`).** `comparator_for(col, collation)` gives a
column's ascending order. Text compares by the database collation mapped to ICU4X
(`resolve_collation`: PostgreSQL ICU `tr-x-icu` / `und-u-ks-level2`, glibc `tr_TR.utf8`, MySQL
and MariaDB UCA `utf8mb4_tr_0900_ai_ci`, `utf8mb4_turkish_ci`, `…_uca1400_turkish_ai_ci`, SQL
Server `Turkish_CI_AS`; accent-insensitive → primary, case-insensitive → secondary, else
tertiary), by code point for a binary collation (`C`, `*_bin`, SQLite `BINARY`), and by code
point **as a fallback that the tooltip names** for anything else (`utf8mb4_general_ci`,
`NOCASE`, `default`, an unknown name, or no collation at all). The UI locale and the process
locale are never read. Exact decimals compare exactly (the 38-digit form by its words, longer
ones by their digits), never through a float; floats by IEEE order with NaN after +∞; temporal
values by instant; enums by declared label order; bytes and UUIDs by bytes; decode errors after
every value; NULLs where the engine puts them ascending (`nulls_at`: last on PostgreSQL and its
forks, Oracle, ClickHouse; first elsewhere). A descending key reverses the whole order, NULLs
included, as `ORDER BY … DESC` does. Ties are equal: the sort is stable.

**No column carries its collation today.** PostgreSQL's row description has none; MySQL's column
definition carries the *connection's* result character set (`character_set_results`), not the
column's collation. So `results::sort::collation_of` answers `None`, every text column sorts by
code point, and its tooltip says the collation is not known (`hv-grid-sort-tip-unknown`). The
mapping is ready for a catalog lookup through `OriginHint` (ruling request in the Task 36
report).

**The order (`hacivat-ui-grid::model::stable_order`).** A bottom-up stable merge sort of row
numbers under the job's comparator (runs of 32 by insertion), which looks at a cancellation flag
every 65,536 comparisons and before each merge pass; above 1,000,000 rows it splits the rows over
up to four scoped threads and merges the runs pairwise, left first. It knows no values.

**The job (`hacivat-app::results::sort`).** On a request the UI thread takes one snapshot and
builds each key's comparator; the background executor extracts each key column into one
`ValueRef` per row (borrowed from the snapshot), sorts, and builds `ViewMap::permuted(order,
rows, rows)` with its O(n) index. The UI thread only publishes: `GridView::set_view_map` and
`GridView::set_sort` (the header indicator and its tooltips). **Generation guard:** each grid's
request number is bumped by every request, Cancel and Clear sort; a finished job publishes only
when its number is current, the adapter is at the generation it sorted, and it is still the
running job. A newer request raises the older job's flag. A re-run drops the map and the
indicator (the grid does both at the new generation's first frame); sorting again is the
user's call. Rows that arrive during or after a sort join the unsorted tail
(`ViewMap::with_loaded`), and the grid draws a 1 px dashed `text-3` line above the tail's first
row (`GridView::tail_boundary`, derived from the map: `order.len()` while `loaded > tail_from`).

**The header.** A sorted column keeps room after its name (6 px gap) for a 12 px blue
`arrow-up` / `arrow-down` and, with two or more keys only, its level number in Fragment Mono 11
blue (a `Roles::sort_level` role); the name ellipsizes first. An end-aligned header puts the
indicator at its end. Its tooltip (`HeaderTip::sort`) adds the key's text: "Sort level 1,
ascending. Text compares by the column's collation, tr-x-icu." (`hv-grid-sort-tip`),
`hv-grid-sort-tip-cp` for a collation with no equivalent, `hv-grid-sort-tip-unknown` when none
is known, `hv-grid-sort-level` for a column that holds no text.

**The note row** (under the result toolbar, M3c-20): "Sorting N rows…" with Cancel once a job has
run 200 ms (the static amber marker); on a partial result (anything but `Complete` and
`Truncated(FollowingResultSets)`) "Sorted locally: the database might order differently. Only
the N fetched rows are sorted." with Clear sort; a tail on a partial result says both facts in
one row with Re-sort and Clear sort; a tail on a complete result "N new rows at the end (not
sorted)" with Re-sort.

**Copy follows the view (ledger 253 I5).** `CopyRegion::rows` are view rows. The tile passes
the grid's map to `copy::copy_region_in`, which reads each view row's model row, in view order;
a view row the map does not show is left out. `copy_region` / `tsv` are the identity's.

**Commands.** `grid.sort_asc` / `grid.sort_desc` sort by the focus column, `grid.clear_sort` goes
back (palette-only; Task 39's menus add "Add as sort level N" through
`GridView::request_sort`). A header click still selects the column, as in M3a.

**Fix round 1.**
- *Comparisons.* PostgreSQL 17's interval ±infinity sort around the finite intervals (I1). An
  integer against a float compares exactly (the float's floor as an integer, then its
  fraction), and an exact decimal against a float compares exactly through the float's exact
  decimal expansion, so a SQLite column of mixed integers and reals has a total order (m1; the
  earlier "no engine types a column that way" was wrong for SQLite). SQLite booleans are the
  integers 0 and 1. `timetz` ties order by the zone in seconds west, as `timetz_cmp`. MySQL's
  partial zero dates compare by their parts (`2020-00-15` between 2019 and `2020-01-00`).
- *Collation names.* `resolve_collation(engine, name)` reads only the engine's spellings (a
  PostgreSQL collation named like a MySQL one is not taken for MySQL's). SQL Server's `*_BIN`
  / `*_BIN2` compare UTF-16 code units. MariaDB's `nopad` names map like their PAD SPACE twins.
  PAD SPACE collations (MySQL's and MariaDB's except `_0900_`, `nopad` and `binary`; every SQL
  Server collation) ignore trailing spaces (`pads_trailing_spaces`); PostgreSQL and SQLite do
  not.
- *Jobs.* A job stops when its state goes: a newer sort, Cancel, Clear sort, a re-run (the tile
  drops the old run's state when it shows the grid at the new generation) and a closed tab or
  console (`prune`). The `Running` value raises the flag when it drops. A request is refused,
  claiming nothing, while the grid has not painted the adapter's current generation, and a
  job publishes only to a grid showing the generation it sorted. A worker thread's panic is
  re-raised (`stable_order`), never a cancel; the job catches it, keeps the order shown, and
  says so in a notice (`hv-grid-sort-failed`).
- *Memory.* Key extraction holds one `ValueRef` (32 B) per row and key: about 32 MB per key at
  one million rows, freed when the job ends. No budget check (accepted at review).
- *Copy.* Every copy entry point (`copy_region`, `tsv`, `estimated_bytes`) takes the `ViewMap`.

## m3b-t37 — grid find and go to row

- *What is searched.* The grid find runs Task 33's matcher (`console::find_bar::build_matcher`)
  over each visible column's **display string** (`valfmt::format_cell`, `Purpose::Cell`), the
  text the grid paints: grouped numbers, the display zone, the grapheme cap. NULL and a decode
  error never match. A value the store cut at its cell cap is searched up to the cut and the
  count says "may be incomplete". A match is a **cell**; every matching range in it is marked.
- *Off the UI thread.* The scan runs on the background executor in batches of 1,000 view rows
  from the focus row (to the end, then from the top), in slices of about 8 ms that each report
  to the bar; a generation number and a stop flag drop a stale scan. The UI thread merges a
  slice's hits (at most 100,000 kept; the count goes on) and moves the focus once. The rows with
  a match are concatenated, and the filter's maps built, on the background executor too.
- *Marks.* `GridView::set_highlights` takes a closure that answers each painted cell's
  `CellMarks` (byte ranges of its display text, the current one); layer 5 outlines each range's
  glyphs (`text-3`), the current one filled (`blue-tint-strong`, blue outline). A text shown
  with control chips is marked whole (its display bytes are not the value's).
- *One owner of the view map.* `results::find::show_base` composes the sort's order with the
  filter: the sort publishes its `Permuted` map there, Clear sort hands it `None`; with a filter
  on, the grid shows the filter in the sort's order (composed on the background executor), the
  filter in the source order after Clear sort, and the sort again once the filter is off.
  (Task 36 review m6.) The sort still sorts every fetched row, so turning the filter off needs
  no new sort.
- *Go to row.* `parse_goto` reads the format locale's digits and grouping (the separators are
  read from how the result's display writes a number) and a column by position, exact name,
  ASCII case-insensitive name, then a tolerant key (ASCII case, Turkish i, Latin accents).
  `GridView::go_to` takes **view** rows and focuses the cell (`focus_cell`, the public "focus
  this cell"); past the fetched rows of an open cursor the app fetches in steps of 100,000 rows
  (so Stop fetching can stop between them), asking first above a million rows to fetch.

## m3b-t40 — grid AccessKit subtree

- *Only while a screen reader is attached.* `element::a11y_rows::prepaint` (the Task 1b hook)
  returns at once while `Window::is_a11y_active` is false, and the view's render adds nothing;
  no node, name or announcement is built (R-M3-69, HV-GRID-16's "zero cost").
- *Shape.* The grid's node stays on the view's focused root (T30): role `Grid`, its label, the
  column count, and a row count that includes the header row (row 0; view row `v` is row
  `v + 1`); an open result counts its loaded rows and says "More rows are available", also
  under a filter (it ran over the fetched rows; fix round 1, m5). Its
  children are one zero-paint `Row` element per row (the header, then the view rows on screen
  ± 5), each at its row's place, whose cells are **synthetic leaves** (`ColumnHeader`/`Cell`)
  with their bounds, column index (place among the visible columns, frozen ones first), name,
  selected state and, on a header, the sort direction with the sort tooltip as description.
  The fork's synthetic children are leaves only, so rows must be elements; no fork patch.
- *Stable ids.* A row element is keyed by its model row under the grid's own element, a cell by
  its column under its row: ids follow `(grid, model row, column)` through scrolls, sorts and
  filters. Rows past the loaded ones are one "loading" row each, without cells.
- *Focus.* The focus cell is the grid node's **active descendant** (the AccessKit node
  property, written by the root's synthetic-children hook once the rows have declared their
  cells; AccessKit's consumer moves the platform focus to it). A find step and go to row move
  the focus through `focus_cell`, so the current match is the active descendant.
- *Names.* The cell's `GridFrame::a11y_cell` (the app: `Purpose::A11y`, controls spoken as one
  space, 1,000 graphemes, cached per data generation and display settings) capped at 1,000
  graphemes, never splitting one; NULL, a truncated value (with its whole size) and a
  placeholder have their own words (`hui-grid-a11y-*`).
- *Announcements* (fix round 1). A polite `Status` leaf of the grid's node, labelled and
  valued. Only what the focused cell's node does not say, once the selection has been still for
  200 ms (a held arrow key says one thing): a focus that settled in another row says "Row 3 of
  1,000"; a move within the row, or the same cell moved by a re-sort, says nothing (the active
  descendant is read); a selection of more than one cell says its size
  (`hui-grid-selection-summary`). A timer drops it after 3 s, and once a painted frame carried
  it, a render after a 250 ms pause in the grid's painting drops it: a grid shown again (a tab
  switch) never reads it twice. The find's count and the go-to dialog keep their own nodes; the
  grid never says a count of matches.
- *Actions.* Each data cell answers Focus (focus the grid and the cell), ScrollIntoView and
  ShowContextMenu (focus the cell, then the menu as Shift+F10); a canvas registers them once the
  leaves have their ids.
- *Tab leaves the grid from any cell* (R-M3-69; M3a left only from the last loaded cell). The
  arrows move between cells. `grid.next_cell` / `grid.prev_cell` keep their keys and leave the
  command palette (`commands::PALETTE_HIDDEN`): their titles no longer say what they do.
- *Cost.* The perf test (`node_build_under_1ms_per_frame`) times the hook's pure half for about
  1,200 cells: the nodes, the compare with the frame before, and the AccessKit nodes the
  elements write (0.15 ms). GPUI's half (the row elements' layout, the leaves' pushes, about
  3,600 action listeners per paint) runs only with a screen reader attached; Task 45 checks it.

## m3b-t38 — result views and the value viewer

- *The axis swap is a source.* A grid's columns, layout, selection and events all come from its
  source, so the Transposed view is a grid of its own over
  `hacivat_ui_grid::TransposedSource` (`element/transpose.rs`): the first column holds each
  shown table column's name, then one column per table row in the order the table shows them
  (the sort's and the filter's view map, read when the source is built), titled by its row
  number; one row per shown table column. `TransposedSource::table_cell` maps a cell back. The
  hook in `transpose.rs` keeps a transposed grid's name column frozen and shows no sort
  indicator (sorting by a row is not offered, alg/22). The table grid keeps its own selection,
  scroll, sort and frozen columns, and keeps taking its frames at no size while another view is
  shown, so its state (a re-run's rows, the map that follows them) is the one every view is
  built from. Transposed is disabled above 100,000 shown rows; find, Filter rows and go to row
  are the table's and are off while transposed.
- *The text view* is a Pretty ASCII table of the shown rows and columns in the raw channel
  (control characters escaped, NULL as `NULL`, columns capped at 255 characters), built on the
  background executor in batches (widths, then lines) with progress and Cancel; above 100,000
  rows it asks first. Lines are what copy copies.
- *Model cells.* The record inspector and the value viewer read the focused **model** cell, so a
  sort or a filter never changes which value they show; the inspector steps through the rows as
  shown.
- *The value viewer copies raw bytes.* It shows the raw channel; JSON Pretty only re-indents
  (key order and every token kept) and XML Pretty only breaks lines; Copy raw value copies the
  raw text whatever is shown. Its well wraps the text itself (one mono advance) and builds only
  its visible lines.
- *Re-run with a 64 MiB value limit* is `ResultsEvent::RerunWithLimit`: the run UI handles it as
  Re-run (the tab's unit, only while the editor still holds the text that ran, through Run's
  pipeline: parameters, classification of the bytes sent, the gate, the confirmations); only the
  run's `FetchPolicy::cell_cap` differs (`orchestrator::start_run_capped`).
- *The tooltip* (`valfmt::tooltip`, `Purpose::Tooltip`) is the raw channel under a quarter of the
  cell's grapheme cap (`TOOLTIP_FRACTION`), marked and chipped when cut.

## m4-t08 — tree widget

`hacivat_ui::tree` (plan-m4 Task 8): the explorer's virtualized tree, with no database
knowledge. Bodies from `m4-spike-tree` @ `2a31b8b` (R-M4-40) on Task 1b's seam; the spike's view
is split into `view/{mod,anchor,keyboard,pointer,element}.rs`.

- *Flat-vector model.* The expanded tree is one `Vec<FlatRow>` (32 bytes a row: key, depth,
  kind, position and set size; about 5 MB at 160,000 rows), built by an iterative DFS (no
  recursion limit; a 50,000-deep tree is tested) on a model generation change, and spliced on
  expand/collapse (`expand_at`/`collapse_at` cost the subtree, not the tree). A frame reads only
  the rows on screen ± `TREE_OVERSCAN_ROWS` (2). Measured (release, this Mac, 162,041 rows): the
  full flatten 1.8 ms (gate 50 ms), row build p95 0.37 ms, 0.36 ms with assistive technology
  (gate 2 ms). `index_of` stays linear (about 0.1 ms at 160,000 rows per key press); a key →
  index map would cost about 5 ms per rebuild.
- *Fibonacci key hasher.* `KeySet` (expansion, selection) hashes a `TreeKey`, already a stable
  128-bit hash, with one fold and multiply instead of SipHash: the expanded-set lookup is the
  flattening's hot loop. The high half is spread before the fold (keys whose halves are swapped
  or equal stay apart) and the product's high bits are folded into the low ones the table
  indexes by.
- *Anchoring by key.* Expansion is a set of keys owned by the view, so it survives generations,
  and a key that disappears and returns comes back expanded. On a generation change the first
  visible node keeps its screen position (relocated by key after the rebuild); expand/collapse
  above the viewport shifts the offset by the spliced rows; collapsing the subtree that holds the
  top row makes the collapsed node the top row.
- *Lazy children.* `NotLoaded` draws a chevron and emits `Expand(key)` once per expansion: also
  for a node restored expanded, a node revealed by an ancestor's expansion (collapsing an
  ancestor forgets the announcement of every expanded node it hides), and a node whose children
  the host drops back to `NotLoaded` while it is expanded, so a cancelled load never strands a
  node. `Loading`/`Failed` draw one child row with the model's label at `text-2` (`Failed` adds
  `CircleAlert` in the chevron column, never red; no motion); neither takes the cursor.
- *R-M4-49: group headers take the cursor, never the selection.* A group header that can expand
  (a kind group) is a cursor stop for ↑/↓/Home/End/Page keys, and ← / → / Enter / a click
  collapse or expand it; Enter never activates it; `SelectionChanged` never names it; type-ahead
  skips it. The cursor (`TreeView::cursor`) may therefore be a header while the selection
  (`TreeView::selection`) stays on the last row. **Ruling (fix round 1, C1):** row-scoped host
  commands (View DDL, Copy qualified name, Delete…, Open data) act on the selection only while
  the cursor is not a group header; with the cursor on a header they do nothing, except Refresh
  and Expand/Collapse all children, which act on the header. A header that cannot expand (the
  M2a environment labels, NOTES M4 surface 1) is a label the keys and the pointer pass over.
  **Ruling (accepted in review):** a header still asks for its menu (right click, Shift-F10, the
  menu key: `ContextMenu` with the header's key), because the mocks give kind groups a menu
  (NOTES M4 surface 5); the selection does not move, and the menu acts on the event's key.
- *R-M4-50: defaults the host sets.* The type-ahead fold defaults to `Locale { turkic: false }`
  (the access-key fold); the explorer sets `Fold::Tolerant` for Turkish users (Task 14, D-074).
  Neither fold calls a casing function: the tolerant fold is `I i İ ı` as one letter plus the
  access-key fold's table. The buffer resets after 1 s of the GPUI executor's clock. Single
  selection by default (M4's explorer); with single selection a collapse (by the user, or the
  host's `set_expanded`/`set_expanded_keys`) that hides the selected row clears the selection
  (`SelectionChanged(None)`). A row that leaves the model in a new generation stays selected by
  key (a refresh that drops and brings back a namespace keeps it), so "never a hidden row" holds
  after a collapse, not across generations. Whether a multi-select keeps hidden rows is left to
  the milestone that adds a bulk action (multi-select keeps them today).
- *Lag-free accessibility hand-off.* While `Window::is_a11y_active()`, the root declares `Tree`
  (named by `set_a11y_label`) and its synthetic children are one `TreeItem` per row on screen
  ± 5: level, expanded state, position and size in set, selected (never on a header), bounds,
  and a description joined from the status text, the host's `a11y_description` (the
  environment, read-only, the badge: the marks carry no words of their own), the row tooltip
  and the pill's tooltip; a loading row's description is its count, a failed row's its retry
  word. The element computes the items in its prepaint and hands
  them to the root's synthetic-children callback through a shared `Rc`; GPUI runs that callback
  after the children's prepaint, so the items describe the frame being drawn (no one-frame lag,
  unlike the grid's T40 subtree). Ids derive from `(key, row kind)`. The cursor item is the
  active descendant (a header too). Items that take the cursor answer Focus, Click (activate a
  row, toggle a header), Expand, Collapse (no-ops on a leaf), ScrollIntoView and
  ShowContextMenu. Inactive: no role, no item, no string.
- *The border-strip finding.* GPUI paints a border-only quad as four strips, so the selection's
  1 px blue left edge is a child fill, and the keyboard-focus ring is an absolutely placed
  overlay (no layout shift), drawn only after keyboard input.
- *Row order and give-way* (fix round 1, I2; NOTES M4 surface 1 and cross-cutting #5): chevron ·
  kind icon · name · type text · badge · flags · status · pill · spacer · meta mark + meta ·
  row action. The row is laid out by the `give_way` primitive over the shaped widths of its
  texts: the meta ellipsizes and then its mark leaves, the pill leaves whole, the badge
  collapses to its glyph (the text becomes the glyph's tooltip; a badge without a glyph leaves
  whole), the type text ellipsizes, and the name ellipsizes down to about **seven** characters
  (the mock's number, ruled over M2a's six) with its full text as the tooltip. The chevron, the
  icon, the flags, the status glyph and the row action never give way. Group headers draw no
  flags: their one glyph is the filter glyph (`filter_glyph`, NOTES M4 surface 5).
- *Seam fields (fix round 1, R-W1-1, additive).* `ChildState::Loading { label, running, count }`
  (the static amber run marker in the chevron column only while running; the label at 12 px
  `caption`, `text-2`; the count in mono), `ChildState::Failed { label, retry }` (the alert glyph
  and the label in `text` ink: **ruling**, the reviewed mock supersedes the plan's `text-2`
  because the user must read the error; a ghost retry button emits `TreeEvent::Retry(parent)`),
  and on `TreeRowData`: `meta_mark` (`Running`, `Ok`, `Glyph`), `type_text` (mono 11 px
  `text-2`), `strong` (`body_strong`), `pill` (16 px, outlined, `inlay`; blue when explicit;
  emits `TreeEvent::Pill(key, its bottom-left)`), `badge_glyph`, `tooltip`, `row_action`
  (drawn while the row is hovered or selected; emits `TreeEvent::RowAction`), `filter_glyph`
  and `a11y_description`. The pill and the buttons are pointer only and change neither the
  cursor nor the selection.
- *Events resolve rows by key* (fix round 1, I1). A frame's pointer listeners capture the row's
  key, not its index, and find its row when the event arrives: GPUI dispatches input to the
  last drawn frame's listeners, and a publish re-flattens before the next frame, so an index
  would name another node. A key that is gone does nothing.
- *The cursor never strands* (fix round 1, M3). When the cursor's row leaves the shown rows (a
  new generation, the host's expansion), the nearest row above it that is still shown takes it
  (a hidden row's nearest shown ancestor, a dropped row's neighbour; the rebuild remembers up to
  256 rows above), without touching the selection. PageUp/PageDown move a viewport less one
  *row* and snap to the nearest cursor stop between (M6).
- *Defensive flattening* (fix round 1, M5, M7). Each `FlatRow` carries its header, selectable
  and focusable bits, read from the model once per flatten (the generation contract re-flattens
  when they change), so key presses and type-ahead scan bits and ask the model only for the
  text they read. A node already on the walk's path is shown but not expanded again, and
  nothing is expanded past depth `u16::MAX`, so a host cycle cannot loop the UI thread. A
  chevron double click toggles once, like a header's.
- *Named exceptions.* `tests/tree_seam.rs` (T1b's) checks the seam against the widget
  (ratified by the controller in fix round 1); `hacivat-ui/src/lib.rs` line 38 (the module
  line's comment).
- *Keys.* The widget reads key-downs while focused and binds nothing; every chord with ⌘, Ctrl,
  Alt or fn is left to the host's keymap; nothing fires during an IME composition.

## m4-t14 — explorer tree

The M2a connection list became the database explorer tree in place (R-M4-18): `hacivat-app`'s
`explorer::adapter::ExplorerModel` implements Task 8's `TreeModel` over the profiles and one
`Option<Arc<CatalogSnapshot>>` per profile; `connections::explorer` hosts a `TreeView` of it.

- *Shape.* Roots: the M2a environment headers (labels, 23 px, no chevron, skipped by the keys;
  NOTES ruling 1) and the profile rows. PostgreSQL: databases (the profile's own first, others
  by collation; out of scope dim with "Add to scope", R-M4-14) → contributed nodes → schemas →
  kind groups → objects → child groups → leaves, and a collapsed Built-in group last when the
  catalog holds system schemas of that database. MySQL/MariaDB: schemas called "database"
  (`model-kind-schema-mysql`). SQLite: `main`, `temp`, attached; no Built-in (R-M4-6). The kind
  groups are one fixed order (`rows::DisplayGroup`); a kind without a group (an extension, a
  partition, an `Unknown` object with its raw server kind as type text) follows the groups.
- *Laziness.* `children` is computed the first time the tree asks (only expanded nodes are
  asked) and kept for the generation; the sorted members of a kind group (ICU4X collation of the
  UI language through `hacivat-values`' collator, byte order breaking ties; columns by ordinal)
  are kept across generations in `ExplorerCache` while their arena is the same `Arc`. The model
  never does I/O and reads the snapshot synchronously (spec §5.4 rule 2).
- *Keys.* `xxh3_128("hv-object\0" ‖ profile ‖ kind code ‖ raw kind ‖ (database ‖ server id) or
  (path ‖ overload signature))`, every part length-prefixed; groups, profiles, environments and
  Built-in hash their own domains. Namespace roots (databases, schemas) are keyed by path only,
  so a schema keeps its key when it is first loaded with an OID. A PostgreSQL rename keeps the
  key (the OID); a name-only engine's rename hint (`CatalogDelta::renamed`) moves the expansion
  (`adapter::set_catalog`).
- *Fail-closed.* No catalog or a generation-0 catalog shows the child row "Not loaded", never an
  empty database (T1c m-B5); a namespace known only by its load state shows that state; a
  relation of a `Names`-level namespace shows "Not loaded" under it, never zero columns.
- *Filter* (D-074). `FilterJob` matches profile names and hosts (M2a) and every loaded name with
  `hacivat-l10n`'s search key (Contains; Turkish-tolerant while the toggle in the field is on, its
  default on for a Turkish UI language or region). Matches reveal their ancestors (the explorer
  sets the tree's expansion to them and restores the previous one when the filter clears).
  More than 2,000 names run on the background executor, latest wins.
- *Profile commands.* The `Explorer` bindings (Enter, ⌘E, ⌘D, ⌘⇧C, ⌫, Shift-F10) run only while
  the tree's keyboard row is a profile root (`connections::explorer::is_visible`); elsewhere the
  chord passes through to the tree (carries-w2 T14). Any row selects its profile in
  `ConnectionsModel` (the sheet follows it). A context menu acts on the event's key: a profile
  root opens its connection menu; the other nodes' menus are Task 24's.
- *Seams for Task 24.* `adapter::set_catalog` / `catalog_of` (the snapshot each root shows) and
  `ExplorerContributor::child_node` (additive, default `None`: the rows of lazily listed
  contributed children). `connections::explorer::shown_rows` lists what the tree shows.
- *Named exceptions.* `tests/shots.rs` (the explorer surfaces' marker is the tree's row file);
  `tests/connections_explorer.rs`, `tests/connections_live_m2b.rs`, `tests/cross_surface_m2b.rs`
  (the M2a `explorer-row-*` selectors became the tree's; the filter toggle is a Tab stop);
  `tests/support/mod.rs` block `// ## m4-t14-explorer` (catalog builders: `hacivat-meta`'s
  `fixture` is behind `test-support`, which `hacivat-app`'s tests do not enable).
- *Fix round 1.*
  - *Ruling R-W2-12 (I1).* The tree's focus carries the `Explorer` key context only while its
    cursor is on a profile root, so the Explorer keymap rows act only there and every other row
    gets its keys. `ConnectionsModel::selected` follows the profile that owns the cursor row, so
    the sheet and the palette's and welcome page's connection commands (enabled wherever the
    cursor is) name the same profile; `is_visible` keeps its M2a meaning. The M4 rows bound in
    the `Explorer` context (F12, F5, ⌘←, ⌥⌘C, ⌥⌘F) follow the same rule: Task 24 decides
    their context when it fills them.
  - *Fail-closed filter (I2).* `FilterResult` counts what it could not search (`unsearched`:
    connections with no catalog or generation 0, databases with nothing read, state-only
    namespaces; `unloaded`: relations of a `Names` namespace). "No objects match" only when
    nothing matched and both are 0; with no match those rows stay in sight (the roots are never
    hidden), and "Searches loaded names only…" says why. With matches the filter narrows as
    M2a's did.
  - *Bounded apply, cancellable jobs (I3).* A filter reveals the ancestors of its first 200
    matches (`REVEAL_HITS`); the rest are kept, behind "n of total". Applying the 150,000-match
    `c0` result over 15,000 tables (15,225 rows) takes 2.9 ms at p95 on the UI thread, measured
    in `explorer_perf`. A job checks a cancel token every 1,024 names and stops when a newer
    query took over (1.2 ms vs a 100 ms whole run).
  - *Minor.* An active filter runs again when a profile is added or renamed, or the language
    changes, and not again on a rename hint's extra notification; the cache prunes with a
    `HashSet`; accessible descriptions join their words with ", " and dim rows say "out of
    scope"; key and index parts show their expressions; a foreign key's arrow is Fluent
    (`hv-explorer-fk-target`); Escape clears the filter field (on an empty field it is the
    shell's Escape and returns to the tree) and ↓ moves into the tree.
  - *Named exceptions (accepted).* The M2a profile-root debug selectors are replaced by the
    tree's own; `connections/explorer.rs` is a near-rewrite; `tests/m4_routing.rs`'s copy-chord
    test gets a profile so the list has a root for its cursor.
- *Fix round 2.*
  - *Ruling R-W2-12b (key contexts split).* The focused tree carries `ExplorerTree` on every
    row and adds `Explorer` after it while its cursor is on a profile root
    (`shell::hooks::add_focus_context` / `remove_focus_context`: one handle, several contexts,
    a named exception in `shell/hooks.rs`). `Explorer` keeps the connection rows (Enter,
    Shift-F10, Backspace/Delete, ⌘E, ⌘D, ⌘⇧C); `ExplorerTree` takes T1b's M4 rows (F12 View
    DDL, F5 Refresh, ⌘←/Ctrl+← Collapse all, ⌥⌘C/Shift+Alt+C Copy qualified name, ⌥⌘F the
    filter) in all three default keymaps, chords unchanged (named exception in Task 1b's rows),
    and the M4 explorer commands are registered in it. Each command decides whether it applies
    to the cursor's row (R-W1-5).
  - *Ruling R-W2-13 (I3 accepted).* A broad filter expands the ancestors of its first 200
    matches only; the others are kept behind their groups' "n of total" counts. The mock
    (surface 4) shows no "N more matches" hint, so none is drawn: a T32 item.

## m4-t24 — live explorer

- *Decision.* `explorer::live::CatalogHost` is a thin UI wrapper over `CatalogHub` (R-M4-31):
  per profile it keeps the hub's `ProfileCatalog`, what it last told the engine (scope, scope
  filters, level pills, the current database and schema) and the engine's progress, held
  deletions and the namespaces the user asked to refresh. Hub calls go through a
  `CatalogSource` trait (the hub in the app; an engine over Task 15's fakes in tests) and run
  on the `CoreRuntime`; the UI awaits `tokio::sync::oneshot`/`mpsc` only.
- *Coalesced notify (spec §5.4 rule 3).* Per open profile, forwarders on the runtime put the
  catalog's events, the engine's events and its progress into an inbox and wake the UI only
  when the inbox was clean. The UI drains it, reads `Catalog::current()` once and calls
  `set_catalog` only when the generation moved: one explorer update per batch. Progress is
  stored only when it differs (no repaint without a change).
- *App start (R-M4-15, PO-Q19).* The workspace calls `live::start` after `workspace.json` was
  restored. Cache files are looked for on the blocking pool; plaintext profiles with one open
  at once; an encrypted profile opens (the keyring call) only when its root is expanded in the
  restored workspace, else its root shows the key glyph and the first keyring call is the
  user's expansion (a user `Expand` event) or a connect.
- *Connect and disconnect.* The connections mirror (`connections::live::apply_state`, named
  lines) tells the host: Connected opens the catalog if needed (cache only, no server query)
  and sends `on_connect` once the cached namespaces were published **and the profile's root is
  expanded** (at once when it already is; else at its first expansion). Deviation D-1 from the
  plan's "on connect": reading the catalog of a subtree nobody looks at opened metadata
  connections on every connect of the M2/M3 tests and consumed their scripted driver answers
  (eight failures in four files); the condition is one line in `live::connect_engine`, to drop
  if the controller rules for "always on connect" (with those tests adapted); any non-connected state stops the engine through
  `CatalogHub::shutdown` (the cache stays, the explorer keeps the last snapshot and the
  offline strip "Showing cached metadata from {date}" names its newest `Loaded.at`). The
  current schema comes from the user's session (the focused console of the profile,
  `SessionSnapshot::schema`), never from the metadata connection.
- *Deltas.* Renames move expansion (Task 14); dropped and `out_of_scope` objects lose their
  expansion; an out-of-scope object is a removal, never a deletion notice. Engine events map to
  Fluent toasts (`hv-metadata-ns-dropped`, `intro-hint-level-lowered`,
  `model-cache-write-failed`); `DatabaseUnlisted` is kept per profile (log only).
- *Mass deletion (D-039, R-M4-22).* A `PendingConfirmation` for a namespace the user asked to
  refresh opens the confirmation (Remove from cache, Default; Keep cached, Primary and initial
  focus; Escape is Keep); any other one keeps the namespace's stale badge with the held count
  in its tooltip. `PendingWithdrawn` closes an open question.
- *Actions (mock 5).* Commands act on the cursor row; a right click moves the cursor first.
  Qualified names quote through `sql_ident::quote` (re-exported as `hacivat_meta::name::quote`,
  a one-line named exception: the app has no `sql-ident` dependency). Open data opens a console
  over `SELECT * FROM <qualified name>` and runs it with the editor's own Run once the console's
  session is idle and its SQL context read (`console::commands::open_with_text`). "Hide objects
  like this" appends `kind:-prefix*` to the namespace's view filter in the profile data file;
  the adapter hides those rows and marks the group header; the catalog is unchanged. The
  profile root keeps its M2a menu (its tests pin it); F5 refreshes a root.
- *Expanded state (PO-Q15).* `workspace.json` gains `explorer.expanded: { uuid: [hex] }`,
  written next to the layout; restored keys are applied only when present in the cached
  snapshot (walked from the root through restored keys), and their `Expand` events load
  nothing.
- *Pending until other branches merge.* The hub's SQLite readers (R-W3-10,
  `with_readers`) and the per-pass progress counts (R-W3-12) arrive with Tasks 18 and 17; the
  user's attached SQLite files are not copied onto the reader (no `attached_files` seam exists).
- *Fix round 1 (opus review).*
  - *I-1.* Opens and closes of one profile run one at a time in a lifecycle task that reads
    the latest wish at every step (`want_open`): an open answered after a close is closed
    by the same task, so no stale shutdown can stop a newer engine. `release_cache` sets
    `deleting`: nothing opens the store until `reopen`, which Save calls on every path
    after the release, with the profile as stored then (an "encrypt on" Save never
    recreates a plaintext cache).
  - *I-2, I-3.* Open data's queued run is of exactly the text it generated (it is dropped
    when the editor changed, the session broke or the tab closed). On a database-level
    engine `open_with_text` refuses, with a notice, a database other than the one the
    console's session uses (the user's session context, else the profile's database), and
    one it cannot tell.
  - *R-W3-10.* The hub builds SQLite's introspector with its per-schema readers
    (`hub::introspector_with_readers`, a named exception in Task 15's file).
  - *m-1.* Task 12's filter keeps an escaped trailing whitespace (`trim_item`, a named
    exception in `filter.rs`). The adapter compiles a view filter per item when the whole
    does not parse, so a bad item hides nothing and never undoes the others; "Hide objects
    like this" refuses, with a notice, an item that does not parse.

## m4-t25 — DDL view

- *Decision.* The DDL view tab (`ddl_view::view::DdlView`, design/m4-explorer surfaces 10
  and 11) shows exactly `hacivat_ddl::produce::create_script_with` for one object, the strip's
  options (`GenOptions` from `ProfileUserData::ddl_view`, remembered per profile through
  `explorer::userdata`) and the profile's current schema (the user's focused console's
  session; none qualifies every name). The text sits in a read-only `EditorView`
  (`EditorConfig::read_only`); nothing localizes or edits it. Copy puts the raw text (`\n`) on
  the clipboard; Open in console opens a console on the profile with the text inserted, not
  run (`console::open_with_text(…, run: false)`; a database-level engine passes the object's
  database, which it refuses with a notice when the console is on another).
- *The catalog seam.* `ddl_view::source::DdlCatalog` is what the view reads and asks: the
  snapshot (synchronously, as the explorer reads it) and `elevate`, `check_state`, `refresh`,
  `load_facet` as tickets awaited on a GPUI foreground task (spec §5.4 rule 2; the I/O runs on
  the `CoreRuntime`). The app's is `EngineCatalog` over the live host's `IntroHandle` (a
  profile whose catalog is not open answers at once with `NotImplemented`); tests and Task
  15b install their own with `set_catalog_provider` (plan Task 25: "a fake `IntroHandle`").
  At this base no source text and no facet value has a home in the model (`SourceRef` is a
  hash; `load_facet` is Task 15b's stub), so `EngineCatalog::sources` answers "not loaded":
  views, routines, triggers and server text show "couldn't read the definition", grants carry
  `ddl-grants-not-loaded` (F31).
- *Loading.* An object whose definition is the server's text (R-M4-24) is read at `Sources`
  first when its namespace holds less (one fragment, `elevate`); a definition still missing is
  asked for once as the `Sources` facet; the grants facet is asked for once while Grants is
  on. Each wait shows "Reading the definition of …".
- *Freshness (surface 11; round 1 on Task 22).* When a script is first shown, and after every
  Refresh or Reload (F5 in the text, `ddl_view.reload` in the `DdlViewCode` focus context), the
  view takes Task 22's per-key verdict through `IntroHandle::check_state_verdicts` (a named
  exception in Task 15's `engine/{mod,scheduler}.rs`: the state check's jobs report
  `Vec<(ObjectKey, Staleness)>` on a oneshot before any re-read; a failed or cancelled check
  drops the sender). `Current` → current; `Changed` → the engine re-reads it, and a script
  that differs from the shown one is "changed on the server" (Reload), an equal one current;
  gone from a loaded namespace → "no longer exists" (Close tab); `Unknown`, a `Dropped` the
  catalog does not confirm, or no verdict → "couldn't check". An `Unknown` never shows as
  current. A later catalog whose script differs marks the view changed (never an automatic
  reload); a namespace marked stale turns current into "couldn't check". Server text from the
  `Sources` facet is current only while that facet is `Loaded` and not stale in the snapshot
  (T19 review m6: `DdlSources::server_text` has no load state of its own).
- *Fix round (review I-1 to I-3, m-1 to m-8).* Freshness never carries over to a new text: a
  first text and every replacement (an option, the server toggle, a facet, Refresh, Reload)
  is checked again, with a "Checking whether … changed" caption until the verdict lands. A
  `Current` verdict (or `Changed` with a re-read) reads current only when the catalog still
  gives the shown text (else "changed": a publish landed during the check) and vouches for it:
  the namespace not stale and, for `Sources`-facet server text, that facet `Loaded` and not
  stale. The same rule demotes current on a newer catalog with the same text. A stale
  namespace now reads "couldn't check" even under a `Current` verdict (stricter than round 1).
  Comparisons regenerate with the schema the shown text was made with. Names on single-line
  chrome draw their control characters visibly (`ddl_view::visible_name`: `\n` → `␊`). Run is
  disabled in read-only editors (`console/commands.rs`, named exception). MySQL/MariaDB show no
  Owner option and their server text keeps `DEFINER=` verbatim.
- *Options per engine.* "Definitions provided by server" is hidden on PostgreSQL, shown on
  MySQL/MariaDB, and shown checked and fixed on SQLite (its tables always show
  `sqlite_schema.sql`, F10; Task 19 ignores the flag there, the T7 carry M8; ruling R-W4-12),
  with a tooltip saying why (`hv-ddl-view-server-fixed-tip`). Qualification
  and Constraints hide while the shown text is the server's (NOTES ruling 16). Grants: PG and
  MySQL/MariaDB; Owner: PostgreSQL only (fix round m-8).
- *Tabs.* The object table keeps a handle per open object and drops it when the view is
  released (the tab closed, T1b carry m3); an object with a server id renamed on the server
  keeps its handle and the tab title follows the new name. `ddl_view.copy` copies the active
  DDL view's text (palette only, R-W0-6). `explorer.view_ddl` (F12, the node menu) opens the
  cursor object's view, a column's table's. Provided toolbar actions
  (`ActionSurface::DdlViewToolbar`) are buttons in the toolbar.

## m4-t27 — metadata UI

- *Decision.* Refresh after DDL reaches the explorer through one `RefreshCoordinator` per open
  catalog (`explorer::refresh_prompt`), made when the live host opens a profile's catalog and
  dropped with its engine (named lines in `explorer/live.rs`: `opened`, the lifecycle task's
  close step, `teardown`). What a closed coordinator owed for want of a connection is kept and
  run by the next one once the profile is connected again; `reconnected()` is called on every
  `Connected` of an open catalog, also when the engine survived a reconnect (T21 m6).
- *Runs.* The orchestrator hands the classifier's reports of each unit and the coordinator's
  inbox to `ExecService::run_with_refresh` (named lines in `exec_ui/orchestrator.rs`, a named
  exception in `hacivat-exec` `service.rs`, ADR 0006 `m4-t27`), which installs
  `CatalogRefreshSink::for_run` in the run's auditor chain: DDL run in any console reaches the
  explorer without the UI waiting on anything. The toolbar's Commit and Roll back (and every
  prompt that ends a transaction through `exec_ui::tx::end_tx`) tell the coordinator
  (`tx_ended`; a commit whose answer was lost is `Unknown`, refresh more); a session no console
  holds any more is `session_closed`.
- *What the user sees* (mock 9). Ask: a wide sticky toast (Refresh, Always refresh — which
  sets the preference through `update_settings` — and Not now); it never takes the focus, so a
  run is never blocked (NOTES ruling 9). A newer question replaces the older toast (the
  coordinator folded its targets). Escape or its ✕ answers Not now (NOTES §9; fix round m-1,
  through a new `Toast::on_dismiss`, a named exception in `hacivat-ui` `toast.rs`): the
  namespaces stay "out of date" and the targets go. Never: nothing refreshes; the engine publishes the namespaces stale ("out of date",
  T14's badge) until a refresh. `CoordEvent::Stale { scope: true }`: the stale schema list is
  badged "out of date" on its database row (the root where schemas are top level) until it is
  read again. Inside a transaction: the namespace row carries the 7 px amber stamp
  (`MetaMark::Running`) with "{count} changes … wait for COMMIT" in its tooltip, and the
  console's output logs `hv-metadata-log-pending`; the counts are read again on the core
  runtime after each run and each transaction end (the coordinator's inbox drained first).
- *Counts* (ruling R-W5-10, fix round I-2). The Ask, the stamp and the output count changed
  objects, the same way (`refresh_prompt::summarize` over the coordinator's targets; the Ask's
  through `RefreshCoordinator::asked`, a one-function named exception in T21's
  `refresh_coord.rs`): one `CREATE TABLE` is one object; the planner's name-list and scope
  targets count nothing; a namespace or database target (dynamic SQL, a widened plan, an opaque
  run) makes its schema "whole", and the copy names the schema with no count
  (`hv-metadata-refresh-ask-schema`, `hv-metadata-after-commit-tip-schema`,
  `hv-metadata-log-pending-schema`; several whole schemas are named by their database).
- *Across a catalog reopen* (fix round I-1). Closing a catalog carries what each session with
  an open user transaction waits to commit (`RefreshCoordinator::pending`) to the next
  coordinator (`submit` as pending), so a Clear cache or a profile Save mid-transaction never
  loses it: after COMMIT it is refreshed or marked stale. `tx_ended` goes through the inbox,
  after the run's own messages (m-2). A COMMIT the server refuses and that leaves the session
  idle ends as `Unknown`: refreshed (Always) or marked stale (Ask, Never), never left waiting
  (m-5).
  Dynamic SQL (`EXECUTE`, `DO`, `CALL` with an opaque catalog effect) under Always and outside a
  transaction: "Refreshing all of {schema}" and why.
- *R-W4-8.* A deletion held for a namespace badges it "out of date" with the held count
  whatever its load state; a `Partial` namespace (no stale bit) keeps the held count until the
  engine withdraws it.
- *Stale objects* (mock 11). A state check that found an object changed and could not read it
  again, or gone while the catalog still holds it (the DDL view's check, one named line in
  `ddl_view/view.rs`), marks the object's explorer row with the DDL view's sentence as its
  tooltip and accessible description, for the namespace generation the check saw: a later
  publish of the namespace (a refresh, a pass) or a check that finds it current clears it
  (`explorer::stale`).
- *T25 m-9.* The DDL view's Reload of an object whose namespace is stale reads the namespace
  (a pass publishes it current); otherwise the object alone. A decided verdict then shows the
  text as current.
- *Settings › Metadata* (mock 13): refresh after DDL (Segmented), the background check (a
  150 px Select: Automatic, Off, 5, 10, 30 min), the cache per connection and in all (a whole
  number and MB/GB, saved in MiB, set to the nearest bound outside 1 MiB–1 TiB) and "Clear
  cached metadata…" for the active console's connection with its size on this computer (read on
  the blocking pool). Every write goes through `shell::update_settings`. The background check
  and the cache caps reach the hub at once (`CatalogHub::set_metadata`, ruling R-W5-11, a
  fenced named exception in T15's `hub.rs`, through `CatalogSource::set_metadata`): every
  catalog made from then on (the next connect) uses them; a catalog open now keeps what it was
  made with (`CatalogHub::made_with`). `metadata.clear_cache` (the explorer) and the settings button ask first (Cancel
  focused); Clear closes the store (`live::release_cache`), deletes the profile's cache files on
  the blocking pool, shows no cached tree and reopens the catalog when connected (a full read).
- *Carries done.* `SettingsPage::show_section` is the navigation's handler and the shots'
  fixture (m3c.md §8.1, P-M4-18). The view filter's per-item fallback and "Hide objects like
  this" split items as the grammar does (`filter::split_items`, T24 nit). A queued Open-data
  run is dropped when the connect it waited for ends without a connection (T24 nit). The
  "Introspect live" choice is kept per profile (`ProfileUserData::live_system`, sorted; T26
  carry); handing it to the overlays waits for T26's merge.
- *Write-back rule* (ruling R-W5-12, carries-w1 m10). `ProfileUserData` keeps every key of its
  `[metadata]` table this build does not know (`#[serde(flatten)] extra`, `ExtraValue`) and
  writes it back unchanged, so an older or a newer build never drops another's data (the nested
  `ddl_view` table too, ruling R-W5-13). `connections.toml` and
  `settings.toml` already keep unknown keys (`toml_edit`).
- *Final round.* The T15b hook: `EngineCatalog::sources` reads texts and facet values from
  the catalog snapshot (`source_text`, `server_text`, `grants_facet`); a stale facet vouches for
  nothing. "Introspect live" reaches the overlays: the live host forwards the profile's user
  data (`IntroHandle::set_user_data` → `CatalogChange::SetUserData`, fenced named exceptions in
  T15's `engine/{mod,scheduler}.rs`; `Overlays::with_user_data` also takes `live_system`, a
  named exception in T26's `overlay.rs`). Ruling R-W5-13: the nested `ddl_view` table keeps its
  unknown keys too (`ProfileUserData` serializes through a private `Repr`).
- *Minors* (fix round). The stale-object and stale-schema-list tooltips are joined with the
  row's own tip (the invisible-character and broken-reference trust tips, "N of M schemas";
  m-4). The schema-list badge clears only after a stale list was seen (m-3). Stale-object marks
  of a republished namespace are pruned (m-8); a held deletion on a `Partial` namespace keeps
  "partial" in the accessible words (m-8); the cache-size note is read again whenever the
  section shows (m-8). A queued Open-data run is also dropped when the profile fails after it
  was queued, even if the attempt was never seen under way (m-7).

## m4b-t11 — reload and T2

`hacivat-ui-editor` (plan-m4b Task 11; R-M4b-16, R-M4b-20, R-M4b-38): reload from disk, the T2
read-only preview and the 20–100 MB paste confirmation. `hacivat-text` gains
`EditorModel::clear_history`.

- *Reload is one change from the common prefix and suffix.* `EditorView::replace_from_disk`
  replaces the bytes between the longest common prefix and suffix of the editor's text and the
  disk text (`disk_edit`), as one `Origin::Program` transaction outside the history, then
  clears the undo and redo groups (UI-EDIT-04 step 9). Carets, selections, fold ranges and run
  marks map through that change exactly as through an edit: a line added above the caret
  moves it down at its column; a mark whose statement the change touches goes stale (the M3
  rule). Neither end of the change falls inside a UTF-8 sequence or between a CR and its LF, in
  either text. The same text again is no change at all: no version, the history kept (a
  `touch` on disk takes nothing away). *Limit:* the change covers everything between the first
  and the last differing byte, so edits near both ends of a file make one large change and a
  caret or selection inside it lands at its end. A line diff would keep more carets, at the
  cost of more than one change and an O(n·d) diff; R-M4b-16 rules one change.
- *The diff is the background executor's.* The UI thread clones the rope (O(1)), copies the
  disk text into an `Arc<str>`, and later applies the one change; the prefix and suffix scan
  (256-byte slice compares, then bytes), the new bytes' slice and the longest line run on the
  background executor. Measured (release, this Mac, a 2 MB script with one line changed in its
  middle, 20 rounds): the UI share is 0.35–0.6 ms (call ≈ 60 µs, apply and fan-out ≈ 300 µs),
  under the 1 ms gate (`reload_ui_share_under_1ms_on_2mb`, `HACIVAT_PERF=1`). The answer
  applies only to the version it was computed for. An edit that lands first makes the tab
  dirty, and a dirty tab never reloads (R-M4b-16): nothing is replaced, and the host hears
  `Reloaded { version: None }` and shows its "Changed on disk" bar. A newer reload cancels an
  older one still running.
- *Composition: held, never refused (R-M4b-38).* While an IME composition is open, or held app
  edits still wait, the reload is held (`ime::AppEdit::ReplaceFromDisk`, beside `set_text`) and
  starts when the composition ends, against the text the composition left. Held reloads
  coalesce to the newest disk text; a held `set_text` drops them. A diff that comes back while
  a composition opened meanwhile is held the same way. `Ok(())` means accepted, so the host
  never retries, and a reload held into a tab that became a preview is reported with
  `Reloaded { version: None }`.
- *The host's clean version.* The editor has no notion of "dirty". It emits `Changed` from the
  commit and then `EditorEvent::Reloaded { version }`, the version at which the text is the
  disk text, which the script tab (Task 14) takes as its new clean version. The editor
  notifies itself through the commit's fan-out, so the cached embedding (`a11y::embed`) draws
  the new text on the next frame with no other event.
- *Refusals.* A T2 preview is reopened by the host, never replaced (`ReloadRefused::
  PreviewTier`). **Ruling (implementer, fail closed): a disk text past T1's 20 MB is refused**
  (`ReloadRefused::TooLarge { bytes }`). The plan names `PreviewTier` as the only refusal; the
  extra one keeps R-M3-49 ("nothing above 20 MB enters the editor") true on this path too, since
  the host opens such a file as a preview anyway. The stub's `NotImplemented` is gone.
- *T2 preview.* `EditorView::set_preview(PreviewSpec { shown_bytes, total_bytes })` makes the
  editor `Tier::Preview` for good: `large_file::update` never moves it, `set_config` cannot make
  it editable (`read_only` stays set), the banner reads the surface 9 copy ("Read-only preview:
  this file is 148.0 MB." / "The editor shows its first 2.5 MB. Run as script sends the whole
  file.") with its own ids (`editor-t2-*`; the T1 ids and their shots are unchanged), the same
  text is the accessible description, the status reports the tier, and `FindStatus::
  preview_only` lets the host's find bar say that it searches the shown part only. The host
  hears `TierChanged(Preview)`; a pending paste question and a running reload are dropped.
  `large_file::preview_cut(text, max)` gives the cut (UI-EDIT-23 step 1): after the last line
  break at or before 2.5 MB (`TierLimits::preview_bytes`), never between a CR and its LF; with
  none, the last character boundary, scanning back from the limit only.
- *The paste confirmation is the host's question, and off by default.* With
  `EditorConfig::confirm_large_paste`, a paste that makes the document 20–100 MB
  (`TierLimits::paste_max_bytes`) is held as the one pending paste and the host hears
  `PasteNeedsConfirm { bytes, total }`; past 100 MB it is refused (the toast names 100 MB).
  `clipboard::paste_confirm_dialog` is the dialog (420 px, "Paste 42.6 MB?", "Paste as preview"
  Default, Cancel Primary: the initial focus and Escape's answer; `paste_answer` maps a press,
  anything unknown to Cancel). The host answers with `confirm_paste`: Cancel drops it;
  `AsPreview` builds the whole document as the paste would make it on the background executor
  and hands it to the host (`PasteAsPreview { text }`, whose `Debug` gives the size only) while
  the editor's own text stays; `Paste` pastes it, editable in reduced mode (the plan's third
  answer, which the surface 9 dialog does not offer). The size is checked again at the answer,
  and a confirmed paste held for a composition keeps its confirmation. **Ruling (implementer):
  the flag is off by default** so that, until a host shows the dialog (Task 18 wires it for
  consoles and script tabs), M3's refusal past 20 MB stays and no paste waits for an answer that
  never comes (no silent weakening). *Open for Task 18:* where a pasted preview's whole text
  lives (Run as script streams a file; a console has none) and what a console's autosave does
  with it.
- *Fix round 1 (review: C1, I1–I3, m1–m9; controller rulings R-T11-1, R-T11-2).* These points
  supersede the paragraphs above where they differ.
  - **R-T11-1 (amends R-M4b-38): the editor itself never overwrites unsaved text.** The call is
    `replace_from_disk(text, clean_version, cx)`. It is refused with `ReloadRefused::Edited {
    version }` when the text is not at the host's clean version: typed text, or a composition's
    marked text, which is buffer text. The plan's composition test asserted the opposite
    ("that text is gone"); it is overturned. A composition's text survives, and the host
    shows its "Changed on disk" bar.
  - **C1: the version is checked first at the landing.** If a composition opened while the
    diff ran, or anything else changed the text, the reload is dropped with `Reloaded {
    version: None }`. A held reload carries its clean version
    (`AppEdit::ReplaceFromDisk { text, version }`), and the flush drops it when the text
    moved meanwhile: a composition's commit, or a held paste applied before it. It is held
    only while a composition or held edits wait at the clean version, and it is applied only
    when they end without changing the text (`end_composition` keeps the marked text).
  - **I2: the UI share does not grow with the change.** The new text is built on the
    background executor: the rope clone with the change applied. The landing swaps it in
    through `EditorModel::dispatch_prebuilt` / `ImeCore::dispatch_prebuilt`, which is
    O(sections); a change the checks or filters rewrite falls back to applying in place. The
    fan-out skips `longest_touched`, because the background pass measured the longest line.
    The history is cleared before the commit (m4). `EditorView::ui_work()` counts rope bytes
    edited in place and lines measured on the UI thread. An always-on test,
    `the_landing_never_edits_or_scans_the_change`, checks that both counts stay at 0 for a
    2 MB reload changed in the middle and at both ends. The wall-clock gate stays
    `#[ignore = "perf"]`, now with the both-ends case, and prints a SKIP fact without
    `HACIVAT_PERF` (m3). `replace_from_disk` takes `impl Into<Arc<str>>`, so a host that
    hands it an `Arc` does not copy the text on the UI thread.
  - **R-T11-2: nothing editable above 20 MB enters the editor** (R-M3-49).
    - For 20–100 MB the answers are Cancel and "Paste as preview".
    - `PasteAnswer::Paste` pastes only if the document would now be within 20 MB, because it
      shrank meanwhile; otherwise it is refused, and the toast names 20 MB. The `confirmed`
      escape is gone.
    - The size guard measures before building anything: the line count is taken off the UI
      thread when the paste is prepared, and `measure` works in O(carets). A paste that asks
      splits no lines on the UI thread (a test counts the splits).
    - "Paste as preview" builds its pieces and the document on the background executor, and
      emits only if the editor still takes pastes (m7).
  - **m1:** `set_text` leaves a preview alone. `reload_preview(text, spec)` is the host's way
    to replace a preview's text, refused past `preview_bytes`.
  - **m5:** a caret or selection end inside the one change keeps its offset, clamped into the
    new bytes and snapped onto a character, instead of jumping to the change's end.
  - **m6:** `set_preview` discards an open composition (an empty mark) instead of committing
    it into the file's text.
  - **m2:** the sizes stay with the app's formatter. They follow the format locale, which
    follows the region (L15(d)); a tr-TR test expects "42,6 MB". The mock's `nf()` is noted in
    NOTES §9 as a mock error.
  - **m8:** the paste question's shot is staged over a console with a script.
- *Fix round 2 (re-review I-fr1-1, m-fr1-1, m-fr1-2).*
  - `reload_preview(text, spec)` refuses with `ReloadRefused::NotPreview` unless the editor is
    already a preview. It can therefore never overwrite an editable editor's unsaved edits
    (R-T11-1).
  - This matches how T14 calls it: a previewed file changes on disk, and the host reads its
    first part again. A file that grows past 20 MB opens as a new preview tab instead.
  - It is never held. An open composition is discarded first, and the text is replaced at
    once (`EditorView::replace_all`, `set_text`'s body without the hold), so `Ok` means the
    new text is shown.
  - `dispatch_prebuilt` checks the prebuilt text's content hash in debug builds. Its doc says
    the caller builds it from this exact version.
  - `ui_work` is documented as a proxy, not a time.

## m4b-t17 — host line marks (the secret glyphs)

- **What.** `EditorView::set_line_marks(version, Vec<LineMark>)` gives the editor glyphs for
  lines of the text (`line_marks.rs`, named items). A `LineMark` is a byte range at a version,
  an icon, a label (the glyph's accessible name and the tooltip's first line) and the tooltip's
  other lines. The app's script tabs use it for secret-like literals (HV-SCRIPT-10, design
  `m4b-scripts` surface 8); the editor knows nothing of secrets and holds no value, only ranges
  and the host's texts.
- **Why not a `DecorationSource`.** The plan named one, but a decoration source answers text
  ranges for the visible bytes (marks, line classes, widgets) and the element paints none of
  them in the gutter. A glyph with a tooltip in the gutter needed an element there anyway, so the
  host gives it to the editor directly; the scan itself stays the host's, off the UI thread.
- **Anchors.** `set` rebases each range from its version through the change log (one too old or
  deleted is dropped; the host sends fresh marks after its next scan). Each committed edit maps
  the ranges as container ranges (`on_commit`, next to the execution marks'), so a glyph follows
  its line while the host's debounced scan catches up.
- **Slot.** The glyph sits in the mark slot (x = 8, 12 px) of the row its range starts on (a
  hidden line: its fold's header row), `key-round` in `text_2`. An execution mark's glyph keeps
  its slot: the line mark is not drawn on that row. A row with a line mark shows no gutter ▶
  (`gutter::prepaint_buttons`), so the glyph's tooltip stays reachable under the pointer; Run
  (⌘↵) is unchanged. Residual: after a Run, a succeeded or failed glyph hides the key on its row
  (the save warning still lists the line).
- **Tooltip.** Its own small view (280 px): the icon and each label once, then the other lines as
  wrapping `text_2` paragraphs (the Raised Ink Rule). It does not use the shared `Tip`, whose
  single label cannot wrap (T13 fr1 n8).

### m4b-t17 fix round 1 (review I1, ruling R-T17-2; m3)

- **The ▶ is never lost to a line mark.** This supersedes "a row with a line mark shows no gutter ▶" above.
  - As M3c does for a finished execution mark, a shown ▶ takes the mark slot. "Shown" means hover, a focused column, or the column in "Tab moves focus" mode while it shows. The key shows otherwise.
  - The ▶ carries the row's labels: its tooltip lists them under "Run this statement", and its accessible name becomes "Run the statement at line N · <label>".
  - ↑/↓ along the column visit marked rows.
  - A focused ▶ stays focused and drawn when a scan marks its row.
- `EditorView::line_mark_rows()` returns the rows the last frame drew a key on, beside `gutter_play_rows()`.
- The key's accessible description is the rest of its tooltip (the host's hint), so the hint is not mouse-only.

## m4b-t21 — the host-drawn T2 banner, and the ▶ over a key

Task 21 (shots, cross-surface flows) and its fix round 1 (review I3, m6, m7).

- **Why.** NOTES surface 9 puts the Run-as-script strip under the T2 banner. The banner is drawn inside the editor's column, and the strip is the console host's row. Drawing the strip inside the cached editor would make its Stop a descendant of the editor's own focus node: the code area's stop would come first, against "toolbar → Stop → code" (R-T33-1).
- **The seam.** All three are named items, re-exported by the crate root (m6):
  - `pub type HostBanner = Rc<dyn Fn(&App) -> bool>`;
  - `EditorView::set_host_banner(Option<HostBanner>, cx)`;
  - `EditorView::banner_element(&self, window, cx) -> Option<AnyElement>`.

  While the hook answers `true`, the editor's column holds no banner (`banner_in_column`), and the host draws `banner_element()` where it wants it. Without a hook, every host keeps its old path.
- **The host's contract.**
  - It notifies the editor whenever its answer changes. The editor is a cached view, and nothing else redraws it. The app's console notifies at every place a strip comes or goes (`run_as_script::strip_changed`).
  - It draws the banner exactly once. While a strip shows, the console host draws it above the strip.
- **Condensed form (fix round 1, m1).**
  - `banner_element()` returns the banner's narrow form, measured at the editor's last width: no icon, and a body in a scroll viewport that gives up its height first, while the well keeps its title.
  - The host stacks the notices, the banner, the strip and the find bar above the code. At 960 × 600 the code would otherwise get no line at all.
  - The console keeps its code area at least two lines tall while a strip shows. The strip never shrinks.
  - Fix round 2 (m-a): the minimum counts the code's top inset (`EditorView::code_height`), and the notices above the strip scroll when the tile is short (a scroll viewport that gives up its height first), so the two lines lie inside the tile, not past its edge.
- **Narrow form while the host draws (fix round 1, m7).** The frame that crosses the narrow line still asks for one more render (`banner_narrow_seen`), wherever the banner is drawn. A host that draws it from the editor's last width shows the right form on that render; no frame shows the old form.
- **The ▶ over a line mark: its tooltip carries the hint.** `line_marks::on_line` returns `Covered { icon, labels, detail }`. `RunTip` lists the labels under "Run this statement", then the first mark's `detail` lines as wrapping `text_2` paragraphs. This amends the m4b-t17 fix-round-1 bullet "its tooltip lists them under 'Run this statement'": the key's hint ("Saving asks first… allow-secret") is no longer reachable only by the key's own tooltip (T17 re-review n1).

## inputnav-1 — the single-line field's keys, and its whole focus ring

PO demo findings F1 (a `TextInput` had only ←/→, ⌫, ⌘A/C/X/V, ↩ and ⎋) and F2 (a focused field's ring lost its left and right sides).

- **Keys through the keymap, resolved by the field.** The field's keys are keymap rows in a new context, `TextInput` (`input.*` commands, 22 of them), in all three default keymaps. The focused `TextInput` resolves each key down against `hacivat_ui::input::keys::InputKeymap` in that context and runs the command itself. The app keeps `InputKeymap` equal to its active keymap (preset, layout and user file), so a user remaps a field key like any other. Without it, a field uses the host's default keymap.
  - The workspace dispatcher sees every key first, with the workspace's context stack, which never holds `TextInput`. An outer context's chord therefore wins over a field's. `keymap_collisions.rs` (`text_field_chords_are_never_taken_by_a_live_outer_context`) keeps every `TextInput` chord out of every context that stays live while a field has the focus. Only `Editor`, `Grid`, `Explorer` and `ExplorerTree` may share them: they resolve while their own view has the focus, and their commands stand down where a find field carries their context.
  - The app registers the `input.*` ids, so the keymap rows name known commands and a keymap view can title them (`hv-cmd-input-*`). They are never enabled: the palette and the menus never list them, and the dispatcher never runs them.
  - No GPUI key bindings: `menus::rebuild` still owns those.
- **The sets.**
  - macOS: grapheme ←/→ (and Control-B/F); ⇧ to extend; ⌥ by word, ⌥⇧ to select; ⌘←/→, ↑/↓, Home/End and Control-A/E to the start and end, each with ⇧ to select; ⌫, Control-H and ⇧⌫ back; Delete and Control-D forward; ⌥⌫/⌥Delete by word; ⌘⌫ to the start; Control-K to the end; ⌘A/C/X/V.
  - Windows and Linux: ←/→ and ⇧; Ctrl by word and Ctrl+⇧; Home/End and ⇧; Ctrl+⌫ and Ctrl+Delete by word; Delete; Ctrl+A/C/X/V. ↑/↓ are not bound there: they stay with the field's parents.
  - With a selection, ←/→ collapse it to its start or end, and a word move starts from the edge it moves towards.
- **Words.** A word move goes over white space and punctuation, then stops at the end (or start) of the next Unicode word (UAX #29 segments from `unicode-segmentation`; a segment is a word when it holds anything but white space, punctuation or controls, so an emoji is a word). Boundaries never split a grapheme cluster: Turkish `İ`, `i̇`, ZWJ sequences, flags and skin tones stay whole. As UAX #29 says, `.` and `'` between letters join them (`İstanbul'da`, `müşteri.ad`, `3.14` are one word each).
- **Selection direction.** `ImeState` keeps the selection's head: a ⇧ move or a drag moves the head and keeps the anchor. The platform is told the direction (`UTF16Selection::reversed`) and the new selection after every move (`notify_text_selection_changed`). The caret that scrolls into view is the head.
- **Masked, read-only, IME.** A masked field treats its whole value as one word for word moves, selections and deletes, as macOS secure fields do, so word structure is never revealed. Its copy and cut stay refused, and a double click selects it all. A read-only field moves and selects but never edits; copy works. While composing, every key stays with the IME.
- **Mouse.** A press places the caret at the nearest grapheme edge (a hit inside a cluster lands on its edge). ⇧ extends; a drag extends from the press and follows the pointer outside the field until the button comes up (window-level mouse listeners while dragging). A double click selects the word segment (or the run of space or punctuation) under the pointer, and a triple click selects all.
- **Fields that filter a list.** A palette or Go to script field took ↑/↓ for its list by bubbling. On macOS the field now takes ↑/↓ itself, so those lists take them in the capture phase (`Palette`, `GotoView`), as the history dialog and the explorer filter already did.
- **F2: the ring.** `focus_outline` draws the ring as hard drop shadows reaching `FOCUS_RING_EXTENT_PX` (2 px) outside the element. GPUI clips both axes of any container that scrolls or hides overflow on one axis (`Style::overflow_mask`). So a scroll body whose full-width field touches its sides cut the ring's left and right edges, while the gaps above and below kept the top and bottom. The Attach dialog's body was one.
  - `theme::ring_room` gives such a container the extent on every side (negative margin, equal padding), so its content keeps its place and size. It is for containers with no padding, border or fill of their own.
  - Shots check (n) (`named_rules::clipped_focus_rings`, under `scene-check`) fails any frame in which a focus ring's shadow is not whole inside its clip, so all four edges show at the same width. Its first full run (5,772 shots) found the rest: the confirmation `scroll_body` (the history dialog's search field at its top), the keyboard-interactive prompt's body, the Go to row popover's body, and the value viewer's middle (its well at the bottom). The first three take `ring_room`. The viewer is placed from reckoned rows (`Rows`, pinned by `results_views.rs`), so its middle keeps a 2 px padding at its bottom instead (`WELL_RING_ROOM`), and its minimum and the rows' total count it; the popover is 2 px taller.
  - The Go to row field drew a second border and ring inside its own well: its `TextInput` is now frameless, as the find bars' are, and the well takes the mock's `.in` padding (0 6 0 9).
- **Fix round 1 (review I1–I3, m1–m10).** It amends the bullets above where they differ.
  - **Words: ruling R-IN-1, all platforms.**
    - Segmentation starts from UAX #29, then splits at `.` `:` `·` and their variants (U+0387, U+2024, U+FE13, U+FE52, U+FE55, U+FF0E, U+FF1A) when they sit between letters, so `schema.table`, `public.orders.id`, `müşteri.ad` and `a:b` are separate words, as in Cocoa fields and DB tools.
    - The apostrophe joins (U+0027, U+2019: `İstanbul'da`, `don’t`), the digit joins (`3.14`, `1,000`, `v1.2`) and `_` stay.
    - "Between letters" is decided by the nearest letter or digit on each side, so a combining mark before the dot changes nothing.
    - The split segments drive word moves, word deletes and the double click (`ime::word_segments`).
    - The "As UAX #29 says…" sentence of **Words** above is superseded.
  - **Windows word moves right (I2).**
    - Windows Ctrl+→, Ctrl+⇧+→ and Ctrl+Delete go to the start of the next word, deleting the white space before it: `foo bar` from 0 gives 4, as Notepad, the Edit and RichEdit controls, WinUI and Chromium on Windows do.
    - The rule is: past the segment that holds the caret (a word, or a punctuation run), then past white space only (`ime::next_word_start`).
    - These are keymap commands of their own (`input.move_next_word_start`, `input.select_next_word_start`, `input.delete_to_next_word_start`), so they can be remapped.
    - Linux (GTK) and macOS keep the end of the word (3).
  - **Double click (I3, m7).**
    - The word under the pointer is the one whose glyph holds it, not the one at the nearest caret edge: the right half of a word's last letter selects that word.
    - Past the end, a double click selects the last word, not the white space after it.
    - A drag after a double click extends by whole words and keeps the first word.
  - **Clusters (m6).** A move or delete that starts inside a grapheme cluster (an offset the platform, the IME or assistive technology set) first goes to the cluster's start. Grapheme steps use the whole text's clusters, so no move or delete ever splits a flag or a ZWJ sequence.
  - **More native chords (m4).**
    - macOS: ⌘↑/⌘↓, ⌥↑/⌥↓ and Control-P/N to the start and end, ⌘⇧↑/⌘⇧↓ and ⌥⇧↑/⌥⇧↓ to select to them.
    - Windows and Linux: Ctrl+Home/End (and with ⇧), ⇧Delete (cut), Ctrl+Insert (copy), ⇧Insert (paste). The masked rules hold on every chord.
    - Not supported: Control-T, -Y and -O (transpose, yank, open line).
    - On macOS, Home and End move the caret (a deliberate deviation the PO asked for; Cocoa scrolls without moving it) (m10).
  - **Undo (m4).**
    - The commands are `input.undo` (⌘Z; Ctrl+Z) and `input.redo` (⇧⌘Z; Ctrl+Y and Ctrl+⇧Z).
    - A run of typing, or of deleting in one direction, from where the last edit left the caret is one step. A caret move or a click ends the run. Paste, cut, word and line deletes, and an IME commit (the whole composition) are steps of their own.
    - At most 100 steps. A value the app sets (`set_value`) clears the history.
    - A masked field records nothing, so no secret outlives an edit in its history. Read-only fields refuse undo.
    - The macOS Edit menu keeps ⌘Z on Undo: its key equivalents are GPUI bindings under a context no element has (`menus::rebuild`), and a field that handles a key stops it before the native menu sees it.
  - **Lists and fields.**
    - The palette leaves ⇧↑/⇧↓ to its field (m5).
    - The SSH dialog's jump rows take ⌥↑/⌥↓ in the capture phase, since a macOS field now goes to its start or end on them.
  - **F2 follow-ups.**
    - The Go to row well no longer shrinks in a short room (`flex_none`; the body scrolls), and a press on its padding reaches the field (`TextInput::press`, which stops the presses it handles) (m2).
    - The value viewer's middle reaches the ring's extent into the footer's top padding and pads its content back in (`mb(-R)`, `pb(R)`, minimum + R). Nothing moves: the well keeps its height in a short room, the popover keeps its size, and the rows' total is unchanged. The "2 px taller" note above is superseded (m3).
  - **Precedence, documented (m8).**
    - A live outer context's row on a field chord wins, because the dispatcher sees every key first. CI keeps the shipped keymaps free of such rows.
    - A user keymap row can still shadow a field key. Then the outer command runs and the field does not move; `tests/inputnav.rs` pins this. A load-time warning for such user rows is not added.
  - **Not covered.**
    - Check (n) sees only the fields some shot focuses (m9).
    - The accessibility tree carries no text selection, so VoiceOver and Narrator do not announce a selection. This is carried to M9 (m10).

## m4b-demofix-3 — the carried preview band, and the views follow the table's row

**F13 (PO demo: the Run preview band blinked on every keystroke).** This amends the m3a-t28
preview rule above and its two rejections ("keeping the old band until the new answer",
"rebasing the last answer through every edit"). Typing took the band away for every frame
between the edit and the next answer (the 50 ms timer, then the analysis of the new text), so a
typist saw it flash off and on.

- **Carried answer.** Until the next answer, the last one is carried. Its ranges are mapped
  through each edit as container ranges (typing at a unit's edge grows it), and a composition's
  edits map the same way. Mapped units never overlap: an insertion at a boundary two units
  share grows the earlier one only. An answer of more than 64 units is dropped instead of
  carried, so an edit never costs more than 64 rebases (fix round 1, M1 and M2).
- **When a carried answer draws.** It is drawn (band, gutter bar, scrollbar marker, status
  sentence) only while the main caret lies inside its units' span, ends included (amended
  below, m4b-demofix-6: where Run means the same statement), and only
  when it was asked at a caret. The same rule covers an answer asked at another caret of the
  same text, such as an arrow key inside the statement. A caret outside the span draws nothing
  until the new answer, as the review round's Critical 1 asked.
- **Never across a caret and a selection (fix round 1, I1).** A selection sends only itself, or
  the statements it covers as one or one by one, and an answer asked at a selection names units
  a caret would not get ("1 of 3", "as one"). So a caret's answer is never drawn over a
  selection (a Shift+→ repeat, a long selection whose answer is computed off the UI thread, an
  Uncertain "select the statement" after the user selected it), and a selection's answer is
  never drawn at a caret; across the two kinds only the answer for exactly this place draws.
- **What drops it.** An edit that deletes a unit whole drops it, and so does a change log too
  short to map it. A `None` from the service (no analysis of the new text yet) keeps it. A
  `None` for the very version and place an answer was given at withdraws it.
- **A new context drops it (fix round 1, I2; R-M3-39).** `LanguageService::preview_epoch` moves
  whenever what Run would execute may change without a text change: the console's SQL context
  or dialect, the remembered chooser kind, the run policy (`SqlLanguageService` bumps it in
  `set_sql_context`, `set_remembered_kind` and `set_run_policy`). The band records the epoch
  with each answer and drops the answer when it moved, carried or asked at another caret, so a
  dialect switch never keeps the old dialect's band while the new split is pending.
- **Why this is not the wrong-range anti-goal.** Run never reads the band: it asks at its own
  snapshot (`commands/run.rs`). A carried band differs from what Run would send only when an
  edit moved a statement boundary, such as a typed `;` or a new statement typed after the last
  one's terminator, and only until the next answer. The 50 ms timer restarts with every
  keystroke, so during a burst of typing faster than 50 ms per key the next answer waits for the
  burst to end: a boundary typed early in the burst can show the old extent for the whole burst
  (plus the analysis of the new text). Typing inside a statement maps exactly to what the next
  answer says, so nothing jumps when it lands.
- **Held by.** `typing_never_takes_the_band_away_for_a_frame` (every keystroke's frame paints
  the band, also after the timer asked before the analysis landed),
  `a_carried_answer_is_drawn_only_while_the_caret_is_inside_it`,
  `typing_keeps_the_band_under_the_caret`,
  `a_stale_answer_is_carried_and_a_foreign_range_draws_no_band`, and from fix round 1
  `a_caret_answer_never_stands_for_a_selection`, `a_selection_answer_never_stands_for_a_caret`,
  `a_new_context_withdraws_a_carried_band`, `carried_units_never_overlap`,
  `many_units_are_not_carried`, `a_deleted_statement_never_comes_back_as_a_band`,
  `undo_redo_and_several_carets_carry_the_band` and (sql-editor)
  `the_preview_epoch_follows_the_context_the_kind_and_the_policy`.
  `a_caret_move_hides_the_old_band_until_the_new_answer` still holds.

**F13, the remaining blinks (m4b-demofix-6).** The PO still saw the band go and come back on a
release build, typing `select ad, nufus from sehir where ad like 'İ%';` by hand: on a space
then the next word's first letter, on every space typed at a line's end, and on a click that
moved the caret to the line's end.

- **Cause.** "Inside" was the units' span, and a unit is the strict range: no terminator, no
  trailing blanks. The splitter attaches more carets than that to a statement
  (`sql_split::exec_range` module docs, "The statement at a caret", steps 1 and 3; D-011,
  `alg/10` SQL-SPLIT-04): its smart range, ends included (right after the `;`, a comment after
  it), and a caret trailing it on its line with only blanks after. So once the answer for
  `select ` landed (unit `select`, the caret after the space), the letter typed after the
  space fell outside the span (a container range grows only at its edge), and so did every
  space after `;`, and a click right after `;` or at the line's end. Until the next answer
  (the 50 ms timer, then the analysis) the band drew nothing. The mouse path itself is clean:
  a click is one selection commit, with no transient selection, change or epoch bump.
- **Rule.** A caret answer names the statement Run means at that caret
  (`ExecPreview::reach`, a `CaretReach`: its smart range, how it ends, the client delimiter;
  `sql_split::exec_range::caret_statement`, the function `resolve` decides by, so the two
  cannot drift). The band holds the answer at every caret that range holds, ends included,
  except its start right after other text (where two statements touch, the earlier one is
  meant), and at every caret after its end with only spaces or tabs between and only white
  space after the caret on its line. Same statement, same answer: the preview asks with no
  subquery oracle, and a policy that would ask one for the caret's subquery names no reach, so
  the caret only picks the statement. So a blank line between statements, the next statement,
  and a word typed after the terminator draw nothing until their own answer (R-M3-8).
- **Through edits (fix round 1, I1–I3: the first cut grew an open statement over anything
  typed after it, so `select 1` + `;select 2` drew one blue unit while Run sent `select 2`, a
  word on the next line was taken in, and so was a typed `-- c`).** The carry reads the
  characters typed, not keywords, and keeps the answer only through an edit that cannot move a
  boundary; any other drops it until the next answer, a blink where truth wins.
  - Dropped: more than 256 bytes inserted; typed before the statement's end (inside it or
    before it) a terminator or the client delimiter, a quote, `$` or text next to one, `#`,
    `\`, a bracket or parenthesis, `--`, `/*` or `*/` (also made with the character beside
    it), a line break (the splitter guesses a missing `;` at a line that starts with a
    statement keyword), blanks that split a word, or text in or before its first word (it
    says what the statement is: `COPY`, `BEGIN`); for an uncertain answer, a line break
    anywhere; without a reach, anything at or before its units' start.
  - Kept: words and blanks typed inside the statement, as demofix-3 carried typing (a word
    that changes what its keywords make it, `…STDIN` → `…xSTDIN`, is still carried until the
    answer), and blanks typed at its start. After its end, by how it ends
    (`StatementEnd`/`ReachEnd`): closed (its terminator, a block comment) never grows; a line
    comment takes what is typed at its end up to a line break (I2: typing `x` at the end of
    `select 1; -- c` no longer blinks); open (no terminator, nothing after its units, its
    boundaries certain) takes the words typed after it, only at its line's end, and its unit
    grows to the last character typed; its terminator closes it without entering the unit
    (M5); a line break ends the growth, so a word on the next line waits for its answer; a
    quote, a comment opener or a bracket closes it where it was. A statement ending inside an
    unterminated plain quote that runs to the end of the text (uncertain) takes what is typed
    in the quote while nothing follows; the closing quote, an escape or a line break drops it.
  - Known blinks, kept: a quote typed after an open statement and its closing quote (the
    statement turns uncertain, then certain), so the PO's `'İ%'` waits for the answer at its
    two quotes; text typed into a statement's first word; every keystroke after the `;` is
    deleted from a statement answered closed (M1: "open" is decided at answer time).
- **A service that names no reach** keeps the units' span, now also without its start right
  after other text. For SQL this is a caret on an unsupported client command (`\set`), whose
  span is the command.
- **Held by.** In `hacivat-ui-editor` (frame by frame, the analysis held back):
  `a_space_then_a_word_after_an_open_statement_keep_the_band`,
  `spaces_after_a_statement_at_its_line_end_keep_the_band` (after `;`, with none, before a line
  break), `clicks_keep_the_band_only_where_run_means_the_statement` (real mouse presses: the
  middle, right after `;`, the blanks before the line break, the line's end; withdrawn on the
  blank line, in the next statement, at the start of a statement that touches the one before),
  `a_word_after_the_terminator_or_a_line_break_withdraws_the_band`,
  `text_after_an_open_statement_grows_it_only_by_its_words` (I1, M5),
  `typing_in_a_statement_s_trailing_line_comment_keeps_the_band` (I2) and
  `typing_into_a_statement_s_first_word_withdraws_the_band`. In `hacivat-sql-editor`, over the
  real splitter: `typing_the_demo_statement_keeps_the_band_but_at_its_quotes` (the PO's line
  typed key by key through the real service and view), the properties
  `an_answer_is_drawn_at_another_caret_only_where_run_answers_the_same` (with M6: the statement
  named holds one of the units) and
  `a_carried_answer_is_drawn_after_an_edit_only_where_run_answers_the_same` (I3: random text,
  caret and insertion from the generator's pieces, tabs, CRLF and CR among them, through
  `answered`, `carry_band` and `plan`; bare words are left out, as above), and
  `the_band_holds_after_the_terminator_and_before_the_line_break`. In `sql-split`:
  `caret_statement_is_the_statement_resolve_means` and
  `caret_statement_says_how_the_statement_ends`.

**F13, round 2: no gap to carry across (m4b-demofix-6 fix round 2, controller ruling
R-DF-11).** Round 1 made the carried band truthful, but the truth meant blinks in the PO's own
line: at both quotes, on Enter inside a statement, in a statement's first word, after a deleted
`;`. The gap itself is removed instead.

- **Measured** (`hacivat-sql-editor/src/fast.rs`, `same_frame_cost`, ignored, run by hand;
  sql-lexer and sql-split build at -O2 in every profile). Each figure is one keystroke's
  whole same-frame path: `FastState::change` and `ensure` (the commit) and `preview_with` at
  the caret (the band's ask; fix round 4, m8). p99 / max per keystroke at 6 KiB (the cap) and
  4 KiB:
  - a console typed at its end: 36 / 51 µs; 38 / 158 µs;
  - a console typed in its middle: 0.29 / 0.29 ms; 0.22 / 0.23 ms;
  - a quote typed at a console's start (the rest becomes a string): 0.50 / 0.50 ms;
    0.35 / 0.35 ms; `/*` there: 0.28 / 0.28 ms; 0.21 / 0.21 ms;
  - MySQL `DELIMITER` with compound bodies: under 50 µs at either end, either size;
  - psql `\if` branches: 0.14 / 0.14 ms at the start, 0.11 / 0.11 ms at the end;
    0.12 / 0.12 ms, 0.08 / 0.09 ms;
  - a single line typed at its end: 0.81 / 0.85 ms; 0.50 / 0.50 ms;
  - many empty statements (`;`) typed at the start: 0.57 / 0.57 ms; 0.34 / 0.34 ms;
  - many tiny statements (`x;`) with a quote typed in the middle: 1.05 / 1.05 ms;
    0.70 / 0.70 ms;
  - a fresh build (the first ask after `open`, a new context): at most 0.36 ms; 0.24 ms.

  Fix round 3 sized the cap on the copy's update alone, p99 at 16 / 12 / 8 / 6 KiB: a quote at
  a console's start 1.29 / 0.98 / 0.63 / 0.48 ms; a single line typed at its end 2.0 / 2.4 /
  1.0 / 0.69 ms; empty statements 2.3 / 1.2 / 0.58 / 0.39 ms; tiny statements with a quote
  2.6 / 2.6 / 1.3 / 0.88 ms; the rest under 0.6 ms.
- **Cap: ≤ 6 KiB** (`FAST_PREVIEW_CAP`, a text of at most 6 KiB; 16 KiB in round 2, lowered
  in fix round 3): the largest size measured at which every shape keeps its worst keystroke,
  `preview_with` included, under the 2 ms budget (1.05 ms worst) and p99 about 1 ms. Consoles
  typed by hand are mostly far below it; a longer one keeps the timer path.
- **Same-frame answer.** Under the cap, `SqlLanguageService` keeps a UI-thread copy of the
  document (`fast`) and brings it up to every committed version in `change`, in the commit
  path, with the commit's own edits (`ChangeDesc::replaced`; the text is compared with the
  editor's after each apply), or builds it on the next ask (never on `open`; after a new SQL
  context or a gap). `exec_preview` answers from the worker's analysis of that version when
  it has landed, else from the copy: the same code (`SqlDocument::apply` answers exactly as a
  fresh document; `preview_with`), so the same answer as Run. `LanguageService::preview_now`
  tells the band, which then asks in the commit itself (`preview::on_update`): every
  keystroke's, caret move's and keyboard selection's frame paints the answer for that very
  text and place, never a carried band; no timer runs. Only a pointer drag's selection steps
  keep the 50 ms debounce (fix round 4: round 3 debounced every selection, and Shift+arrows
  blinked). Guards: a commit whose update and rebuild together take over 2 ms (one strike per
  commit), or a keyboard selection's preview over 2 ms, twice in a row, demotes the document to
  the timer path; it tries again after 50 commits or 10 s, when its text has been over the
  cap, or when it is opened again (fix round 4). A contained panic turns the copy off until
  the SQL context changes or the document is opened again; its report names the panic's place
  only, never its message, from a hook the app's `main` installs after every other one.
- **Fallback.** Over the cap, when demoted, before the context is set while connected, or
  while an IME composition is open, the 50 ms ask and round 1's carry rules remain, with their
  blinks. Fix round 3 (I1): a statement that was not terminated (open, or ending in a line
  comment) drops its carried answer as soon as any non-blank text is typed past its end, on
  its line or a later one (`select 1`, Enter, `from t`): Run may read it as part of the
  statement. The multi-edit property found more and the carry drops for them too: anything
  typed before the statement, a boundary-moving character or a line break typed after a
  terminated one (an unterminated `/*` later, a `DELIMITER` brought to a line's start), blanks
  splitting doubled quotes, and every edit of an uncertain answer without a reach (a client
  command).
- **Held by.** Fix round 4: `shift_arrows_show_the_band_in_every_frame` (Shift+Down and
  Shift+Up step by step with the worker held back) and
  `a_statement_continued_on_the_next_line_is_never_drawn_short` (`select 1`, Enter, `from t`,
  every caret). `the_band_is_the_truth_in_every_keystroke_s_frame` (the PO's line key by key
  with the worker held back, both quotes, Enter inside the statement, typing in and deleting
  in its first word, deleting the `;` and typing after it; in each frame the band equals
  `preview_of` on that text, nothing carried, no timer),
  `typing_the_demo_statement_keeps_the_band_in_every_frame` (no gap at the quotes any more),
  `over_the_cap_the_band_falls_back_to_the_timer`, the editor's
  `a_service_that_answers_at_once_is_asked_in_the_commit`, and hacivat-text's
  `inserted_ranges_name_each_edit_in_the_new_text`. Fix round 3:
  `the_band_is_the_truth_through_carets_undo_the_cap_and_a_new_context`,
  `the_band_is_the_truth_under_mysql_delimiter`, `a_version_gap_builds_the_copy_afresh`,
  `a_slow_copy_demotes_the_document_to_the_timer`,
  `a_same_frame_panic_disables_the_copy_and_the_worker_answers`, and in `fast.rs`
  `the_copy_equals_a_fresh_build` (random commits of several edits against a fresh build) and
  `the_copy_goes_and_comes_back_when_it_must`. The fallback is held by the property
  `a_carried_answer_is_drawn_after_edits_only_where_run_answers_the_same` (up to three edits,
  the band checked at every caret after them).

**F15 (PO demo: the record row followed the user into later views).** The PO selected row 4,
pressed Record, then switched to Transposed. Every later switch to Transposed or Text opened on
row 4, even after the user had selected another row in the table.

- **Cause.** Each view kept its own focus. A Transposed grid that was already built (same rows,
  order and columns) was reused with the focus it was left on. A text view kept its selected
  line. Only the first build started on the table's focus.
- **Rule.** The table grid's focus is the one row every view opens on (`views::set_mode`).
  - Leaving Transposed or Text moves the table's focus to that view's: its focused cell, or its
    selected line, in the focused column.
  - Showing Transposed or Text moves that view's focus to the table's. The text view selects
    that row's line, or no line when the table has no focus. When its text is still building,
    the line is selected once the build finishes, and until then no line of the old text stays
    selected, so leaving the view early hands the table no stale row.
  - So the last row selected, in whichever view, is the row that Table, Transposed, Text and
    the record inspector show.
- **Held by.** `every_view_opens_on_the_row_last_selected` (`results_views.rs`).
- **Fix round 1 (I3, M4).**
  - When the table has no focus, or its focus is on a row the table does not show as the view
    opens (no focus at all, or a re-run's focus still pending until its rows arrive), the
    Transposed view focuses nothing, as the text view selects no line. It never opens on the
    record it was left on, read through the new rows, and leaving it hands the table nothing. A
    filter does not get here: showing Transposed closes the find bar and its filter first, so
    the table's row shows again. A focus in a hidden column opens on its row in the first
    column shown (`GridView::clear_selection`, a named exception in the grid crate).
  - An in-place rebuild of the Transposed view for the same result (a re-sort, a column shown
    or hidden) whose record the new rows do not show clears its focus the same way. A re-run's
    rebuild leaves the focus alone: its rows may still be streaming in, and the grid's own
    pending-focus handling places it (pre-merge m2).
  - A rebuild while the text view is shown (a re-sort, a column shown or hidden) keeps the
    selected line's row selected.
  - Held by `transposed_opens_on_the_tables_row_after_a_filter`,
    `transposed_follows_a_hidden_column_and_no_focus`,
    `a_rebuild_while_the_text_is_shown_keeps_the_selected_row` (`results_views.rs`) and
    `a_streaming_rerun_keeps_the_transposed_focus` (`results_m3c_int.rs`).

## m5-t01b — M5's keymap rows, the one accepted Option chord, and the AltGr/Option levels

Ruling R-M5-18 (PO M3c-09, controller ruling C4): VS Code habits in the default keymap, JetBrains chords in the `datagrip` preset, every chord remappable. Plan v3, Task 1b.

- **The rows.** One `## m5-t01b` block in each default keymap and in `presets/datagrip.toml`. Each chord was checked unbound in its context in all three defaults, both presets and the layout overlays. The rows are held by `seams_m5.rs` (`hacivat-app`, the full table per platform and preset), the AltGr CI, `keymap_collisions.rs` and `keymap_mac_layouts.rs`.

  | Command | macOS | Windows | Linux | datagrip |
  |---|---|---|---|---|
  | `editor.complete` | ⌘I, ⌃Space | Ctrl+Space, Ctrl+I | Ctrl+Space, Ctrl+I | same |
  | `editor.reformat` | ⇧⌥F | Shift+Alt+F | Shift+Alt+F, Ctrl+Shift+I | ⌥⌘L / Ctrl+Alt+L |
  | `editor.next_problem` / `prev_problem` | F8 / ⇧F8, ⌃⌥⌘↓ / ⌃⌥⌘↑ | F8 / Shift+F8 | F8 / Shift+F8 | F2 / Shift+F2 (macOS also ⌃⌥⌘↓ / ⌃⌥⌘↑) |
  | `editor.show_info` | ⌃J | Shift+F1 | Shift+F1 | macOS ⌃J, Windows Ctrl+Q, Linux Shift+F1 |
  | `editor.replace` | ⌥⌘F | Ctrl+H | Ctrl+H | same |
  | `editor.replace_all` (`FindBar`) | ⌥⌘↵ | Ctrl+Alt+Enter | Ctrl+Alt+Enter | same |
  | `editor.toggle_soft_wrap` | ⌥⌘Z | Alt+Z | Alt+Z | same |
  | `console.show_problems` | ⇧⌘M | Ctrl+Shift+M | Ctrl+Shift+M | same |
  | `editor.complete_accept` / `_accept_replace` (`CompletionSelected`) | ↵ / ⇥ | Enter / Tab | Enter / Tab | same |
  | `editor.complete_dismiss`, `_select_next` / `_prev` (`CompletionOpen`) | ⎋, ↓ / ↑ | same | same | same |
  | `editor.keyword_case`, `editor.show_problem`, `editor.reformat_file`, `console.toggle_resolve_mode` | palette only | | | |

  - Windows and Linux show info is Shift+F1 because Ctrl+J is the results toggle (R-DF-14). ⌘J / Ctrl+J are unchanged (`cmd_j_and_ctrl_j_stay_results_focus`).
  - **Fix round 1 (I1).** On macOS ⌘I is completion's first chord, the one the palette and the menus show, in both presets. ⌃Space comes second: it works when only one input source is on, but macOS takes it to switch input sources when there are two (`completion_shows_cmd_i_first_on_macos`).
  - **Fix round 1 (I2, ruling R-M5-49): a second macOS pair for problems.** F8 / ⇧F8 stay, for VS Code parity (F2 / ⇧F2 in DataGrip). But a Mac keyboard sends F8 to the app only with fn under the default "use F1, F2, etc. keys as standard function keys" setting (off). So both presets add ⌃⌥⌘↓ / ⌃⌥⌘↑ (next / previous problem, `Editor`), which need no fn.
    - The preferred ⌃⌥↓ / ⌃⌥↑ is not a macOS default and is free in our keymaps. But R-DF-6 moved history recall off exactly those keys because Magnet and Rectangle take them as window chords. ⌃↑ / ⌃↓ are macOS's Mission Control and App Exposé. ⌃⌘↑ / ⌃⌘↓ are history recall, ⌥⌘↑ / ⌥⌘↓ add a caret, ⌥⇧↑ / ⌥⇧↓ move a line. ⌃⇧↑ / ⌃⇧↓ were left out: older macOS gave Shift with the Mission Control keys a slow-motion meaning.
    - ⌃⌥⌘↑ / ⌃⌥⌘↓ are no macOS default. As far as we know they are not among Rectangle's or Magnet's default chords either (those use ⌃⌥⌘← / → for the next and previous display); this was not checked against the tools themselves, so the PO's demo confirms it. No other row on any platform, preset or context takes them (`problems_have_a_second_mac_pair_that_needs_no_fn`). With VoiceOver on, ⌃⌥ is its modifier, so a VoiceOver user may need F8.
    - The chord shown stays F8 (F2). **Demo steps say "fn + F8" or "Control-Option-Command-Down Arrow"**, with the modifier keys written in words.
  - **Fix round 1 (M8).**
    - ⌃J (Control+J, Show info) and ⌘J (Command+J, the results toggle) are different keys on a Mac. PO steps name the modifier in words.
    - ⌥⌘F means Replace in the editor (`Editor`) and Filter in the explorer tree (`ExplorerTree`). Only the focused view's context resolves, so the chord is one per context.
    - On Linux, an XKB layout switch on Alt+Shift (`grp:alt_shift_toggle`) can take Shift+Alt+F and switch the layout instead. That is why Linux keeps VS Code's Ctrl+Shift+I as the second Reformat chord.
  - DataGrip's Ctrl+Alt+L types `ł` on Polish (Programmer) through AltGr. It is accepted in the preset (`[[accepted_altgr_shadowing]]`): there the letter types, and Reformat stays in the palette.
  - All M5 commands are stub rows (`EditorCommand::stub`, `results::problems::STUB_COMMANDS`) until their tasks fill them. They are registered disabled, so they are out of the palette and their keys pass through.
- **New key contexts.**
  - `CompletionOpen` and `CompletionSelected` (`hacivat_ui_editor::COMPLETION_*_CONTEXT`): Task 7's popup pushes them on the editor's focus. Enter and Tab accept only in `CompletionSelected`. With nothing selected they resolve to `editor.newline` / `editor.tab` (UI-EDIT-16 step 4), because `Keymap::resolve` walks the innermost context first. Held by `completion_keys_act_only_in_their_contexts` (editor) and `enter_without_selection_is_a_newline_through_the_real_keymap` (app).
  - The two completion contexts join `Editor`, `Grid`, `Explorer` and `ExplorerTree` as the contexts that may share `TextInput` chords (`keymap_collisions.rs`). They are live only while the editor has the focus.
  - `FindBar` (`console::find_bar::FIND_BAR_CONTEXT`): the find field adds it innermost, over the `Editor` context it already carries.
  - `Problems` (`results::problems::PROBLEMS_CONTEXT`, Task 39) has no rows yet.
- **The accepted Option chord (C4).** On a Mac, Option with a printable key types a character, so `option_only_printables` forbids such a chord. ⇧⌥F is now allowed only as the one `[[accepted_option_chord]]` row of `presets/hacivat.toml`, loaded by `hacivat_ui::keymaps::accepted_option_chords`.
  - CI compares the computed Option chords per preset with the rows (`option_only_printables_equal_the_accepted_option_chords`, which replaces `mac_defaults_never_use_bare_option_on_printable`). DataGrip binds Reformat to ⌥⌘L, so it accepts none.
  - **What ⇧⌥F types**, read off macOS, never typed by hand. CI compares `produces` with the tables (`accepted_option_rows_match_the_probed_layers`):

    | Layout ID | Input source | ⇧⌥F types | Needed there? |
    |---|---|---|---|
    | `us` | U.S.; Turkish Q – Legacy | `Ï` | no |
    | `tr-q` | Turkish Q | `Ï` | no |
    | `tr-f` | Turkish F | nothing | — |
    | `tr-f` | Turkish F – Legacy | `Ï` | no |
    | `de` | German | `Ï` | no |
    | `fr` | French | `·` | no (French's `ï`/`Ï` are on other keys) |
    | `pl` | Polish Pro | `ž` | no (not a Polish letter) |

    A character is "needed" on a layout when it is ASCII or a letter of that layout's language: TR `ç ğ ı İ ö ş ü`, DE `ä ö ü ß`, FR's accented letters and `œ æ`, PL `ą ć ę ł ń ó ś ź ż`, each in both cases. No layout needs what it types, so `yield_on` is empty and no overlay is added. ⌥Z types `ż` on Polish Pro (the plan's Inferred fact, now read), which is why soft wrap is ⌥⌘Z.
  - **The fallback, and a correction to the plan.** The v3 note said a `yield_on` overlay needs no loader change, because an overlay replaces lower bindings of the same command. That is not what `keymap/parse.rs` does: only preset and user sources replace by command, and an overlay only adds a layout-limited binding beside the generic one. So a generic ⇧⌥F would still fire on a yielding layout.
    - Task 1b adds `Keymap::yield_on(chord, context, command, layout)`. A default or preset binding stands down on that layout: `resolve` passes the press through, so the character types, and `bindings_for` no longer shows it there. A user binding never yields.
    - `hacivat_ui::keymaps::load` applies each accepted row's `yield_on` on macOS.
    - A yielding layout's overlay binds `alt-cmd-l` to the command. Held by `yielding_layout_falls_back_to_cmd_alt_l`, with a synthetic `yield_on = ["pl"]`. ⌥⌘L passes the destructive-neighbour gate on every Mac table (`yield_overlay_passes_the_destructive_neighbour_gate`).
  - The chord never fires during an IME composition: the row has no `during_composition`, and the dispatcher passes a composing key to the input method (`option_chord_never_fires_during_ime_composition`). A user row that rebinds `editor.reformat` replaces ⇧⌥F (`user_override_replaces_editor_reformat`).
- **The Option levels (method).**
  - `option` and `shift_option` were added to every `MAC_LAYOUTS` table (`hacivat-ui/tests/keymap_mac_layouts.rs`), and the US layout (`com.apple.keylayout.US`) became an eighth table.
  - They were read on 2026-12-01 from macOS 26.6.2 by a throwaway Swift reader, the same way R-DF-10 read the other levels; nothing of the reader is committed. It used `TISCreateInputSourceList` with all installed sources, then `kTISPropertyUnicodeKeyLayoutData` and `UCKeyTranslate` (`kUCKeyActionDown`, modifier states `optionKey >> 8` and `(optionKey | shiftKey) >> 8`, `LMGetKbdType()`), one key code per US key.
  - A dead key counts as its accent. A key that types nothing is a space in the table. As a check, the reader reproduced the base, Shift, Command and Command+Shift levels of all seven earlier tables exactly.
- **Reachability at the AltGr and Option levels (carry T5-m).**
  - `LayerTable` holds the characters a layout types only at one modifier level. On Windows and Linux that is AltGr or Shift+AltGr, built from the KLC tables by `LayerTable::altgr`: what AltGr types, minus the table's key caps, the layout's `shift_level` and ASCII letters and digits. On macOS it is Option or Shift+Option, built from the Mac tables.
  - `unreachable_chords_at_level` lists the default chords on such a character that have no overlay for the same command and context.
  - On macOS every default chord is reachable on every table (R-DF-10's overlays already cover `[` and `]`).
  - On Windows and Linux the check finds one gap from M3c: `ctrl-shift-[` / `ctrl-shift-]` (fold and unfold) on Turkish Q, Turkish F, German and French, where `[` and `]` are AltGr characters. Choosing their overlays needs what GPUI reports for Ctrl+Shift with the key right of P on those systems. Nothing in the repository records that, and the clean-room rule keeps the GPUI platform crates for Windows and Linux unread. The French key right of P is a dead key, too.
  - So no overlay is guessed. `default_chords_are_reachable_at_the_altgr_and_option_level` pins exactly those two chords on exactly those four layouts (`ALTGR_UNREACHABLE_KNOWN`), and any new unreachable chord fails. The overlays are routed to the controller, for a Windows/Linux probe as R-DF-10 did on macOS. Until then fold and unfold stay in the palette and the menus there.
- **Fix round 1 (M1): a popup context never swallows a key.** The popup's contexts are focus registrations (Task 7 pushes them on the editor's focus). A registration left behind after a blur, a close or a document switch would keep Enter, Tab, Escape, ↑ and ↓ on popup commands.
  - The dispatcher therefore guards it (`commands::on_key_down`). When the resolved command does not run (unregistered or off), and the stack holds `CompletionOpen` or `CompletionSelected`, the key resolves again without them and runs the editor's command. Enter is a newline, Tab indents, Escape, ↑ and ↓ act on the editor.
  - Task 7 makes `editor.complete_*` enabled only while its popup is open (`complete_accept` and `complete_accept_replace` only with a selection), so the popup's state decides and a stale registration is harmless.
  - Held by `a_stale_popup_context_never_swallows_editor_keys` (close, document switch, back) and `enter_under_a_selection_passes_through_while_composing`: while an IME composes, every one of these keys goes to the input method.
- **Fix round 1 (M4): carry for Task 36, the document origin.** `SqlLanguageService::set_origin` is called after `open`. A call for a `DocId` that was closed and not reopened is dropped, so a call made before reopening is lost. Task 36 tells the origin again whenever it changes: a renamed or moved file, a library re-rooted.
- **Fix round 1 (M6).** `hacivat_ui::keymaps::load` reports a `Parse` diagnostic for an accepted Option chord row that names a layout outside `MAC_LAYOUT_IDS`, in `yield_on` or `produces`. `Keymap::bindings` lists yielding bindings too, for the CI checks. Everything user-facing (menus, hints, the palette, `support::chord_of`) reads `bindings_for`, which leaves them out.
- **PF-21: shadowed chords.** `Keymap::from_sources` reports `KeymapDiag::ShadowedChord` for a chord of several presses whose first press is a one-press binding of the same context, on a layout where both apply. `resolve` returns the exact match first, so such a chord never fires. The diagnostic is logged with the others (`keymap_state::load`). No shipped chord is shadowed (`shipped_data_loads_without_diagnostics`); held by `shadowed_chord_is_diagnosed`.

## m5-t00a — M4b UI residuals before M5

M5 Task 0a: the M4b carries routed to the M5 pre-flight (PF-1 to PF-6, PF-15's fallback rule,
PF-16's DDL reading order and per-profile question). Tests: `m5_preflight_ui.rs`, plus
`cross_surface_m4b.rs` (PF-1) and `ddl_view.rs` (PF-16 reading order) beside their rigs,
`hacivat-ui` `tree.rs`/`panes.rs` and `hacivat-ui-editor` `lines.rs`.

- **PF-1, the results split's floor under a Run-as-script strip (ruling R-T22-3, T22-pre ρ1/ρ2).**
  While a pane's active console shows a strip, that pane's height floor is
  `STRIP_PANE_FLOOR_PX` (240 px: the tab strip and a 210 px console tile, enough in English and
  tr-XT at 960 × 600) instead of 120 px (`PaneNode::min_extent_by`, `PaneFloors`). It applies
  to the drawn layout only (`effective_tiles`, the split sides' `min_h`): a drag saves the plain
  floors, so the size the user left comes back when the strip closes (the N-2 rule of
  demofix-5). The workspace follows the strips (`run_as_script::observe_strips`).
  - Fix round 1 (I1, R-DF-8): the raised floors apply only where they all fit the window (the
    stacked panes' floors within the editor tile's largest height). Where they do not (three
    stacked panes at 600 px), no pane is raised: the layout is exactly the one without a
    strip, so no sibling is pushed out of the tile and the I-3 hand-off never moves the focus
    because a run started.
  - The floor follows the pane's *visible* console: switching that pane to a tab without a
    strip drops it, and the seam goes back to the size the user left (and up again when the
    strip's tab shows). Ruled as R-T22-3 intends: the room is for the strip on screen.
  - Fix round 1 (m): a seam move (pointer or keyboard) that the floor absorbs (the seam is
    drawn where it was) keeps the saved size; a tab drop's preview lays out the post-drop
    tree's floors.
- **PF-2, a truncating label's tooltip wraps.** `Label::truncate`'s full-text tooltip shares
  `Tip`'s body (`popover::tip_body`): one line where it fits the window, else wrapping lines at
  most 360 px wide. Before, an ellipsized Output sentence's tooltip was one line cut at the
  window's edge.
- **PF-3, a list's viewport is its own bounds.** `VirtualList` and the tree note their own bounds
  as the scroll viewport for the frame checks, not their intersection with the clip they are laid
  out in: laid out taller than an ancestor's clip, a row that clip cuts is clipped (no scroll of
  the list reveals it), not folded.
- **PF-4.** m1: the Edit menu's labels follow the focused find field too (`HistoryLabels` has
  `find_bar`; the menu follow observes `FocusedInput`), so ⌘F's label moves between Find and the
  connection filter when the focus moves between a find field and the explorer or a grid. m2: off
  macOS, a recall refused for the text also names the keymap's move-line chord in the same
  direction (`hv-editor-recall-empty-only-move`): there recall's Alt+↑/↓ is VS Code's move line.
- **PF-6, the band under an unknown SQL context.** Run with an unknown context sends only what
  every reading of the modes resolves alike. The language service now knows those readings
  (`set_sql_context_unknown`): its worker splits the text under each, and `preview_alike` draws
  no range (state `Uncertain`, so the status line says the boundary is uncertain) where they
  disagree, the same rule as the orchestrator's `same_runnable` (units compared by range and
  kind: every reading analyses the one text, so equal ranges of equal kinds send equal text).
  A known context is unchanged.
  - Fix round 1 (I2, R-DF-11, no blink): under the cap the same-frame copy is kept per reading
    (`FastState` holds one `SqlDocument` per reading, updated, built and timed together; their
    sum counts against `FAST_BUDGET`), and the worker keeps one document per reading between
    jobs, brought up incrementally. A keyboard selection is answered in its frame under every
    reading while the same-frame copies serve the document (its lexing per reading counts
    against their budget); over the cap or demoted, the preview worker answers it, as any long
    selection (fix round 2, I-1). The caret reach is kept when every reading names the same statement at the caret
    (`caret_statement` under each); it is sound to carry because the characters whose reading
    differs between the modes (quotes, backslashes, `$`) already drop a carried answer
    (`moves_boundary`).
  - Fix round 2: `moves_boundary` also drops a carried answer when a word character (or `&`) is
    typed right before a quote: it may make a string's prefix (`E'`, `B'`, `X'`, `N'`, `U&'`,
    MySQL `_charset'`), which changes how the string reads in any context (`E'a\'` runs on).
- **PF-15, the open-layer fallback.** The focus-home recovery's fallback (the active pane's
  default) is off only while a *modal* layer is open (T33d r3): a lost control outside a menu or
  popover no longer keeps a dead focus.
- **PF-16.** The DDL view's element tree is in the drawn order (strip, then notices), so
  assistive technology reads it top to bottom; Tab keeps NOTES' order (toolbar → the notice's
  button → strip → what follows), both ways. The history-clear question is remembered per
  profile.
  - Fix round 1 (I3): the reroute is a route of the workspace's own Tab
    (`workspace::TabRoutes`, `add_tab_route`): after GPUI's step, a surface whose Tab order
    differs from its drawn order moves the focus on. So a step that enters the view from
    outside (Shift-Tab from the stop after it) lands on the strip's last control, not on the
    notice's button drawn last. GPUI's tab groups (`tab_index`) were the review's ask and do
    not fit: a group's stops sort after every stop outside it at the same depth, whatever the
    paint order (`TabStopMap` orders by the index path, a shorter path first), so the DDL view
    would be reached after the status bar and every other pane.
- **PF-5 (tests).** `support::{press_command, press_quit, secondary}`; tests press a command's
  chord from the active keymap, never a literal `cmd-`/`ctrl-`.
- **Carry to M9 (R-M3-72): two workspace windows redraw each other without end.** Found while
  testing PF-1, and so before this task too: with two workspace windows in one app, each window's
  render writes its own panes' room (`SplitRoom`: split right or down allowed, the tab moves) into
  one app global. Where the two differ, every write is a change, a change rebuilds the macOS menus
  (`rebuild_menus_later`), and a rebuild of the key equivalents redraws every window
  (`clear_key_bindings`/`bind_keys` push `RefreshWindows`), whose renders write again. The
  shipped app opens one workspace window, so it is unreachable today; the multi-window work (M9)
  owns the fix (the room per window, the menus following the active one). Now: `menus::rebuild`
  is idempotent (it installs nothing and redraws nothing when the menus, their states and the key
  equivalents are what it installed last, and no binding was added since; off macOS it clears
  only bindings that exist), which takes the redraw out of every unchanged rebuild. The loop
  itself needs the windows' rooms to stop disagreeing, which is M9's. Tests open one shell per
  rig.

## m5-t11 — inactive-window IME blur (UI-EDIT-12, M0 gap 2)

M5 Task 11. Tests: `hacivat-ui-editor/tests/ime_view.rs` (block `## m5-t11`):
`focus_move_in_an_inactive_window_ends_the_composition`,
`no_text_is_doubled_when_the_window_reactivates` (the plan's two) and
`a_move_no_editor_frame_showed_ends_the_composition_on_return` (an extra case, below). Code:
`hacivat-ui-editor/src/ime.rs` only.

- **The local fallback, not a fork patch.** Read at `e9dd32a` (`crates/gpui/src/window.rs`,
  `Window::draw`): GPUI masks both focus paths of an inactive window (`:3786-3796`), so no blur
  or focus listener runs for a move there. But `Window::handle_input` registers a handler on
  focus alone (`:5665`), so the frame that draws the move does not register the editor's, the
  window's `focused_text_input` changes, and the platform hears `FocusLost` (or `FocusLost`
  then `FocusGained` for a move to another text input, the fork's `a1eaa20`), which the macOS
  carry turns into `discardMarkedText`. So the platform side already works; only the editor's
  blur is missing, and the editor can make up for it. No GPUI rev bump, no manifest change. M0
  checklist and `patches/README.md` corrected (they said GPUI would also need to send
  `FocusLost`).
- **What the editor does** (the M3a T27 review M4 precedent, "a composition the platform
  dropped is ended locally", extended to inactive windows):
  0. `ime::on_blur` in an inactive window (the app switch's blur, the only one GPUI runs
     there) marks a composition it leaves open as `parked`: the platform holds it for the
     editor. Only a parked composition counts as dropped by a move in an inactive window, so an
     editor that composes without ever having had the focus (the lib tests drive the handler
     directly in inactive test windows) is not touched; six lib tests caught the first draft,
     which lacked this.
  1. `ime::on_frame`: a composing editor drawn without the focus ends the composition at once
     (deferred past the draw, as the platform's own: kept text, nothing owed) in an active
     window, as before, and now also in an inactive one when the composition is parked.
     Before, it waited for an active window, so a move away and back while the window was
     inactive left the composition open on return: the platform no longer had it, the
     underline stayed and the next keystroke replaced the composed text.
  2. A window-activation observer (registered by the editor's first frame, held in
     `InputState`) ends, on return to the window, a parked composition the focus left while
     the editor was out of the tree (no frame of the editor saw the move), and clears `parked`.
  3. An inactive window's input context may keep its copy through the `FocusLost` discard (an
     unknown of AppKit; the platform cannot be scripted here). A composition ended in 1 or 2
     marks `dropped_inactive`, and the editor's focus listener, once it runs in an active window
     (on return, or at a later focus), calls `Window::discard_marked_text` (counted in
     `marked_text_discards`), once. The listener runs inside the draw after the editor's handler
     is registered, so the call reaches the platform (the test window's counter agrees).
  - A plain app switch is unchanged (`blur_rule_active_and_inactive_window`): the focus never
    left, so the platform keeps and resumes the composition and nothing is discarded.
  - The discard is sent only from the focus listener, not also from the activation observer:
    in the test platform both run on return and only the listener's could be pinned (a
    mutation that removed the observer's call still passed), so the observer only ends.
- **Limit (recorded, as the plan allows).** A move away and back while the window is inactive,
  with the editor not drawn in between (out of the tree), is unseen: the editor is focused on
  return, so it keeps the composition. Seeing it would need GPUI to tell the editor that its
  handler was not registered in some frame (a fork change); it needs a programmatic move away
  and back during an app switch and is left.
- **Evidence (R-PO-IME-1).** No manual row: the scripted traces in CI are the evidence. The M0
  checklist's gap 2 is marked closed, with a macOS row that says so. Each new branch is pinned:
  removing the `parked` mark, the inactive-frame end, the `dropped_inactive` mark, the
  activation end or the focus listener's discard fails at least one of the three tests (checked
  by hand-made mutations).
- **Fix round 1 (review of `d32cc46d`).**
  - **I1: the owed discard belongs to the window.** The focus that leaves the editor while the
    window is inactive usually lands on another text input (a second editor, the palette's
    query), and that input is the one focused on return, so a debt kept by editor A was paid
    late or never. Now `hacivat_ui::input::{owe_ime_discard, ime_discard_owed,
    pay_ime_discard}` (named exception in `hacivat-ui`) keep an `OwedImeDiscards` global keyed
    by `AnyWindowHandle`. The editor owes it (the inactive-frame end and the activation end);
    the first text input focused in the window once it is active pays it from its focus
    listener, once: `EditorView` (unless read-only: the platform would ignore it, so the debt
    waits for the next input) and `hacivat_ui::input::TextInput`. `InputState::dropped_inactive`
    and `send_dropped_discard` are gone; the duplicate active-window guard went with them.
  - **Tests added:** `the_editor_focused_on_return_pays_the_discard_another_editor_owed` (B pays:
    counts A 0, B 1, window 1; A's text once; B's keystroke in B),
    `the_text_input_focused_on_return_pays_the_discard_the_editor_owed` (a `TextInput` pays),
    `a_read_only_end_in_the_active_window_owes_no_discard` (pins the `!focused && !active` guard:
    only a move seen in an inactive window owes). The plan's
    `no_text_is_doubled_when_the_window_reactivates` is renamed
    `a_return_to_the_window_discards_the_platforms_copy_once`: the test platform cannot replay a
    composition it kept, so the test checks the discard and the editor's text, not the
    platform's behaviour.
  - **Not asserted: `FocusLost`/`FocusGained`.** `TestWindow::text_input_state_changes` exists,
    but neither `Window::platform_window` nor `TestAppContext::test_window` is public at
    `e9dd32a`, so a Hacivat test cannot read it. Asserting it would need a one-line
    test-support accessor in the fork (as `marked_text_discards` was added); not done (the
    ruling keeps T11 app-local). The sequence rests on the code reading above and on the fork's
    own `input::tests::focus_move_between_text_inputs_reports_loss_then_gain`.
  - **The return before the first frame.** The discard is sent from the first active frame's
    focus listener, after GPUI registers the focused input. If the macOS input method
    re-delivers a kept composition as soon as the window is key, before that frame, the
    discard comes too late: until that frame the installed handler is the one the last
    inactive frame registered (the input focused then), and GPUI's
    `PlatformInputHandler::query_accepts_focused_text_input` (`platform.rs:2313`) accepts for it
    whenever the focus is still there, so such a delivery would land in that input. Whether
    `gpui_macos` consults it there, and in what order AppKit reactivates the input context, is
    outside the clean room and unverified.
  - **A stale debt is harmless.** A debt paid late, or by an input that never had the
    composition, sends a discard with nothing marked, which input methods ignore.
  - **Windows and Linux.** GPUI's `discard_marked_text` and `text_input_state_changed` are
    no-ops there by default, so the debt does nothing. A backend or input method that commits
    a composition on focus loss could insert the text again beside the editor's locally ended
    copy. Recorded as "not run / assumption" rows in the M0 checklist until those hosts exist.
  - Stale gap-2 notes updated: `docs/benchmarks/m3a-ime-checklist.md` (Known gaps),
    `docs/benchmarks/m1.md` (O-IME1), `patches/README.md` (the contradicting bullets edited in
    place).

## m5-t07 — the completion popup's lifecycle, filtering and placement

M5 Task 7 (UI-EDIT-16; plan v3 "Task 7" and GC "Frames, layers and focus"). Code:
`hacivat-ui-editor/src/completion/{state,matcher,popup}.rs`. Tests: `completion_popup.rs` (21,
against a fake `LanguageService`), plus unit tests in `matcher.rs` and `popup.rs`.

- **States.** `Idle → Armed{timer} → Requested{version, ticket} → Open → Idle` (`state.rs`).
  - Every request carries a ticket. A reply whose ticket is not the live one is dropped.
  - The reply is deferred (`App::defer`). A service that answered inside its own call could
    otherwise update the editor inside the editor's own update.
- **Activation (step 2).**
  - `editor.complete` asks at once, even with an empty prefix.
  - A typed word character (`CharClass::Ident`, or one of the service's quote openers) arms
    100 ms; every keystroke re-arms.
  - A service trigger character typed after a word or a closing quote (`.`) asks at once.
  - A space after one of the service's words arms 100 ms.
  - **Named items on the seam:** `LanguageService::completion_triggers` and
    `completes_in_literal`.
    - `CompletionTriggers` holds `chars`, `after_words` and `word_openers`.
    - Both methods default to nothing. That fails closed: no trigger, and never inside a string
      or comment.
    - SQL's values (`.`; `FROM`, `JOIN`, `INTO`, `UPDATE`, `TABLE`; `"`, `` ` ``, `[`) are Task
      38's to return. The editor names no language concept (ADR 0001 §4).
  - `EditorConfig.completion` (`CompletionConfig { auto_popup, after_words }`, both on): Task 42
    maps `completion.auto_popup` and `completion.after_relation_keyword` there.
  - Never activated:
    - while an IME composes (an IME commit never arms);
    - inside a string or comment (the token oracle's `in_string_or_comment`), unless the service
      says so;
    - with several carets whose prefixes differ;
    - in a read-only editor.
  - The connection's read-only or production state is not the editor's concern: an editable
    console on a read-only connection completes (CL-17).
- **Stale replies (step 6).**
  - A reply at the current version is applied.
  - A reply at the asked version is applied when every change since is a pure insertion of
    word characters at the end of the word, and the caret is at its end. The changes are read
    from the model's `ChangeLog`.
  - Otherwise it is dropped, and asked again once.
  - A non-word character typed while waiting closes the request, so its reply is dropped.
- **Refilter (step 5).**
  - Typing inside the word refilters the cached items; no request goes out.
  - Two cases ask again, in the background:
    - a prefix that no longer extends the one the items were asked for (Backspace, the caret
      moved back) asks at once;
    - an incomplete list asks 30 ms after the last keystroke.
  - Meanwhile the popup shows what still matches (no blink, R-DF-8).
  - A refresh asks with the trigger that opened the list. The list closes when nothing
    matches.
- **Matcher.**
  - Tiers: Exact > Prefix > WordPrefix > Substring > Fuzzy, then Tolerant. Ties go by
    `sort_score`, then the service's order.
  - WordPrefix needs at least two word pieces (one word is Prefix). Fuzzy is a subsequence, so
    `use` keeps `usage`, in the fuzzy tier.
  - The exact tiers fold case per character with simple folding.
    - A character folds to its lower case when that is one character, else to itself.
    - So `I` is `i`, and `İ` and `ı` stay themselves; no Turkic rule.
    - `char::to_lowercase` is used under `#[expect(clippy::disallowed_methods)]`, for this
      matching only (never displayed or stored).
  - The tolerant tier (`tolerant_fold`):
    - It maps `ı İ I i` to `i`, and the Latin-1 and Latin Extended-A accents to their base
      letter (the grid's Go to column table). It drops combining accents.
    - It matches when the folded key contains the folded prefix.
    - It only takes items no exact-script tier took, so it never outranks one.
    - The function is public, so the service can build `tolerant_key` with it.
- **Preselection (step 4).**
  - The first match is selected only when the service marks it `preselect` **and** its local
    tier is Prefix or better.
  - A fuzzy-only first match is never preselected, whatever the service says (the review probe
    "Enter stolen by a fuzzy-only match").
  - A selection the user moved sticks to its item while refiltering.
- **Accept (step 8).**
  - Enter replaces the reply's range, its end rebased through the change log and grown to the
    caret. Tab replaces up to the end of the word right of the caret.
  - Every other caret whose word prefix equals the main one gets the same text. Its caret lands
    at `ItemEdit::caret` in it.
  - `ItemEdit::additional` is rebased from the reply's version. When one cannot be (deleted, or
    older than the log), the accept is cancelled: no partial edit.
  - One transaction, `UserEvent::Command("input.complete")`, so one undo group (commands never
    join a typing group).
  - An inserted text ending in `.` asks again at once (step 9).
- **The 75 ms accept guard (step 7), interpreted.**
  - Accept keys are ignored for 75 ms after the list's content changes **while it is on
    screen**: a refilter that changed the rows, or a background answer.
  - The first answer opening the list is not such a change: Enter right after it opens accepts.
  - Before the list's first visible frame, `complete_accept` and `_accept_replace` are off. The
    user has not seen the list, so Enter and Tab keep their editor meaning (the dispatcher's
    fall-through).
- **Placement (R-DF-8), computed by the editor.**
  - The side is decided in the first frame after the list opens. The element's prepaint calls
    `state::after_layout` once `layout` holds the current version.
  - That frame draws nothing and asks for the next one through `frame::request_next_frame`.
    No `Window::refresh` is used: `popup_requests_a_visible_frame_after_measuring` asserts an
    idle window afterwards.
  - The rule: below the line, unless fewer than 6 rows fit below and more fit above.
    - "Below" ends at the host's bottom (`EditorView::set_popup_bottom`; the console passes the
      status bar's top).
    - "Above" ends at the code area's top. So the title bar's capsule and the production
      hairline are never covered.
  - The visible rows are capped to the room on the chosen side, so `anchored().snap_to_window()`
    never has to move the popup.
  - The edge that touches the line is the anchor: `TopLeft` below, `BottomLeft` above. So
    refiltering shrinks the popup away from the line.
  - The side is kept until a window resize. A scroll moves the anchor and keeps the side.
  - Why not `settle::AnchorHold`: it holds the place the window's snapping chose on a first
    drawn frame. Here the side rule counts rows (UI-EDIT-16 step 7) and must respect the host's
    bottom and the code area's top, which the snapping does not know.
  - The width is fixed: 302 px, or 538 px with the detail pane. The footer's text never sets
    it.
  - The detail pane is as tall as the list, so it grows the popup to the right only. It shows
    only when it fits the window to the right and the editor is at least 560 px wide (NOTES).
  - x is the word's start − 31 px, so the names line up with the typed word; clamped to the
    window.
- **Layers and focus.**
  - The editor draws the popup (`deferred(anchored(..))`, priority 1).
  - It `occlude()`s and stops left and right presses, so the pane under it hears nothing.
  - It never takes the focus.
  - It closes on:
    - Escape;
    - the caret leaving the word, or a non-word character;
    - any edit that is not typing (an undo, a paste, a program edit);
    - an IME composition starting;
    - the editor's blur (its pane losing the focus);
    - the window deactivating (a new `observe_window_activation` subscription in
      `EditorView::new`);
    - `set_config` making the editor read-only.
- **Key contexts.**
  - `EditorView::key_contexts()` is `[]`, `[CompletionOpen]` or `[CompletionOpen,
    CompletionSelected]`. A change emits `EditorEvent::KeyContextsChanged` (named item).
  - The console host pushes them again on the editor's focus, after `Editor`
    (`console::view::sync_completion_contexts`, `add_focus_context`).
  - The app's `enabled` reads `EditorView::command_enabled(id)` for the six completion rows
    (`console::commands::completion_enabled`):
    - `editor.complete` is on in an editable editor;
    - dismiss and select are on while the popup is open;
    - accept is on with a drawn selection.
  - So the M1 guard of `## m5-t01b` falls through whenever the popup's state says no.
  - The six rows are commands now. The stub-pinning tests were updated as named exceptions:
    `seams_m5.rs` (editor and app), `m3b_seams.rs`, `m3b_routing.rs` and `console.rs`.
- **Accessibility.**
  - The popup is a `ListBox` of `ListBoxOption`s; the selected one carries
    `aria_active_descendant`. `popup::option_nodes` is what the overlay declares.
  - Opening, a moved selection and a changed list each say "n suggestions, x selected" or "n
    suggestions, none selected", politely (`hv-compl-announce`, `-none`).
  - The popup is a deferred child of the editor's focused column. Tests cannot observe whether
    AccessKit honours the active descendant through the deferred draw (no assistive technology
    attaches there). Task 44's VoiceOver pass checks it.
- **`uniform_list`, Hacivat's first.** `gpui_surface` now re-exports `uniform_list`,
  `UniformListScrollHandle` and `ScrollStrategy` (`hacivat-ui-core`, a named item). A moved
  selection scrolls its row in by the least amount (`ScrollStrategy::Nearest`).
- **Deviations from the mocks (NOTES surface 1), for Task 44's shots review.**
  - The typed prefix is drawn in blue ink (`Label::highlight`, as the palette does), not
    underlined in blue. The row thus stays a `Label` in the text registry.
  - The "Similar spellings" caption is a 23 px row, not 20 px: `uniform_list` rows share one
    height.
  - The kind glyphs come from the bundled icons:
    - keyword `type`, namespace `folder-tree`, record `table-2`, field `columns-3`;
    - function `square-function`, variable `list-tree`, snippet `link`, text `align-left`.
    - `case-upper`, `tag` and `brackets` are not bundled; Task 38 or 44 may add them.
  - The detail pane shows the label and the item's `detail` line. NOTES' definition list and
    source line need the service's richer detail (Task 38).
- **Left to Task 38.**
  - "Loading suggestions…" (200 ms after an explicit invoke) and "No suggestions" (1.5 s);
  - reduced mode;
  - the SQL triggers and the settings mapping;
  - usage recording;
  - the kind words and row estimates in the type column.
- **Fluent.** The block `## m5-t07-completion` in `hacivat-ui.ftl` (EN with plural forms; TR
  for the PO's review) holds NOTES' ids: `hv-compl-count`, `-key-insert`, `-key-replace`,
  `-key-close`, `-key-choose`, `-key-newline`, `-tier-tolerant`, `-announce`,
  `-announce-none`.
- **The post-insert hook.** `ime.rs`'s `replace_text_in_range` calls `state::after_typed` after
  a plain-typing commit (UI-EDIT-12 step 6). A composition's commit never calls it, so an IME
  never activates completion (a named line in `ime.rs`).
- **Fix round 1** (review of fc9ca72d: Enter stealing and flicker). Where it differs from the
  bullets above, this wins.
  - **R-M5-61 (controller): the accept guard disables, it never swallows.** This supersedes
    "The 75 ms accept guard, interpreted" above.
    - For 75 ms after the guard starts, `complete_accept` and `_accept_replace` are off.
      `EditorView::command_enabled` now takes `cx` for the clock. Enter and Tab fall through
      to the editor (newline, indent), as CodeMirror's `interactionDelay` does.
    - The guard starts when the popup is first **drawn**: in the prepaint of the frame that
      rendered it, not in the measuring layout before it. So Enter pressed right as it appears
      is a newline.
    - It starts again when the selected item's identity or its row changes under the key (a
      refilter, a background answer).
    - It does not start for an identical answer, a refilter that keeps the selected row in
      place, or the user's own ↓/↑.
  - **I-1: the detail pane stays once shown.** Only its first appearance waits for the 75 ms
    rest. From then on it stays on screen while the popup is open. Its content follows the
    selection at once (blank with nothing selected), so ↓/↑, pressed or held, never change
    the width. `PopupView` gained `pane`; `detail` is the selected row's match index while the
    pane shows.
  - **I-2: item identity.**
    - Within one answer, items are told apart by index.
    - Across answers, by `(label, kind, detail, insert.text)`. Two `id` columns of different
      tables stay distinct: the user's selection follows its item through a reordered
      background answer, and so does the pane.
  - **I-4.** The service's `preselect` counts only when something was typed, or the user asked
    (`Invoked`). An auto-open after `FROM ` selects nothing, so Enter stays a newline.
  - **m-1.** The popup closes when its word is off the painted rows, placed or not. Dismiss and
    select are on only while it is drawn.
  - **m-2.** When the kept side holds no row, `place` gives no place and the popup closes. It
    never crosses the status bar or the code area's top.
  - **m-3.** An accept that cannot be applied whole writes nothing, closes the popup and says
    "The suggestion wasn't inserted: the text changed." (`hv-compl-not-inserted`, polite).
  - **m-4.** `ValidFor::Version` now asks again in the background when the prefix changes, as
    an incomplete list does; the cached items show meanwhile.
  - **m-5.** The word-prefix search memoizes failed states `(characters left, first word)`, so
    a key like `a_a_a…` is decided at once.
  - **m-6.** Announcements are made only when the count or the selected item changed. The
    listbox's name is the stable "Suggestions" (`hv-compl-list`), not the announcement.
  - **m-7: tests.**
    - The overlay declares through `hacivat_ui::popover::Declare`, so a test reads the drawn
      roles (`a11y_record`/`a11y_take`).
    - `EditorView::set_language_service` (named item) hands the document to another service.
      The app's tests use it to drive the popup through a fake service in a real console:
      Dispatcher, `sync_completion_contexts` and `completion_enabled`.
  - **m-8.** A capital after a digit starts a word (`col1Name`). The matcher's folding is
    described as what it is: Unicode's simple **lowercase mapping**, one character to one, which
    is close to simple case folding but not the same.
  - **Carried to Task 38 / 44.** The tolerant rows' dotted underline. A middle ellipsis with a
    full-label tooltip for long labels (today: an end ellipsis with `Label`'s tooltip). The
    blue underline of the typed prefix (today: blue ink).

## m5-t12a — replace (UI-EDIT-22 replace half)

M5 Task 12a. Tests: `hacivat-ui-editor/tests/replace.rs` (the plan's
`replace_all_is_one_undo_group`, `replace_refused_in_a_read_only_editor` and
`replace_all_runs_off_the_ui_thread_on_20mb`, `#[ignore = "perf"]` with `HACIVAT_PERF=1` as
M3c's 20 MB find; plus `replace_next_replaces_the_current_match_and_steps`,
`replace_all_never_searches_or_edits_on_the_ui_thread` (always on, 4 MiB),
`replace_commands_ask_the_host`) and `hacivat-app/tests/find_bar.rs` block `## m5-t12a` (the
plan's `tolerant_replace_only_for_tr` and `regex_groups_only_in_regex_mode`, an app-level
`replace_refused_in_a_read_only_editor`, plus `the_replace_row_grows_away_from_the_find_field`,
`replace_keys_and_tab_order`, `replacement_templates_expand_groups_in_regex_mode_only`,
`preserve_case_follows_the_match`). Code: `hacivat-ui-editor/src/replace.rs`,
`hacivat-app/src/console/find_bar.rs`; named exceptions: `view.rs` (the `ReplaceRequested`
event, the `replace` state field, `replace_all_matches`/`replace_next`/`replace_status`),
`find.rs` (`flatten`, `next_match`, `text_ready` crate-visible), `commands/{mod,find}.rs` (the two
rows become commands; `seed` crate-visible), `lib.rs`, the stub-row tests
(`tests/{seams_m5,commands}.rs`), three Lucide icons (`replace`, `replace-all`, `case-upper`:
`hacivat-ui-core/src/assets.rs`, `NOTICE.md`, `hacivat-ui/src/icon.rs`), FTL block `## m5-t12a`.

- **The seam.** The host gives the editor the find query as before (`set_find`, a compiled
  `FindMatcher`) and, per replace, a `Replacer` (the text for one match, read from the original
  text around it). The editor never parses a pattern or a template; the matches are the find
  matcher's, so Turkish-tolerant matching follows the find's own rule (D-074: on by default for
  a Turkish UI or regional format only) and Match case and Whole words apply unchanged.
- **Replace all is one transaction, one undo group, built off the UI thread.** The background
  executor flattens the text (or reuses the count's), walks every match (the 100,000 kept cap
  does not apply), asks the replacer, builds one `ChangeSet` from the sorted edits (ALG step 8),
  applies it to a rope copy and measures the new longest line; the UI thread swaps the text in
  through `commit_prebuilt` (the reload's landing; no rope edit in place, no line measured:
  `ui_work` unchanged, pinned), `UserEvent::Command("replace_all")`, sealed on both sides, and
  hands the old rope's last handle to the background to free. Carets map through the change.
  A replacement that makes new matches is not searched again. When the text changed while the
  job ran, it runs again over the new text (at most 8 times), so it never lands on stale text.
  Identical replacements are counted but not edited. The editor method is
  `replace_all_matches` (beside `select_all_matches`): `replace_all` was already the crate's
  whole-text replacement (`set_text`'s body).
- **Replace (next).** With the main selection on a match (checked by the matcher on the
  background, from the selection's start), it is replaced as its own undo group
  (`Command("replace")`), the caret goes after the new text and find's own step selects the
  next match (wrapping); off a match it only steps (VS Code's first press). It lands only while
  the text and the selection are the ones it was asked for.
- **Read-only** is `EditorConfig::read_only` (a DDL view's text, a T2 preview), never the
  connection's state (CL-17): `ReplaceRefused::ReadOnly`, and a job that lands on an editor
  made read-only meanwhile lands nothing. A console on a read-only connection replaces (pinned in
  the app test). In the bar: the chevron is disabled, the open row's field is read-only, Replace
  and Replace all are disabled, the note says why; `editor.replace` still opens the row there,
  with the focus left in the find field.
- **Groups in regex mode only** (`TemplateReplacer`): `$1`…`$99` (two digits only while that
  group exists, so `$10` with one group is group 1 then `0`), `${n}`, `${name}`, `$&` and `$0`
  (the match), `$$` (a dollar); a reference to a group the pattern lacks, and any other `$`, stay
  as written; a group that took no part is empty. The `regex` crate's own `expand` is not used:
  it reads `$1Id` as a group named `1Id` (ALG test 2 needs `customerId`). Outside regex mode the
  text is literal (`$1` included). `\n`/`\t` escapes and VS Code's `\u`/`\l` case modifiers are
  not offered (no plan or mock row).
- **Preserve case** (off by default; the mock's `case-upper` toggle): VS Code's rule (all
  capitals, all small, leading capital, leading small), with **ASCII casing only** (ALG
  UI-EDIT-22's case rule for the editor and the machine-text rule: no locale's `i` mapping on
  SQL). A non-ASCII letter of the replacement stays as typed (`MÜŞTERİ` + `müşteri_no` →
  `MüşTERI_NO`, pinned). For the PO: a Unicode (root, locale-free) casing would give
  `MÜŞTERI_NO`; the ASCII rule was kept because the editor's other case operations are ASCII.
- **The bar** (NOTES M5 surface 6, D-M5-T2-10). A disclosure chevron (18 × 24, `text-2`, a Tab
  stop right before the find field) leads the find row; the find field now sits at 30 px with
  the row shown or hidden (the M3c bar had it at 12 px; the approved mock moves it once, never on
  a toggle). The replace row is a second 32 px row under the find row, the bar growing downwards
  (R-DF-8: the find field's bounds are equal with the row shown and hidden, pinned); its field
  lines up with the find field. `editor.find` keeps an open bar's row as it is; closing the bar
  hides it. Replace all's button carries its chord as a key hint; the note "✓ Replaced n · ⌘Z
  undoes all" (a polite status) lasts while the text is the one Replace all made.
  - **Tab order** (deviation from NOTES' line "find field → replace field → Replace → Replace
    all → close"): the window's order is the chevron, the find row (field, toggles, previous,
    next, Select all, close), then the replace field, Preserve case, Replace, Replace all. Close
    stays in the find row where it is drawn; making it last would need a Tab index that also
    moves it after the editor.
  - Clicking the chevron gives it the focus (GPUI focuses a clicked focusable element), so the
    focus never rests on a hidden control; a hide with the focus inside the row (no path today)
    gives the find field the focus.
  - Shift+Tab inside the find field does nothing (its `Editor` context binds it to
    `editor.outdent`, which the bar does not route): M3c behaviour, unchanged, recorded.
- **Keys** (R-M5-18, rows by Task 1b): `editor.replace` (⌥⌘F / Ctrl+H, `Editor`) asks the host
  (`EditorEvent::ReplaceRequested { seed, all: false }`, seeded as `editor.find`); the bar opens
  with the row and the focus in the replace field. `editor.replace_all` (⌥⌘↵ / Ctrl+Alt+Enter,
  `FindBar`, which both fields carry) replaces every match; from the editor (the palette) it
  asks the host (`all: true`), which replaces when the row is shown and opens it otherwise. Both
  are in `find_bar::ROUTED`. Enter in the replace field is Replace.
- **Performance (open item for the controller).** Measured on the 20 MB INSERT script
  (release, this machine, other builds running): the keystroke's call is 0.15–0.19 ms
  whatever the matches (≤ 2 ms asserted); the background half 0.11–0.46 s. The landing has no
  O(document) work (one match in 20 MB: 0.25–0.30 ms, ≤ 2 ms asserted) but is O(matches) in
  `hacivat-text`: the model snaps each replaced range to characters and inverts it for the
  history on the UI thread (each ≈ 1 ms per 10,000 matches), so 9,930 matches land in 2.6–3.5 ms
  and 476,625 (a match on every line) in ≈ 73–78 ms, one frame burst. The plan's "UI share
  ≤ 2 ms per keystroke" holds for the keystroke; the landing above ≈ 5,000 matches does not.
  Options: (a) accept it; (b) ALG step 8's "confirm first above 10,000 matches" (not in the plan
  or the approved mock; it needs PO strings); (c) a `hacivat-text` named exception that lets a
  prebuilt commit carry its snapped change and its inverse built off the UI thread. Undo of a
  large Replace all applies the change in place on the UI thread (and the fan-out's
  `large_file::after_edit` measured ≈ 100 ms after undoing 9,930 matches), as every undo does
  today.
- **Controller rulings on the open items (applied on top of `cd9fd51e`).**
  - **R-M5-62 (performance), option (a).** The landing of a Replace all is a one-off cost of
    an explicit action, not a per-keystroke budget. The perf test keeps the call ≤ 2 ms (and
    one match's landing ≤ 2 ms: no O(document) work) and asserts the landing ≤ 16 ms (one
    frame) up to 10,000 matches; above that it prints. **Task 43 carries:** option (c), a
    `hacivat-text` named exception that lets a prebuilt commit carry its snapped change and its
    history inverse built off the UI thread (the O(matches) landing, ≈ 73–78 ms at 476,625
    matches); and the ≈ 100 ms UI-thread undo of a large edit (`large_file::after_edit` in the
    fan-out after undoing 9,930 replacements, measured by this task).
  - **R-M5-63 (Preserve case, Turkish).** Never a mixed casing such as `MüşTERI_NO`: Preserve
    case re-cases the replacement only when every cased letter in it is ASCII; a replacement
    with a non-ASCII cased letter (`ş`, `İ`, `ü`) is inserted exactly as typed
    (`MÜŞTERİ` + `müşteri_no` → `müşteri_no`; `MÜŞTERİ` + `customer_no` → `CUSTOMER_NO`;
    pinned). Non-letters beyond ASCII (`€`) are not cased and do not count. The toggle's tooltip
    and accessible description say so (`hv-replace-preserve-case-tip`, EN and TR, TR for PO
    review); this supersedes the "MüşTERI_NO" line above.
  - **Shift+Tab in the find field (M3c bug, fixed here).** The cause was not
    `editor.outdent`: that row resolves in the field (it carries `Editor`) but its action is
    disabled there, so the key goes on to the workspace's Tab handler, which calls
    `focus_prev`. The field's focus handle was a Tab stop twice in each frame (the `TextInput`
    tracks its own handle, and the bar's wrapper tracked the same handle with `tab_stop(true)`);
    GPUI's `TabStopMap` keeps the later copy as the handle's position, so the step back landed
    on the earlier copy, the same field. The bar now makes each input its own Tab stop
    (`TextInput::set_tab_stop(true)`) and the wrappers track nothing, for the find and the
    replace field. Shift+Tab moves backwards from both (to the chevron, and from the replace
    field to close), Tab is unchanged, and the editor's own Shift+Tab still outdents
    (`shift_tab_leaves_the_find_fields_backwards`). The grid find bar (`results/find.rs`, not
    this task's file) wraps its field the same way and is a carry for its owner.
- **Fix round 1 (review of `f062e877`).**
  - **I1: "Replaced n" only for a commit.** `ReplaceStatus::done` is set only when
    `commit_prebuilt` answers `Some`. A Replace all that changes nothing (no match, only
    zero-length matches, every replacement equal to its match) edits nothing, adds nothing to
    the history and notes `ReplaceNote::Unchanged` ("Nothing to replace: no match would
    change.", no undo hint); a change that cannot be built (`from_edits` fails, a matcher
    answers a match before where it was asked or inside a character) or that the model vetoes
    notes `ReplaceNote::Failed` ("Nothing was replaced: the changes could not be applied.").
    A note holds while the text is the one it was made for. `editor.replace_all` is enabled
    only while a find bar can replace (`find_bar::replace_all_enabled`: open with its row, a
    query with matches, a writable editor; `console/commands.rs`, named line), and the bar's
    Replace all does nothing otherwise. Tests: `a_replace_all_that_changes_nothing_says_so_and_adds_no_undo`,
    `a_replace_all_that_cannot_be_built_fails_without_an_edit` (editor), and
    `replace_all_with_nothing_to_change_edits_nothing_and_never_says_replaced` (app); each checks
    that ⌘Z afterwards undoes the earlier edit only.
  - **m1:** Replace (next) while a Replace all runs is refused (`ReplaceRefused::Busy`) and
    cancels nothing.
  - **m2:** after `MAX_RETRIES` (8) reruns a Replace all stops with `ReplaceNote::GaveUp`
    ("Nothing was replaced: the text kept changing. Try Replace all again."); pinned with an
    open composition, which holds every landing.
  - **m3:** with several carets, Replace (next) only steps (the step selects one match),
    decided when asked.
  - **m4:** a new query (`EditorView::set_find`, so also closing the bar) drops a running
    replace job (`replace::on_query_changed`, a named line in `view.rs`).
  - **m5:** zero-length matches are passed over, as find passes them: a `^` query replaces
    nothing (and its Replace all is disabled, find counting no match).
  - **m6:** tests added: a CRLF document with `İ` and `ş` through a regex Replace all and its
    undo, byte-exact both ways; the `^` query; a Replace (next) whose editor becomes read-only
    before it lands.
  - **m7:** Preserve case is disabled in a read-only editor (`ToggleSpec::disabled`, a new
    field: `text-disabled` ink, no click, no Tab stop, `disabled` for assistive technology; the
    explorer's and the grid find bar's toggles pass `false`, named lines).
  - **m8:** the replace field's read-only state is set when the bar opens, shows its row and
    hears from the editor, never while drawing. The `Replacer` doc says when it is called and
    what `None` means.
  - **Grid find bar (carry fixed):** `results/find.rs` registered its field as a Tab stop twice
    the same way; the input is now its own Tab stop and the wrapper tracks nothing (named
    exception). `results_find.rs` `shift_tab_leaves_the_grid_find_field_backwards` fails with the
    old wrapper (checked) and passes now.

## m5-t08 — diagnostics field, gutter column, scrollbar marks and the hover card (UI-EDIT-18 editor half)

M5 Task 8 (plan v3 "Task 8", GC "Frames, layers and focus", design/m5-language NOTES surfaces
2 and 3, R-M5-13, R-M5-14, R-M5-41). Code: `hacivat-ui-editor/src/{diagnostics,hover}.rs`, named
lines in `view.rs`, `element.rs`, `gutter.rs`, `scrollbar.rs`, `fold_gutter.rs`, `scroll.rs`,
`paint.rs`, `a11y.rs`, `commands/{mod,selection}.rs`. Tests: `diagnostics_view.rs` (12) and
`hover_card.rs` (8), against fake services.

- **The field (`DiagnosticsField`).**
  - One `hacivat_text::AnchorSet<DiagId>` per `DiagSource` (`[_; DiagSource::COUNT]`, indexed by
    `source as usize`; no enum-map). Each item has two anchors, its ends, mapped `TrackDel`
    (start `After`, end `Before`; both `After` for a zero-length item), so typing at an edge
    never grows a squiggle. An item whose non-empty text an edit deleted goes.
  - **Deviation:** the items are a `HashMap<DiagId, _>` keyed by a counter, not the plan's
    `SlotMap`: the editor's manifest has no slot-map crate and M5 adds no dependency (GC
    "Dependencies").
  - **Pushes** (`EditorView::push_diagnostics(DiagnosticsPush { source, version, scope, items })`,
    named item) replace `source`'s items whose start lies in `scope` (a statement, bytes at
    `version`; `None`: the whole document). A push of an older version is rebased through the
    change log (the scope as a container range, the items through a temporary anchor set); one
    the log no longer reaches, or whose statement was deleted, is dropped (the service sends a
    fresh one). A push keeps at most 1,000 of its items (the most severe), since no more can be
    drawn.
  - **How the service feeds it is Task 39's.** `LanguageService::diagnostics` (the pull, T1b)
    stays as it is; Task 39 forwards the service's results (and the host's execution errors) as
    pushes. The fail-closed service pushes nothing, so nothing is drawn.
- **Timing (R-M5-13).**
  - A parse error whose range touches the statement holding the main caret
    (`LanguageService::statements`, the first span whose smart range holds the caret, ends
    included; without one, the caret's line) is **held**: not drawn, no glyph, no mark. It shows
    when a commit leaves the caret outside that statement (drawn in that commit's frame), or
    when 1,000 ms pass after the last edit (a timer re-armed by every edit while something is
    held). No edit since the editor opened counts as idle: an opened file's errors show at once.
  - **No blink (the PO's flicker rule).** A push that repeats a parse error already on screen
    (same range, severity, message and code) keeps it drawn, even with the caret in its
    statement: typing elsewhere in a statement with a shown error does not hide it. Only an
    exact repeat is kept (fix round 1 wording): an error whose range, message or code changed
    (the user typed inside it, or the parser now reports it elsewhere) is a new one and waits as
    any other does.
    `a_shown_parse_error_never_blinks_while_typing` pins it (mutation-checked: without the rule
    it fails). An error a push no longer has goes at once (truth before stillness).
  - Semantic and lint pushes wait 150 ms, each new one restarting the wait; safety and
    execution pushes apply at once.
- **Stale.** A push's scope is kept on its items as a container range. An edit inside or at the
  edge of an execution error's statement marks it stale (also when the edit came between the
  run and the push): drawn `text_3` wavy, no gutter glyph, its card says "Edited since it ran: this
  may no longer apply." (`hv-diag-stale`). The host's next push for the statement (a re-run)
  removes it, whatever the outcome.
- **Limits.** At most `MAX_DRAWN` = 1,000 items are drawn: the most severe first, then in text
  order (`five_thousand_warnings_render_one_thousand`: an error further down still shows). At
  most `MAX_RUNS_PER_LINE` = 20 squiggles per line, the most severe first.
- **Drawing (R-M5-41, NOTES cross-cutting 1).**
  - Squiggles are painted with `Window::paint_underline` after the text (inside the text
    area's mask), not as `TextRun` underlines: the shape cache keeps its keys, so a push never
    re-shapes a line (no layout churn, no flicker). Errors red wavy, warnings amber wavy, info
    1 × 1 blue dots every 2 px, hints three 2 × 2 `text_2` dots at the range start, stale
    `text_3` wavy; 2 px under the baseline. A zero-length range is one cell (the advance).
  - **The gutter is 72 px** for three digits (D-M5-T2-4): `GUTTER_BASE` 58 → 72, the 14 px
    diagnostics column always reserved, so the code never shifts. The column's glyph sits at
    x = 22, 12 px wide: beside the mark column (the ▶ at 6–22, the run marks and M4b's secret
    key at 8–20), the numbers (right-aligned 14 px from the gutter's edge, so three digits start
    past 34) and the fold chevrons (the last 14 px), never over them
    (`diagnostics_column_never_covers_a_secret_mark_or_the_run_glyph`). It shows a row's most
    severe item (a folded header: of the lines it hides too): `circle-x` red, `triangle-alert`
    amber, `info` blue; never for hints, stale items or execution errors (D-M5-T2-5: the M3c
    failed mark says those). The glyph is an `Image` named "Warning: …" (`hv-diag-a11y`) with a
    tooltip listing up to three messages and codes ("2 more on this line"); the tooltip is a
    small view of its own (as the line marks' is), so long messages wrap.
  - The scrollbar track gets a 3 px mark across it (1 px in from each side) per drawn item
    in its hue (stale `text_3`, none for hints), the worst per pixel row, runs merged; painted
    over the execution marks and under the find ticks, only while the document is taller than
    the view (as the other marks).
  - A folded header's inlay is followed, 6 px on, by the error badge: `circle-x` 12 px red and
    the count in mono 11 ink (`hv-diag-fold-badge`, its tooltip and name; stale errors are not
    counted). Its width joins the inlay's, so end-of-line statuses keep clear of it.
  - Named lines for the tests: the ▶ and the fold chevrons got `debug_selector`s
    (`gutter-run-N`, `fold-chevron-N`); the glyph `diag-glyph-N`, the badge `fold-badge-N`.
- **Next / previous problem.** `editor.next_problem` / `prev_problem` (filled rows) move the
  caret to the next (previous) drawn problem's start after (before) the caret, hints left out,
  wrapping. The commit's reveal opens a fold hiding it. A new `ScrollState::center` (named item)
  makes that reveal centre the line when it is out of view (`ScrollState::center_line`); a line
  already in view does not move (the Still Focus Rule's least-amount exception). The focus stays
  in the editor; the problem is said politely ("Warning: …, line 12", `hv-diag-at-line`).
- **The hover card.**
  - **Content.** The editor's own diagnostic part (`diagnostics::hover_part`: the most severe
    drawn item at the offset, ends included; message, code, the stale line, Apply fix for its
    first fix) opens the card at once; the service's answer (`LanguageService::hover`) joins it
    when it arrives. A diagnostic part from the service replaces the editor's; two parts at
    most. `HoverPart` gained `stale` (named item) so a stale part's glyph is `text_2`.
  - **Opening (R-M5-14).** The pointer resting 500 ms over the text (the card's own timer:
    `REST`; never `Tip`'s delay) asks at that offset; moving within the card's range keeps it.
    `editor.show_info` asks at the caret; `editor.show_problem` opens the caret's diagnostic
    without asking. A second `show_info` (or `show_problem`) while the card is open moves the
    focus onto its first button, else onto the card.
  - **Closing.** Typing (and any text change); `editor.escape` in the editor (a named line in
    `selection::escape`: the card closes first, nothing else happens); Escape on the card; the
    pointer leaving the range and the card for `GRACE` = 300 ms (a pointer card); the caret
    leaving the range (a keyboard card); a press in the text (a pointer card); the editor's blur,
    unless the focus went into the card; the window deactivating; a composition starting;
    `set_language_service`.
  - **Placement.** As the completion popup's (ADR `## m5-t07` "Placement"), computed by the
    editor, not `AnchorHold`: the frame after the card opens measures it (`layout_as_root` at its
    width) and draws nothing, then asks for the next frame (`frame::request_next_frame`). Above
    the line when it fits under the code area's top, else below down to the host's bottom
    (`set_popup_bottom`), else the roomier side. Kept until a window resize; the edge at the line
    is the anchor, so a late part grows the card away from the line (`hover_side_is_chosen_once`).
    Its height is capped at the room on its side and at the code area's height less two rows
    (A4); the body scrolls, the footer stays. A scroll moves it with its line; a line scrolled
    away or a side with less than 48 px of room closes it. x is the token start − 12 px, clamped
    to the window; width 440 px (at most the window − 24).
  - **Layers and focus.** `deferred(anchored(..))` priority 2 (over the completion popup),
    `.occlude()`, left and right presses stopped. Wrapped in `focus_home` (primary: the editor),
    and the close path itself focuses the editor when the focus was in the card
    (`hover_focus_returns_to_the_editor_on_escape_and_on_close`): never the window root. The
    buttons are not Tab stops of the window; the card's own key handler cycles them with Tab and
    Shift+Tab, wrapping. A button's action: a fix is asked of the service (`apply_fix`) and its
    edits land as one `input.apply_fix` undo group when the text is still the asked version
    (else nothing changes and "The fix wasn't applied…" is said); a service action is emitted as
    `EditorEvent::HoverAction(id)` (named item) for the host. Either closes the card.
  - **Accessibility.** The card is a `Tooltip` named for its first part's title; its rows, the
    verbatim text, the source line and the second part are its description. The diagnostic
    under the main caret joins the editor's own description (`a11y::declaration_of`, named
    lines).
  - Footer: "⌃J again moves into this card" / "esc back to the editor" (`hv-hover-focus-hint`,
    `hv-hover-back-hint`), the chords from the host's `ShortcutHints`.
- **Deviations from the mocks** (for Task 44's shots review).
  - `wrench` and `lightbulb` are not bundled: Apply fix has no glyph, and a hint part uses
    `info` in `text_2`. Task 44 may add them.
  - The diagnostic part shows no "Fix: write `…`" line (the fix's description is the service's;
    Task 40).
- **Named exceptions (tests pinned to the old behaviour).**
  - The four rows are commands now: `seams_m5.rs` (`FILLED_BY_T8`), `m3b_seams.rs` (4 stubs
    left), `commands.rs` (comment: with no diagnostics they move nothing); app
    `seams_m5.rs`.
  - The 72 px gutter: `gutter_scene.rs`, `view_scene.rs`, `find.rs` (a press at x = 70 is in the
    gutter now: 84), and the app tests and shots that compute the mark column from the gutter's
    width. Task 44 carries the 58 → 72 supersede list for the shots.
- **Left to Task 39.** Feeding the field from the real service and the execution errors; the
  service's hover content (server well, source lines, Reveal); "Checked when the caret leaves
  this statement" (`hv-diag-deferred`, not shown by the editor). **Task 40:** fix descriptions
  and the problems panel's Apply fix. **Task 44:** VoiceOver on the card and the glyphs, the
  shots.

### m5-t08 fix round 1 (review of d7274f6c: 3 Important, minors)

Where it differs from the bullets above, this wins.

- **I1: a card the focus left closes.** Each of the card's focus handles (the card, its buttons)
  gets an `on_focus_out` listener (`hover::watch_focus`, made once per handle when the overlay
  renders). When the focus leaves the card for anything other than the card or the editor
  (another pane, a dialog, the window's next stop), the card closes and the focus stays where it
  went; coming back to the editor does not bring the card back. Every close from a frame
  (`close_later`: its line scrolled away, no room on its side) now goes through `close_in` with
  `defer_in`, so a card holding the focus gives it back to the editor, never to a handle no frame
  draws. A card whose content a push empties while the focus is in it is marked and closed by the
  next frame the same way. Tests: `the_card_closes_when_the_focus_leaves_it_for_another_stop`,
  `a_focused_card_whose_line_scrolls_away_returns_the_focus` (both fail with the fix disabled,
  checked).
- **I2:** `no_red_except_errors` reads the glyphs' hues as drawn (`icon_record`/`icon_take`):
  `TriangleAlert` amber, `Info` blue, then exactly one red icon, the error's `CircleX`.
- **I3: squiggles are clipped before they are painted.** Each run is clipped to the visible text
  area (a long line's statement-wide run, a run scrolled sideways); a hint's dots draw only when
  its start is in view; a row's info runs are merged before their dots are painted, so a frame
  paints at most one dot per 2 px of the visible width per row
  (`dotted_runs_are_clipped_to_the_view_and_merged`: a 20,000-character line with one info, and
  60 lines × 20 overlapping info runs). The rows are swept once (an active list over the items in
  text order), not scanned per row; the glyph rows are built without a search.
- **Minors.**
  - Debounced semantic and lint pushes keep only the latest per (source, scope); a
    whole-document push supersedes every waiting one of its source.
  - A push's scope is half-open: an item starting at the scope's end is the next statement's,
    except a zero-length item right there (a missing token at the end)
    (`a_push_keeps_the_next_statements_items`).
  - An open card follows the field (`hover::diagnostics_changed`, after a push and after the idle
    release): a changed diagnostic is shown as it is now, a removed one leaves the service's part
    only, and a card left with nothing closes (`an_open_card_follows_a_push`).
  - **Apply fix is for Safe fixes only, by contract:** the card offers its first entry of
    `EditorDiagnostic::fixes`, whose doc now says a service lists only `Safe` fixes there (R-M5-12;
    Task 40 keeps to it). The editor cannot tell a fix's safety itself (`FixId` is opaque).
  - Without the host's `ShortcutHints`, the footer names the command (`hv-cmd-editor-show-info`,
    `hv-cmd-editor-escape`) instead of an empty key (`the_footer_names_the_command_without_key_hints`).
  - The scrollbar's diagnostic marks are built only when the track draws marks.
  - DESIGN.md's gutter width (the `editor-gutter-width` token and the prose) is 72px;
    `cargo xtask tokens` regenerated `generated.rs` (the token is not read by code: the editor's
    `GUTTER_BASE` is).
  - Tests added: Next problem onto a line in view moves the caret only and announces "…, line 6"
    (`next_problem_in_view_does_not_scroll_and_is_announced`); F8, ⇧F8 and on macOS ⌃⌥⌘↓/↑
    resolve through the shipped keymap and reach the problem
    (`f8_and_the_mac_pair_reach_the_problem_through_the_keymap`); Tab cycles two buttons and
    wraps, and Reveal reaches the host as `EditorEvent::HoverAction(42)`
    (`tab_cycles_two_buttons_and_the_service_action_reaches_the_host`).
- **Recorded, not changed.**
  - *Paste over a squiggle:* a paste that replaces exactly an item's text keeps both anchors
    (`TrackDel` only drops an anchor a deletion spans), so the item stays over the pasted text
    until the next push; a paste over a larger range drops it.
  - *Soft wrap (Task 12b):* a zero-length item at a wrapped row's end draws its cell on the row the
    offset maps to; Task 12b decides which visual row owns a wrap boundary.
  - *Fold badge:* the badge's width joins the inlay's, so end-of-line statuses on a folded header
    shift right by it; the badge never shifts the text.
  - *One-frame card lag:* a card's first frame measures and draws nothing (as the completion
    popup's); a part arriving later is drawn in the frame after its reply lands.

## m5-t47b — the Plan tab: tree, table and raw text (HV-EXEC-13 views)

`hacivat-app/src/results/explain_view.rs` (design/m5-language NOTES surface 9, approved by the
PO). The plan comes from `exec_ui::explain` (ADR 0006 `## m5-t47b`).

- **The tab.** `ActiveResult::Plan` (named variant in `results/tabs.rs`): the strip draws a
  `list-tree` "Plan" tab right after Output once an explain opened it
  (`ConsoleResults::show_plan`); `results.next_tab`/`prev_tab` step Output → Plan → results;
  the strip's fit counts it with Output (never pushed into "+N"); a console that only explained
  shows its tile and lands the keyboard in the plan. A new explain replaces the plan; the tab
  stays until the console closes (no close button in M5).
- **Toolbar** (the Overflow Rule bar): the view switch Tree · Table · Raw text (pinned; its
  compact form drops the words; one Tab stop, the pressed segment; ← and → move and press,
  Enter and Space press; an `A11yNode` radio group); the note (pinned, the bar's wrapping
  stage); the engine (mono `text-2`, connection data, leaves first) and Copy (a `Tool` button,
  not a Tab stop, into ⋯ next; it copies the server's plan text whatever the view). The ANALYZE
  note's time is the root's measured total (`PlanTree::timings`), else the wall clock, to one
  decimal in the format locale. Its ✓ is a `text-2` check glyph (no green: Hue Is Meaning).
- **Tree: the M4 tree widget** (`## m4-t08`), not a new one: `TreeView<PlanModel>`, keys
  `(explain token << 64) | node index`. Its keyboard, scroll anchoring, a11y tree and type-ahead
  are the explorer's. **Still Focus (R-DF-8):** expanding a node inserts its rows below it and
  the widget keeps its first visible row by key, so the node and the rows above it never move
  (`expanding_a_node_grows_downward_and_keeps_the_rows_above_still`). Plans of up to 2,000 steps
  open fully expanded, larger ones three levels deep. A row is the operation (data: an engine
  term, never translated), `type_text` = object (`name alias · index`) and condition (the first
  of `Hash Cond`, `Merge Cond`, `Index Cond`, `Recheck Cond`, `Join Filter`, `Filter`,
  `attached_condition`, `condition`, `detail`; whole in the tooltip), and the meta `rows N ·
  cost N · T ms` (or `never executed`, the row dimmed). Texts are formatted when a row is drawn
  (only rows on screen), with the catalog the model holds; a language switch rebuilds the model
  in the same view (expansion and cursor kept by key). **Deviation:** the widget's row anatomy
  draws the meta at 11 px `text-3`, not the mock's ink time and 56 × 6 share bar; the share bar
  is drawn in the table's Time column. Changing the widget's row anatomy for one host was not
  worth a shared-crate change in a W3 task.
- **Table.** One row per step in tree order (`PlanTree::depth_first`; the operation indented 14
  px per level), Object, Est. rows, Cost, Rows, Time, Loops; 30 px header, 21 px rows with
  `seam-soft` lines, numbers right-aligned mono in the format locale (`hv-plan-num`, Decimal),
  `hv-plan-none` ("—") where the engine gave none. Each row is focusable; only the cursor row
  is a Tab stop (one stop for the table); ↑/↓, Home/End, PageUp/PageDown move the focus. The
  body is virtualized (rows on screen ± 4, plus the cursor row, spacers between) inside a
  **`FollowFocus`** container, every row a `focus_probe`: the focused row is shown by the least
  scroll and a shown row never scrolls
  (`the_table_follows_the_focused_row_by_the_least_scroll`). With ANALYZE the Time cell carries
  the neutral share bar: the step's own time over the statement's (`text-2` on `seam-soft`,
  tooltip "Share of the time: N%").
- **Hue Is Meaning.** Nothing in the plan is red or amber: the costliest step is ink like the
  others, its share neutral (`a_costly_step_is_never_red`, scene-check: no `red`/`red-tint`
  quad in the table, one `text-2` bar per step that ran). Never-executed steps are `text-3`.
- **Raw text.** The server's text verbatim (data, mono), wrapped (no Hacivat surface scrolls
  sideways), the first 1,000 lines / 256 KB drawn with a note saying so (Copy copies it all);
  focusable, ↑/↓/PageUp/PageDown/Home/End scroll it. A plan Hacivat could not read opens here,
  Tree and Table disabled with their reason, the note `hv-plan-raw-note`; a plan over the
  limits (`TooLarge`, `TooManyRows`) says so (`hv-plan-raw-large`, `hv-plan-raw-rows`) and is
  never parsed (`a_plan_larger_than_hacivat_reads_is_never_parsed`).
- **States.** While the `EXPLAIN` runs: the static amber run marker and "Explaining the
  statement…" / "Running the statement with ANALYZE…"; then "Stopped", the server's refusal
  (its message verbatim under "The server's message, as it came"), a lost connection, or the
  session's other failures. Refusals before anything is sent are said (toast and the editor's
  announcement), and no Plan tab opens.
- **Entry points.** Palette only (NOTES chords table; plan Files line). **Not done here:** the
  editor toolbar's Explain ▾ menu of NOTES surface 9 (ledger: "Explain ▾ and Format go in the
  editor toolbar"). It changes the console toolbar every M3–M4b shot draws and needs the
  statement's class before the menu opens (ANALYZE disabled for a non-read, D-M5-T2-14); it is
  left to the task that adds the toolbar's Format button, or to a controller ruling, with
  `exec_ui::explain::explain(console, mode, cx)` as its action.

## m5-t12b — soft wrap (UI-EDIT-07; UI-EDIT-05 step 7; UI-EDIT-08 step 2; D-071)

M5 Task 12b. Tests: `hacivat-text/tests/wrap_map.rs` (the plan's `wrap_map_round_trips_offsets`,
`ui_edit_07_test_4_breaks_after_the_comma`, `height_estimate_error_is_bounded`, plus
`an_edit_keeps_the_measured_rows_elsewhere`, `folds_hide_every_row_of_wrapped_lines`) and
`hacivat-ui-editor/tests/wrap.rs` (the plan's seven gpui tests, plus
`toggling_wrap_keeps_the_caret_row_still`, `resizing_the_pane_keeps_the_caret_row_still` and,
under `scene-check`, `marks_across_a_wrap_point_paint_on_both_rows`). Code:
`hacivat-text/src/display/wrap.rs` (new bodies), `hacivat-ui-editor/src/wrap.rs` (new bodies);
named lines in `hacivat-text/src/display/{height,scroll,mod}.rs` (the `Wrapped` height map, the
anchor's wrap row) and `selection.rs` (`SelectionRange::moved_to_goal`), and in
`hacivat-ui-editor/src/{element,paint,scroll,gutter,fold_gutter,layout_cache,marks,preview,
diagnostics,find,hover,ime,view,config,lib}.rs`, `completion/popup.rs`,
`commands/{mod,movement}.rs`; the stub-row tests (`tests/{seams_m5,m3b_seams}.rs`, named
exceptions); FTL block `## m5-t12b`; two app lines (`console/view.rs::editor_config`,
`settings_ui/rows.rs::apply_editor_settings`) map `editor.soft_wrap` into `EditorConfig`.

- **The model.** Wrapping is a display concern over one shaped line per buffer line: the wrap
  map (`hacivat_text::display::wrap_line`) cuts a line into visual rows by display width (East
  Asian wide 2, combining 0, tabs to their stop on the logical line, a visible control its
  chip's name + 1); the element shapes the line once, as before, and draws visual row `k`
  as the line's x range from row `k`'s start to row `k + 1`'s, clipped and moved onto the row
  (`RowLayout::subs`; `paint::text` paints the pieces once per row under a content mask). No
  layered wrap/fold map over the whole document (UI-EDIT-07's decision): the rows of lines
  never laid out are estimates.
- **Break rules** (UI-EDIT-07 step 6): after whitespace, after `,`/`;`, before and after an
  operator run, around a wide character; whitespace hangs past the edge (it never starts a
  row); a token longer than the row breaks between graphemes. Continuation rows hang one
  indent unit (the tab size) past the line's indentation, at most 40 % of the width. Lines over
  64 KB or 10,000 UTF-16 columns never wrap (UI-EDIT-09 step 6: the long-line window stays,
  so P11's 100k-character line keeps the M3 window path). The row width is the text area less
  the 8 px inset, the 8 px track and one cell for the caret.
- **UI-EDIT-07 test 4.** At 20 columns `SELECT customer_id, order_id FROM t` breaks after
  `customer_id,` (the space hangs; the comma is column 19). alg/25's sentence also says "and
  before `FROM`": its 35-character example cannot need a second break at 20 columns (the rest,
  15 cells, fits a 16-cell continuation row), so the test shows the second break with
  `SELECT customer_id, order_id, amount FROM orders` instead. The plan's value (the break after
  the comma) is kept as written.
- **A wrap point belongs to the row it starts** (the carry of `## m5-t08`): a caret, a
  zero-length diagnostic and an IME position at it draw at the continuation row's start (after
  its indent). A click past the end of a row that is not the line's last stays on it (the
  boundary before its last grapheme), so the caret never jumps to the next row's start. Home
  and End stay logical-line moves (M3a's), a deliberate simplification.
- **Estimates and their bound** (UI-EDIT-08 step 2). `WrapMap::build` scans the bytes once for
  the line breaks and estimates only the lines longer than the width: `1 + ⌈(chars − cols) /
  (cols − hanging)⌉` from the character count and the indentation (no shaping, no scan of the
  text past its indentation). Layout measures every line it lays out and the map keeps the
  measure (`WrapMap::measure`); an edit re-estimates only the lines it touched (fix round 1:
  the edits grouped by the old lines they touch, each group's new lines estimated from one scan
  of their bytes, the list rebuilt once for any number of edits) and shifts the others, a
  layout's measures between the edits kept (`many_edits_keep_the_measures_between_them`). alg/25 names no number for
  "bounded error"; Task 12b's bound: for a line of one-cell characters without tabs, laid-out
  rows ≤ 2 × estimate + 2 (any two consecutive rows hold more than a continuation row's
  width, and the hanging indent is at most 40 %). Tabs, wide characters and long hanging
  whitespace can make the estimate low or high; those lines are exact once laid out, and an
  estimate only ever moves the scrollbar thumb: the scroll anchor is a row (line, wrap row,
  offset), so a correction above the view moves no content (UI-EDIT-08 test 3, in
  `height_estimate_error_is_bounded`). After the whole file has been scrolled through, the map's
  height is the laid-out height exactly.
- **Height map.** `HeightMap::Wrapped` = the chunked map's hidden runs plus the visible lines of
  more than one row with a prefix sum of their extra rows: `y_of` stays O(log n);
  `line_of_row` is a binary search over lines on top (O(log² n)); `rows_of(line)` is 0 for a
  hidden line. Folds hide whole logical lines, wrapped or not; a folded header wraps like any
  line and its inlay and underline sit on its last row. `ScrollAnchor::wrap_index` (always 0
  before) is now the anchor's row inside its line; `from_y`, `y` and `snap_visible` read it.
- **Threading and cost.** All on the UI thread, bounded: soft wrap is off in every tier above
  0 (R-M5-42; T0 is ≤ 4 MB with no line over 64 KB), so the one O(n) pass (`build`: one scan of
  the bytes counting each line's bytes, characters, UTF-16 units and indentation, no rope
  lookup per line) happens when wrap turns on, the width changes (every frame of a live
  resize) or the text is replaced, and a frame wraps only the lines it lays out plus, for a
  reveal or a pin, the lines one view above the caret. Nothing per keystroke is O(document)
  except the height map's prefix sum over the wrapped lines (O(wrapped lines)). Measured
  (`wrap_upkeep_at_four_megabytes_stays_cheap`, release, `HACIVAT_PERF=1`; 4 MB, all 51,782
  lines wrapped at 40 columns): `HV-FACT m5-t12b wrap_build_4mb_ms=3.54
  keystroke_worst_us=174` (apply plus the height map). Fix round 1 (the grouped apply, the
  rows before the first edit kept in place), median of 200 keystrokes over three runs at load
  ~30: `apply_p50_us=28`, `height_map_p50_us=109` (worsts 70–84 and 154–576 µs: load); the
  test now bounds the median keystroke at 1 ms. A first version that looked each long
  line up in the rope took 45 ms there; the single pass replaced it, and a test pins that the
  pass and the per-line estimate an edit uses agree (`the_build_agrees_with_the_per_line_estimate`).
- **Estimates never place the anchor** (fix round 1, C1; the first version's "known limit" was
  wrong). The estimate is a lower bound for words that pack badly, so placing the anchor by it
  (`from_y`) lands inside a line the frame then measures longer, and the content jumped by the
  difference once per line (the review counted 21 jumps of 166 px on 4 px wheel steps).
  Every scroll up (`EditorView::scroll_by`: the wheel, the drag past the top edge, Page Up)
  first measures the anchor's line and the rows the move passes (`⌈|dy| / lh⌉ + 1` rows above
  it); a frame whose wrap changed measures the view and one more above the anchor before it is
  placed; reveals and the R-DF-8 pin measure a view above the caret. Scrolling down lands in
  lines the view already measured. Test: `rv_wheel_up_into_unmeasured_lines_moves_by_the_delta`
  (1,500 steps of 4 px, every one moving the content 4 px). A scrollbar drag to an absolute
  position still places by the estimates (a jump anyway); the thumb can move a little while
  lines are measured (known; it never moves the content).
- **The Still Focus Rule** (R-DF-8). A frame whose wrap differs from the last frame's (the
  command, the setting, a resized pane, a tier change) measures the lines above the caret and
  puts the caret's row back at the y the last frame drew it at, when it drew it
  (`wrap::pin_of`, `ScrollState::pin_row`). When the caret was not drawn (fix round 1, I1): a
  new width keeps the top row's text at the top (the anchor's row start mapped through the new
  wrap, `wrap_index = new.row_of(old.starts()[wrap_index])`, its offset kept;
  `rv_resize_with_the_caret_out_of_view_keeps_the_text_still`); only a toggle resets the wrap
  row to 0 (UI-EDIT-08's soft-wrap-toggle edge case). A new wrap also starts from the text's
  left edge (`scroll_x` 0). Tests toggle on and off and resize 420 → 360 → 520 → 300 → 420 px
  with the caret's y asserted equal every frame.
- **No sideways scroll for wrapped rows.** While wrap is on the horizontal reveal keeps no margin
  and a wrapped row's width counts at most the view's, so a caret near the right edge never
  scrolls the text sideways (found by the click test: the M3 8-column margin pushed the rows
  under the gutter). An unwrapped long line still scrolls as before.
- **Vertical moves** go by visual rows (`wrap::vertical`, through `SelectionRange::moved_to_goal`:
  the goal x is the x on the visual row, hanging indent included). The rows of the lines passed
  are wrapped from the text (so a line never laid out moves exactly too); a fold is one step;
  the text's edges as before. Page Up/Down move by visual rows. `editor.add_caret_above/below`
  still go by logical lines (a carry: multi-cursor creation by visual rows, UI-EDIT-05 step 4).
- **Everything that draws at a position goes through the row**: carets
  (`FrameLayout::point_for_offset`), the selection, the IME underline and the wells
  (`FrameLayout::spans`, one span per visual row), `bounds_for_range` (the IME candidate window:
  the row of the range's start, to that row's end), hit-testing (`offset_for_point`,
  `clamped_offset_for_point`, `offset_on_row`), the squiggles (each item on every row it covers,
  a zero-length one on the row its offset starts), the find outlines and the band's exact tint
  (`rects_for_range`), the band's full-row tint (all the line's rows), the hover card's and the
  completion popup's anchors (the caret's row), the end-of-line statuses (the last row), the
  gutter's bars (`GutterCtx::bottom_of` to the last row). The gutter numbers a line on its first
  row only (`OverlayRow::rows`; `continuation_rows_have_no_line_number` reads the numbers the
  gutter painted, recorded under `test-support`: `take_painted_numbers`).
- **The switch.** `EditorConfig::soft_wrap` (D-071: false) starts each editor; a changed setting
  sets every open console's editor (`apply_editor_settings`), an unchanged one keeps what the
  command made of it; `editor.toggle_soft_wrap` (⌥⌘Z / Alt+Z, R-M5-18) flips one editor and says
  "Soft wrap on/off"; in Reduced mode it flips nothing (fix round 1: a silent flip nobody could
  see) and says "Soft wrap is not available in Reduced mode (a large file); nothing changed."
  (`hv-editor-soft-wrap-*`). Turkish copy says "satır sarma" (fix round 1, controller's call,
  PO may override): "kaydır" already means scroll in the Turkish file; the command's title
  (`hv-cmd-editor-toggle-soft-wrap`, Task 1b's row) follows, a named exception. The DDL viewer's
  read-only editor follows `editor.soft_wrap` too (created with it; `apply_editor_settings`
  updates the open ones through `ddl_view::editors`). `EditorStatus::soft_wrap` is `Off`/`On`/`Suspended` (on, but the
  tier forbids it) for Task 41's status segment; `EditorView::{soft_wrap, set_soft_wrap}` for a
  host's View menu. The Settings row is Task 42's (`every_m5_key_has_a_row_and_a_search_hit`);
  the View menu item and the status segment are Task 41's.
- **Fix round 1 (review of 8ccd0f45).** The reviewer's hostile tests are kept as
  `hacivat-ui-editor/tests/wrap_review.rs`. Besides C1 and I1 above:
  - *I2, paint cost.* Each visual row used to paint the whole shaped line under a clip mask, and
    every row did so, on screen or not (a 9,500-character line: 5.87 ms a frame in release,
    140 ms in debug). A wrapped line's pieces now end at its row starts (`RowBuild::build`
    flushes there), so a row paints its own glyphs only, and a row outside the text area paints
    nothing (no mask needed). `rv_long_wrappable_line_frame_cost` bounds a wrapped frame at 4 ×
    the unwrapped one + 20 ms (debug: 12.8 ms vs 2.7 ms, 245 rows).
  - *I3, a caret in hanging whitespace.* Whitespace keeps hanging past the edge (a break inside
    a run of spaces would start rows with blanks and move text when a space is typed), and every
    x drawn on a wrapped layout (carets, selections, the IME's bounds, the anchors) is clamped
    to the row's right edge, the track's and a caret's room kept (`FrameLayout::cx`,
    `wrap_right`): typing spaces at a wrap point keeps the caret visible at the edge until the
    next character starts the next row (`rv_caret_in_hanging_whitespace_stays_visible`). A long
    line's window, which scrolls sideways, is not clamped.
  - *Minors.* `wrap::vertical` caches the passed lines' rows in a map.
- **Fix round 2 (re-review of 580e9bea).** The reviewer's tests are kept as
  `hacivat-ui-editor/tests/wrap_review_fr1.rs`.
  - *I1, residual.* A wider pane with the caret out of view still moved the top text:
    `snap_visible` clamped the anchor's wrap row to the line's new (smaller) row count with the
    new map before the remap ran. The remap (the anchor's row start through the new wrap, its
    offset kept) now runs right after `wrap::pin_of`, before the anchor's line is measured or
    snapped; the later remap is gone, and only a toggle resets the row. Tests: 420 → 800 px
    (`fr1_widen_with_the_anchor_deep_in_a_line`) and a live drag 420 → 300 → 760 → 420 px in
    4 and 8 px steps (`fr1_resize_drag_caret_out_of_view`: the top text never moves more than
    one row, what rewrapping itself can do).
  - *D1, drag-select past the top.* `mouse::drag` hit-tested the pointer where it was, so a
    pointer 400 px above the text selected a row far above the view, and the caret's reveal
    jumped there. Past the top or the bottom the pointer is now hit-tested on the edge row in
    view (its y clamped to the text area, its x kept); the overshoot still sets the autoscroll's
    speed, and below the text's end the selection still reaches the document's end
    (`fr1_drag_select_upward_at_speed`: 0 jumps over 600 moves, each move scrolling 3 rows).
- **Carries.** T41: the status segment from `EditorStatus::soft_wrap` and a View-menu item
  calling `set_soft_wrap`. T42: the `editor.soft_wrap` Settings row. T43: P11 (typing p95 and
  the long-line keystroke with wrap on). Multi-cursor "add caret above/below" by visual rows and
  Home/End on a visual row (VS Code's) are not done. Fix round 2: each visual row has its own
  shaped pieces (cut at the wrap map's starts, fix round 1 I2), so nothing is clipped at a
  row's edge any more: a glyph whose fallback font is wider than the cells the wrap map gave it
  (an emoji or CJK glyph from a fallback font) draws past the row's end into the room kept
  right of it (8 px and one cell) and, past that, is cut only by the text area's edge. That is
  accepted: the overflow is a fraction of a cell, on the row's own y (never over another
  row's text), and the caret and selection stop at the edge (I3). A right-to-left run that
  crosses a wrap point is cut in logical order, each row shaped as GPUI shapes any piece
  (carry: bidi line breaking, UAX #9 per paragraph, with the i18n pass).

## m5-t46 — the band's string-prefix rule reads token info (controller carry C-M5-2)

`m5-t00a` fix round 2 made a letter (or `&`) typed right before a quote drop the carried Run
preview band, because it may make a string's prefix (`E'…'`, `B'`, `X'`, `N'`, `U&'`,
`_utf8mb4'`) and change how the string reads. The rule read characters only, so it also fired
before a string's **closing** quote: typing inside a string (`'ab|'`) on a document over the
same-frame cap dropped the band on every keystroke until the worker's answer (a flicker; the
truth rule held, the stillness did not).

- **Token info in the answer.** `CaretReach` gains `closing_quotes`: the bytes of its smart range,
  within `CLOSING_QUOTE_WINDOW` (4 KiB) of the caret, holding a `'` or `"` that closes a quoted
  token (a string of any prefix, bit and hex strings, quoted identifiers). The SQL service
  (`hacivat-sql-editor/src/preview.rs`, `reach_of`) reads them the way the splitter reads the
  statement: lexed from the statement's start, which must be in the initial state
  (`split_start_at`), and only when no client command and no `COPY` data lies in it (where the
  splitter's lexing restarts); a little past the window is lexed so a doubled `''` is seen, and
  only tokens that end inside the window count. Otherwise the list is empty.
- **The band** (`hacivat-ui-editor/src/preview.rs`): `Reach` carries the list, mapped with every
  edit (a quote moves with text typed before it and goes with its own deletion, `TrackAfter`);
  **any deletion since the answer empties it** (what closes what is then unknown). The prefix
  rule (`moves_token`, through `moves_boundary_in`) is skipped only when the quote right after
  the typed text is one of them. Everything else is unchanged: a letter before an opening quote,
  before any quote of a service that names none, after a `\` or next to a `$`, and every other
  boundary-moving character still drop the carried band; the edits after a statement's end use
  the old rule.
- **Unknown context** (`preview_alike`): the list is part of `CaretReach`, and the reach is kept
  only when every reading names the same one, so readings that disagree about which quote closes
  a string (backslash escapes) carry nothing.
- **Tests.** `a_letter_before_a_closing_quote_makes_no_prefix` (unit, `hacivat-ui-editor`: the
  rule with and without token info; every prefix before an opening quote still moves a
  boundary); `a_letter_typed_before_a_closing_quote_keeps_the_carried_band` (`preview_truth`,
  over the cap: two letters before `'ab'`'s closing quote keep the band in each keystroke's
  frame and the worker agrees; `E` before the opening quote still drops it); the existing
  `a_letter_typed_before_a_quote_drops_the_carried_band` and the carry property
  `a_carried_answer_is_drawn_after_edits_only_where_run_answers_the_same` stay green.

## m5-t46-fr1 — review fix round 1 (C-M5-2; supersedes the m5-t46 points named below)

- **I1: no lexing on the UI thread (supersedes "Token info in the answer").** `reach_of` lexed the
  statement again from its start for every caret answer (44 ms on a 17 MB line, measured by the
  review; once per reading with the context unknown). The closing quotes are now read from the
  snapshot's own lexing (`doc.lexed().tokens_in` over the caret's 4 KiB window, a binary search),
  only where that lexing is the splitter's: the splitter lexed nothing again before the window's
  end (`DocSnapshot::split_reads_lexed_before`, O(1); a client command, `DELIMITER` or `COPY`
  data before it make the list empty, the old rule). The `hacivat-sql-editor` preview module's
  "no lexing" stays true. Bound test (`budget.rs`, perf, release):
  `a_caret_preview_on_a_17_mb_statement_stays_under_a_millisecond`, a caret at the end of one
  17 MB `INSERT … VALUES` line and of a 30-row one (figures in the task report).
- **m2: unknown context (supersedes that point).** `preview_alike` keeps the reach when every
  reading names the same statement (smart range, end, delimiter) and keeps only the closing quotes
  every reading names (their intersection), instead of dropping the reach when the lists differ.
- **m1: test** `letters_before_closing_quotes_keep_the_band_only_where_run_agrees`
  (`preview_truth`): letters and prefixes (`x`, `E`, `N`, `B`, `X`, `U&`, `_utf8mb4`, two letters)
  typed before every quote of hostile PostgreSQL, MySQL and SQLite texts, with the context known
  and unknown; wherever the carried band draws, Run answers the same at every caret.

## m5-t24 — L2 syntactic highlighting and parser folds (UI-EDIT-11 L2, UI-EDIT-10 candidates)

M5 Task 24 (plan v3 "Task 24"; carries of ADR 0010 `## m5-t18` and `## m5-t18-fr1`; GC
"Threading and stacks", "Frames, layers and focus", the band truth rule). Code:
`hacivat-sql-editor/src/{highlight,folds}.rs` (named items), `sql-ide/src/{syntax_roles,folding}.rs`
(ADR 0010 `## m5-t24`), and the named lines below. Tests: `hacivat-sql-editor/tests/highlight.rs`
and `tests/folds.rs` (blocks `## m5-t24`), `sql-ide/tests/{syntax_roles,folding}.rs`.

- **Where L2 is computed (R-M5-25).** In the worker's parse pass, on the parse pool, right after
  `reparse_document`: `highlight::syntax_l2` reads each parsed statement's tree once into a
  `StmtL2` (its roles as editor classes and its parser fold candidates, offsets relative to the
  statement's start; it holds no tree, so it drops anywhere). A tree the previous pass had (kept,
  or shared through the green cache) reuses its `StmtL2`, found by the tree's address while the
  previous `DocSyntax` keeps it alive (the job drops `old` only after the L2 is read). The
  version's `SyntaxL2` (one entry per `DocSyntax` item, and the version's fold candidates) is
  published with the syntax (`Syntax.l2`). **The UI thread walks no tree**: it shifts the
  visible statements' spans (O(visible roles)). So the plan's "synchronous when ≤ 2 ms for the
  visible statements, else next frame" (UI-EDIT-11 step 2) becomes: **never synchronous** (no
  parse on the UI thread, R-M5-25); L2 lands with the syntax, one `PASS_POLL` (2 ms) plus the
  statement's parse after the analysis, and the previous roles are shown, mapped, until then.
- **Roles → classes** (the editor's vocabulary has no type, alias or CTE class; the class table
  `HighlightClass` is unchanged):

  | Role (`sql_ide::SyntaxRole`) | Class | Why |
  |---|---|---|
  | `KeywordAsIdentifier` (`SELECT name, type, value`) | `Ident` | UI-EDIT-11 test 2 |
  | `Name` (any other unquoted name; `INSERT INTO t(a)`) | `Ident` | corrects L1's "word before `(`" guess |
  | `Function` (a call's name; the last part of `s.f(…)`) | `Function` | |
  | `Type` (`CAST(x AS text)`, `x::jsonb`, a column's type) | `Keyword` | built-in types are keywords; every type looks alike |
  | `Alias`, `Cte`, `Label` (where defined) | `Ident` | no alias class yet (carry) |
  | `Error` (a token inside an `ERROR` node) | `ErrorToken` | identifier ink, `text_3` underline: subtle, never red (Hue Is Meaning) |

  A quoted name keeps `QuotedIdent`; the executable-comment well keeps its class; keywords take
  no role (L1 stays).
- **No flash between L1 and L2 (the PO's flicker rule): the previous roles stay, mapped.**
  Decided: keep the previous L2 mapped through edits until the new syntax lands (not "only add
  roles"). The newest landed syntax's roles are rebased through the editor's change log on their
  own (`RangeKind::Content`, the same `rebased` helper the analysis's marks now use) and painted
  over the rebased L1 marks (`overlay`: a mark of the same range takes the role's class; a role
  over text no mark covers is added). The analysis and the syntax are never paired by version
  (ADR 0010 `m5-t18-fr1`: they land in either order), so an untouched token keeps its L2 colour
  in the keystroke's frame, while either lands, and while passes are held. A token an edit
  touched has no older role: it shows L1 (the lexer's answer for the new text) until its tree
  lands, and a newer tree's role paints even before the analysis of that version lands.
  `l2_never_flashes_back_to_l1_in_any_frame` types a clause key by key and checks every state the
  source can paint (the keystroke's frame, then 1 ms clock steps until the syntax settles, then
  with the passes held); mutation-checked (without L2 it fails).
- **The error style waits in the caret's statement** (beyond the plan, R-M5-13's rule for parse
  errors, ADR 0007 `m5-t08`): the `Error` role is not painted in the statement holding the main
  caret, so the statement being typed never blinks with it (`ORDE` → `ORDER` → `ORDER BY`); it
  shows once the caret leaves (`the_error_style_waits_while_the_caret_is_in_its_statement`). The
  highlight cache key gains the main caret.
- **A new SQL context** keeps the older context's roles painted until the new syntax lands (one
  connect does not blink); the folds take the analysis's candidates until then (below).
- **The repaint (named exception in `hacivat-ui-editor`: `LanguageService::on_repaint`,
  default no-op, `service.rs`; `view.rs` registers `syntax_landed` at both `on_update` sites).**
  A landed syntax calls the editor's own hook: `fold_gutter::on_analysis` (the foldable ranges
  are asked again at the same version) and `cx.notify()`. It never calls the analysis notifier,
  so the Run preview is not asked: a tree never moves the band (R-DF-11, band truth rule;
  `preview_truth` 40/40 incl. the three frame-by-frame band tests). The service calls it only
  when what is painted may change: a new version or context generation, other fold candidates
  (the pass keeps the old `Arc` when they are equal), or other L2 among the statements touching
  the editor's viewport (`a_landed_syntax_repaints_through_its_own_hook_only_for_what_is_in_view`:
  the second, every-statement pass of a version repaints nothing). ADR 0010 `m5-t18`'s
  "landing a syntax repaints nothing" holds for `on_update`
  (`a_reduced_tier_document_parses_only_the_viewport` still counts it).
- **Parser folds** (`folds::merge`, `folds::stmt_folds`).
  - A statement with a tree takes its blocks from the tree (`sql_ide::folding_ranges_in`):
    parenthesised groups (`(` to before `)`), `CASE … END`, `BEGIN … END` (MySQL/MariaDB stored
    programs, also under a client `DELIMITER`; SQLite trigger bodies; PG `BEGIN ATOMIC`),
    `IF`/`LOOP`/`WHILE`/`REPEAT` (from the opening keyword to before `END`), and **`INSERT …
    VALUES` rows** (first row to the end of the last). The token rules' blocks that start inside
    it are dropped, except inside a dollar-quoted string (the tree does not read PL/pgSQL bodies,
    R-M5-8): those, and its comments, regions and statement fold, stay the token rules'. A
    statement without a tree (not parsed yet, out of a viewport-only document's view) keeps the
    token rules' blocks (`statement_without_tree_keeps_token_folds`).
  - Every parser candidate is `FoldKind::Block` and passes the same `tall` rule
    (`MIN_FOLD_LINES` = 2, R-DF-9; a block whose `)` or `END` starts its second line is no
    range): `parser_folds_keep_two_line_folds`.
  - **Deviation (rows):** a `VALUES` list folds from **two** rows (UI-EDIT-10 step 1 says three).
    R-DF-9 measures folds in lines (any range that hides a line folds), so two rows on two lines
    fold like any other two-line block.
  - `folds::at` serves the newest syntax's candidates (made under the current context, the
    changes since known), mapped through the edits since (`map_fold`), even when a newer
    analysis landed: a parsed statement's blocks do not fall back to the token rules' on every
    keystroke. To keep those changes known, `DocShared::land` keeps the pending changes since the
    older of the analysis and the syntax (named lines in `service.rs`; still capped at
    `CHANGE_LOG_LEN`). **Cost:** the editor asks once per version and again at each landing, so
    a keystroke now maps the candidates twice (its own frame, as before, and the analysis
    landing's frame) instead of once; at 1.2 MB a mapping is about 2 ms in release, most of
    the budget test's frame. Task 43 can cache the mapped list per version if larger files
    need it.
  - **Still Focus (R-DF-8).** Candidates only say what can fold; the folded set is the editor's
    `FoldSet`, mapped and pruned through every edit as before. A candidate list that lands late
    folds, unfolds and restores nothing, so it never moves the caret or the view
    (`late_parser_answer_never_restores_a_dropped_fold`: the landed tree's rows fold appears
    without an edit, the band is unchanged by the landing, a fold the user's edit dropped while
    the passes were held stays dropped when they land, and the caret and its bounds do not move).
- **Reduced tier.** UI-EDIT-11 step 8 says L1 only in reduced mode; with R-M5-16 the viewport's
  statements are parsed there, so L2 and parser folds apply to them (a statement without a tree
  keeps L1 and the token folds).
- **Budget.** `l2_never_blocks_typing` (1.2 MB, the trees landed; per keystroke the service's
  `change`, the viewport's decorations with the rebased roles, its statements and the fold
  candidates): ≤ 16 ms. **Deviations:** `#[ignore = "perf"]` and `HACIVAT_PERF=1`, and the bound
  is on the p95 (the max is printed), like the other budget tests of `tests/budget.rs`: on this
  machine, shared with other builds, the scheduler's spikes are not the frame's. Measured in
  release (400 keystrokes, the syntax settled every 20): p95 2.1 ms, max 2.5 ms at a load
  average of about 30 (the fold mapping about 2 ms of it, the decorations about 0.09 ms); p95
  4.4 ms, max 39 ms at a load average near 40; one run at a load average of 62 gave p95 25.5
  ms.
- **Named exceptions** (files outside Task 24's list):
  - `hacivat-sql-editor/src/worker.rs`: `Syntax.l2`; `Passes::run` takes the L2 and the
    version's token folds and reads the L2 in the pass job (`old` kept until then); the worker
    loop keeps both; a contained panic resets the L2 with the trees. The `expect(dead_code)`
    reasons of `Syntax.{complete, syntax}` now name Task 28.
  - `hacivat-sql-editor/src/service.rs`: `DocShared.repaint`, `DocShared::syntax()`,
    `land_syntax` (returns the repaint), `visible_l2_differs`, the pending-changes floor in
    `land`/`land_syntax`, `next_syntax` and the landing task, `on_repaint`, clearing on `close`.
  - `hacivat-ui-editor/src/{service,view}.rs`: `on_repaint` and `syntax_landed` (above).
  - `hacivat-sql-editor/tests/support/mod.rs` (block): `step`, `settle_syntax`, `Doc::caret_to`.
- **Carries.**
  - **An alias class** (`syn_alias`: DESIGN.md "alias (slightly brighter than text in dark;
    weight 500 in light)") needs a `HighlightClass` variant and a weight in `ClassInk`
    (`hacivat-ui-editor`); until then aliases, CTE names and labels paint as identifiers. L3
    (semantic tokens) is the natural owner.
  - **Task 43:** measure `syntax_l2` on the 50,000-statement document (the address map and the
    fold merge are O(n) per pass; a statement's tree is read once).
  - **Task 28** reads `Syntax.syntax` (the trees); the L2 needs nothing more from it.
  - **The shots harness's thread check (found here, not caused here).** The `fold-folded` and
    `fold-run-caret` shots (the R-DF-10 Run-band check, m4b-ci-fix `36bfef27`) pass in batches
    of eight (`-- --ignored fold-folded-dark`, `…-light`, `fold-run-caret-dark`, `…-light`).
    Filtered by the whole name (sixteen shots), the run stops at the tenth with "43 live threads
    after 10 shots, 8 after the first", exactly as on `m5` at `968bea7d` without this task: each
    shot's `SqlLanguageService` starts its parse pool (`min(4, cores / 2)` threads, ADR 0010
    `m5-t18-fr1`) and the shot's app never drops it. Task 36 (the app's one pool) removes it;
    until then the shot runs need batches or a larger `THREAD_SLACK`.

## m5-t24-fr1 — review fix round 1 (supersedes the m5-t24 points named below)

(The review of `75be5e65` found the roles and fold candidates sound, no L2 → L1 flicker in eight
typing sweeps, folds that never move the view or the caret, and the band untouched; it asked for
the error style's timing to follow R-M5-13 exactly, plus four minors. Merged `m5` at
`4945b6bb` first.)

- **The error style is an underline over the token's own ink (controller ruling; supersedes
  `m5-t24`'s `Error` → `ErrorToken` row).** A token inside an `ERROR` node keeps its L1 class
  and ink (a keyword stays lilac) and takes only the error token's `text_3` underline: no colour
  ever changes for it, which removes the colour-blink class. Named exception in
  `hacivat-ui-editor`: `decor::ERROR_UNDERLINE` (`StyleId(16)`, no `HighlightClass`, re-exported)
  and, in `element.rs`, `resolve_classes` sets the `UNDERLINED` bit (0x80) of the covered bytes'
  class and `TextPiece::push_run` draws the class's ink with the error token's underline
  (`the_error_underline_keeps_the_ink_and_adds_the_underline`). The service emits one
  `ERROR_UNDERLINE` mark per drawn error span beside the class marks.
- **I1 + I2: the hold follows R-M5-13 as ADR 0007 `m5-t08` "Timing" defines it (supersedes
  `m5-t24`'s "The error style waits in the caret's statement").** `highlight::ErrorHold` keeps
  which error spans were drawn and which wait, mapped through every edit (`RangeKind::Content`:
  a span an edit touched is a new one when its tree lands; a gap forgets them):
  - a span not drawn before that touches the statement holding the main caret waits; the region
    is the smart span from `statements` (ends included; `statements::uncached`, named lines, so
    the gutter's one-entry cache is never thrashed), else the caret's line;
  - it shows when the caret leaves that statement, or when `PARSE_IDLE` (1,000 ms, the
    diagnostics' constant) passes after the last edit: `change` re-arms an idle timer on the
    document (`DocShared::arm_idle`), which repaints through `on_repaint` when something waits;
  - no edit since the document opened counts as idle: an opened file's errors show at once;
  - a span already drawn stays drawn, also when the caret moves into its statement.
  The highlight cache key adds the idle state. Tests: `the_error_style_follows_r_m5_13` (open
  file, wait, caret leaves, caret back in and still drawn, half a second still waiting, five
  idle seconds shown; mutation-checked twice: no hold, and a drawn span held again with the
  caret back in), and the reviewer's sweeps `typing_a_broken_statement_never_flips_a_token`
  (`SELECT a FORM t WHERE b = 2` and `SELECT a FROM t t1 t2 WHERE x` typed key by key at the
  document's end, every settled frame: once complete, `t`, `t1`, `t2` and `WHERE` never change
  class or underline). The sweeps also pass with the hold disabled (the tokens' `ERROR`
  membership is stable once complete there); they guard the no-flip rule as a whole.
- **Minors.**
  - **A new SQL context keeps the older context's fold candidates until its syntax lands**
    (supersedes "made under the current context" in `m5-t24`'s `folds::at` point): a connect
    keeps the `VALUES` rows and `DELIMITER` bodies
    (`a_new_context_keeps_the_parser_folds_until_its_syntax_lands`).
  - **A cancelled pass is never published** (worker, named lines): its trees are kept for the
    next pass, but its unparsed statements would have dropped their roles until the next syntax
    landed; a newer job is waiting then, and its passes publish.
  - `l2_spans_in` binary-searches each statement's roles to the asked range: the cost follows
    what is in view, not the statement's size.
  - **Task 43:** `folds::merge` runs once per pass over the whole document (the analysis's
    candidates, the parsed statements and their dollar strings): O(candidates + statements ·
    log) plus a sort. Measure it with the 50,000-statement document beside `syntax_l2`.
- **Named exceptions added:** `hacivat-ui-editor/src/{decor,element,lib}.rs` (above);
  `hacivat-sql-editor/src/statements.rs` (`uncached`, `compute` split out of `at`);
  `service.rs` (`DocShared.{edited, idle, any_held, idle_task}`, `errors_free`, `note_held`,
  `arm_idle`, reset on `open`, dropped on `close`; `change` now uses its `cx`); the test
  `support` block (`underlined`, `underlined_at`, `classes_at`).
- **Budgets after this round** (release, load average about 29): `l2_never_blocks_typing` p95
  2.09 ms, max 2.25 ms; `change()` p95 0.0014 ms with the idle timer re-armed per edit;
  viewport decorations p95 0.016 ms exact, 0.030 ms rebased (hold decision included).

## m5-t24-fr2 — review fix round 2 (supersedes the m5-t24-fr1 points named below)

(The re-review of `5decf9fe` found I1/I2 fixed, no blink across 13 typing sweeps, the idle
timer clean and the underline layering correct; one Important finding, N1. Merged `m5` at
`00c73266` first.)

- **N1: the error hold costs what is in view, never history** (supersedes `m5-t24-fr1`'s
  `ErrorHold` lists). The review's hostile document, 25,000 × `SELECT a FORM t WHERE b = 2 AND c
  = 3 OR d = 4;` (1.2 MB), scrolled top to bottom, cost about 40 ms a frame and rising, and a
  keystroke after the scroll 4–8 ms: `shown`/`held` were `Vec`s of every span ever painted,
  searched linearly, and every edit rebased them all.
  - `shown` and `held` are sorted sets of `(start, end)`; a frame reads and changes only the
    spans touching the range it paints (range queries; the error spans in view are
    binary-searched).
  - Spans farther than `hold_window` from the painted range (four times the range, at least
    16 KiB: a few viewports) are forgotten before a rebase, so an edit maps only the spans near
    the view, and whenever more than `HOLD_CAP` (4,096) are kept, so a long scroll keeps a
    bounded set.
  - Forgetting a far drawn span is within R-M5-13: it was not on screen, and it can only wait
    once, if it comes back as new in the caret's statement. A frame whose rows are split by a
    fold larger than the window is the one case where a drawn span in view can be forgotten
    (it then waits once if it is in the caret's statement).
  - Tests: `the_hold_keeps_only_the_spans_near_the_view` (unit: 20,000 views, at most
    `HOLD_CAP` spans, all near the view, a drawn span in view stays drawn) and the release perf
    test `the_error_hold_costs_what_is_in_view_not_history` on the review's document: scroll
    frames p95 ≤ 2 ms, the last quarter's mean at most twice the first quarter's (+0.25 ms), a
    keystroke's frame after the scroll p95 ≤ 4 ms and at most three times the one before the
    scroll (+0.5 ms). Measured in release at a load average of about 35: scroll p95 0.17 ms
    (first quarter mean 0.23 ms, last 0.09 ms), keystroke p95 2.66 ms before the scroll and
    1.12 ms after it. The same test against `5decf9fe`'s hold: scroll p95 140 ms (10.8 ms
    rising to 91.9 ms), keystroke after the scroll 59 ms: it fails.
- **Recorded, no code (minors).**
  - Enter inside a multi-line statement can release the hold (the review saw it): the caret's
    region is the editor split's statement at the editor's version, and the new line can leave
    the caret outside the span the held error is in. The diagnostics field does the same
    (`m5-t08`'s `caret_statement` reads the same `statements`), so the two stay alike; it is
    kept.
  - **Carry for Task 39:** on the same bytes the L2 error style (`text_3` underline over the
    token's ink) and Task 8's parse-error squiggle (red wavy) can both draw. Task 39, which
    feeds the parse errors to the diagnostics field, decides which one wins there (or whether
    the underline steps aside where a squiggle is drawn).

## m5-t28 — the band with the subquery oracle (R-DF-11, R-M5-34)

(ADR 0010 `## m5-t28` holds the oracle. `hacivat-ui-editor/src/{service,preview,lib}.rs` named
lines; `hacivat-sql-editor/src/{preview,service}.rs`.)

- **What changed for the band.** Under D-011's `Ask` the answer at a caret now depends on the
  caret's innermost runnable subquery, not only on its statement: the chooser offers the subquery
  first (so "N choices" can differ by one inside and outside a subquery), and with the subquery
  remembered the band draws the subquery. The band truth rule (R-DF-11) still holds: the band
  draws only what Run sends for the exact text, Run and the band asking with the same oracle.
- **`CaretReach::zone` / `ReachZone`.** A caret answer names where inside its statement it holds:
  `within` (the interior of the innermost parenthesised query holding the caret, or the whole
  statement) and `except` (the outermost parenthesised queries inside that), ends included. Both
  come from the lexical holds alone (`exec_range::query_holds`; every subquery candidate's
  parentheses are one of them), so every caret of the zone has the caret's innermost runnable
  subquery, and the zone is the same however the answer was found (the map, Run's parse, or the
  same-frame copy outside every hold): the answers compare equal, zone included. The
  band carries a zone with its answer: `Reach::holds` checks it, `Reach::carry` maps its ranges as
  container ranges (text typed at their edges is inside them) and drops the answer on any deletion
  (a deleted parenthesis would change what they enclose). An answer inside a subquery is closed at
  the statement's end (`ReachEnd::Closed`). A zone with more than `CARRY_MAX_UNITS` excepted ranges
  is pinned to the caret (`within` = the caret, grown by what is typed there). A zone off the text
  holds at no other caret. Without a zone the reach is M4b's.
- **No flicker between statement and subquery (PO).** The band never jumps on a keystroke while the
  syntax is pending: where no map answers, the service gives no answer (`None`), and the band
  keeps its carried answer (M4b demofix-3 F13); the map's landing asks again. Outside every
  parenthesised query (a lexical check, `exec_range::query_holds`) the same-frame copy answers in
  the keystroke's frame as before, so typing the closing `)` of a subquery or anywhere outside one
  never blinks.
- **The cost (R-M5-34, accepted).** Inside a parenthesised query, an edit the carry cannot vouch
  for (a quote, a parenthesis, a deletion) leaves no band until the worker's map of the new text
  lands (the 50 ms ask, or the map's landing). Words and blanks typed inside a subquery are
  carried (M4b's rule: a word that changes what the text is, here one that makes the subquery
  correlated, is carried until the next answer).
- **Tests** (`hacivat-sql-editor/tests/preview_truth.rs` block `## m5-t28`):
  `an_oracle_answer_is_drawn_at_another_caret_only_where_run_answers_the_same` (full equality,
  every remembered kind), `a_carried_oracle_answer_is_drawn_after_edits_only_where_run_answers_the_same`,
  `typing_a_subquery_keeps_the_band_true_in_every_frame` (frame by frame: nothing or Run's answer
  in every frame, the band back after the 50 ms ask, a caret moved into the subquery answered in
  its own frame), and the three M4b band tests, now through a service whose oracle is on.

## m5-t28-fr1 — the band with the subquery oracle, review fix round 1 (supersedes the m5-t28 points named below)

- **A drawn subquery is not carried through words** (`ReachZone::narrowed`). A narrowed answer
  draws a part of its statement (for SQL, a subquery). Any text but blanks typed in that
  statement drops it: a word can make the subquery correlated, and Run would then send the whole
  statement (a `DELETE`) where the band showed the subquery. This supersedes `m5-t28`'s "words and
  blanks typed inside a subquery are carried" for narrowed answers. Statement answers keep
  M4b's carry.
- **A landing re-asks at once.** `Refresh::AnalysisLanded` (an analysis, or the subquery map the
  SQL service was waiting for) asks even while the 50 ms timer is pending; an answer then
  replaces the timer.
- **No `Units` ↔ `AskPreselected` flip at a parenthesis** (R-M5-79, ADR 0010 `## m5-t28-fr1`):
  - the subquery is a chooser row only when remembered, or when the chooser opens anyway;
  - without the map, the SQL service still answers a caret whose subquery is not remembered, with
    the chooser count left out (no hint) until the map lands.
- **Measured blanks:**
  - nothing remembered: none, in any frame;
  - subquery remembered: one keystroke (its frame and the one after the analysis) after a
    correlating paste, until the map lands.

## m5-t36 — the analysis host and the band (R-DF-11, R-DF-8)

- **Nothing new reaches the band.** The analysis host (ADR 0010 `## m5-t36`) reads on the parse
  pool. Its diagnostics land in the service's own store and call only `on_diagnostics` (a
  listener for Task 39), **never the editor's `on_update` notifier**, so a diagnostic never asks
  the Run preview again and never repaints the editor.
- `exec_preview`, `fast.rs`, `preview_now` and the worker's analysis are unchanged. `change` adds
  one channel send (an O(1) rope clone) and a 150 ms timer.
- **Tests** (all green with the host running):
  - `m3_preview_truth_and_d011_unchanged`: the band equals a fresh analysis' at every caret, and
    the notifier count is unchanged while diagnostics land;
  - `preview_truth` and the frame-by-frame band tests.
- **No surface yet.** The completion popup, the hover card and the squiggles stay with Tasks
  38/39. Their trait methods still decline, so no frame changes here.

## m5-t42 — Settings › Completion, Formatting and Lint (`design/m5-language` surface 7)

- **Pages.** Three sections follow Script libraries in the navigation (`Section::{Completion,
  Formatting, Lint}`, "Tamamlama", "Biçimlendirme", "Denetim"); the Editor section gains
  `editor.soft_wrap` ("Soft wrap" / "Satır sarma", ADR `## m5-t12b`'s carry) and
  `editor.resolve_mode.{console,file}` (Playground · Script, D-055; where new documents start, the
  status bar switches one). Every M5 key has a row (`settings_ui::rows::ALL_ROWS`, now a slice),
  and every row is in the search index with D-074's Turkish-tolerant folding:
  `every_m5_key_has_a_row_and_a_search_hit` collects the keys the store writes for a settings
  file with every M5 key changed (54), checks each has a row in its section, finds each through
  its Turkish title typed without Turkish letters and through its English title in a Turkish UI,
  and types each English title into the page's search field.
- **Lint rule titles** are their message's `.title` attribute (`lint-<id>.title`, T32's carry):
  `SettingRow::attr`; `rows::title_of` renders it, `SearchRow::of` searches it, its English
  layer through `L10n::t_english_attr` (a named item in `hacivat-l10n`) plus the rule id, so
  `null-comparison` finds the rule in either language.
- **Controls.** Rows are Segmented (as M3b/M4) except: the custom-alias field and the "Clear
  completion history" button (Completion), the line width field and the names' fixed value
  (Formatting), and the **Select rows** (`settings_ui::select_rows`, 200 px): the three
  qualification rows, the alias form, the JOIN condition order, the literal case and every lint
  rule's severity (NOTES draws the latter as a Select). Their labels ("Adlar çakışınca",
  `o.customer_id = c.id`, "Anahtar sözcükler gibi", a pseudo-locale "Warning") overflowed the
  control column as Segmented at 960 px (the shots' (b) check in `en-XA`/`tr-XT`, and
  `the_m5_pages_fit_960x600_in_tr`, which checked the Segmented and Select controls only; see
  `## m5-t42-fr1` for the rest). A field
  saves on Enter or when the focus leaves it, as the M3b/M4 fields do; Escape puts the saved
  value back.
  - A rule's own severity is chosen while the user set none (Error · Warning · Info · Off); a
    hand-edited `weak_warning` adds Hint while it is set.
  - **Deviation:** "Custom" is not a segment of the preset row (a segment that does nothing when
    pressed). The preview panel says "Custom: N options differ from the preset. Choosing a preset
    resets them." under the sample. A note under the preset row would push every option down the
    first time one changes (a layout jump the test caught); in the preview panel it moves
    nothing.
  - The "N more options" button (7 rows: type, function and literal case, column definitions
    and `SET` alignment, the semicolon line, the final line break; the design's 19 included
    options the formatter does not have) hides them on the page; a search shows them anyway.
    Hiding them moves the focus to the button (a focused segment never disappears under the
    keyboard).
- **The formatter preview** formats a fixed PostgreSQL sample (the PO's Q2 query and a three-row
  `VALUES` list) with the options in effect, off the UI thread (ADR 0010 `## m5-t42`). The
  page asks once per change of `[format]` (`FormatControls::follow`); the old text stays until the
  new one arrives, so no frame is blank. The sample is drawn as mono labels in the syntax
  colours (`syn_keyword`, `syn_string`, `syn_number`, `syn_comment`), tabs as four spaces. (The
  1,600 px threshold first chosen here is superseded by `## m5-t42-fr1`, R-M5-91.) Its least
  height is 14 lines, so the Default layout's changes keep its height. **Still Focus (R-DF-8):** nothing a change
  of option does moves an option row (`formatter_preview_updates_on_option_change` compares the
  rows' offsets before and after keyword case, comma, width and preset changes). R-M5-70 (ADR
  0010 `## m5-t30`'s carry) is said under the preview.
- **The lint table**: grouped Correctness / Destructive / Suspicious / Style, each rule with its
  id in `mono_micro` `text-3` under its name and its fix ("Safe fix" / "Fix, not one-click");
  the SQLite switch of rule 8 (`lint.missing_group_by_on_sqlite`, R-M5-80, on) sits under that
  rule; the `-- hacivat-lint: off rule-id` footnote ends the page. **The project file:**
  `settings_ui::lint::set_project_lint(Some(ProjectLint { file, library, levels }))` hands the
  page the `.hacivat/sql.toml` levels of the library in front; rules it covers (a rule id, a
  group or `all`, most specific first, as `sql_lint::LintConfig` reads a layer) show "Off · set in
  .hacivat/sql.toml" and no choices, and a notice says how many rules the file sets and that
  Hacivat never writes it (R-M5-35). **Carry (Task 40):** read the file (untrusted library
  content, `hacivat-scripts`' `fileio`) and call `set_project_lint` for the tab in front.
- **Completion → the editor.** `completion.auto_popup` and `completion.after_relation_keyword`
  reach `EditorConfig.completion` (ADR `## m5-t07`'s carry): at console creation
  (`console::view::completion_config`, named item) and on change (`apply_editor_settings`).
- **Clear completion history** clears every profile's usage counts
  (`history::clear::clear_completion_usage(None)`, named item: on the core runtime; with the
  history off, the file is opened for the clear only), then toasts how many names went (0: "There
  was no completion history to clear."). Profile deletion calls it for the deleted profile
  (`ConnectionsModel::delete_now`, named line; ADR 0010 `## m5-t01c`'s carry, R-M5-47).
- **Tests** (`hacivat-app/tests/settings_m5.rs`): the plan's `every_m5_key_has_a_row_and_a_search_hit`,
  `formatter_preview_updates_on_option_change`, `clear_completion_history_empties_the_table`;
  and `deleting_a_profile_clears_its_completion_usage`,
  `lint_rows_write_levels_and_show_the_project_file`,
  `completion_rows_and_the_alias_field_write_through_update_settings`,
  `the_m5_pages_fit_960x600_in_tr`. The two usage tests record through
  `history::usage::record` and read `top`: on `m5` before Task 36 those are stubs, so the tests
  are red until Task 36 merges (verified green on a throwaway local merge with `m5-t36` at
  8fc53392; with the profile-deletion line removed, the deletion test fails there). The settings
  shots' self-checks pass (`shots -- --include-ignored settings`, 184 shots, after the Select
  rows). The tab shares the window with the results pane (292 px at 1440 × 900), so the
  tests scroll a row into the page before clicking it, as a wheel does. Named exception:
  `settings_ui.rs` `search_finds_rows_in_tr` lists the M5 rows its queries now also find
  ("Girinti", "Tamamlama geçmişi", the WHERE rules).

## m5-t42-fr1 — review fix round 1 (supersedes the m5-t42 points named below)

- **I1, nothing cut at 960 px.** The `## m5-t42` fit test looked at the Segmented and Select
  controls only; the alias field (320 px fixed: it ended at x = 997), seven lint rule ids
  (204–218 px in the 200 px title column, at every width), the Turkish "set in" text, the
  Turkish names value and the preview's lines were cut. Now:
  - the alias field is the column's width, at most 320 px;
  - a lint rule's id (mono, `text-3`) and the fix it offers sit under its Select in the control
    column, as wrapping paragraphs (the id is read in full: users type it in
    `-- hacivat-lint: off` comments); the title column holds the rule's name alone;
  - the "set in" text and the names value are wrapping paragraphs;
  - the preview's lines are drawn one word per label in a wrapping row: a line wider than the
    box wraps at a word, never cut. **Deviation from R-M5-91's "horizontal scroll inside":** no
    Hacivat surface scrolls sideways, and the frame checks (`hacivat-ui` `cut_by_clip`, the
    shots' (b)) count a sideways cut as clipped, so a scrolling box would fail them; wrapping
    keeps every word visible.
  - `the_m5_pages_fit_960x600_in_{tr,en}` (one check, both languages; the review's G1): with a
    project file set, every M5 page holds each Segmented, Select, row, the alias field, the
    Clear button, the width field, the preview box and panel and the "more" button inside the
    page, and the frame holds no cut, ellipsized or out-of-card text the General page did not
    already draw (the explorer's). Mutations checked: a fixed 320 px alias field fails it (the
    field ends at 997 px), and an id cut at 150 px fails it.
- **R-M5-91, the preview beside the options at 1,440 px** (supersedes `## m5-t42`'s 1,600 px
  threshold). The preview panel is 392 px (a 360 px box and its 16 px sides). The options and
  the preview share one flex row that wraps: the options' basis is 520 px (16 px sides, the
  200 px title column, the 16 px gap and the 260 px the widest Segmented needs, Turkish at
  960 px) and they grow; the preview keeps its width. The page's own layout decides, in the
  frame itself (no measuring frame, no flip): at 1,440 × 900 with the explorer the page is
  1,163 px, the rows column 987 px, so the preview is beside them (options 595 px, controls
  347 px); at 960 px it wraps under them. Test
  `the_preview_sits_beside_the_options_at_1440_and_1600_in_tr` (the review's G4): the panel's
  top is the first row's, and no Formatting row, Segmented or Select runs under it.
- **M1, the clamp note never moves a row.** The line width row shows "20 to 1,000 characters"
  beside the field, always, and "Set to 20 (20 to 1,000)" there after a typed width was set to a
  bound: one caption line inside the field's height (no note under the row any more). The
  formatter test checks the rows' offsets while it shows (the review's G2).
- **M3, ruling R-M5-90.** "Clear completion history" asks first: "Clear the completion
  history?", Clear history (Danger) and Cancel, Cancel focused and the default (Enter and Escape
  cancel), as "Clear query history" asks. Tests `clearing_completion_history_asks_first` and the
  Escape step of `clear_completion_history_empties_the_table`.
- **M2.** A history file found damaged when opened for the clear (history off; set aside as a
  backup, M4 RR-2) is reported ("…wasn't cleared from it"), never "cleared"
  (`history::clear::UsageCleared::Damaged`).
- **M4.** A preview that fails (its job panicked, or its thread could not start) clears the
  preview, says "The preview is not available for these options." in the box (its height
  kept), and is not asked again for the same options (no loop of failing jobs); the next change
  asks again. Test `a_failed_preview_says_so_and_is_asked_again_on_change` (the test-support
  hook `fixtures::fail_previews` makes the job panic).
- **M5.** The preset row is a guard row (`rows::is_guard`): its arrows move the focus only
  (choosing a preset resets the options); pressing the preset already chosen changes nothing
  (the review's G3). Test `the_preset_row_is_a_guard`.
- **M7.** Profile deletion clears the profile's completion usage after the profiles file was
  written without it (in `ConnectionsModel::delete_now`'s task, after `Written::surface`), not
  before the write.
- **Test note.** The preview answers from a thread of its own, so the tests' settings shell
  allows parking (as `wait_until` does).

## m5-t42-fr2 — review fix round 2 (supersedes the m5-t42-fr1 points named below)

- **I3, R-M5-91 amended: continuation rows look different from the formatter's lines**
  (supersedes `## m5-t42-fr1`'s "one word per label in a wrapping row"). The preview keeps
  wrapping (a sideways scroller fails `cut_by_clip`), but wraps itself, as the editor's soft
  wrap does:
  - a gutter numbers the formatter's own lines; a continuation row has no number;
  - a continuation row starts `CONTINUATION_STEP` (4) columns past its line's indent (at most
    half the box);
  - rows are cut at a word against the box's budget in characters (a word wider than a row at
    a character); nothing is cut off (`formatting::preview_rows`, pure).
  - **Real metrics.** The budget is measured, not assumed: the preview font's advance (64 `0`s
    shaped once per size, as the editor's `layout_cache` does) against the box's inner width
    (the 392 px panel less its 12 px sides, the box's 8 px padding and border) less the gutter
    (two digits and 8 px). With Fragment Mono at 11.5 px (about 6.9 px a character) that is
    about 47 characters, so at the Default width (100) the WHERE line of the sample (69
    characters) is row 7 and one continuation row; widths above about 47 are previewed through
    continuation rows, each still on its own numbered line.
  - Tests: `preview_rows` unit tests (`a_long_line_is_one_numbered_row_and_indented_continuations`
    at a 30-character budget, `two_real_lines_are_two_numbered_rows`,
    `a_word_wider_than_the_box_goes_on_below`) build on a known budget; the app's
    `the_preview_numbers_only_the_formatters_lines` (960 px) and the formatter test check that
    the gutter numbers are exactly 1..=the formatter's lines, and, reading the budget the frame
    used (the test platform's metrics are not real), that rows exceed lines exactly when a line
    is longer than the budget.
- **M8, every text checked.** `the_m5_pages_fit_960x600_in_{tr,en}` scrolls each M5 page from
  its top to its bottom in half-page steps and checks every frame; every text the page draws
  (the page's own, its Segmented and Select labels) must have been in view once, and none may
  be cut, ellipsized or out of its card. It found one more: the literal case Select ellipsized
  "Anahtar sözcükler gibi" at 200 px; the Select rows are 236 px now.

## m5-t41 — the status bar's language segments, result-tab titles, catalog collation (`design/m5-language` surface 5)

(Task 41: `hacivat-sql-editor/src/status_lang.rs`; `hacivat-app/src/console/status.rs` (the
editor segment's parts, named), `connections/status.rs` (their give-way ranks, named),
`console/view.rs` (`set_segment` takes the service, named), `menus.rs` (View > Soft wrap, named),
`results/titles.rs`, `results/tabs.rs` (named), `results/sort.rs` (named), `results/view.rs` (one
call, named), `exec_ui/orchestrator.rs` (named lines), `results/problems.rs` (the stub list);
tests `hacivat-app/tests/{status_lang,result_titles,sort_collation}.rs`. The engine side is ADR
0010 `## m5-t41`.)

### The status bar's language segments

- **Order.** The followed console's right group reads `[catalog] [Reduced] [mode] [Wrap]
  [Mixed line endings] [carets] [selected] [Ln, Col] [engine]` (`SegmentPart::ALL`). Catalog
  and Reduced never give way; Wrap gives way right after the engine version
  (`Yield::Whole(55)`); the mode after the encryption and before the editor's counts, "Mixed
  line endings" and the connection's path (`Yield::Whole(47)`); then the M3c parts as before.
- **The resolve mode** (D-055): "Playground" / "Script" ("Deneme" / "Betik", T36's
  `hv-status-resolve-*`), `text-2`, a button. Its tooltip explains the mode and says what a
  click does (`hv-status-resolve-{playground,script}-tip`). A click switches the document's
  mode (`SqlLanguageService::toggle_resolve_mode`: the other mode, chosen for this document, so
  Settings' default no longer moves it) and the service reads the document again at once
  (`set_resolve_mode` reconfigures the host file and asks both diagnostics stages). The palette
  command `console.toggle_resolve_mode` (Task 1b's stub, filled; still no default chord) does
  the same for the console the status bar follows; it is enabled only while that console shows
  a mode.
- **Reduced.** "Reduced mode" (the editor's tier, unchanged) now carries its explanation as a
  tooltip (`hv-status-reduced-tip`); when only the service's large-file rule applies (the tier
  is full, `Reduction::ReducedAnalysis`) the same cell reads "Reduced analysis"
  (`hv-status-reduced-analysis{,-tip}`).
- **Catalog.** Only while the console's bound catalog loads ("Loading catalog…", a static
  6 px amber dot) or after it failed ("Catalog not loaded", `circle-alert` in `text` ink), each
  with a tooltip saying what it means for completion (`hv-status-catalog-*`). A read catalog
  says nothing.
- **Wrap** (ADR 0007 `## m5-t12b` carry): "Wrap: On" / "Wrap: Off" ("Sarma: Açık/Kapalı":
  T12b's ruling, "kaydır" means scroll), `text-2`, a button that calls
  `EditorView::set_soft_wrap`. In reduced mode (any tier but `Full`) it reads "Wrap: Off" in
  `text-disabled`, does nothing, and its tooltip says why (`hv-status-wrap-reduced`); otherwise
  its tooltip names the command's chord (`hv-status-wrap-tip`, `-no-key` without one).
- **Still Focus.** A click on the mode or Wrap button keeps the keyboard focus in the editor
  (`prevent_default` on mouse down: the workspace root would take it).
- **View > Soft wrap** (`editor.toggle_soft_wrap`, after the explorer's items) carries a check
  while the followed console's editor wraps (`menus::checked`, both the macOS menu and the
  in-window menu); the macOS menus are rebuilt when the segment sees the wrap state change.
- **When the parts are read.** The segment reads the service's parts (`lang_segments`) when its
  editor's status or tier changes and when the mode is toggled (`EditorSegment::refresh_lang`).
  Nothing on the host wakes the UI (`## m5-t36`), so a catalog that finishes loading shows on
  the next editor event (carry: Task 38).
- **960 × 600.** The two new cells are the shortest of the bar ("Playground", "Wrap: Off";
  TR "Deneme", "Sarma: Kapalı"); Wrap gives way after the version when room runs out.

### Result-tab titles from the source table (M3a Deferred)

A tab is titled by its statement's comment (M3b), else by **the one relation the statement
reads** (`orders`, data, never re-cased), else `Result N` (datagrip/07 ALG-EXEC-04: comment,
then table, then `Result N`). The title is computed with the run (ADR 0010 `## m5-t41`), so
it is there when the tab opens and never changes under the user; a re-run of the same tab
takes the new run's title.

### The grid's local sort by the catalog collation (T36 R1, P-7)

A text column whose result names its origin compares by the collation the console's catalog
declares for that column (`tr-x-icu` → Turkish ICU, `utf8mb4_tr_0900_ai_ci` → Turkish ICU), and
its header tooltip names it (M3c's `hv-grid-sort-*` texts). Otherwise M3's code point order and
"collation unknown" stand. The lookup is ADR 0010 `## m5-t41`.

### Deviations from design/m5-language surface 5

- **Reduced is a label with a tooltip**, not a button with `zap-off` opening a 300 px popover:
  the icon set has no `zap-off`, and the tooltip carries the same text. The "why" line names no
  threshold: the service does not say which rule applied, and sema's viewport rule (16,000
  statements or 4 MiB, `## m5-t36`) differs from the design's 50,000.
- **The catalog segment** shows whenever the bound catalog loads or failed, not only "when
  completion met `Unknown` for a schema it needed": the service's status has no such signal and
  no schema name, so the texts name the catalog, not a schema (`hv-status-catalog-*`, not the
  design's `hv-lang-cat-*` with `{ $schema }`). "Catalog not loaded" is not a retry button
  (binding again is Task 38's).
- **No focus ring on the mode button**: the status bar's buttons are not Tab stops (as M3c's
  line endings button and the transaction segment); the keyboard path is the palette.
- **View > Soft wrap is not disabled in reduced mode**: its enabled state is the editor
  command's (`hacivat-ui-editor`), which says "Soft wrap is not available in Reduced mode" when
  run there; the status segment is the disabled one.
- **The mode can give way** (design: "Mode … never drop"): as a cell that never gives way it
  pushed the connection's path off the 960 px bar (M2b's `the_capsule_degrades_to_fit_the_minimum_window`)
  and made the console's message ellipsize while a cell that could leave stayed
  (`at_960_in_turkish_the_trust_segments_keep_their_place`, "hide before truncate"); the path and
  the message are M2b/M3a rulings, the mode is not a trust signal. It leaves after the encryption
  and before the editor's counts and "Mixed line endings" (an action: in pseudo-locale at 960 px
  the mode pushed it off, shots `eol-mixed-*-en-XA-960x600`) and the path; the palette command
  still switches the mode.
- **"Reveal in explorer" in the hover card is not done** (ADR 0010 `## m5-t41`, carry).

### Tests

- `status_lang.rs` (3): `status_segment_toggles_mode_and_recomputes` (Playground does not offer
  the table the file creates above; a click on the segment switches to Script, keeps the focus
  in the editor, and completion offers it; the palette command switches back),
  `wrap_segment_toggles_soft_wrap_and_the_view_menu_follows`,
  `language_segments_sit_before_the_cursor`.
- `result_titles.rs` (2): `single_table_select_titles_the_tab` (through Run on a fake session:
  `orders`, then a join and `SELECT 1` keep `Result 1`, a comment wins, the table again),
  `only_one_read_relation_titles` (14 texts on Task 22's facade).
- `sort_collation.rs` (3): `turkish_collation_column_sorts_ilik_irmak_istek_izmir`,
  `unknown_collation_keeps_the_m3_fallback` (no catalog, a default collation, no origin, an
  unknown OID), `the_catalog_collation_follows_the_origin` (PostgreSQL, MySQL with its ICU
  order, SQLite, an OID in two databases).
- `hacivat-sql-editor` unit tests of `status_lang` (2).
- **Mutations checked:** the toggle staying in the same mode fails
  `status_segment_toggles_mode_and_recomputes`; no source title fails
  `single_table_select_titles_the_tab`; no catalog lookup fails the Turkish sort and the lookup
  test.
- Named exceptions: `tests/seams_m5.rs` (`console.toggle_resolve_mode` filled: 4 stubs left);
  the existing tests whose status bar or titles changed (listed in the task report).

## m5-t41-fr1 — review fix round 1 (supersedes the m5-t41 points named below)

(Strict review of `f1abd673`: REQUEST CHANGES. The reviewer's probes are tests now:
`result_titles.rs`, `sort_collation.rs`, `status_lang.rs`. The engine side is ADR 0010
`## m5-t41-fr1`.)

- **I1, a table name never reaches the tab strip as it is.** A quoted name with a line feed
  panicked GPUI's `shape_line` in a debug build, and a right-to-left override reordered the
  strip. A source title now goes through `hacivat_exec::data_title` (the M3b comment titles'
  cleaner, made public: hostile characters and white-space runs one space, cut after
  `TITLE_MAX_GRAPHEMES`), and a name the cleaner would change is no title: the tab keeps
  `Result N`. Tests: `a_name_the_cleaner_would_change_gives_no_title` (line feed, RLO, ESC,
  tab, a 5,000-character name), `a_hostile_table_name_never_reaches_the_tab_strip` (the
  reviewer's real-pipeline probe), `data_titles_clean_hostile_text_and_keep_the_rest`
  (`hacivat-exec`).
- **I2, the language parts follow the service, never the typing** (supersedes `## m5-t41`'s
  "When the parts are read"). The segment registers `SqlLanguageService::on_status` and reads
  the parts when the service says they may have changed: a mode, Settings default, tier or
  binding change (`reconfigure`), the bound catalog going from loading to read or failed (the
  binding's watcher), a diagnostics pass finding the file large or not. An editor event no
  longer reads them. Tests: `the_catalog_cell_follows_the_catalog_without_an_editor_event`,
  `a_settings_mode_change_updates_the_bar`.
- **The mode's give-way rank is 45** (supersedes `## m5-t41`'s 47): it ties with the carets,
  which come later in the row and so leave first, so a selection count or the carets never stay
  while the mode leaves (the reviewer's 960 probe:
  `at_960_a_selection_count_never_hides_the_mode`), and it still leaves before "Mixed line
  endings" (44), which the shots `eol-mixed-*-en-XA-960x600` keep. The review asked for 43;
  43 is below the line endings button's 44, so the mode would stay while that button left,
  the failure `## m5-t41` fixed.
- **The read-only preview's Wrap** says its own reason ("Soft wrap is off in the read-only
  preview.", `hv-status-wrap-preview`), not reduced mode's.
- **View > Soft wrap's check follows the followed console:** the menus are rebuilt when the
  focused editor or the active tab changes (`connections::status::install`), as when wrap is
  toggled.
- **Titles:** a quoted part keeps its quotes, in the dialect's quoting (`"a.b"` is one name,
  `a.b` two parts; MySQL/MariaDB backticks). Ruling: a CTE is titled by the single table under
  it (`## m5-t41` said a CTE kept `Result N`; it never did); a UNION of one table, a scalar
  subquery over the same table and `TABLE orders` are titled by it too (so would `COPY orders
  TO STDOUT` be, but Run refuses it before any tab opens). Pinned by
  `ctes_unions_subqueries_and_table_follow_the_one_table_rule`.
- **Run never waits on a title** (I4): `orchestrator::TITLE_WAIT`, 50 ms after the
  classification; then the tab is `Result N`. Test: `a_saturated_parse_pool_never_delays_run`.
- **Tests added for the cells:** `wrap_is_disabled_and_reduced_shows_in_reduced_mode`,
  `at_960_every_language_segment_fits_or_leaves_whole` (a loading catalog, Reduced mode, the
  mode, Wrap and the cursor at 960 × 600 in English and Turkish).
- **Carries.**
  - **Task 44:** View > Soft wrap is enabled in reduced mode (its enabled state is the editor
    command's, `hacivat-ui-editor`; running it there says "not available"): disable it there,
    with the reason.
  - **Task 43:** the local sort by an ICU collation is about 24× the code-point sort (the
    reviewer's 100k-row probe): precompute sort keys.

## m5-t40 — the format commands (SQL-FMT in the editor; R-M5-18)

(Task 40: `hacivat-ui-editor/src/commands/format.rs`; named exceptions `commands/mod.rs` (the
three stub rows are commands now; `stub`/`not_yet` kept, unused, for a later seam),
`service.rs` (`FormatOutcome::keyword_case_only`, `LanguageService::keyword_case` with a
declining default), `view.rs` (`EditorEvent::Formatted`); tests `tests/format_commands.rs`,
`seams_m5.rs` (`FILLED_BY_T40`, the keyword-case default declines), `commands.rs` (comment);
app `seams_m5.rs` (the three rows filled, enabled and listed; the toast's new signature).)

- **`editor.reformat`** (⇧⌥F; Linux also Ctrl+Shift+I) asks `LanguageService::format` with the
  selection's scope: the non-empty ranges of every caret (`FormatScope::Selections`), else the
  main caret (`Caret`). **`editor.reformat_file`** asks `Document`. **`editor.keyword_case`**
  asks the new `LanguageService::keyword_case` with the selection's scope (default: declined,
  F31). A read-only editor asks nothing.
- **Landing.** The reply is deferred to the editor; its edits land only when the answer's
  version is the asked one and still the editor's. Then: `seal_history`, one `change`
  (`input.reformat`), `seal_history` — one undo group that never joins typing. Otherwise
  nothing changes and `hv-format-not-applied` is announced. An answer with no edits and no
  skip says `hv-format-already` through the status bar's transient message (`say`). The host
  hears `EditorEvent::Formatted { outcome, applied }` (the app's format toast).
- **Carets kept by anchors** (`map_offset`): a caret inside a same-length rewrite (a re-cased
  keyword) keeps its column in the word; inside another replaced range it goes to the end of
  the new text; an insertion exactly at a caret stays after it; anything else moves with its
  text. The selection is passed to the transaction (`Some(..)`), not left to the default map.
- The commands seal nothing themselves (`seals_history: false`): the seal belongs to the
  answer that lands later.

## m5-t40-fr1 — review fix round 1 (supersedes the m5-t40 points named below)

- **Carets kept by anchors (I2; supersedes `## m5-t40`'s rule).** Inside a replaced range a
  caret goes after the same number of non-blank characters in the new text as it had before it
  in the old text (`map_offset` takes the replaced texts). The real formatter coalesces a
  re-cased keyword with the blank run beside it into one edit of another length, where the old
  column rule sent the caret to the edit's end. A caret in blanks goes after the word before
  them; an insertion exactly at a caret stays after it. Tests:
  `a_coalesced_keyword_and_blank_edit_keeps_the_caret_in_the_word` (unit) and the app's
  `a_caret_in_a_keyword_next_to_collapsed_blanks_stays_in_the_word` (the real service).
- **The status message (m5):** an answer with no edit and nothing skipped says
  `hv-format-already` only when a statement was formatted, else `hv-format-nothing` ("No
  statement to format here").
- **Apply fix (I4d):** the editor still offers the first of `EditorDiagnostic::fixes`; the SQL
  service now fills them (`SqlLanguageService::editor_diagnostics`, ADR 0010
  `## m5-t40-fr1`). Wiring the trait's `diagnostics` to it is T39's (blocking carry).
- **R-M5-97:** the toolbar Format button and Explain ▾ menu are Task 44's.

## m5-t38 — the completion popup's notices and accept hook (UI-EDIT-16 steps 3–4)

M5 Task 38 (the `## m5-t07` "Left to Task 38" items). Engine side: ADR 0010 `## m5-t38`.

- **Named items.** `CompletionNotice { Loading, Empty, NotHere, TimedOut }` with its Fluent id;
  `CompletionResponse::notice` (why an empty answer is empty) and `PopupView::notice`;
  `LanguageService::completion_accepted(doc, &PopupItem)` (default nothing), called after an
  accept's edit landed; `completion::{ui_text, UiArg}` so a language service renders its
  details with the app's Fluent provider. The two `CompletionResponse` literals in tests
  (`completion_popup.rs`, `seams_m5.rs`) gained `notice: None` (named exceptions).
- **Notices are explicit only.** An automatic request with nothing to show stays closed, as
  before; an open list whose background answer is empty closes, as before.
  - "Loading suggestions…" shows 200 ms after `editor.complete` while its request is in flight
    (`LOADING_DELAY`); and when the answer says names are loading (`Loading`): the editor
    asks again every 250 ms, at most 20 times, then says "No suggestions".
  - "No suggestions", "No suggestions available here" and "No suggestions (timed out)" show
    for 1.5 s (`NOTICE_HOLD`), then the popup closes. An explicit first answer whose items
    match nothing at the caret says "No suggestions" too.
- **Drawing.** A notice is one 23 px row in the list's width (302 px), caption type in `text_2`,
  at the place the popup would take (the side rule of `## m5-t07`; a real answer then keeps
  the place, R-DF-8). No footer: there is nothing to choose. The notice is said politely once.
- **Keys.** While a notice shows the context is `CompletionOpen` (Escape closes it); nothing is
  selected, so Enter and Tab keep their editor meaning (R-M5-61's fall-through). Any typing or
  caret move closes it.
- **Accept.** After the `input.complete` edit lands, the service hears `completion_accepted`
  (usage, R-M5-15).
- **Shots:** the notice row is Task 44's (carry).

## m5-t38-fr1 — the notices, review fix round 1 (supersedes the m5-t38 points named below)

- **Keys under a notice** (supersedes "Keys"): the context is still `CompletionOpen` (Escape
  closes the notice), but `editor.complete_select_next`/`_prev` are off while a notice shows,
  so ↑ and ↓ fall through to the editor: the caret moves and the notice closes.
- **"Loading suggestions…" always ends.** Its overall deadline is `LOADING_LIMIT` (5 s from its
  first showing), whatever the service answers; a declined re-ask ends it at once. Both say
  "No suggestions" for 1.5 s, then close.
- **An answer after a notice** is a first answer (its items are matched afresh, and nothing
  matching says "No suggestions").
- **A re-invoke under a notice** drops the old notice's hold and shows "Loading suggestions…"
  until the new request answers (R-DF-8: the popup keeps its place).
- Tests: `hacivat-ui-editor/tests/completion_popup.rs` block `## m5-t38-fr1` (the review's
  probes A1–A5 and the service notices; the test `Fake` gained `probe_notice`,
  `probe_decline_from`, `probe_items_from`, named exception).

## m5-t41-merge — a loading catalog gives way (supersedes "the catalog never gives way" in m5-t41)

(After merging m5 2364215c, which brings Task 38's catalog binding, into m5-t41.)
- **Seen in the shots.** Since Task 38 every connected console binds its profile's catalog. The
  catalog stays at generation 0 ("Loading catalog…", ADR 0010 `## m5-t36`) until the explorer
  expands the profile (`explorer::live`, deviation D-1: introspection starts at the root's
  first expansion). So the loading cell can last a whole session. With `Yield::Never` it pushed
  the carets and "Mixed line endings" off at 960 × 600 in en-XA (`multi-*`, `undo-selection`,
  `eol-mixed`), and pushed the bar's own rows · timing cell off at 1280 (`status-everything`'s
  state check).
- **Ruling (deviation from design/m5-language surface 5).** Only a **failed** catalog never gives
  way. "Loading catalog…" gives way with `Yield::Whole(52)`
  (`connections::status::GIVE_CATALOG_LOADING`): after the engine version (60) and Wrap (55),
  before the selected count (46), the carets and the mode (45) and "Mixed line endings" (44).
  Where there is room it still shows. The mode shares rank 45 with the carets, so no rank keeps
  the loading cell over the mode but under the carets: at 960 in English and Turkish, in a
  reduced console with every segment, the loading cell now gives way where the mode did. The segment lays the bar out again when the
  catalog cell changes kind (loading ↔ failed), not only when a part appears or leaves.
- Test `a_loading_catalog_gives_way_before_the_line_endings` (`tests/status_lang.rs`): in en-XA
  from 960 to 2400 wide, the loading cell is never drawn while "Mixed line endings" gave way,
  and where there is room both show. The en/tr 960 test
  (`at_960_every_language_segment_fits_or_leaves_whole`) no longer requires the loading cell;
  drawn, it must be whole, and Reduced and Ln/Col must stay.
- **Carry (Task 43 / the seam's owner):** "Loading" says the catalog loads when nothing loads it
  (an unexpanded profile). Its owner should say "not loaded" in that case, or start loading the
  catalog when a console binds it.

## m5-t38b-catalog-on-connect — the catalog is read on connect (deviation D-1 withdrawn by R-M5-102)

(Append-only; supersedes the D-1 sentence of `## m4-t24 — live explorer` "Connect and
disconnect", and the "Seen in the shots" reason and the carry of `## m5-t41-merge`.)
- **Ruling R-M5-102.** Deviation D-1 (on-connect only once the profile's root was expanded) is
  **withdrawn**. Since M5 every connected console binds its profile's catalog for completion,
  diagnostics and the status bar; with D-1 a session that never expanded the explorer had no
  names to complete and a "Loading catalog…" cell while nothing loaded.
- **Decision.** Connecting starts the catalog engine's `on_connect`, as the plan says: the one
  condition (`root_expanded`) left `explorer::live::connect_engine`, and `note_expanded` no
  longer starts a waiting on-connect at a root's first expansion (nothing waits any more).
  `connect_engine` still runs once per open engine (`entry.connected`); opening the root later
  reads nothing again.
- **Kept unchanged.** The metadata connection stays read-only and separate from the user's
  session (its own connect, `application_name = "Hacivat (metadata)"`); the current schema still
  comes from the user's session (`follow_session`, `SessionSnapshot::schema`); an encrypted
  profile still makes no keyring call before a user expansion or a connect (a connect already
  opened the catalog under D-1: only the on-connect read moved, not the open).
- **The status bar.** "Loading catalog…" now means a read in progress. R-M5-101 stays: a
  loading catalog gives way at rank 52 (`connections::status::GIVE_CATALOG_LOADING`), a failed
  one never gives way. The m5-t41-merge carry ("Loading" while nothing loads) is closed by this
  ruling.
- **Expand all** (`opens_without_reading`) keeps its rule: a connected root whose engine was not
  told yet stays closed. That state now lasts only while the catalog opens.
- Tests: `tests/completion_m5.rs::a_connect_loads_the_catalog_with_the_root_never_expanded`
  (the root never expanded: "Loading catalog…" while the schema list is held, the cell leaves
  once read, and `public.ord` completes `orders`);
  `tests/explorer_live.rs::a_collapsed_connected_root_reads_its_catalog_on_connect` (replaces
  `a_collapsed_connected_root_reads_nothing_until_it_opens`, which pinned D-1: one schema list
  at the connect, none more at the root's expansion);
  `tests/explorer_live.rs::a_production_connect_reads_its_catalog_read_only` (the app's own hub
  over the fake driver: every "Hacivat (metadata)" connect is read-only and apart from the
  user's session). `tests/explorer_toolbar.rs::expand_all_opens_only_loaded_rows_and_reads_nothing`
  holds the second profile's catalog open in a test source (`Held`), so its connected root
  whose engine was not told is still the case under test; once released, the engine is told
  with the root still closed.
- **Adapted tests (no assertion changed).** With the read on connect, the app's hub opened its
  metadata connection through the tests' fake drivers and took their scripted connect results
  and answers, and showed in their connection counts and requests: 31 tests in nine files
  (one more, `exec_ui_m3b::mysql_explain_analyze_execute_keeps_the_rollback_wrap`, was already
  failing at the base and is fixed elsewhere). These tests are about the user's sessions, so
  their fixtures opt out of metadata introspection through the catalog host's existing test
  seam, `explorer::live::set_source`: `support::without_metadata` installs
  `support::live::NoMetadata`, whose catalogs are empty and in memory with a detached
  `IntroHandle` (the engine's test double), so on-connect reads nothing. No production
  setting was added. Opted out: the `rig`/`rig_writing`/shared `Rig` fixtures of
  `scripts_adversarial.rs`, `scripts_run_as_script.rs` and `scripts_tabs.rs`, the first shell of
  `scripts_no_credentials.rs`, `prod_unlock.rs`'s `bound`, and the single tests
  `connections_errors::a_fix_on_a_connected_profile_never_sticks_pending`,
  `connections_live::quit_closes_every_connection`,
  `connections_live_m2b::a_real_reconnect_counts_down_and_ends_with_the_reconnected_toast`, and
  `cross_surface_m2b`'s `untrusted_then_pin_then_capsule_shows_pinned`,
  `reconnect_flow_shows_reconnecting_then_lost_toast`, `connect_through_ssh_fix_end_to_end`,
  `use_an_ssh_tunnel_answer_end_to_end`. The metadata connection itself stays covered by the
  catalog's own tests and by `a_production_connect_reads_its_catalog_read_only` above.

## m5-t38b-fr1 — review round 1 (adds to `## m5-t38b-catalog-on-connect`)

- **Finding 1 (single-session profiles).** For single-session profiles, and for SQLite
  `:memory:` and its `temp` schema, the metadata reads run on the user's own session
  (`SessionManager::meta_on_user_session`, `Request::MetaRead`), not on a connection of their
  own. The actor refuses such a read (`Busy`, nothing sent) unless the session is idle with no
  transaction or cursor, and runs it inside Hacivat's own read-only transaction, rolled back. With
  the read on connect, the user's first statement can wait behind a catalog read. A refusal when
  the connection is asked for is asked again every `busy_retry` (250 ms). A read refused `Busy`
  marks its namespace Failed, which is read again after `failed_retry_after` (30 s).
- **Finding 6 (opt-out reach, corrected).** The m5-t38b list named the opted-out tests one by
  one. The opt-out is in shared fixtures, so it covers many more tests than the 31 that failed:
  every test of `prod_unlock.rs` (through `bound`), of `scripts_adversarial.rs`,
  `scripts_run_as_script.rs` and `scripts_tabs.rs` (through their rig fixtures), of
  `connections_errors.rs` (its own `shell_with_fake`, round 1) and of `console.rs`
  (`shell_with_profile`, round 1), and `teardown_stress.rs`'s boot-and-quit cycles (round 1).
  Each of these tests is about the user's sessions; none is about the catalog.
- **Round 1 test changes (no assertion loosened).**
  - Exact connection counts that raced the asynchronous metadata connect are now taken with no
    metadata connection: `teardown_stress::boot_core_then_shutdown` (`open_connections() == 1`
    right after Connected), and `console.rs`'s "no reconnect" counts
    (`a_dragged_console_tab_keeps_its_editor_and_session` and
    `a_console_moved_out_of_its_closing_pane_keeps_its_state`, through `shell_with_profile`).
    Also `connections_errors::the_initial_focus_is_safe_for_every_class`, whose Retry and
    Use-database fixes connect and then read `connect_calls()` and `last_request()` (through the
    file's `shell_with_fake`). The other exact `open_connections()`, `connect_calls()` and
    `close_calls()` checks were looked at: they either never reach Connected (the dialog's Test,
    rejected or held connects, nothing connected) or were already opted out.
  - `support::live::NoMetadata` answers `CacheMode::Persistent { encrypted: false, rebuilt:
    None }`, which toasts nothing, as `FakeSource` does. `MemoryOnly(CacheUnavailable)` pushed
    `model-cache-disabled-by-policy` at every connect of an opted-out test.
  - `cross_surface_m2b::reconnect_flow_shows_reconnecting_then_lost_toast` clicks the
    session-lost toast's own action by its id (`session_toasts::ShownToast::id`, test-support
    only, a named exception), not the queue's last toast.
- **User-visible effects of R-M5-102.**
  - Every connect opens a short-lived "Hacivat (metadata)" connection per engine task. It
    holds a slot of the profile's connection budget at `Priority::Introspection` while it
    reads.
  - The `hv-metadata-ns-dropped` and `intro-hint-level-lowered` toasts can now appear without
    the explorer ever being opened.
  - There is no per-profile opt-out of the read on connect.
- **Carry to Task 43 (finding 2).** When the metadata connect fails, a failed on-connect
  `ScopeRefresh` publishes nothing, so the catalog stays at generation 0 and the status bar says
  "Loading catalog…" all session. It should turn into the failed state ("Catalog not loaded"),
  or retry.
- **Carry to Task 45 (finding 3).** Sibling tests with metadata on:
  - for quit: hold a metadata read, quit, and `open_connections() == 0` within the shutdown
    budget;
  - for pins: the metadata connect carries the pin, and no second certificate dialog opens.
