# M5 "Language intelligence": design notes

**Status: draft, awaiting review.** These notes cover Task 2 Steps 1–2, the mocks and the notes. Next comes the self-check against DESIGN.md (done, see "Verification"), then the PO's design review and the controller's check of the Fluent id list. Once approved they bind Tasks 7, 8, 12a, 12b, 38–42 and 47b (plan "New UI surfaces": "binding for every UI task once the controller or the PO approves").

Clickable mock: `design/m5-language/index.html`. It is one file and one app, with a surface switcher. It uses the M3b/M3c mock's world (`design/m3b-safe`): that CSS is copied unchanged and the M5 additions follow it, marked "M5". It also uses the M4b mock's Lucide 0.460 sprite (ISC), plus the Lucide icons that M5 adds (listed in Q16; `merge`, `rectangle-vertical`, `braces` and `pilcrow` are in the sprite but unused). It needs no network except Google Fonts. Strings fall into three groups:
- The shipped Fluent strings it reuses are in `i18n-prior`, verbatim from `locales/{en,tr}/hacivat-ui.ftl` at `62782724`.
- The M5 copy table is `i18n`. The "Fluent ids" table below is generated from it.
- `mock-*` keys are mock-only context, such as the explorer, the connection sheet and the grid strip.

**How to drive it**
- The dashed **mock bar** is not product UI.
  - Row 1 holds the nine surfaces, then the key display: macOS, Windows or Linux, and the Hacivat or DataGrip preset. Every chord the mock draws, such as the footer hints, the toolbar and tooltips, follows that choice.
  - Row 2 holds the scenarios of the current surface, the window size (Fit, 1440 × 900, 960 × 600), EN/TR, dark/light and Notes.
- **Keys:**
  - `1`–`9` pick a surface. `[` and `]` step through the scenarios.
  - `T` switches the theme, `L` the language and `W` the size. `N` shows the notes.
  - `esc` hides or shows the open overlay.
  - In the completion popup, `↑` and `↓` move the selection. In the Problems list they move the focused row.
- **Clicks:** clicking a completion row selects it. The Problems severity toggles filter the list. The resolve-mode status segment toggles. On the Formatting page, the segmented controls re-render the preview.
- **Deep links:** `?s=1&sc=4&theme=light&lang=tr&size=960&os=win&keys=datagrip&bar=0`. `s` and `sc` are 1-based. `bar=0` hides the mock bar.
- **"960 · TR" scenarios** switch to Turkish at 960 × 600 when you pick them.
- **Numbers** follow the language toggle, standing in for the format locale (`12,400` / `12.400`). The product follows the OS region (L15(d)).

**Product truth used:**
- The plan v3 (`docs/superpowers/plans/2026-12-01-m5-language-intelligence.md` at `62782724`):
  - "New UI surfaces" 1–9 and Task 2 with its v3 note;
  - the Global Constraints "Frames, layers and focus", "Design rules", "Keymap rules" and "Machine text is locale-free";
  - R-M5-12 to -16, R-M5-18, R-M5-19, R-M5-22 to -24, R-M5-35, R-M5-38;
  - Tasks 7, 8, 12a, 12b, 35, 38–42 and 47a/b.
- The PO decisions in `docs/superpowers/plans/2026-12-01-m5-po-questions.md`: every default is approved.
- From DESIGN.md: the tokens, the Named Rules, "The Still Focus Rule", Buttons "Tool", Editor "Completion popup", and "Query, Results and Grid" (find bar, folds, gutter).
- `alg/13` SQL-LINT-02 (the 20 rules) and SQL-FMT-01 (`FormatOptions`).
- The shipped code:
  - `explorer/rows.rs` `kind_icon` (the completion kind icons);
  - `results/toolbar.rs` `tab_strip` (Output tab anatomy);
  - `console/status.rs` (the editor segment, "Reduced mode");
  - `hacivat-ui-editor/src/large_file.rs` (tiers T0/T1/T2);
  - `console/find_bar.rs` (find bar).
- D-055, D-056, D-071 and D-074 in `docs/decisions/open-product-decisions.md`.

---

## Cross-cutting decisions (binding once approved)

1. **Hue: the plan's diagnostic colours, never colour alone.**
   - Hues, per GC "Design rules" and UI-EDIT-18 step 5:
     - error: red (`red`), wavy underline;
     - warning: amber (`amber`), wavy;
     - info: blue (`blue`), dotted;
     - hint: three 2 px `text-2` dots under the range start;
     - stale (an execution error edited since it ran): wavy in `text-3`.
   - Shape always carries the severity as well: `circle-x`, `triangle-alert`, `info` and `lightbulb`, and wavy, dotted or dots. A colour-blind user and a screen reader both get it. No new token.
   - Red stays production and destruction everywhere else. Amber stays "running" (the static 7 px marker) everywhere else. The completion "Loading…" row and the catalog segment use exactly that marker.
   - Output-log errors, server refusals and verification failures stay ink, as in M3c and M4b. See open question Q1.
2. **One filled badge.** M5 adds no filled block. Counts (the Problems tab, the fold badge) are outlined mono chips or plain mono. The capsule stays the window's one filled badge, also on `orders-prod` (scenario 1 "Production console").
3. **The Raised Ink Rule.** On the popup, the hover card, menus, toasts and the result toolbar, metadata uses `text-2`. That includes the type column, the detail labels, the footer key hints, the rule ids on the card and the source line. `text-3` stays only on the panel tone: the Problems list's rule ids and positions, and the gutter numbers.
4. **Editor-owned overlays (GC "Frames, layers and focus").**
   - The completion popup and the hover card are drawn by the editor. They call `.occlude()` and never go through `Workspace::open_anchored`. Keyboard focus stays in the editor until the second `editor.show_info`.
   - Their **side is chosen once at open**, through `AnchorHold` or `anchored().attach`:
     - The completion popup goes below the caret line. It goes above only if below would cross the status bar.
     - The hover card goes above the line. It goes below only if above would cross the code area's top edge.
     - Refiltering, the detail pane, a growing card and streaming results never flip it. Content that outgrows the place scrolls inside.
   - **They never cover the title bar, the console toolbar** (crumb, chips, transaction badge), the find bar, **or the status bar**. "Above" is clamped to the code area's top edge. "Below" may lie over the results tile, never over the status bar.
5. **Pointer-opened menus highlight nothing** (`menu.rs:365-373`): the Explain ▾ menu (surface 9) and the View menu. Keyboard-opened ones highlight the first enabled item.
6. **Toolbars use `ButtonKind::Tool`** (28 px hit area, 16 px glyph, `0.38` disabled). This covers the Problems filter row, its ⋯ and the plan toolbar's Copy. Tool buttons are not Tab stops; the overflow ⋯ is (R-EX-6).
7. **Machine text is locale-free.**
   - Diagnostics, lint messages, hover rows and completion details are `(code, args)`, rendered by Fluent.
   - Identifiers, SQL keywords, types, SQLSTATEs and rule ids are mono and never translated. Server text sits verbatim in its own mono well under a translated caption ("PostgreSQL's message, as it came").
   - Numbers use the format locale; identifiers are raw.
8. **The 11 px floor.** The smallest text is 11 px: key hints, rule ids, the outlined counts, `mono-micro`. Glyphs are 12 px in chrome and the gutter, 14 px in lists and cards, and 16 px on Tool buttons.
9. **The gutter gains a 14 px diagnostics column**, always reserved in a SQL editor, so the code never shifts when the first diagnostic appears.
   - The layout: range bar at 4 px, mark column 8–20, **diagnostics column 22–34**, numbers, fold column (the last 14 px). The gutter is 72 px for three digits (58 + 14).
   - It never overlaps the ▶, the run marks, M4b's secret-key mark or the fold chevrons (Task 8's `diagnostics_column_never_covers_a_secret_mark_or_the_run_glyph`).
10. **GPUI-reproducible.**
    - Wavy is a `TextRun` underline with `wavy: true`. Dotted is 1 × 1 px quads every 2 px. The hint dots are three 2 × 2 quads.
    - Otherwise: solid fills, 1 px borders, radii 0/3/4/6, and the popover shadow only on the popup, the card, menus, toasts and the palette.
    - No transforms, blur, masks or filters. The neutral time bar in the plan view is two quads.
11. **Fits 960 × 600 in Turkish.** Every surface has a "960 · TR" scenario, and all were checked in dark and light (see "Verification"). When a row is short of room, the less important part gives way first:
    - In the Problems rows, the rule id ellipsizes first, then the message. The row tooltip holds both.
    - The status bar drops the engine version first.
12. **Names are user data.** Completion and hover draw catalog spellings byte-exact (`müşteri`, `"UserArchive"`, `"user"`), quoted when SQL-RES-02 says so. A quote mark is drawn in `text-2` so the name reads first.

---

## Surfaces

### 1 · Completion popup (UI-EDIT-16; Tasks 7, 38)
**Purpose.** It offers names and keywords as you type, and inserts exactly the catalog spelling that resolves to the object you picked.

