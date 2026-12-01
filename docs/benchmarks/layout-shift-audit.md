# Layout shift audit (m4b-demofix-7, PO demo F23, rulings R-DF-8 and R-DF-8a)

PO finding F23 (2026-11-30): in Query history, ↑/↓ change the preview's length. That changes the
dialog's height, and because the dialog is vertically centred, the list the eye is following
jumps up and down. Ruling **R-DF-8 (focus-anchored resizing)**: when keyboard navigation or
typing changes a surface's size while the focus stays in one place, the surface grows and
shrinks away from the focus and never moves it. Ruling **R-DF-8a** (controller, fix round 1):
a pointer press inside the card settles a dialog too. The rule text is in DESIGN.md ("The Still
Focus Rule"), and the mechanism is in ADR 0001 (addendum m4b-demofix-7).

Fix round 1 corrected this audit: the first version called the test strip and the escalation
dialog "not affected" and the toast stack's fix "new toasts wait", which delayed urgent toasts.
The rows below say what each surface does now.

## The shared mechanism

- **Modal layers.** `hacivat_ui::settle::modal_host` is used by `shell::layers::Layers::elements`
  for every modal layer. A dialog is centred until it settles: on the first key inside its
  layer (the workspace root settles the top modal layer before its keymap runs a chord, so a
  dialog's own shortcuts count), or on the first press inside its card (R-DF-8a; a press on the
  scrim does not). From then on its top edge stays where it was drawn: the dialog grows and
  shrinks downward, and the card's `max_h_full` stops it at the bottom of the area. Its scroll
  body then takes over (`scroll_body`, `form_dialog`, `dialog::dialog_scroll`). Those scrolling
  parts follow the focus and show a section just disclosed (`follow::reveal_probe`, used by
  `Disclosure` and the connection error's technical details) by the least scroll; the form
  dialog's test strip is one too, so the footer never goes past the window's bottom. A window
  resize places the dialog again: it is centred for the new size and then held there.
- **Popovers at a point.** `Workspace::open_anchored` (`AnchoredHost`) uses
  `hacivat_ui::settle::AnchorHold`. The place GPUI's `snap_to_window` chose on the first frame
  is kept, with its side. The popover measures no taller than the room under that place, so the
  snapping never lifts it again, and content taller than that room scrolls inside it. A window
  resize places it again.
- **What does not change.** A dialog's first frame is drawn exactly as before. Shots taken
  before any input in a dialog do not move, so no committed baseline changes; the committed
  baselines are the M1 set only.

## Verdicts

The verdicts are **OK** (complies; nothing to change), **fixed** (it moved the focus or the
followed list; changed here), and **n.a.** (nothing changes size under keyboard navigation,
typing or a click, or the surface does not exist yet).

### Modal dialogs

| Surface | Placement / layout | What changes under keys or typing | Verdict |
|---|---|---|---|
| Query history | `history/dialog.rs` (`card`, `scroll_body`) | ↑/↓ swap the preview under the list. Typing changes the list (72–250 px) and the preview. | **fixed**: central top anchoring. The rows are fixed height, and the list scrolls only when the row leaves it. |
| Parameters prompt | `exec_ui/params_prompt.rs` | The flag line and the "Use" button appear under the row being typed in. | OK: they appear below the focus. It has `scroll_body`. |
| Confirm (typed name) | `exec_ui/confirm.rs` | The type-to-confirm hint appears under the field. | OK |
| Escalation | `exec_ui/escalation.rs` | A refused Terminate (pressed with the pointer) added the refusal and the server's text above the buttons, moving the row under the pointer onto Disconnect (Danger). | **fixed**: the press settles the card, and the refusal is drawn under the buttons (`escalation-refused`, a `dialog_scroll` that gives way first at the window's bottom, so the body above the buttons keeps its height). Tests: the buttons do not move, also at 960×600. |
| Commit prompt | `exec_ui/commit_prompt.rs` | It changes only on server replies. | n.a. |
| Vault unlock, secret prompt, password prompt | `connections/vault_dialog.rs`, `secret_prompt.rs`, `password_prompt.rs` | An "attempt n" line appears under the field after a failed submit. | OK |
| Vault create | `connections/vault_dialog.rs` | The rules rows are always present; only their marks change. | OK |
| Keyboard-interactive prompt | `connections/kbd_prompt.rs` | The alert joins the existing meta line. | OK (it has its own scroll body) |
| Production prompt | `connections/prod_prompt.rs` | ↑/↓ in the choices swap the block under them (consequences, a calm line, or nothing). | **fixed**: central top anchoring, and the block is a `dialog_scroll` (`prod-after`), so a card at the window's bottom scrolls instead of overflowing. |
| Connection error dialog | `connections/error_view.rs` | Technical details (Space) and the password field grow the card. | **fixed**: the block is a `dialog_scroll` (`error-body`) that shows the details when they open. |
| Connection dialog: environment hint | `connections/dialog/form.rs` (`env-hint`) | The hint appeared between Environment and Host as the first character of a host was typed, and pushed the Host field down under the caret; a host turning local or remote swapped it for the other hint. | **fixed**: the line keeps one height (the taller of the one-line label and the icon): empty (`env-hint-room`) while Host is empty, then either hint. |
| Connection dialog: save problem | `connections/dialog/{form,mod}.rs` (`problem`, top of the body) | The notice above every field was cleared on the first key, and the fields moved up. | **fixed**: an edit keeps it, dimmed (a past result, the same words, so the same lines); the next Test or Save replaces it. |
| Connection dialog: Advanced, SSH, Schemas sections | `connections/dialog/form.rs` (`Disclosure`) | A section opened under a settled card ran past the window's bottom, under the fold. | **fixed**: an opened `Disclosure` is shown by the least scroll of the body. |
| Connection dialog: test strip | `hacivat-ui/src/dialog.rs` (`form_dialog`'s strip) | A test's steps and a failure with its technical details grow the strip above the footer; at the window's bottom a settled card pushed Test, Cancel and Save out of the window. | **fixed**: the strip scrolls (`form-dialog-strip`, giving way with the body, which keeps at least 120 px), and its technical details are shown when they open. 960×600 shot `conn-test-failed-settled`. |
| Connection dialog: scope tree | `connections/dialog/schemas.rs` (`scope-tree`, 178 px) | ↓ past the fold left the cursor out of view, because there was no reveal. | **fixed**: it has a tracked scroll and reveals the cursor row by the least that shows it (← to the database row too). |
| Dialog scroll bodies (`scroll_body`, `dialog_scroll`) | `exec_ui/confirm.rs`, `hacivat-ui/src/dialog.rs` | A settled card meets the window's bottom more often; Tab to a field below the fold (a parameters prompt with many parameters) left it out of view. | **fixed**: they follow the focus. |
| Attach script | `scripts/attach_dialog.rs` | The problem line, the TOML preview and "shows under" change while typing, all below the fields. | OK (it has a scroll body) |
| `Dialog` users (mass drop, secret, clear history, save, run as script, close, delete, unsaved, settings confirms) | `hacivat-ui/src/dialog.rs` | Nothing changes. | n.a. |
| Host key, plaintext, import, certificate, mapping | `connections/*` | They are static. | n.a. |

### Popovers, menus, palette, lists that float

| Surface | Placement | What changes | Verdict |
|---|---|---|---|
| Popup menus (layer menus, choosers) | `hacivat-ui/src/menu.rs` | The items are fixed while the menu is open. The side is decided from the fixed height, and the row window scrolls by the least amount. | OK |
| Select | `hacivat-ui/src/select.rs` (`attach`) | The options are fixed while it is open. | OK |
| Toolbar "More" | `hacivat-ui/src/toolbar.rs` | The items are fixed. | OK |
| SSH import menu | `connections/dialog/ssh.rs` | The flip is decided from the fixed entry count. | OK |
| Editor context menu | `hacivat-ui-editor/src/commands/menu.rs` | The items are fixed. | OK |
| Editor placeholder | `hacivat-ui-editor/src/view.rs` | It is static and hidden once typing starts. | n.a. |
| Capsule and diagnostics explanations (`open_anchored`) | `connections/capsule.rs`, `scripts/diagnostics.rs` | They are static. They are now held by `AnchorHold`. | OK |
| `open_anchored` host itself | `shell/workspace.rs` (`AnchoredHost`) | `snap_to_window` lifted a popover that grew past the window's bottom. | **fixed**: `AnchorHold` keeps its first place and side; what grows past the room scrolls inside it. |
| Access popover | `connections/access_popover.rs` | It is static. | OK |
| Value viewer | `results/value_viewer.rs` | Pretty/Raw and the value loading change the well's height. Above its cell the popover hangs from its bottom edge, so the header and the toggle that was just pressed moved up. | **fixed**: above the cell, the well keeps its full height. |
| Command palette | `commands/palette.rs`, `hacivat-ui/src/palette.rs` | Its top is fixed. Typing changes the row count, so it grows downward. ↑/↓ move a 12-row window, which scrolls only when the active row leaves it. | OK (test added) |
| Go to script and its chooser | `scripts/goto.rs` | Its top is fixed, with fixed rows. | OK |
| Tooltips | `hacivat-ui/src/popover.rs` (`Tip`) | They follow the pointer only. | n.a. |
| Toast stack | `hacivat-ui/src/toast.rs` (bottom-right, grows upward) | With the focus in a sticky toast, a new toast drawn under it pushed it up, a toast under it that expired dropped it down, and a wider toast above moved it sideways. | **fixed**: while a toast holds the focus, a new toast (an urgent one too, never held: the read-only enforcement-gap alert is "seen now, never queued") shows at once, above it; an urgent toast takes the slot of a notice above the focused one, or shows past the slot count; a toast under it whose time runs out stays until the focus leaves; the toasts keep their right edges; the stack leaves out transient toasts, then notices, when taller than the window's room (never an urgent or the focused toast). Exception (fix round 2, I-A): a toast its host dismisses goes at once, even from under the focused one (truth before stillness: its buttons must never act on a later state; the idle-transaction toast's answers also check the transaction they were raised for). |
| Code completion / suggestion list | — | It does not exist yet. A future list chooses its side once at open (`AnchorHold`, or `attach` with content that keeps its height) and scrolls inside it. | n.a. |

### Inline panels, lists, trees, grids

| Surface | Placement | What changes | Verdict |
|---|---|---|---|
| History list | `history/dialog.rs`, `rows.rs` | The rows and day headers are fixed height. `scroll_to_item` scrolls only when the row leaves the list. | OK |
| Explorer filter hints | `connections/explorer.rs` | They appear under the filter field (the focus is above them). | OK |
| Explorer "Showing cached metadata" line | `connections/explorer.rs`, `explorer/live.rs` | It follows the selected profile and sat above the tree, so ↑/↓ across profiles moved the whole tree. | **fixed**: it is drawn under the tree. |
| Tree scroll anchoring | `hacivat-ui/src/tree/view/anchor.rs` | On a rebuild it anchored the first visible row, so rows that loaded between the top and the cursor pushed the focused row down. | **fixed**: it anchors on the cursor's node row while that row is in view, and falls back to the first visible row when the cursor's row is gone. |
| Grid | `hacivat-ui-grid` | Rows are fixed, and the reveal is minimal. | OK |
| Results find bar | `results/find.rs` | It is a fixed 28 px. Counts change only its width, and the filter note appears below the toolbar. | OK |
| Results Go to row | `results/goto.rs` | Its top is anchored, and its line changes below the field. | OK |
| Disclosure, step trail, give way, tab reveal | `hacivat-ui/src/*` | Content below the toggle, width only, or paint only. | OK |
| Status bar sentences | `hacivat-ui/src/statusbar.rs` | The height is fixed at 24 px. Text changes give way horizontally, away from any focus. | n.a. |
| Console find bar | `console/*` | A fixed 32 px. | n.a. |
| Inline rename | `scripts/file_ops.rs` | Notes appear below the field. | OK |
| Settings search | `settings_ui/mod.rs` | It filters the list below the field. | OK |

## Counts

46 surfaces: **23 OK**, **15 fixed**, **8 n.a.**

## Tests

- `shell::layers::tests`: a settled dialog keeps its top while it grows and shrinks; it stops at
  the bottom of its area; a window resize places it again, and it then holds; a press inside
  the card settles it and one on the scrim does not; a dialog stacked over a settled one leaves
  it where it was; a dialog opened again is placed afresh.
- `history_ui`: ↓/↑ over entries whose previews differ in length never move the card's top, the
  list or any row, at 1280×800 and at the 960×600 minimum (where the card is clamped at the
  bottom). A search that narrows the list moves neither. A window resize re-centres the dialog,
  and then the arrows move nothing again.
- `layout_shift`: the palette (the arrows within the row window and past it, then typing); a
  popover from `open_anchored` near the window's bottom that grows, shrinks and is placed again
  on resize.
- `hacivat-ui` `tree`: the cursor row keeps its place when rows load above it, and the top row
  keeps it when the cursor's row is gone. `status_primitives`: a focused toast never moves while
  toasts arrive, expire or are dismissed by their host; an urgent toast shows at once while a
  toast holds the focus, and nothing is left behind once it leaves.
- `hacivat-ui` `dialog`: a `dialog_scroll` follows the focus to a control below its fold, and
  shows a section opened inside it.
- `connection_dialog`: a chord (Test) as the first key settles the dialog; an opened Advanced
  section is shown; the footer stays inside
  the window with a failed test and its technical details open; the save problem keeps its
  height when it turns stale. `escalation`: a refused Terminate pressed with the pointer moves
  no button.
- Fix round 2: `status_primitives` (a host dismissal under the focused toast removes it and
  its buttons at once; an expired one is held, then goes; a wide toast above a narrow focused
  one keeps its bounds; at 960×600 the stack leaves out transient toasts and the urgent one
  stays on screen); `tx_ui` (an old idle toast never answers a later transaction);
  `escalation` (the buttons stay at 960×600); `connection_dialog` (the body keeps its least
  height and the focused field shows with a failed test's details open).
- Shots: `conn-test-failed-settled` (a settled connection dialog, a failed test, technical
  details open), at 1280×800 and 960×600.

## Exceptions the rule allows

- **Truth before stillness** (fix round 2, I-A): a toast its host dismisses goes at once, even
  from under the focused toast; the focused one may move down.
- **The reveal scroll** (fix round 2, M3): a section just opened, or a control the focus just
  moved to, is scrolled into view by the least amount inside its scrolling part; the card, its
  top and its footer never move for it.

## Residuals (not layout shifts)

- The palette resets its active row to the top when its items are rebuilt on a keymap or
  language change (`PaletteHost::render`).
- A settled tall form (the connection dialog with Advanced and SSH open) has less room under its
  top than a centred one had, so its body scrolls sooner; what was just opened or focused is
  brought into view.
- A stale save problem is the same words dimmed: a "Test again" line would add a line above the
  fields the user is editing.
- An urgent toast that finds no notice above the focused toast to displace shows past the slot
  count until a slot frees.
- The toast queue learns which toast holds the focus from the active window's stack.