**Anatomy** (DESIGN.md Editor "Completion popup", unchanged sizes).
- **Frame:** raised, 1 px `seam-strong` border, 6 px radius, popover shadow.
- **List:** 300 px wide, 4 px padding. Up to 12 rows of 23 px, then the list scrolls; at most 200 items.
- **Detail pane:** 236 px, appearing after a 75 ms rest on an item.
- **Footer:** 24 px across both columns, on `head`.
- **Alignment:** the list's left edge is placed so the item names line up with the typed word: x = word start − 31 px (1 border, 4 padding, 5 row padding, 14 icon, 7 gap).
- **Row:**
  - the kind icon (14 px, `text-2`; the explorer's `kind_icon`);
  - the name in Fragment Mono 12.5, with the typed prefix underlined in blue (1 px, offset 3);
  - the type or kind at the right, 11.5 px `text-2`, ellipsized at 104 px.
- **Active row:** `blue-tint-strong` with a 1 px blue left edge, like the menus' keyboard row.
- **Kind icons:**
  - from the explorer: `table-2` table and temp table, `eye` view, `columns-3` column, `key-round` key column, `folder-tree` schema, `square-function` function and aggregate, `brackets` CTE;
  - new: `link` for a JOIN item (the explorer's foreign-key icon), `case-upper` for a keyword, `tag` for an alias.
- **Type column:**
  - columns: the SQL type;
  - tables: the row estimate in the format locale ("~12,400 rows" / "~12.400 satır");
  - otherwise: the kind word.
- **JOIN item:** the relation and alias, then `ON …` in `text-2` (`customers c ON o.customer_id = c.id`, D-056: existing column first). The detail pane shows the whole inserted text in a mono inset with keyword colour, then "From the foreign key orders_customer_id_fkey." and "Adds the alias c; later columns use it."
- **Quoted names:**
  - `"user"`: reserved in PostgreSQL. `"UserArchive"`: has capitals.
  - The quotes are drawn in `text-2` and are part of what is inserted. The detail pane says why ("Inserted in quotes: user is a reserved word in PostgreSQL.").
- **Tolerant tier** (Turkish-tolerant, `ı İ I i` one class, diacritics ignored):
  - It sits under a 20 px separator captioned "Similar spellings" (11.5 `text-2`, then a 1 px `seam` rule). It is never mixed into the exact tier.
  - Its rows keep full ink, so they stay legible. Their match underline is dotted and their type italic.
  - The detail pane says "Matched without Turkish letters: musteri → müşteri".
- **Detail pane:**
  - the name in mono 600, then the kind line ("column of customers", "table · public");
  - a small definition list: Type, NULL ("not allowed" / "allowed"), Default, Collation, Rows;
  - the comment, verbatim, at most 3 lines;
  - the **source line** pinned to the bottom (`layers` 12 px and the layer words, as in the hover card).
- **Footer:**
  - with a selection: `↵ insert · ⇥ replace word · esc close`;
  - **without a selection:** `↓ choose · ↵ new line · esc close`. Enter's meaning is always written down;
  - the count on the right in mono ("8 suggestions" / "8 öneri").
- **Rows that are messages:**
  - "Loading suggestions…" with the static amber run marker, shown 200 ms after an explicit invoke;
  - "No suggestions", which closes after 1.5 s.
  - Both are list-only (300 px) and not selectable.
- **Reduced mode** (R-M5-16): the footer's left part says "Reduced mode: names for this statement only" with `zap-off`.

**States.** Columns · preselected · After FROM · no selection (auto-open, D-071) · Prefix · preselected · JOIN from a foreign key · Quoted names · Turkish-tolerant tier · Loading… (explicit) · No suggestions · Near the bottom · above · Production console · Reduced mode · 960 · TR.

**Placement and Still Focus.**
- The popup goes below the caret line. It goes above only when below would cross the status bar, decided once at open.
- Refiltering never moves it, and the detail pane grows it to the right only. The 300 → 536 px change when a row gets selected keeps the left edge.
- It may lie over the results tile. It never covers the console toolbar, the find bar, the capsule, the production hairline or the status bar.
- The detail pane drops (list-only, 300 px) when the editor tile is narrower than 560 px (split panes).

**Focus and keys** (UI-EDIT-16 steps 2–10).
- Focus never leaves the editor. The popup sets `CompletionOpen`, and `CompletionSelected` when a row is selected:
  - `↑` / `↓` choose;
  - `↵` inserts (`complete_accept`, only with a selection);
  - `⇥` replaces the whole word (`complete_accept_replace`);
  - `esc` closes.
- **Preselection comes only from the service** (`preselect`). Otherwise nothing is selected, and `↵` / `⇥` keep their editor meaning.
- Accept keys are ignored for 75 ms after the list changes.
- It closes on `esc`, when the editor loses focus or its pane stops being the focused pane, when the caret leaves the word, and when IME composition starts.
- **No Tab stop.** When it closes, focus is where it always was, the caret.

**AccessKit.** `ListBox` with `aria-activedescendant` on the selected `ListBoxOption` (`palette.rs:207`, `:245`). Each change is announced politely: "8 suggestions, full_name selected" or "9 suggestions, none selected". This is Hacivat's first `uniform_list`; its review checks the a11y tree.

### 2 · Hover card (UI-EDIT-18 editor half; Tasks 8, 35, 39, 41)
**Purpose.** It says what a name is and where Hacivat knows it from, explains a problem in place, and applies a Safe fix.

**Anatomy.**
- **Frame:** 440 px wide (max: window − 24 px), raised, `seam-strong`, 6 px radius, popover shadow, body 12.5 px `text-2`, line height 1.4.
- **Diagnostic part** (when the position has one), padding 9/12/10:
  - the severity glyph (14 px, hue per cross-cutting 1);
  - the message, 13 px 600 ink, with identifiers in mono;
  - the code under it: the rule id (`correctness.null-comparison`) or the SQLSTATE (`42601`), mono 11 `text-2`;
  - an optional body line;
  - an optional **server well** (panel/ground inset, 4 px radius): the caption "PostgreSQL's message, as it came", then the server text verbatim in mono 11.5. It is **never translated**: in Turkish the headline is Turkish and the well stays English;
  - optional **Apply fix** row: "Fix: write `şehir IS NULL`" on the left and a Default button (`wrench` and "Apply fix") on the right. Only Safe fixes get the button (R-M5-12).
- **Symbol part:**
  - the title row: kind icon, name in mono 600 (a qualifier in `text-2`: `analytics.`), and the kind word at the right;
  - a definition list (label column at least 84 px, values mono 11.5): Schema, Columns ("id, full_name, email, city … (8)"), Primary key, Rows (estimate), Type, NULL, Default, Collation;
  - for functions, **up to 5 signatures** in mono 12. A long one wraps with a 2ch hanging indent and is never truncated. Then "Shows 5 of 9 signatures";
  - the comment, verbatim, at most 3 lines;
  - the **source line**: `layers` 12 px and one of:
    - "from the live schema · read 2 min ago";
    - "from the DDL above in this file (line 1)" (Script mode);
    - "from this session (created by a statement you ran)";
    - "built-in catalog (PostgreSQL 17)" / "(MySQL 8.4)";
    - "from this statement" (CTE, alias);
    - "from PostgreSQL's own parser";
    - "from the server, when it ran · 14:05".
  - **Reveal in explorer** (Ghost, 22 px) at the right of the source line, for relations and columns (Task 41, M4-9).
- **Unknown vs Missing:**
  - `Missing` is certain. It has a red squiggle and a diagnostic part: "Unknown table auditlog", then "No table or view of this name in the search path (public, pg_catalog)."
  - `Unknown` (not loaded) has **no squiggle** (R-M5-13). Only the card says so, as a symbol part with `circle-dashed`, the kind "not loaded" and the body "The schema analytics isn't loaded, so Hacivat can't tell whether events exists. It is loading in the background; nothing is guessed meanwhile."
- **Footer** (24 px, `head`):
  - "⌃J again moves into this card". The chord follows the keymap: Shift+F1 on Windows and Linux, Ctrl+Q on Windows under the DataGrip preset.
  - When focused: "esc back to the editor".

**States.** Table · Column · Function · signatures · MySQL built-in · offline · CTE and alias · Script · DDL above · Session temp table · Missing (certain) · Unknown (not loaded) · PostgreSQL syntax error · Warning · Apply fix · Apply fix · focused (⌃J ⌃J) · 960 · TR.

**Placement.**
- The card goes above the hovered line, left edge at the token start − 12 px. It goes below when above would cross the code area's top, decided once.
- It never covers the console toolbar or the find bar.
- A card taller than the room scrolls its body; the title and footer stay. See awkward item A4.

**Focus, keys, Tab cycle.**
- It opens after the pointer rests **500 ms** (R-M5-14, its own delay, not `Tip`), or on `editor.show_info`, with keyboard focus left in the editor.
- A second `editor.show_info` moves focus into the card, onto its first button (Apply fix, else Reveal). The Tab cycle is the card's buttons in order, wrapping. There is no other stop.
- `esc` or closing returns focus to the editor caret (`focus_home`, never the window root).
- It closes on pointer exit (with a 300 ms grace to reach the card), `esc` and typing.

**AccessKit.** `Tooltip` reachable by `editor.show_info`. The diagnostic message is the card's name; the symbol title and rows are its description.

### 3 · Diagnostics in the field, the gutter and the scrollbar (Tasks 8, 39, 46)
**Anatomy.**
- **Squiggles** (cross-cutting 1) run under the exact range.
  - A zero-length error at a line end draws one cell.
  - At most 20 squiggle runs per line and 1,000 per document (Task 8).
  - The PG oracle's first error supersedes ours within its statement.
- **Gutter:** the diagnostics column (cross-cutting 9) shows the **highest severity per row**: a 12 px glyph in its hue, `circle-x`, `triangle-alert` or `info`. **Hints get no gutter glyph.**
- **Scrollbar:** the editor's 8 px track (M3c: the track stays 8 px, no thumb) gets 3 px marks across the track in the severity hue, at the row's proportional position. Stale marks are `text-3`. Find ticks keep their 2 px `text-2`. Hints get no mark.
- **Typing deferral (R-M5-13):**
  - A parse error in the statement that holds the caret is not drawn until the caret leaves that statement or 1,000 ms of idle pass; on leaving, it draws within one frame.
  - Elsewhere it draws at once. Semantic and lint results are debounced 150 ms.
- **Stale execution error:**
  - After an edit the squiggle turns `text-3` wavy. The gutter keeps the M3c **failed mark** in the mark column; the diagnostics column does not repeat it.
  - The card says "Server error 42703: column "emial" does not exist" and "Edited since it ran: this may no longer apply.", with the source "from the server, when it ran · 14:05".
  - A re-run removes it, whatever the outcome.
- **Folded header:** the M3c inlay "⋯ 6 lines" (11/14 Source Sans 3 500, `text-2` on `seam-soft`), then 6 px, then the **error badge**: `circle-x` 12 px red and the count in mono 11 ink. Its tooltip reads "2 errors inside the fold". The header's gutter row shows the highest severity inside.
- **Missing semicolon hint** (Task 46, at a refined editor-mode boundary): three `text-2` dots at the end of the line before the blank line. The card says "Missing semicolon? The parser reads two statements here." and "Run still sends it as one statement." (A6), with the source "from PostgreSQL's own parser". There is no fix (Q10).

**States.** Squiggles · gutter · scrollbar · Typing · error waits · Stale execution error · Folded header badge · Missing semicolon hint · 960 · TR.

**Keys.**
- `editor.next_problem` and `prev_problem` (F8 / ⇧F8; F2 / ⇧F2 under the DataGrip preset) move the caret to the next or previous problem in document order, unfolding and centring. **Focus stays in the editor.**
- "Show problem" (palette) opens the hover card at the caret's problem.

**AccessKit.** A diagnostic under the caret is part of the editor's accessible description ("Warning: Comparing with = NULL is never true"). F8 announces the problem it lands on, politely.

### 4 · Problems tab in the results strip (R-M5-23, R-M5-38; Task 39)
**Anatomy.**
- **Tab:** `ActiveResult::Problems`, drawn by `tab_strip` **right after Output**, before the result tabs, so it never scrolls into the strip's overflow.
  - It has the `circle-alert` icon (`text-2`), "Problems" / "Sorunlar", and the count as an outlined mono chip (11/14, `seam-strong`, 3 px radius).
  - Its tooltip reads "Errors 1 · warnings 2 · info 1". It is always present, and at 0 the chip is hidden.
- **Filter row** (the 34 px result toolbar, raised):
  - three **Tool toggles** (28 px, 16 px glyph in its severity hue): Errors, Warnings, Info and hints. Pressed is `blue-tint-strong` with a 1 px blue border (the find toggles' pressed look). Each is followed by its count in mono 11.5;
  - a separator, then the summary "4 problems in 4 statements";
  - at the right: **Next problem** (Ghost, with its F8 hint) and ⋯ (Tool, the row's Tab stop: Copy problems, Show hints, Collapse all).
- **List** (on panel):
  - **group rows** (23 px) per statement: chevron, "Statement 2" (600), "line 10", the statement's SQL whitespace-collapsed in mono 11.5 `text-2` (ellipsized), and the group count;
  - **problem rows** (23 px, indented 31 px): severity glyph, message (13 px ink, identifiers mono), the rule id (mono 11 `text-3`, gives way first), **Apply fix** (a 20 px Default button, only on Safe-fix rows), and the position `10:29` (mono 11 `text-3`);
  - a group shows its first **5** rows, then the row "1,194 more in this statement · Show them";
  - the document caps at 1,000, ending with the line "Shows the first 1,000 of 1,204 problems. Fix some to see the rest.";
  - the focused row is `blue-tint` with a 1 px blue left edge, plus the 1 px focus ring while the list has keyboard focus.
- **Empty:** a green check (a success) and "No problems", then "Errors and warnings in this console show here as you type." The toggles are disabled.
- **Filtered empty:** "No problems match the filter" and a **Show all** Default button.

**States.** Grouped by statement · Keyboard · focused row · Errors only · N more · 1,000 cap · Empty · Filtered empty · 960 · TR.

**Focus, keys, Tab cycle** (PF-15).
- ⌘J (Ctrl+J) reaches the tab with the rest of the results. ⇧⌘M (`console.show_problems`) activates the tab and focuses the list.
- Tab order: ⋯ → **the list** (one stop) → **the focused row's Apply fix** (when it has one) → out of the tile. Tool toggles are not stops.
- In the list:
  - `↑` / `↓` move the focus;
  - `↵` goes to the problem, which moves the editor caret **and keyboard focus to the editor**;
  - `→` / `←` expand and collapse a group;
  - ⇧F10 opens the row menu (Go to problem, Apply fix, Copy, Turn this rule off for this statement).
- F8 / ⇧F8 work the same with or without the tab. They move the editor caret, the list's focused row follows, and **focus stays where it is**.
- `FollowFocus` keeps the focused row at its screen position while diagnostics stream in.
- Closing the tab, or the list emptying while it holds focus, sends focus to the results tile's home, then the editor (demofix-9/11).

**AccessKit.** `List` (`ListBox` role with options), group rows as headings in the description. Each row's name is "Warning, Comparing with = NULL is never true, line 10 column 29, has a safe fix".

### 5 · Status bar segments (D-055, R-M5-16; Task 41)
**Anatomy** (DESIGN.md Status Bar: 24 px, 12 px `text-2`, segments divided by seams). The right group reads `[catalog] [Reduced] [mode] [Wrap] [Ln, Col] [engine]`.
- **Resolve mode:**
  - a button segment that reads "Playground" or "Script" ("Deneme" / "Betik"). It is per document: consoles default to Playground, library files to Script (L14);
  - click toggles; the palette has `console.toggle_resolve_mode`;
  - its tooltip explains the current mode and says "Click to switch to Script." Focus draws the 1 px blue ring inset 2.
- **Reduced:**
  - the shipped "Reduced mode" segment (`hv-editor-reduced`, `Tier::Reduced`) becomes a **button** with `zap-off` 12 px;
  - it opens the explanation popover (300 px, raised, popover shadow) above it: "Fewer language features" / "This document is larger than 4 MB." / "Completion, hover and lint work on the statement at the caret and the lines in view. Soft wrap is off. Run, find and highlighting work as usual.";
  - when only the 50,000-statement rule applies, the segment reads **"Reduced analysis"** and the popover's second line names that rule. `esc` returns focus to the segment.
- **Catalog freshness:**
  - only when completion met `Unknown` for a schema it needed: the static amber marker and "Loading analytics…", with the tooltip "Completion offers names from analytics once it loads. Until then it guesses nothing.";
  - on failure, the ink `circle-alert` and "analytics not loaded" as a button (click retries; the tooltip says why);
  - the explorer's schema row shows the same run marker.
- **Wrap:** "Wrap: On" / "Wrap: Off" button segment. It is disabled in reduced mode (`text-disabled`; the tooltip gives the reason).

**States.** Playground (console) · Script (file tab) · Reduced mode · popover · Reduced analysis · 50,000 · Catalog loading · Catalog failed · 960 · TR.

**Narrow.** At 960 × 600 in Turkish, with catalog, reduced, mode, wrap, cursor and engine, everything fits. When it doesn't, the engine version drops first, then Wrap. Mode, Reduced, catalog and cursor never drop.

### 6 · Replace row and soft wrap (Tasks 12a, 12b)
**Replace** (extends the M3c find bar, `console/find_bar.rs`).
- A **disclosure chevron** (18 × 24, `text-2`) leads the find row. `editor.replace` (⌥⌘F / Ctrl+H) opens the bar with the row shown and focus in the replace field.
- The **replace row** is a second 32 px raised row under the find row, so the find field never moves (R-DF-8). It holds:
  - the same field well (`replace` glyph, Fragment Mono 12) with a **Preserve case** toggle inside (`case-upper`, off by default);
  - **Replace** (Default, `replace` glyph; ↵ in the field);
  - **Replace all** (Default, `replace-all` glyph, with its ⌥⌘↵ hint).
- In regex mode the placeholder reads "Replace ($1 for a group)". `$1` is literal outside regex mode.
- After Replace all, the row says "✓ Replaced 5 · ⌘Z undoes all": one undo group.
- **Read-only editor:** the chevron is disabled, and the open row shows its controls disabled with "This editor is read-only, so nothing can be replaced here."
- Tab order: find field → replace field → Replace → Replace all → close. `esc` closes the bar and returns focus to the editor.

**Soft wrap.**
- Lines wrap at word boundaries by display width (East Asian wide = 2, combining = 0). It is off by default (D-071).
- **Continuation rows show no line number** and keep the line's indent, with no extra hanging indent and no glyph.
- Folds hide whole logical lines.
- The toggles: `editor.toggle_soft_wrap` (⌥⌘Z / Alt+Z), the status segment, and **View > Soft wrap** with a check.
  - On macOS it lives in the menu bar's View menu. On Windows and Linux it is in the window menu; the mock draws the menu anatomy under the brand, annotated.
- It is disabled in reduced mode (the segment and the menu item, with the reason).

**States.** Replace row · Regex · $1 · Replaced all · Read-only editor · Soft wrap on · View menu · Wrap off in reduced mode · 960 · TR.

### 7 · Settings rows (Task 42)
The shipped Settings page anatomy (176 px navigation, search, section title, 200 px title column). Three new pages follow Script libraries: **Completion**, **Formatting** and **Lint** ("Tamamlama", "Biçimlendirme", "Denetim"). Every row is search-indexed, Turkish-tolerant (D-074).
- **Completion:**
  - Open after FROM and JOIN (On; the note names ⌃Space / ⌘I);
  - Add an alias to tables (On, R-M5-24);
  - Write the schema before a table, and Write the table before a column (each: Always · When names clash · Never; default When names clash);
  - Keyword case (UPPER · lower · As typed);
  - JOIN condition order (the two orders shown as code, D-056 default first);
  - Guess joins from names (On; the note says English plurals only and points to the connection's file for Turkish, R-M5-11);
  - Rank what I pick higher (On), with a **Clear completion history** button and the privacy note (R-M5-15).
- **Formatting:** the options column on the left; the **Preview** on the right (stacked under it below 1,100 px).
  - Preset: Default · Compact · Aligned. A change that matches no preset shows "Custom".
  - Keywords: UPPER · lower · As written.
  - Table and column names: "Kept as written (the only choice in this version)".
  - Indent: 2 · 4 · Tab (default 4, R-M5-19).
  - Line width: 100.
  - Commas: End of line · Start of line.
  - AND and OR: Start of line · End of line.
  - Blank lines between statements: 1 · 2.
  - Line up VALUES rows (On; "Up to 1,000 rows").
  - Line up aliases.
  - Format on save (Off, D-060).
  - "19 more options" (a disclosure; the full list below).
  - The preview formats a fixed sample, the PO's Q2 example plus a 3-row VALUES list. It updates on every change and is syntax-coloured.
- **Lint:**
  - an optional notice: "`.hacivat/sql.toml` sets 3 rules for scripts in `orders-scripts`. Hacivat only reads that file; it never writes it." (R-M5-35);
  - a table (Rule · Severity · Fix) grouped Correctness / Destructive / Suspicious / Style. Each row shows the rule name with its id in mono 11 `text-3` under it, a severity Select (glyph and word: Error, Warning, Info, Hint, Off) and the fix kind ("Safe fix" with `wrench`, "Fix, not one-click", or —);
  - rows the project file sets show its value and "Set in sql.toml", and are not editable here;
  - a footnote about `-- hacivat-lint: off rule-id`.

**States.** Completion · Formatting · Default · Formatting · Aligned · Formatting · Compact · Lint rules · Lint · project file · 960 · TR.

**Formatting options behind "19 more options"** (SQL-FMT-01 `FormatOptions`; the planner's list, PO item): type case, function case, line width for comments, semicolon on its own line, align column definitions, align assignments (`SET a = 1`), JOIN indent, ON on its own line, subquery indent, parenthesis spacing, CASE layout (WHEN per line), comma spacing in lists, max align width (40), VALUES matrix limit (1,000), blank lines after a comment block, keep blank lines inside statements (max 1), CTE layout (each WITH item on its own line), RETURNING placement, the `-- hacivat-format: off/on` regions (always honoured; shown read-only).

### 8 · Format and lint commands (Task 40)
- **Toolbar:** **Format** (Ghost, `align-left`, with its ⇧⌥F hint) after Run and Explain ▾ (Q6). It formats the selection's statements, or the statement at the caret. The Overflow Rule moves it into ⋯ before any label truncates.
- **Palette:**
  - "Reformat SQL" (⇧⌥F; Linux also Ctrl+Shift+I);
  - "Reformat the whole file";
  - "Keyword case: UPPER" and "Keyword case: lower" (`editor.keyword_case`, FMT-03, every dialect);
  - "Show problems" (⇧⌘M), "Next problem" (F8), "Show info" (⌃J), "Switch between Playground and Script".
- **Toast** (`toast.wide`, 380 px, bottom right):
  - **"Formatted 3 statements"** with the green `circle-check` and "⌘Z undoes it". It closes after 4 s;
  - when something was skipped, a second line "1 skipped: statement 4 has a syntax error" and a **Show** button that moves the caret to it. That toast stays until dismissed;
  - **verification failed:** the ink `circle-alert`, "Statement 2 left as it was" and "Formatting would have changed what it does, so nothing in it changed. The other statements are formatted.", plus Show;
  - **SQLite:** "Keyword case changed in 1 statements", with the note "SQLite has no formatter yet; only keyword case changes.";
  - when nothing changed, the status bar's message area says "Already formatted" for 3 s; there is no toast.
- **The edit:** one undo group, carets kept by anchors (Task 40). A fix in the hover card or a Problems row is applied only after verification. If the PG oracle is busy, the button shows the run marker until it is verified, or the fix is refused with a reason (`fix_waits_for_the_oracle_or_refuses`).

**States.** Palette · Formatted · One skipped (syntax error) · Verification failed · SQLite · keyword case only · 960 · TR.

### 9 · Explain plan (Tasks 47a, 47b; R-M5-37)
- **Opening:** the editor toolbar's **Explain ▾** (Ghost, `list-tree`) opens a menu: "Explain plan" and "Explain analyze". The palette has both; there is no chord.
  - Explain analyze is **disabled for any statement that is not a read**. It shows the reason under the label: "Only for statements that only read: ANALYZE runs the statement." The plan never sends ANALYZE for a write.
  - Opened by pointer, the menu highlights nothing.
- **The result:** a **Plan** tab (`list-tree`) in the results strip. Its toolbar holds:
  - a Segmented **Tree · Table · Raw text** (12 px glyphs);
  - a note: "Estimated plan · the statement did not run" or "✓ Ran with ANALYZE in a read-only transaction, then rolled back · 41.9 ms";
  - at the right, the engine and version in mono, and Copy (Tool).
- **Tree** (23 px rows, the M4 tree's keyboard):
  - chevron and the operation (13 px 500);
  - the object in mono (`orders o`, `customers c · customers_city_idx`);
  - the condition in mono 11.5 `text-2`, ellipsized;
  - at the right: estimated rows, cost, and with ANALYZE the time in ink and the **share of the time**, a 56 × 6 neutral bar (`text-2` on `seam-soft`, never a hue).
  - Numbers use the format locale.
- **Table:** Operation (indented), Object, Est. rows, Cost, Rows, Time, Loops. The header is 30 px, rows are 21 px with `seam-soft` lines, and numbers are right-aligned mono.
- **Raw text:** the server's plan verbatim in mono. A plan Hacivat cannot normalise opens here, with Tree and Table disabled and the note "Hacivat couldn't read this plan's format, so it shows the server's text as it came."
- **Engines:**
  - PostgreSQL: JSON → tree, with costs and ANALYZE actuals;
  - MySQL 8: FORMAT=TREE / JSON, with costs and rows;
  - SQLite: EXPLAIN QUERY PLAN, with no numbers (— in the table).
- **Still Focus:** expanding a node grows the tree downward from it. `FollowFocus` applies on the table.

**States.** PG · tree (estimated) · PG · tree (ANALYZE) · PG · table (ANALYZE) · MySQL 8 · tree · SQLite · query plan · Raw text (not normalised) · Explain menu · a write · 960 · TR.

---

## Chords (R-M5-18 v3; every one remappable, palette-listed)

| Command | macOS | Windows | Linux | DataGrip preset |
|---|---|---|---|---|
| `editor.complete` | ⌃Space, ⌘I | Ctrl+Space, Ctrl+I | Ctrl+Space, Ctrl+I | same |
| `editor.reformat` | ⇧⌥F (the one accepted Option chord) | Shift+Alt+F | Shift+Alt+F, Ctrl+Shift+I | ⌥⌘L / Ctrl+Alt+L |
| `editor.next_problem` / `prev_problem` | F8 / ⇧F8 | F8 / Shift+F8 | F8 / Shift+F8 | F2 / ⇧F2 |
| `editor.show_info` | ⌃J | Shift+F1 | Shift+F1 | macOS ⌃J · Windows Ctrl+Q · Linux Shift+F1 |
| `editor.replace` | ⌥⌘F | Ctrl+H | Ctrl+H | same |
| `editor.replace_all` (context `FindBar`) | ⌥⌘↵ | Ctrl+Alt+Enter | Ctrl+Alt+Enter | same |
| `editor.toggle_soft_wrap` | ⌥⌘Z | Alt+Z | Alt+Z | same |
| `console.show_problems` | ⇧⌘M | Ctrl+Shift+M | Ctrl+Shift+M | same |
| `editor.complete_accept` / `_accept_replace` (`CompletionSelected`) | ↵ / ⇥ | Enter / Tab | Enter / Tab | same |
| `editor.complete_dismiss`, `_select_next` / `_prev` (`CompletionOpen`) | esc, ↓ / ↑ | Esc, ↓ / ↑ | Esc, ↓ / ↑ | same |
| `editor.keyword_case`, `editor.show_problem`, `console.toggle_resolve_mode`, `editor.reformat_file`, `console.explain`, `console.explain_analyze` | palette only (the resolve mode also from its status segment) | | | |

**⇧⌥F per layout (what the chord types; `yield_on` when a layout needs that character):** US types `Ï`. Turkish Q, Turkish F, German, French and Polish Pro come **from Task 1b's Option-level `MAC_LAYOUTS` tables and are never guessed here**. Task 1b fills this table before the PO's review. A layout listed under `yield_on` gets ⌥⌘L from its overlay.

---

## Binding decisions (once approved)

- **D-M5-T2-1.** The completion popup's side is chosen once at open: below unless that crosses the status bar. The hover card's: above unless that crosses the code area's top. Neither covers the title bar, console toolbar, find bar or status bar.
- **D-M5-T2-2.** Enter's meaning is always printed in the popup footer ("↵ insert" or "↵ new line").
- **D-M5-T2-3.** The tolerant tier sits under its own caption, "Similar spellings", and never interleaves with exact matches.
- **D-M5-T2-4.** The gutter is 72 px (three digits) with an always-reserved 14 px diagnostics column between the mark column and the numbers.
- **D-M5-T2-5.** Execution errors keep the M3c failed mark; the diagnostics column doesn't repeat it. Edited since it ran → `text-3` wavy, "Edited since it ran".
- **D-M5-T2-6.** `Unknown` never draws a squiggle or a gutter or scrollbar mark. Only the hover card and the catalog segment speak about it.
- **D-M5-T2-7.** The Problems tab sits right after Output, with an outlined count; the list is one Tab stop and the focused row's Apply fix is the next.
- **D-M5-T2-8.** Problems groups show 5 rows, then "n more". The document caps at 1,000 with a closing line.
- **D-M5-T2-9.** "Reduced mode" becomes a button with an explanation popover; "Reduced analysis" covers the 50,000-statement case.
- **D-M5-T2-10.** Replace is a second row under the find row; Replace all is one undo group and says which key undoes it.
- **D-M5-T2-11.** Continuation rows of soft wrap have no number, keep the indent and have no glyph.
- **D-M5-T2-12.** Formatting shows a live preview; Lint shows the 20 rules with severity and fix kind; project-file rows are read-only here.
- **D-M5-T2-13.** Format feedback is a toast. It auto-closes only when nothing was skipped; "Already formatted" goes to the status message.
- **D-M5-T2-14.** Explain ANALYZE is disabled for anything that is not a read, with the reason in the menu.
- **D-M5-T2-15.** Hover-card signatures wrap with a hanging indent; never truncated.

---

## Open questions (each with the recommended default, in force until answered)

- **Q1. Diagnostic hues vs DESIGN.md "errors are ink".**
  - The conflict: M3c and M4b drew every error and refusal as ink. GC "Design rules" (and Task 8's `no_red_except_errors`) asks for red, amber and blue squiggles.
  - **Default:** follow the plan for squiggles, gutter glyphs, scrollbar marks, Problems glyphs, the Tool toggles and the hover card's severity glyph only. Shape always duplicates the severity.
  - Output-log errors, refusals and verification failures stay ink.
  - Task 44 adds the exception "a diagnostic's severity" to The Hue Is Meaning Rule in DESIGN.md.
- **Q2. Two actions in one hover card.**
  - The conflict: Task 8 builds "one action button"; Task 41 adds Reveal in explorer.
  - **Default:** at most one button per part. The diagnostic part gets Apply fix, the symbol part gets Reveal, so a card holds at most two. The Tab cycle visits them in order.
- **Q3. Problems tab position.** **Default:** right after Output, before the result tabs.
- **Q4. Problems group cap.** **Default:** 5 rows, then "n more".
- **Q5. Applying a fix from the Problems list by keyboard.** **Default:** the list is one Tab stop and the focused row's Apply fix is the next. There is no new chord (Alt+Enter intentions stay v1.x). ⇧F10 offers it in the row menu too.
- **Q6. Explain ▾ and Format in the editor toolbar.**
  - DESIGN.md's Editor toolbar already names "Run (primary), Explain, Format (ghost)"; the shipped toolbar has only Run, and the plan gives Explain "palette only unless the PO asks".
  - **Default:** add both as Ghost buttons. Format shows its chord. Both go into ⋯ first under the Overflow Rule.
- **Q7. Completion in reduced mode.**
  - The conflict: R-M5-16 computes names for the caret statement, while Task 38's test `reduced_mode_offers_keywords_only` says keywords only.
  - **Default:** R-M5-16. The footer says "names for this statement only", and Task 38's test is renamed and inverted.
- **Q8. Which tier reduces what.**
  - The plan says "tier 2 (≥ 4 MB)" (R-M5-16), "tier ≥ 1" (Task 12b) and "tier ≥ 2" (Task 38). The shipped tiers are T0 (≤ 4 MB, no line over 64 KB), T1 "Reduced mode" and T2 the read-only preview over 20 MB.
  - **Default:** semantic reduction **and** wrap-off both start at the shipped T1 (`Tier::Reduced`). The 50,000-statement rule reduces analysis without entering T1.
- **Q9. Hint style.** **Default:** three `text-2` dots at the range start; no gutter glyph and no scrollbar mark.
- **Q10. Missing semicolon fix.** **Default:** no fix in M5. Inserting `;` changes the statement split that Run reads, which is security-relevant.
- **Q11. Hover delay.** **Default:** 500 ms (R-M5-14), with a 300 ms grace to move the pointer into the card.
- **Q12. Signature paging.** **Default:** none in v1. Up to 5 signatures, and "Shows 5 of 9 signatures".
- **Q13. Turkish terms (PO review).** **Default:**
  - resolve modes "Deneme" / "Betik";
  - the Lint page "Denetim";
  - "ifade" for statement (the term in use);
  - soft wrap "Satır kaydırma" (segment "Kaydırma: Açık/Kapalı");
  - "Benzer yazımlar" for the tolerant tier.
- **Q14. The Wrap segment always shown.** **Default:** yes, as "Wrap: On/Off". It is the second segment to drop on a narrow bar, after the engine version.
- **Q15. The popup at narrow widths.** **Default:** the detail pane drops when the editor tile is narrower than 560 px.
- **Q16. Kind icons.** **Default:** the explorer's `kind_icon` set. New: `case-upper` for keywords, `tag` for aliases, `link` for JOIN items. These are three new Lucide icons for Task 1b's icon set, with `wrap-text`, `replace`, `replace-all`, `wrench`, `lightbulb`, `zap-off`, `circle-dashed`, `file-cog`, `text-quote` and `chevron-up`.
- **Q17. "Weak warning".** **Default:** `alg/13`'s "Weak warning" (`suspicious.implicit-cross-join`) maps to Info, drawn as dotted blue.
- **Q18. The plan's time share.** **Default:** a neutral bar, never a hue (the hottest node is not red).
- **Q19. Which "Formatting" options are visible.** **Default:** the 11 rows shown; the other 19 behind a disclosure.

---

## What the mocks show to be awkward in the plan

- **A1.** The **hue rule** in GC "Design rules" contradicts DESIGN.md's M3c/M4b "errors are ink" (Q1). Task 44 must change DESIGN.md first, or the design review will reject red squiggles on a production console, drawn under the red hairline, as a second production signal.
- **A2.** The **tier numbering is inconsistent** (R-M5-16 "tier 2 ≥ 4 MB", Task 12b "tier ≥ 1", Task 38 "tier ≥ 2"). R-M5-16 and Task 38 also **disagree on reduced completion** (Q7, Q8).
- **A3.** Task 8's **"one action button"** vs Task 41's **Reveal in explorer** in the same card (Q2).
- **A4.** **The 322 px editor tile is small for overlays** at 1440 × 900: it shows 14 code rows.
  - A 12-row popup (308 px) or a function card with 5 signatures (~290 px) almost never fits on its chosen side inside the tile.
  - They lie over the results tile, which the GC trust list allows, but the result tab strip carries staging stamps and isn't in that list.
  - Recommend: name "the result tab strip" in the trust list, or cap overlays at the editor tile's bottom plus the results header.
  - Also cap the hover card's height at the code area's height minus 2 rows, with its body scrolling (Task 8).
- **A5.** **The gutter grows by 14 px** (58 → 72), so every M3c, M4 and M4b shot with an editor moves. Task 44 needs a supersede list, or the column only appears in SQL editors with analysis. It always does today.
- **A6.** **The missing-semicolon hint and the Run band disagree by design.** The hint says "two statements" (editor mode, Task 46) while Run still treats the text as one (execution mode never refines). The mock's card already adds "Run still sends it as one statement." (`hv-diag-run-as-one`); Task 39 should keep it.
- **A7.** **"Explain plan … opened from a Results tab"** (surface 9) has no entry point in the plan beyond "palette only". The mock opens it from the editor toolbar and shows it as a Plan result tab (Q6).
- **A8.** **F8 with focus in the Problems list** is not specified. The mock keeps focus where it is and moves both the caret and the list's focused row.
- **A9.** **The ⇧⌥F per-layout table** can't be filled until Task 1b's Option-level data lands; the PO sees it then.
- **A10.** **"Problems" count when the console is empty.** R-M5-23 asks for "a count badge". The mock hides the chip at 0 and keeps the tab, because a "0" chip reads as noise next to Output.

---

## Tokens used (all existing; no new token)

`ground`, `panel`, `head`, `gutter`, `raised`, `hover`, `seam`, `seam-strong`, `seam-soft`, `text`, `text-2`, `text-3`, `text-disabled`, `blue`, `blue-tint`, `blue-tint-strong`, `red`, `amber`, `green`, the syntax tokens, the popover shadow (dark/light), the kbd anatomy, radii 3/4/6, the type ramp (11, 11.5, 12, 12.5, 13, 13.5).

## Verification

- Every scenario of the nine surfaces (74 scenarios) was rendered with headless Chrome in EN and TR, in the dark theme (148 renders). Scripted checks found 0 script errors, 0 leaked Fluent ids and 0 unfilled `{placeholders}` in the window. The light theme was checked by spot renders.
- Spot renders at 1440 × 900 and 960 × 600, dark and light, checked the self-check list:
  - Raised Ink;
  - the one filled badge;
  - Hue Is Meaning (with Q1's exception);
  - the 11 px floor;
  - the popover shadow only on floating surfaces;
  - no overlay over the title bar, console toolbar, find bar or status bar.
- Fixed during the pass:
  - a hover card that crossed the console toolbar (it now flips below at open);
  - gutter glyphs one row low;
  - a duplicated stale glyph;
  - Problems rows whose message lost to the rule id at 960 px (the rule id now gives way first);
  - a pointer-opened menu that highlighted its first item.

## Fluent ids (generated from the mock's `i18n` block; EN · TR)

- `#x` marks a selector variant (`[x]` in Fluent). `#one` is the EN plural variant; real Fluent uses plural selectors wherever a count appears.
- Where each id goes:
  - `lint-*` ids go to `hacivat-core.ftl`, because sql-lint emits codes.
  - `rule-*` are the Settings rule names, in `hacivat-ui.ftl`.
  - Everything else goes to `hacivat-ui.ftl`, in the block `## m5-tNN-<slug>` of the task that ships it.
- Every TR string is for PO review (R-M5-22).

| Id | EN | TR |
|---|---|---|
| `hv-compl-loading` | Loading suggestions… | Öneriler yükleniyor… |
| `hv-compl-none` | No suggestions | Öneri yok |
| `hv-compl-count` | { $n } suggestions | { $n } öneri |
| `hv-compl-count#one` | 1 suggestion | (EN plural variant; TR uses the base form) |
| `hv-compl-key-insert` | insert | ekle |
| `hv-compl-key-replace` | replace word | sözcüğü değiştir |
| `hv-compl-key-close` | close | kapat |
| `hv-compl-key-choose` | choose | seç |
| `hv-compl-key-newline` | new line | yeni satır |
| `hv-compl-tier-tolerant` | Similar spellings | Benzer yazımlar |
| `hv-compl-reduced` | Reduced mode: names for this statement only | Kısıtlı mod: yalnızca bu ifadenin adları |
| `hv-compl-announce` | { $n } suggestions, { $item } selected | { $n } öneri, { $item } seçili |
| `hv-compl-announce-none` | { $n } suggestions, none selected | { $n } öneri, hiçbiri seçili değil |
| `hv-compl-kind#table` | table | tablo |
| `hv-compl-kind#view` | view | görünüm |
| `hv-compl-kind#column` | column | sütun |
| `hv-compl-kind#schema` | schema | şema |
| `hv-compl-kind#function` | function | fonksiyon |
| `hv-compl-kind#aggregate` | aggregate | toplama |
| `hv-compl-kind#keyword` | keyword | anahtar sözcük |
| `hv-compl-kind#alias` | alias | takma ad |
| `hv-compl-kind#cte` | CTE | CTE |
| `hv-compl-kind#join` | JOIN | JOIN |
| `hv-compl-kind#temp` | temp table | geçici tablo |
| `hv-compl-kind` | name | ad |
| `hv-compl-col-of` | column of { $table } | { $table } sütunu |
| `hv-compl-det-type` | Type | Tür |
| `hv-compl-det-null` | NULL | NULL |
| `hv-compl-det-notnull` | not allowed | olamaz |
| `hv-compl-det-nullable` | allowed | olabilir |
| `hv-compl-det-default` | Default | Varsayılan |
| `hv-compl-det-rows` | Rows | Satır |
| `hv-compl-rows` | ~{ $n } rows | ~{ $n } satır |
| `hv-compl-det-schema` | Schema | Şema |
| `hv-compl-det-inserts` | Inserts | Eklenen |
| `hv-compl-det-why-fk` | From the foreign key { $name }. | { $name } yabancı anahtarından. |
| `hv-compl-det-alias` | Adds the alias { $alias }; later columns use it. | { $alias } takma adını ekler; sonraki sütunlar bunu kullanır. |
| `hv-compl-det-quoted#reserved` | Inserted in quotes: { $name } is a reserved word in PostgreSQL. | Tırnak içinde eklenir: { $name }, PostgreSQL'de ayrılmış bir sözcük. |
| `hv-compl-det-quoted#capitals` | Inserted in quotes: the name has capital letters. | Tırnak içinde eklenir: adda büyük harf var. |
| `hv-compl-det-quoted` | Inserted in quotes. | Tırnak içinde eklenir. |
| `hv-compl-det-tolerant` | Matched without Turkish letters: { $typed } → { $name } | Türkçe harfler yok sayılarak eşleşti: { $typed } → { $name } |
| `hv-compl-det-pk` | Primary key | Birincil anahtar |
| `hv-lang-src-live` | from the live schema · { $age } | canlı şemadan · { $age } |
| `hv-lang-src-file` | from the DDL above in this file (line { $line }) | bu dosyada yukarıdaki DDL'den (satır { $line }) |
| `hv-lang-src-session` | from this session (created by a statement you ran) | bu oturumdan (çalıştırdığınız bir ifade oluşturdu) |
| `hv-lang-src-builtin` | built-in catalog ({ $engine } { $ver }) | yerleşik katalog ({ $engine } { $ver }) |
| `hv-lang-src-stmt` | from this statement | bu ifadeden |
| `hv-lang-src-parser` | from PostgreSQL's own parser | PostgreSQL'in kendi ayrıştırıcısından |
| `hv-lang-src-run` | from the server, when it ran · { $time } | sunucudan, çalıştığında · { $time } |
| `hv-lang-age-min` | read { $n } min ago | { $n } dk önce okundu |
| `hv-hover-kind#table` | table | tablo |
| `hv-hover-kind#column` | column | sütun |
| `hv-hover-kind#function` | function | fonksiyon |
| `hv-hover-kind#cte` | CTE | CTE |
| `hv-hover-kind#alias` | alias | takma ad |
| `hv-hover-kind#temp` | temporary table | geçici tablo |
| `hv-hover-kind#unknown` | not loaded | yüklenmedi |
| `hv-hover-schema` | Schema | Şema |
| `hv-hover-columns` | Columns | Sütunlar |
| `hv-hover-columns-n` | { $list } … ({ $n }) | { $list } … ({ $n }) |
| `hv-hover-pk` | Primary key | Birincil anahtar |
| `hv-hover-rows` | Rows | Satır |
| `hv-hover-table` | Table | Tablo |
| `hv-hover-type` | Type | Tür |
| `hv-hover-null` | NULL | NULL |
| `hv-hover-default` | Default | Varsayılan |
| `hv-hover-collation` | Collation | Harmanlama |
| `hv-hover-alias-of` | Alias of { $name } | { $name } için takma ad |
| `hv-hover-cte-def` | Defined by WITH on line { $line } | { $line }. satırdaki WITH ile tanımlı |
| `hv-hover-sigs` | Shows { $shown } of { $n } signatures | { $n } imzanın { $shown } tanesi gösteriliyor |
| `hv-hover-returns` | Returns | Döndürür |
| `hv-hover-fix` | Fix: { $what } | Düzeltme: { $what } |
| `hv-hover-apply` | Apply fix | Düzeltmeyi uygula |
| `hv-hover-reveal` | Reveal in explorer | Gezginde göster |
| `hv-hover-focus-hint` | { $key } again moves into this card | Yine { $key } bu karta geçer |
| `hv-hover-back-hint` | { $esc } back to the editor | { $esc } düzenleyiciye döner |
| `hv-hover-unknown-title` | Not checked yet | Henüz denetlenmedi |
| `hv-hover-unknown-body` | The schema { $schema } isn't loaded, so Hacivat can't tell whether { $name } exists. It is loading in the background; nothing is guessed meanwhile. | { $schema } şeması yüklenmediği için { $name } var mı bilinmiyor. Arka planda yükleniyor; bu arada hiçbir şey tahmin edilmez. |
| `hv-hover-missing-body` | No table or view of this name in the search path ({ $path }). | Arama yolunda ({ $path }) bu adda tablo ya da görünüm yok. |
| `hv-hover-server-said` | { $engine }'s message, as it came | { $engine } iletisi, geldiği gibi |
| `hv-diag-syntax` | Syntax error near { $token } | { $token } yakınında söz dizimi hatası |
| `hv-diag-server` | Server error { $sqlstate }: { $message } | Sunucu hatası { $sqlstate }: { $message } |
| `hv-diag-stale` | Edited since it ran: this may no longer apply. | Çalıştıktan sonra düzenlendi; artık geçerli olmayabilir. |
| `hv-diag-missing-semicolon` | Missing semicolon? The parser reads two statements here. | Noktalı virgül mü eksik? Ayrıştırıcı burada iki ifade görüyor. |
| `hv-diag-fold-badge` | { $n } errors inside the fold | Katlanan satırlarda { $n } hata |
| `hv-diag-fold-badge#one` | 1 error inside the fold | (EN plural variant; TR uses the base form) |
| `hv-diag-deferred` | Checked when the caret leaves this statement | İmleç bu ifadeden çıkınca denetlenir |
| `hv-sev#e` | Error | Hata |
| `hv-sev#w` | Warning | Uyarı |
| `hv-sev#i` | Info | Bilgi |
| `hv-sev#h` | Hint | İpucu |
| `hv-sev` | Off | Kapalı |
| `lint-correctness-unknown-relation` | Unknown table { $name } | Bilinmeyen tablo { $name } |
| `lint-correctness-unknown-column` | Unknown column { $name } in { $table } | { $table } içinde bilinmeyen sütun { $name } |
| `lint-correctness-ambiguous-column` | { $name } is a column of both { $a } and { $b } | { $name } hem { $a } hem { $b } tablosunda var |
| `lint-correctness-null-comparison` | Comparing with = NULL is never true | = NULL ile karşılaştırma hiçbir zaman doğru olmaz |
| `lint-destructive-delete-without-where` | DELETE without WHERE removes every row | WHERE olmadan DELETE tüm satırları siler |
| `lint-suspicious-implicit-cross-join` | Comma join with no condition between { $a } and { $b } | { $a } ile { $b } arasında koşulsuz virgüllü birleşim |
| `lint-suspicious-unused-cte` | The CTE { $name } is never used | { $name } CTE'si hiç kullanılmıyor |
| `lint-fix-is-null` | write { $code } | { $code } yaz |
| `lint-fix-qualify` | write { $code } | { $code } yaz |
| `hv-problems-tab` | Problems | Sorunlar |
| `hv-problems-tab-tip` | Errors { $e } · warnings { $w } · info { $i } | Hata { $e } · uyarı { $w } · bilgi { $i } |
| `hv-problems-show#e` | Show errors | Hataları göster |
| `hv-problems-show#w` | Show warnings | Uyarıları göster |
| `hv-problems-show#i` | Show info and hints | Bilgileri ve ipuçlarını göster |
| `hv-problems-stmt` | Statement { $n } | { $n }. ifade |
| `hv-problems-line` | line { $line } | satır { $line } |
| `hv-problems-more` | { $n } more in this statement | Bu ifadede { $n } sorun daha |
| `hv-problems-more-show` | Show them | Göster |
| `hv-problems-cap` | Shows the first { $max } of { $n } problems. Fix some to see the rest. | { $n } sorunun ilk { $max } tanesi gösteriliyor. Kalanları görmek için bazılarını düzeltin. |
| `hv-problems-empty-title` | No problems | Sorun yok |
| `hv-problems-empty-body` | Errors and warnings in this console show here as you type. | Bu konsoldaki hatalar ve uyarılar siz yazdıkça burada görünür. |
| `hv-problems-filtered-empty` | No problems match the filter | Filtreye uyan sorun yok |
| `hv-problems-show-all` | Show all | Tümünü göster |
| `hv-problems-go` | Go to problem | Soruna git |
| `hv-problems-summary` | { $n } problems in { $s } statements | { $s } ifadede { $n } sorun |
| `hv-diag-run-as-one` | Run still sends it as one statement. | Çalıştır bunu yine tek ifade olarak gönderir. |
| `hv-problems-list` | Problems | Sorunlar |
| `hv-lang-mode#playground` | Playground | Deneme |
| `hv-lang-mode#script` | Script | Betik |
| `hv-lang-mode-tip#playground` | Playground: each statement is checked on its own, against the live schema. Click to switch to Script. | Deneme: her ifade canlı şemaya göre tek başına denetlenir. Betik'e geçmek için tıklayın. |
| `hv-lang-mode-tip#script` | Script: each statement sees the tables created and changed above it in this file. Click to switch to Playground. | Betik: her ifade, bu dosyada üstünde oluşturulan ve değiştirilen tabloları görür. Deneme'ye geçmek için tıklayın. |
| `hv-lang-reduced-many` | Reduced analysis | Kısıtlı analiz |
| `hv-lang-reduced-title` | Fewer language features | Daha az dil özelliği |
| `hv-lang-reduced-why#size` | This document is larger than { $size }. | Bu belge { $size } boyutundan büyük. |
| `hv-lang-reduced-why#many` | This document has more than { $n } statements. | Bu belgede { $n } ifadeden fazlası var. |
| `hv-lang-reduced-what` | Completion, hover and lint work on the statement at the caret and the lines in view. Soft wrap is off. Run, find and highlighting work as usual. | Tamamlama, bilgi kartı ve denetim imlecin bulunduğu ifadede ve görünen satırlarda çalışır. Satır kaydırma kapalıdır. Çalıştırma, bulma ve renklendirme her zamanki gibi çalışır. |
| `hv-lang-cat-loading` | Loading { $schema }… | { $schema } yükleniyor… |
| `hv-lang-cat-loading-tip` | Completion offers names from { $schema } once it loads. Until then it guesses nothing. | Tamamlama, { $schema } yüklenince oradaki adları önerir. O zamana kadar tahmin yürütmez. |
| `hv-lang-cat-failed` | { $schema } not loaded | { $schema } yüklenmedi |
| `hv-lang-cat-failed-tip` | Loading { $schema } failed: { $reason }. Click to try again. | { $schema } yüklenemedi: { $reason }. Yeniden denemek için tıklayın. |
| `hv-wrap-seg#on` | Wrap: On | Kaydırma: Açık |
| `hv-wrap-seg#off` | Wrap: Off | Kaydırma: Kapalı |
| `hv-wrap-tip` | Soft wrap · { $key } | Satır kaydırma · { $key } |
| `hv-wrap-disabled` | Soft wrap is off in reduced mode. | Kısıtlı modda satır kaydırma kapalıdır. |
| `hv-replace-placeholder` | Replace | Değiştir |
| `hv-replace-placeholder-re` | Replace ($1 for a group) | Değiştir (grup için $1) |
| `hv-replace-one` | Replace | Değiştir |
| `hv-replace-all` | Replace all | Tümünü değiştir |
| `hv-replace-preserve-case` | Preserve case | Harf büyüklüğünü koru |
| `hv-replace-toggle` | Show replace | Değiştirmeyi göster |
| `hv-replace-done` | Replaced { $n } · { $key } undoes all | { $n } yer değişti · { $key } hepsini geri alır |
| `hv-replace-ro` | This editor is read-only, so nothing can be replaced here. | Bu düzenleyici salt okunur; burada değiştirme yapılamaz. |
| `hv-menu-view` | View | Görünüm |
| `hv-menu-soft-wrap` | Soft wrap | Satır kaydırma |
| `hv-menu-show-problems` | Problems | Sorunlar |
| `hv-menu-folding` | Fold all | Tümünü katla |
| `hv-cmd-editor-complete` | Show suggestions | Önerileri göster |
| `hv-cmd-editor-reformat` | Reformat SQL | SQL'i biçimlendir |
| `hv-cmd-editor-reformat-file` | Reformat the whole file | Dosyanın tamamını biçimlendir |
| `hv-cmd-editor-keyword-case#upper` | Keyword case: UPPER | Anahtar sözcükler: BÜYÜK |
| `hv-cmd-editor-keyword-case#lower` | Keyword case: lower | Anahtar sözcükler: küçük |
| `hv-cmd-editor-next-problem` | Next problem | Sonraki sorun |
| `hv-cmd-editor-prev-problem` | Previous problem | Önceki sorun |
| `hv-cmd-editor-show-info` | Show info | Bilgiyi göster |
| `hv-cmd-editor-show-problem` | Show problem | Sorunu göster |
| `hv-cmd-editor-replace` | Replace | Değiştir |
| `hv-cmd-editor-replace-all` | Replace all | Tümünü değiştir |
| `hv-cmd-editor-toggle-soft-wrap` | Toggle soft wrap | Satır kaydırmayı aç/kapat |
| `hv-cmd-console-show-problems` | Show problems | Sorunları göster |
| `hv-cmd-console-toggle-resolve-mode` | Switch between Playground and Script | Deneme ile Betik arasında geç |
| `hv-cmd-console-explain` | Explain plan | Yürütme planını göster |
| `hv-cmd-console-explain-analyze` | Explain analyze | Çalıştırarak planı göster (ANALYZE) |
| `hv-console-format` | Format | Biçimlendir |
| `hv-console-explain` | Explain | Plan |
| `hv-fmt-done` | Formatted { $n } statements | { $n } ifade biçimlendirildi |
| `hv-fmt-done#one` | Formatted 1 statement | (EN plural variant; TR uses the base form) |
| `hv-fmt-skipped` | { $n } skipped: statement { $s } has a syntax error | { $n } ifade atlandı: { $s }. ifadede söz dizimi hatası var |
| `hv-fmt-skipped#one` | 1 skipped: statement { $s } has a syntax error | (EN plural variant; TR uses the base form) |
| `hv-fmt-verify-title` | Statement { $s } left as it was | { $s }. ifade olduğu gibi bırakıldı |
| `hv-fmt-verify-body` | Formatting would have changed what it does, so nothing in it changed. The other statements are formatted. | Biçimlendirme ifadenin yaptığı işi değiştirecekti; bu yüzden içinde hiçbir şey değişmedi. Diğer ifadeler biçimlendirildi. |
| `hv-fmt-kwcase` | Keyword case changed in { $n } statements | { $n } ifadede anahtar sözcüklerin yazımı değişti |
| `hv-fmt-kwcase#one` | Keyword case changed in 1 statement | (EN plural variant; TR uses the base form) |
| `hv-fmt-kwcase-note` | SQLite has no formatter yet; only keyword case changes. | SQLite için henüz biçimlendirici yok; yalnızca anahtar sözcüklerin yazımı değişir. |
| `hv-fmt-undo` | { $key } undoes it | { $key } geri alır |
| `hv-fmt-show` | Show | Göster |
| `hv-fmt-nothing` | Already formatted | Zaten biçimli |
| `hv-settings-nav-completion` | Completion | Tamamlama |
| `hv-settings-nav-formatting` | Formatting | Biçimlendirme |
| `hv-settings-nav-lint` | Lint | Denetim |
| `hv-settings-section-completion` | Completion | Tamamlama |
| `hv-settings-section-formatting` | Formatting | Biçimlendirme |
| `hv-settings-section-lint` | Lint | Denetim |
| `hv-settings-compl-auto` | Open after FROM and JOIN | FROM ve JOIN'den sonra aç |
| `hv-settings-compl-auto-note` | Suggestions open by themselves after FROM, JOIN, INTO, UPDATE and TABLE. { $keys } always opens them. | Öneriler FROM, JOIN, INTO, UPDATE ve TABLE'dan sonra kendiliğinden açılır. { $keys } her zaman açar. |
| `hv-settings-compl-alias` | Add an alias to tables | Tablolara takma ad ekle |
| `hv-settings-compl-alias-note` | customers becomes customers c; later columns use c. | customers, customers c olur; sonraki sütunlar c'yi kullanır. |
| `hv-settings-compl-qual-schema` | Write the schema before a table | Tablonun önüne şemayı yaz |
| `hv-settings-compl-qual-table` | Write the table before a column | Sütunun önüne tabloyu yaz |
| `hv-settings-compl-qual#always` | Always | Her zaman |
| `hv-settings-compl-qual#collisions` | When names clash | Adlar çakışınca |
| `hv-settings-compl-qual#never` | Never | Hiçbir zaman |
| `hv-settings-compl-kwcase` | Keyword case | Anahtar sözcük yazımı |
| `hv-settings-compl-kwcase#upper` | UPPER | BÜYÜK |
| `hv-settings-compl-kwcase#lower` | lower | küçük |
| `hv-settings-compl-kwcase#typed` | As typed | Yazıldığı gibi |
| `hv-settings-compl-join-order` | JOIN condition order | JOIN koşulunun sırası |
| `hv-settings-compl-join-order-note` | Which table comes first in the ON condition Hacivat writes. | Hacivat'ın yazdığı ON koşulunda hangi tablonun önce geleceği. |
| `hv-settings-compl-heur` | Guess joins from names | Birleşimleri adlardan tahmin et |
| `hv-settings-compl-heur-note` | English plurals only (customer_id → customers). Real foreign keys always work. For Turkish names add a rule to the connection's settings file. | Yalnızca İngilizce çoğullar (customer_id → customers). Gerçek yabancı anahtarlar her zaman çalışır. Türkçe adlar için bağlantının ayar dosyasına bir kural ekleyin. |
| `hv-settings-compl-usage` | Rank what I pick higher | Seçtiklerimi üste al |
| `hv-settings-compl-usage-note` | Kept on this computer only, names only, fading over two weeks. Nothing is recorded while history is off or in a private console. | Yalnızca bu bilgisayarda, yalnızca adlar tutulur ve iki haftada silikleşir. Geçmiş kapalıyken ya da gizli konsolda hiçbir şey kaydedilmez. |
| `hv-settings-compl-clear` | Clear completion history | Tamamlama geçmişini temizle |
| `hv-settings-fmt-preset` | Preset | Hazır ayar |
| `hv-settings-fmt-preset#default` | Default | Varsayılan |
| `hv-settings-fmt-preset#compact` | Compact | Sıkı |
| `hv-settings-fmt-preset#aligned` | Aligned | Hizalı |
| `hv-settings-fmt-custom` | Custom | Özel |
| `hv-settings-fmt-kwcase` | Keywords | Anahtar sözcükler |
| `hv-settings-fmt-kwcase#preserve` | As written | Yazıldığı gibi |
| `hv-settings-fmt-names` | Table and column names | Tablo ve sütun adları |
| `hv-settings-fmt-names-value` | Kept as written (the only choice in this version) | Yazıldığı gibi korunur (bu sürümde tek seçenek) |
| `hv-settings-fmt-indent` | Indent | Girinti |
| `hv-settings-fmt-indent-tab` | Tab | Sekme |
| `hv-settings-fmt-width` | Line width | Satır genişliği |
| `hv-settings-fmt-commas` | Commas | Virgüller |
| `hv-settings-fmt-commas#end` | End of line | Satır sonunda |
| `hv-settings-fmt-commas#start` | Start of line | Satır başında |
| `hv-settings-fmt-andor` | AND and OR | AND ve OR |
| `hv-settings-fmt-andor#start` | Start of line | Satır başında |
| `hv-settings-fmt-andor#end` | End of line | Satır sonunda |
| `hv-settings-fmt-blank` | Blank lines between statements | İfadeler arasında boş satır |
| `hv-settings-fmt-values` | Line up VALUES rows | VALUES satırlarını hizala |
| `hv-settings-fmt-values-note` | Up to 1,000 rows; longer lists are left in one column. | En çok 1.000 satıra kadar; daha uzun listeler tek sütunda kalır. |
| `hv-settings-fmt-aliases` | Line up aliases | Takma adları hizala |
| `hv-settings-fmt-coldefs` | Line up column definitions | Sütun tanımlarını hizala |
| `hv-settings-fmt-on-save` | Format on save | Kaydederken biçimlendir |
| `hv-settings-fmt-more` | { $n } more options | { $n } seçenek daha |
| `hv-settings-fmt-preview` | Preview | Önizleme |
| `hv-settings-fmt-preview-note` | A fixed sample, formatted with the options on this page. | Sabit bir örnek, bu sayfadaki seçeneklerle biçimlendirilir. |
| `hv-settings-lint-rule` | Rule | Kural |
| `hv-settings-lint-sev` | Severity | Önem |
| `hv-settings-lint-fix` | Fix | Düzeltme |
| `hv-settings-lint-fix-safe` | Safe fix | Güvenli düzeltme |
| `hv-settings-lint-fix-unsafe` | Fix, not one-click | Düzeltme var, tek tıkla değil |
| `hv-settings-lint-group#correctness` | Correctness | Doğruluk |
| `hv-settings-lint-group#destructive` | Destructive | Yıkıcı |
| `hv-settings-lint-group#suspicious` | Suspicious | Şüpheli |
| `hv-settings-lint-group#style` | Style | Biçem |
| `hv-settings-lint-project` | { $file } sets { $n } rules for scripts in { $library }. Hacivat only reads that file; it never writes it. | { $file }, { $library } içindeki betikler için { $n } kural belirliyor. Hacivat bu dosyayı yalnızca okur, hiç yazmaz. |
| `hv-settings-lint-set-in` | Set in { $file } | { $file } içinde ayarlı |
| `hv-settings-lint-suppress-note` | A comment -- hacivat-lint: off rule-id turns a rule off for one statement. | -- hacivat-lint: off kural-kimliği yorumu bir kuralı tek bir ifade için kapatır. |
| `rule-correctness.unknown-relation` | Unknown table or view | Bilinmeyen tablo ya da görünüm |
| `rule-correctness.unknown-column` | Unknown column | Bilinmeyen sütun |
| `rule-correctness.ambiguous-column` | Ambiguous column | Belirsiz sütun |
| `rule-correctness.null-comparison` | Comparison with = NULL | = NULL ile karşılaştırma |
| `rule-correctness.insert-values-count` | VALUES count differs from the columns | VALUES sayısı sütunlarla uyuşmuyor |
| `rule-correctness.null-into-not-null` | NULL into a NOT NULL column | NOT NULL sütuna NULL |
| `rule-correctness.insert-into-generated` | Value into a generated column | Üretilen sütuna değer |
| `rule-correctness.missing-group-by` | Column missing from GROUP BY | GROUP BY'da eksik sütun |
| `rule-correctness.derived-table-alias` | Subquery in FROM without an alias | FROM'daki alt sorguda takma ad yok |
| `rule-correctness.set-op-column-count` | UNION branches differ in columns | UNION kollarının sütun sayısı farklı |
| `rule-correctness.alias-in-where` | Column alias used in WHERE | WHERE içinde sütun takma adı |
| `rule-correctness.identifier-too-long` | Name longer than 63 bytes | 63 bayttan uzun ad |
| `rule-destructive.delete-without-where` | DELETE without WHERE | WHERE olmadan DELETE |
| `rule-destructive.update-without-where` | UPDATE without WHERE | WHERE olmadan UPDATE |
| `rule-destructive.always-true-where` | WHERE that is always true | Her zaman doğru olan WHERE |
| `rule-destructive.join-without-on` | JOIN without ON | ON olmadan JOIN |
| `rule-suspicious.read-only-side-effect` | A write on a read-only connection | Salt okunur bağlantıda yazma |
| `rule-suspicious.unused-cte` | Unused CTE | Kullanılmayan CTE |
| `rule-suspicious.implicit-cross-join` | Comma join without a condition | Koşulsuz virgüllü birleşim |
| `rule-style.identifier-needs-quoting` | Name that needs quotes | Tırnak gerektiren ad |
| `hv-plan-tab` | Plan | Plan |
| `hv-plan-view#tree` | Tree | Ağaç |
| `hv-plan-view#table` | Table | Tablo |
| `hv-plan-view#raw` | Raw text | Ham metin |
| `hv-plan-col-op` | Operation | İşlem |
| `hv-plan-col-obj` | Object | Nesne |
| `hv-plan-col-rows` | Est. rows | Tahmini satır |
| `hv-plan-col-cost` | Cost | Maliyet |
| `hv-plan-col-actual` | Rows | Satır |
| `hv-plan-col-time` | Time | Süre |
| `hv-plan-col-loops` | Loops | Döngü |
| `hv-plan-estimated` | Estimated plan · the statement did not run | Tahmini plan · ifade çalışmadı |
| `hv-plan-analyzed` | Ran with ANALYZE in a read-only transaction, then rolled back · { $ms } | ANALYZE ile salt okunur bir transaction'da çalıştı, sonra rollback yapıldı · { $ms } |
| `hv-plan-raw-note` | Hacivat couldn't read this plan's format, so it shows the server's text as it came. | Hacivat bu planın biçimini okuyamadı; sunucunun metnini geldiği gibi gösteriyor. |
| `hv-plan-analyze-off` | Only for statements that only read: ANALYZE runs the statement. | Yalnızca okuyan ifadeler için: ANALYZE ifadeyi çalıştırır. |
| `hv-plan-rows` | { $n } rows | { $n } satır |
| `hv-plan-share` | Share of the time | Sürenin payı |
| `lint-correctness-null-into-not-null` | NULL into the NOT NULL column { $col } | NOT NULL olan { $col } sütununa NULL |

That makes 281 ids and variants. The mock also reuses these shipped ids and never redefines them: `hv-titlebar-palette`, `hv-results-output`, `hv-results-tabs`, `hv-console-run`, `hv-editor-lncol`, `hv-editor-reduced`, `hv-console-size-mb`, `hv-find-*`, `hv-cmd-editor-find-close`, `hv-settings-*` (title, search, on/off, no-results, nav), `hv-tx-chip-auto` and `hv-conn-env-*`.
