# Explorer Toolbar, Menus and Engine Logos Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The explorer works like DataGrip's Database Explorer: a toolbar row under the "EXPLORER" title (New ▾, Connect, Disconnect, Query console, Refresh | Locate, Expand all, Collapse all) with tooltips, disabled reasons and a "⋯" overflow; a fuller connection menu and a "New ▸ Query console" on database, schema, table and view rows; a double-click and Enter on a profile row that connect and expand but never disconnect and never open a console; our own engine marks in place of the profile row's left icon (and in the connection dialog's engine selector); and the light-theme header and filter area on the panel's own surface.

**Code anchors:** every `file:line` is at `/Users/berkaygokce/Documents/hobby-projects/hacivat-m4b-merge`, branch `m4b` at `3ebc17ba`. Block headers for named lines in shared files: `## xtb-tN-<slug>` (for example `## xtb-t1-commands`).

**Architecture (commands first):**
- Every action is a registered command (`hacivat_ui::actions::ActionDef` in the `ActionRegistry`). The toolbar, the connection menu, the object menus and the palette all go through `ActionRegistry::run`. Each surface reads the same `enabled` function and the same disabled reason, and gets its shortcut from `shell::keymap_state::shortcut_label`.
- `ActionDef` has no reason field, and adding one would touch 40 constructors. A small app-side table, `crate::commands::reasons`, maps a command ID to a reason function. Task 1 also gives it the helpers every surface uses: `command_item` for menus and `command_tip` for toolbar tooltips. Then no surface builds its own enabled state.
- The double-click and Enter rule becomes a command, `connection.open`. The tree's `TreeEvent::Activate` on a profile root runs it, and the `Explorer` keymap's `enter` row now names it in place of `connection.toggle_connect`.
- The DEMO-1 "a connect from the Explorer ends at a console" machinery (`console/view.rs:178-260`) is retired, because the spec says a connect never opens an editor.
- Widgets stay in `hacivat-ui`, which is our own crate. The explorer uses the Overflow Rule toolbar (`hacivat_ui::toolbar::Toolbar`) and gains:
  - a disabled icon button that still shows its tooltip (`button.rs`);
  - overflow rows that grey out a disabled command (`toolbar.rs`);
  - a per-bar probe (`toolbar.rs`);
  - submenus in `PopupMenu` (`menu.rs`);
  - an icon tooltip on tree rows (`tree/mod.rs`, `tree/view/row.rs`);
  - an icon-plus-name segment (`segmented.rs`).

**Tech Stack:** Rust, our GPUI fork (pinned as before), Fluent (`locales/{en,tr}/hacivat-ui.ftl`). No new crate and no manifest change. Four new Lucide v0.460.0 (ISC) SVGs come from `lucide-static@0.460.0` with the NOTICE modifications. Four engine marks are drawn by us under `crates/ui/hacivat-ui-core/assets/icons/hacivat/`.

**Spec:** `docs/superpowers/specs/2026-12-01-explorer-toolbar-design.md` (PO-approved). The tasks below argue from it; executors read both.

---

## Global Constraints

- **Commands first.** Every toolbar button, menu row and double-click path runs a registered command through `ActionRegistry::run`. No surface keeps its own handler, enabled check or reason text.
- **Strings.** Every new visible string is in `locales/en/hacivat-ui.ftl` and `locales/tr/hacivat-ui.ftl`, in a `## xtb-tN-<slug>` block. Each TR line is preceded by `# Review: PO`. Engine names and server versions are data, passed as Fluent arguments.
- **Clean room.** Never read the Zed GPL crates (`editor`, `ui`, `workspace`, `rope`, `text`) or anything under `.refs/`. Our `hacivat-ui` widgets are fair game.
- **Engine marks.** The marks are our own drawings: geometric, single-colour (`currentColor`), on a 16×16 grid. No vendor logo is copied, traced or path-edited. Each SVG's provenance is written in `assets/icons/hacivat/NOTICE.md`.
- **Expand all.** It never triggers a catalog load. It opens only rows whose children are `ChildState::Loaded` and non-empty. It never opens a profile root whose opening would start a catalog read or a keyring call (`live::opens_without_reading`).
- **Double-click and Enter.** On a profile row they never disconnect, never cancel a connect and never open a console.
- **Chords.** A default chord is added only when it collides with nothing on macOS, Windows or Linux in either preset (`keymap_collisions.rs`, `m3b_routing.rs::m3c_po_chords_collide_with_nothing_in_any_preset`). It must also pass the Mac layout gate (`keymap_mac_layouts.rs::mac_default_chords_are_typable_on_every_mac_layout`). Otherwise the command is palette, toolbar and menu only.
- **Still Focus Rule** (DESIGN.md `:595`) for the toolbar overflow and menus:
  - Toolbar buttons have fixed widths whatever their enabled state, so a selection change never refits the row.
  - The ⋯ menu and the New menu keep the side chosen when they open.
  - A submenu opens beside its row and never moves its parent menu. Closing it returns the highlight to the parent row.
- **Build and disk.** Slot, disk-admission and branch rules are given at dispatch. No task edits a manifest.

## Review Focus

These five uncovered inputs are the most likely to bite. Each is pinned by a test in the task that owns it.

1. **A profile still connecting when Connect, Disconnect or a double-click arrives.**
   - Connect is disabled with "Connecting…".
   - Disconnect cancels the connect, through the same transaction guard as today.
   - A double-click or Enter only toggles the row and never cancels.
   - Pinned by Task 1: `connecting_profile_disables_connect_and_disconnect_cancels`, `double_click_while_connecting_never_cancels`.
2. **A read-only connection store** (`ConnectionsModel::store_read_only`).
   - Disabled, with the reason "The connections file is read-only": New ▾ and every New item (toolbar, connection menu, palette), Edit…, Duplicate and Delete….
   - Still enabled: Connect, Query console and Copy as URL.
   - Pinned by Task 1: `read_only_store_disables_new_and_edit_with_one_reason`. Pinned by Task 3: `read_only_store_greys_the_new_submenu_rows`.
3. **Locate when the target isn't reachable as asked.** Four cases:
   - the active console's schema isn't loaded;
   - its profile is collapsed;
   - the filter hides the target;
   - a SQLite console, which has no database level.

   Expected:
   - Locate expands the way down.
   - It clears a filter that hides the target.
   - It selects the deepest row it reached, and the target later if it arrives.
   - On SQLite it stops at the profile's `main` row.

   Pinned by Task 1: `locate_console_expands_a_collapsed_profile_to_its_schema`, `locate_clears_a_filter_that_hides_the_target`, `locate_selects_the_deepest_loaded_ancestor_then_the_schema_when_it_loads`, `locate_on_a_sqlite_console_selects_main`.
4. **Expand all on a server with a huge, mostly unloaded catalog**, and a connected root that is collapsed and whose catalog engine has not connected (opening it runs D-1's on-connect read, `live.rs:1715-1731`).
   - The FakeSource sees no new call.
   - Unloaded namespaces stay closed.
   - That root stays closed.
   - Pinned by Task 1: `expand_all_opens_only_loaded_rows_and_reads_nothing`.
5. **A narrow explorer with TR and pseudo labels in the overflow.**
   - At the 120 px tile minimum the row keeps New ▾ and ⋯.
   - The ⋯ menu lists the rest in priority order, with disabled rows grey and their reason as the hint.
   - The menu stays inside the window (`MenuLayout::violations` empty) in `tr`, `en-XA` and `tr-XT`.
   - Pinned by Task 2: `narrow_explorer_moves_rightmost_buttons_into_overflow_in_priority_order`, `overflow_menu_fits_the_window_in_tr_and_pseudo`.

---

## Task 1: Commands, reasons and the double-click rule

**Files:**
- Create: `crates/app/hacivat-app/src/commands/reasons.rs`, `crates/app/hacivat-app/src/console/context.rs`, `crates/app/hacivat-app/tests/explorer_toolbar.rs`
- Modify:
  - `crates/app/hacivat-app/src/commands/mod.rs` (`pub mod reasons;`)
  - `crates/app/hacivat-app/src/console/mod.rs` (`pub mod context;`; `install` calls `context::register`)
  - `crates/app/hacivat-app/src/connections/commands.rs`
  - `crates/app/hacivat-app/src/connections/explorer.rs`:
    - `activate` `:994-1003`, the profile arm;
    - `pub fn clear_filter_for(window, cx)`;
    - `pub fn locate_pending`.
  - `crates/app/hacivat-app/src/connections/home.rs:23-27`: `home-connect` runs `connection.connect`.
  - `crates/app/hacivat-app/src/explorer/mod.rs`: `COMMANDS` gains two rows, `filled` gains two arms.
  - `crates/app/hacivat-app/src/explorer/actions.rs`: refresh, expand all, locate.
  - `crates/app/hacivat-app/src/explorer/live.rs`: `opens_without_reading`, `reveal_context`.
  - `crates/app/hacivat-app/src/console/view.rs`:
    - remove `ExplorerConnects`, `note_explorer_connect`, `forget_explorer_connect`, `follow_explorer_connects`, `console_for_connect` and the `install` observer at `:166-167`;
    - add `queue_schema`.
  - `crates/app/hacivat-app/src/scripts/projection.rs`: a non-test `script_chain`; `key_for` at `:1395` stays for tests.
  - `crates/ui/hacivat-ui/keymaps/default-{macos,linux,windows}.toml`
  - `locales/en/hacivat-ui.ftl`, `locales/tr/hacivat-ui.ftl`
  - Tests:
    - `crates/app/hacivat-app/tests/console.rs`: the DEMO-1 block `:2082-2200`, a named F31 flip;
    - `crates/app/hacivat-app/tests/explorer_tree.rs:1672`;
    - `crates/app/hacivat-app/tests/m4_routing.rs:102-103` (comment row);
    - `crates/app/hacivat-app/tests/connections_explorer.rs:940` (extend).

**Interfaces:**
- Consumes:
  - `ActionRegistry`, `ActionDef`, `MenuItemSpec`;
  - `shortcut_label(cx, id) -> Option<String>` (`shell/keymap_state.rs:163`);
  - `ConnectionsModel::{connect, disconnect, cancel_connect, manager().state, selected, store_read_only}`;
  - `console::view::release_refused` (`connections/commands.rs:225`);
  - `explorer::live::{refresh_key, is_open, engine_connected, reveal, session_database}`;
  - `adapter::{profile_key, database_key, namespace_key, NodeInfo}`;
  - `hacivat_meta::kind::{database_level, DbLevel}`;
  - `Workspace::{open_console_tab, active_tab, active_tab_kind}`;
  - `Consoles::{by_tab, get}`;
  - `hacivat_session::session::schema::SchemaCtx`;
  - `Request::SwitchSchema`.
- Produces:
  ```rust
  // commands/reasons.rs
  pub type ReasonFn = fn(&App) -> Option<SharedString>;          // a rendered reason, or None
  pub fn register(id: &'static str, reason: ReasonFn, cx: &mut App);
  pub fn disabled_reason(id: &str, cx: &App) -> Option<SharedString>; // None while enabled
  pub fn command_item(label: TextFn, id: &'static str, cx: &App) -> MenuItemSpec; // disabled + keys + reason as hint
  pub fn command_tip(id: &'static str, cx: &App) -> SharedString; // "Title (⇧⌘L)" or "Title: reason"

  // connections/commands.rs (all `pub`)
  pub fn connect(id: ProfileId, cx: &mut App);       // Disconnected|Failed|Lost → connect; never a console
  pub fn disconnect(id: ProfileId, cx: &mut App);    // Connected|Reconnecting → guarded disconnect; Connecting → cancel
  pub fn open_profile(id: ProfileId, window: &mut Window, cx: &mut App); // the double-click/Enter rule
  pub fn toggle_connect(id: ProfileId, cx: &mut App); // kept: connect or disconnect, no console
  // registered: "connection.connect", "connection.disconnect", "connection.open" (Explorer ctx),
  //             "connection.new_menu" (Workspace ctx; run = explorer::open_new_menu(None, ..))

  // console/context.rs
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct ConsoleContext { pub profile: ProfileId, pub database: Option<String>, pub schema: Option<String> }
  pub fn context_of_node(info: &NodeInfo, cx: &App) -> Option<ConsoleContext>;
  pub fn context_of_selection(cx: &App) -> Option<ConsoleContext>; // tree cursor's node, else the selected profile
  pub fn context_of_tab(kind: TabKind, tab: TabId, cx: &App) -> Option<ConsoleContext>; // a console: its SchemaCtx
  pub fn refusal(ctx: &ConsoleContext, cx: &App) -> Option<SharedString>; // PG: not the consoles' database
  pub fn open_in_context(ctx: ConsoleContext, window: &mut Window, cx: &mut App) -> Option<TabId>;
  pub fn register(cx: &mut App); // "console.new_for_selection", Workspace ctx

  // console/view.rs
  pub(crate) fn queue_schema(tab: TabId, name: String, cx: &mut App); // one SwitchSchema once idle

  // explorer/actions.rs
  pub const EXPAND_ALL_CAP: usize = 10_000;
  pub fn expand_all(_: &mut Window, cx: &mut App);   pub fn can_expand_all(cx: &App) -> bool;
  pub fn expand_all_keys(model: &ExplorerModel, expanded: &KeySet, cx: &App) -> Vec<TreeKey>;
  pub fn refresh_targets(cx: &App) -> Vec<TreeKey>;  // cursor row if its profile is open, else every open connected root
  pub enum LocateTarget { Script { profile: ProfileId, chain: Vec<TreeKey> }, Context(ConsoleContext) }
  pub fn locate_target(cx: &App) -> Option<LocateTarget>; // M6 adds a table-data variant
  pub fn locate_active(window: &mut Window, cx: &mut App); pub fn can_locate_active(cx: &App) -> bool;

  // explorer/live.rs
  pub fn opens_without_reading(id: ProfileId, cx: &App) -> bool; // !locked && (!connected || engine_connected)
  pub fn reveal_context(ctx: &ConsoleContext, cx: &mut App) -> RevealOutcome;

  // scripts/projection.rs
  pub(crate) fn script_chain(profile: ProfileId, database: &str, library: LibraryId, rel: &RelPath) -> Vec<TreeKey>;
  ```
- Registered in `explorer/mod.rs` `COMMANDS` (context `ExplorerTree`):
  - `("explorer.expand_all", "hv-cmd-explorer-expand-all")`;
  - `("explorer.locate_active", "hv-cmd-explorer-locate-active")`.
- `explorer.refresh` and `explorer.collapse_all` keep their IDs, rows and chords. Refresh gains the "else every connected profile" branch.
- Reasons registered:
  - `connection.connect`: Select a connection · Already connected · Connecting…
  - `connection.disconnect`: Select a connection · Not connected
  - `connection.new_menu` and `connection.new`, `connection.paste_url`, `connection.import_pg_service`, `connection.edit`, `connection.duplicate`, `connection.delete`: The connections file is read-only
  - `console.new_for_selection`: Select a connection · the PG other-database sentence
  - `explorer.refresh`: Connect to refresh
  - `explorer.locate_active`: Open a console or a script to locate it · This tab has no connection
  - `explorer.expand_all`: Nothing loaded to expand
  - `explorer.collapse_all`: Nothing is expanded
- Fluent IDs (EN shown; TR with `# Review: PO`):
  - `hv-cmd-connection-connect` = Connect
  - `hv-cmd-connection-disconnect` = Disconnect
  - `hv-cmd-connection-open` = Connect and expand
  - `hv-cmd-connection-new-menu` = New connection menu
  - `hv-cmd-console-new-for-selection` = New query console
  - `hv-cmd-explorer-locate-active` = Locate the active tab in the explorer
  - `hv-cmd-explorer-expand-all` = Expand all loaded
  - Reasons:
    - `hv-reason-select-connection`
    - `hv-reason-already-connected`
    - `hv-reason-connecting`
    - `hv-reason-not-connected`
    - `hv-reason-store-read-only`
    - `hv-reason-connect-to-refresh`
    - `hv-reason-no-locatable-tab`
    - `hv-reason-tab-unbound`
    - `hv-reason-nothing-loaded`
    - `hv-reason-nothing-expanded`
    - `hv-reason-console-other-db` (`$current`, `$database`)
  - Tips: `hv-tool-tip-keys` = `{ $name } ({ $keys })` and `hv-tool-tip-disabled` = `{ $name }: { $reason }`
- Keymaps:
  - all three `default-*.toml`: the `Explorer` `enter` row (`macos :95-97`, `linux :76-78`, `windows :80-82`) now names `connection.open`;
  - macOS only: a new Workspace row `cmd-shift-l` → `console.new_for_selection`, under a `## xtb-t1-commands` comment that records the free and taken chords (see Step 5);
  - Windows and Linux: no row.

- [ ] **Step 1: Write the failing tests** in `crates/app/hacivat-app/tests/explorer_toolbar.rs`. Use `mod support;`, the `connections_explorer.rs` helpers (`with_profiles`, `focus_list`, `connect_calls`, `enabled`) and the `explorer_live.rs` FakeSource helpers (`fake_shell`, `connected_loaded`, `set_expanded`). The key tests and their assertions follow.

```rust
#[gpui::test] fn connect_and_disconnect_are_separate_and_never_open_a_console(cx) {
    // "a" disconnected, selected: Connect enabled; Disconnect disabled "Not connected".
    assert!(enabled(vcx, "connection.connect"));
    assert_eq!(reason(vcx, "connection.disconnect").as_deref(), Some("Not connected"));
    let tabs = tab_titles(vcx).len();
    assert!(run(vcx, "connection.connect"));
    wait_until(vcx, "connected", |v| matches!(live(v, "a"), LiveState::Connected(_)));
    assert_eq!(tab_titles(vcx).len(), tabs, "a connect opens no console (spec: Intent)");
    assert_eq!(reason(vcx, "connection.connect").as_deref(), Some("Already connected"));
    assert!(run(vcx, "connection.disconnect"));
    assert_eq!(live(vcx, "a"), LiveState::Disconnected);
}
#[gpui::test] fn connecting_profile_disables_connect_and_disconnect_cancels(cx) {   // Review Focus 1
    // FakeDriver::gated(): the connect waits.
    assert_eq!(reason(vcx, "connection.connect").as_deref(), Some("Connecting…"));
    assert!(run(vcx, "connection.disconnect"));
    assert_eq!(live(vcx, "a"), LiveState::Disconnected);
    assert_eq!(toast_texts(vcx), ["Connecting to a was cancelled."]);
}
#[gpui::test] fn double_click_while_connecting_never_cancels(cx) {                 // Review Focus 1
    double_click_row(vcx, "a");                       // starts the connect
    double_click_row(vcx, "a");                       // while gated: toggles the row only
    assert!(matches!(live(vcx, "a"), LiveState::Connecting(_)));
}
#[gpui::test] fn enter_and_double_click_connect_and_expand_then_only_toggle(cx) {
    focus_list(vcx); vcx.simulate_keystrokes("enter");
    assert_eq!(connect_calls(vcx), ["a"]);
    assert!(is_expanded(vcx, profile_key(id)));
    wait_connected(vcx, "a");
    vcx.simulate_keystrokes("enter");                 // connected: collapses, never disconnects
    assert!(!is_expanded(vcx, profile_key(id)));
    assert!(matches!(live(vcx, "a"), LiveState::Connected(_)));
    assert_eq!(tab_titles(vcx).len(), tabs_before);   // no console, ever
}
#[gpui::test] fn read_only_store_disables_new_and_edit_with_one_reason(cx) {       // Review Focus 2
    for id in ["connection.new_menu", "connection.new", "connection.paste_url",
               "connection.import_pg_service", "connection.edit", "connection.duplicate", "connection.delete"] {
        assert_eq!(reason(vcx, id).as_deref(), Some("The connections file is read-only"), "{id}");
    }
    assert!(enabled(vcx, "connection.connect") && enabled(vcx, "console.new_for_selection"));
}
#[gpui::test] fn query_console_opens_with_the_schema_context(cx) {
    // connected_loaded: app-dev, app.public loaded, plus schema "audit".
    put_cursor(vcx, namespace_key(id, &NsKey::schema(["app", "audit"])));
    assert!(run(vcx, "console.new_for_selection"));
    wait_until(vcx, "switched", |v| session_schema_of_active(v).as_deref() == Some("audit"));
    assert_eq!(fake_queries(vcx).last().map(String::as_str), Some("SET search_path TO audit"));
}
#[gpui::test] fn query_console_on_another_pg_database_is_disabled_with_its_reason(cx) {
    put_cursor(vcx, database_key(id, "other"));
    assert!(!enabled(vcx, "console.new_for_selection"));
    assert!(reason(vcx, "console.new_for_selection").unwrap().contains("other"));
}
#[gpui::test] fn query_console_on_sqlite_main_opens_on_the_file_without_a_switch(cx) {
    assert!(run(vcx, "console.new_for_selection"));
    assert!(!fake_queries(vcx).iter().any(|q| q.starts_with("USE") || q.starts_with("SET search_path")));
}
#[gpui::test] fn refresh_without_a_cursor_refreshes_every_connected_profile(cx) {
    // two connected profiles, tree cursor cleared
    assert_eq!(refresh_targets(vcx), [profile_key(a), profile_key(b)]);
}
#[gpui::test] fn expand_all_opens_only_loaded_rows_and_reads_nothing(cx) {         // Review Focus 4
    // app-dev connected+loaded (public), audit listed but not loaded; second profile "big"
    // connected, root collapsed, engine not connected (D-1).
    let calls = src.intro.calls().len();
    assert!(run(vcx, "explorer.expand_all"));
    settle(vcx, ms(50));
    assert_eq!(src.intro.calls().len(), calls, "{:?}", src.intro.calls());
    assert!(is_expanded(vcx, namespace_key(id, &public())));
    assert!(!is_expanded(vcx, namespace_key(id, &audit)));
    assert!(!is_expanded(vcx, profile_key(big)));
    assert!(!vcx.cx.read(|cx| hlive::engine_connected(big, cx)));
}
#[gpui::test] fn collapse_all_closes_every_row(cx) { /* expanded().is_empty(); reason "Nothing is expanded" */ }
#[gpui::test] fn locate_console_expands_a_collapsed_profile_to_its_schema(cx) {    // Review Focus 3
    // console bound to app-dev, its SchemaCtx {app, public}; collapse_all first.
    assert!(run(vcx, "explorer.locate_active"));
    wait_until(vcx, "located", |v| cursor(v) == Some(namespace_key(id, &public())));
}
#[gpui::test] fn locate_clears_a_filter_that_hides_the_target(cx) {                // Review Focus 3
    filter(vcx, "zzz-nothing");
    assert!(run(vcx, "explorer.locate_active"));
    assert_eq!(filter_text(vcx), "");
    assert_eq!(cursor(vcx), Some(namespace_key(id, &public())));
}
#[gpui::test] fn locate_selects_the_deepest_loaded_ancestor_then_the_schema_when_it_loads(cx) { // RF 3
    // SchemaCtx schema "audit" listed, not loaded; FakeGate holds its listing.
    assert!(run(vcx, "explorer.locate_active"));
    assert_eq!(cursor(vcx), Some(database_key(id, "app")));
    release_gate(vcx);
    wait_until(vcx, "audit", |v| cursor(v) == Some(namespace_key(id, &audit)));
}
#[gpui::test] fn locate_on_a_sqlite_console_selects_main(cx) {                     // Review Focus 3
    assert_eq!(cursor(vcx), Some(namespace_key(id, &NsKey::schema(["main"]))));
}
#[gpui::test] fn locate_script_tab_selects_its_file_row(cx) {
    // ScriptsContributor over the fake watcher (scripts_projection.rs fixture): open a/b.sql under app-dev.
    assert_eq!(cursor(vcx), Some(script_key(id, "app", lib, "a/b.sql")));
}
#[gpui::test] fn locate_without_a_bound_tab_is_disabled_with_its_reason(cx) { /* settings tab active */ }
#[gpui::test] fn query_console_chord_is_bound_on_macos_only_and_collides_with_nothing(cx) {
    assert_eq!(chords(KeymapPlatform::Mac, "hacivat", "console.new_for_selection", "Workspace"), ["cmd-shift-l"]);
    for p in [KeymapPlatform::Windows, KeymapPlatform::Linux] {
        assert!(chords(p, "hacivat", "console.new_for_selection", "Workspace").is_empty());
    }
    assert_eq!(resolves(vcx, "enter" /* on a profile root */), Resolution::Command("connection.open".into()));
}
```

Flip the DEMO-1 tests in `tests/console.rs` as a named F31 change, citing the spec's Intent: "the first connect opens a query editor... surprise[s] the PO".
- Rename `an_explorer_connect_opens_and_focuses_a_console_for_that_profile` to `an_explorer_connect_opens_no_console`. It asserts `console_tabs(vcx)` is unchanged and the focus stays in the explorer.
- Delete `an_explorer_connect_cancelled_elsewhere_leaves_no_intent`, which pinned the removed intent machinery. Record the deletion in the commit body.
- Keep `another_connect_opens_no_console`.

In `explorer_tree.rs:1672`, Enter now resolves to `run("connection.open")`. In `connections_explorer.rs:940`, extend the test: a second double-click on the connected row leaves it `Connected` and collapses it.

- [ ] **Step 2: Run the tests and see them fail.**
  `cargo test -p hacivat-app --features scene-check,pseudo --test explorer_toolbar` (expect "no command connection.connect" and similar failures), then `--test console an_explorer_connect_opens_no_console`.

- [ ] **Step 3: Implement.**
  - `reasons.rs`: a `Global` `Reasons(HashMap<&'static str, ReasonFn>)`. `command_item` mirrors `explorer.rs:342-351` and `actions.rs:600-612`, and adds `.hint(reason)` when disabled. Those two old closures are not rewritten here; Task 3 moves the menus onto `command_item`.
  - `connections/commands.rs`:
    - Split `toggle_connect` (`:216-251`) into `connect` and `disconnect`. Both keep the `release_refused` guard and `note_started`, and both drop every `note_explorer_connect` and `forget_explorer_connect` call.
    - `open_profile`: Disconnected, Failed or Lost connects and then `tree.set_expanded(profile_key(id), true)`; any other state toggles the expansion.
    - Register the four new defs in `register` (`:80`) and call `reasons::register` for each.
  - `explorer.rs` `activate` (`:997-1003`) defers `ActionRegistry::run("connection.open", ..)`.
  - `console/context.rs`:
    - `context_of_node` maps `Database{name}` to `(Some(name), None)`.
    - `Schema{ns}` maps by engine level: PG `[db, s]` gives `(db, s)`; MySQL `[s]` gives `(s, None)`; SQLite gives `(None, None)`.
    - `Object{key}` takes its namespace through `live::ns_of_object`, which is made `pub(crate)`.
    - `refusal` applies only to `DbLevel::Database` engines and reuses `open_with_text`'s rule (`console/commands.rs:622-631`).
    - `open_in_context`:
      1. `ws.open_console_tab(Some(profile))`;
      2. `commands::connect` when the profile is not connected;
      3. `queue_schema(tab, target)`, where the target is `schema` on PG, `database` on MySQL or MariaDB, and nothing on SQLite.
    - `queue_schema` observes `Consoles` like `OpenRuns` (`console/commands.rs:592-661`). It submits one `Request::SwitchSchema` when that console's session is `Idle`, and drops the request when the tab closes or the session breaks.
  - `actions.rs`:
    - `expand_all_keys` walks from `model.roots()` and keeps a key only when `children(key)` is `Loaded` and non-empty. A profile root must also pass `live::opens_without_reading`. The walk is capped at `EXPAND_ALL_CAP`. The result is unioned with `expanded()` and applied with one `set_expanded_keys` call. That call emits `Expand` only for `NotLoaded` keys (`tree/view/mod.rs:312`), and the walk never includes one.
    - `refresh_command` calls `live::refresh_key` for each of `refresh_targets`.
    - `locate_active` matches on `locate_target`:
      - `Script`: `set_expanded_keys` over the chain, `select` plus `scroll_to` on the last key, or `locate_pending` until the contributed load arrives.
      - `Context`: `live::reveal_context` walks profile → database → schema with `leads_to` (`live.rs:2145`). It selects the deepest row it reached, and sets `locate_pending` on `Pending`. The pending target is cleared by the next user cursor move.
      - Before either, when the filter result hides the first key, call `clear_filter_for`.
  - Keymaps: edit the rows and add the comment.
  - Fluent: add the strings.

- [ ] **Step 4: Run the tests and see them pass.** Run the Step 2 commands, then `--test connections_explorer`, `--test explorer_tree`, `--test m4_routing`, `--test m3b_routing m3c_po_chords_collide_with_nothing_in_any_preset`, `cargo test -p hacivat-ui --test keymap_collisions --test keymap_mac_layouts`.

- [ ] **Step 5: Commit** with `feat(explorer): connect, disconnect, query console, locate, expand all as commands; double-click never disconnects (xtb-t1)`. The commit body lists:
  - the chords found free and taken: macOS `cmd-shift-l` is free; Windows and Linux `ctrl-shift-l` is taken by `editor.select_all_occurrences` (Editor) and `grid.select_all_occurrences` (Grid); `ctrl-alt-l` is refused by the AltGr gate, since Polish AltGr+L is ł (`keymap_collisions.rs:50`);
  - the F31 flip and the deletion.

---

## Task 2: Toolbar row, overflow, tooltips and the light-theme fix

**Files:**
- Modify:
  - `crates/app/hacivat-app/src/connections/explorer.rs`:
    - new `toolbar` method, `TOOL_BUTTONS`, `open_new_menu`, `new_menu_items`;
    - `render` (`:1631-1640`): the toolbar goes between `panel_header` and `filter_row`, and a `debug_selector("explorer-header")` wrapper goes around both;
    - remove `:1333-1335`.
  - `crates/ui/hacivat-ui/src/button.rs`
  - `crates/ui/hacivat-ui/src/toolbar.rs`
  - `crates/ui/hacivat-ui/src/icon.rs`, `crates/ui/hacivat-ui-core/src/assets.rs`
  - `crates/ui/hacivat-ui-core/assets/icons/lucide/{locate-fixed,chevrons-down-up}.svg` and `NOTICE.md` (`## xtb-t2-toolbar` section)
  - `crates/ui/hacivat-ui-core/src/named_rules.rs`
  - `DESIGN.md` `### Explorer Tree` (`:626-629`)
  - `locales/{en,tr}/hacivat-ui.ftl`
  - `crates/app/hacivat-app/tests/explorer_toolbar.rs`, `crates/ui/hacivat-ui/tests/toolbar.rs`, `crates/ui/hacivat-ui/tests/chrome.rs`
  - `crates/app/hacivat-app/tests/shots.rs:3522-3539` (re-point the `button.rs:<line>:<col>` label paths if the `button.rs` edit moves line 272)

**Interfaces:**
- Consumes: Task 1's command IDs, `reasons::{disabled_reason, command_tip}`, `ActionRegistry::run`, `Toolbar`, `ToolbarItem`, `Button::icon_only`, `PopupMenu` through `Workspace::open_popup_menu`.
- Produces:
  ```rust
  // hacivat-ui button.rs
  impl Button { pub fn disabled_tip(self, tip: SharedString) -> Self } // a disabled icon-only button keeps a hover tooltip; a11y description = tip
  // hacivat-ui toolbar.rs
  pub struct ToolbarProbe { /* existing fields */ pub by_bar: BTreeMap<String, Staged> } // keyed by the bar's id
  // ToolbarState::open: a row whose `action` names a disabled command is `.disabled(true)` and takes
  // `ToolbarItem::reason` as its hint
  impl ToolbarItem { pub fn reason(self, reason: Option<TextFn>) -> Self }
  // hacivat-ui icon.rs (## xtb-t2-toolbar)
  IconName::LocateFixed => "icons/lucide/locate-fixed.svg", IconName::ChevronsDownUp => "icons/lucide/chevrons-down-up.svg"
  // hacivat-ui-core named_rules.rs (scene-check)
  pub fn solid_quads_within(window: &Window, color: Hsla, within: Bounds<Pixels>) -> Vec<Bounds<Pixels>>;
  // connections/explorer.rs
  pub struct ToolButton { pub id: &'static str, pub command: &'static str, pub icon: IconName, pub priority: u8 }
  pub const TOOL_BUTTONS: [ToolButton; 8];
  pub const TOOLBAR_ID: &str = "explorer-toolbar";
  pub fn open_new_menu(anchor: Option<Point<Pixels>>, window: &mut Window, cx: &mut App); // under "+▾" when None
  pub fn new_menu_items(cx: &App) -> Vec<MenuItemSpec>; // Connection…, Connection from URL…, Import pg_service.conf…
  ```
- `TOOL_BUTTONS`, left to right. A separator (`ToolbarItem` priority 45, not choosable, never a menu row) sits after Refresh.

  | Button | Command | Icon | Priority |
  |---|---|---|---|
  | New | `connection.new_menu` | `Plus` and `ChevronDown` | 90 |
  | Connect | `connection.connect` | `Plug` | 80 |
  | Disconnect | `connection.disconnect` | `Unplug` | 70 |
  | Query console | `console.new_for_selection` | `Terminal` | 60 |
  | Refresh | `explorer.refresh` | `RefreshCw` | 50 |
  | Locate | `explorer.locate_active` | `LocateFixed` | 40 |
  | Expand all | `explorer.expand_all` | `ChevronsUpDown` | 30 |
  | Collapse all | `explorer.collapse_all` | `ChevronsDownUp` | 20 |

- Toolbar layout:
  - Every button is `ButtonKind::Icon` with `.icon_only(true)` and `.tab_stop(false)`. The keyboard path to each action is its command (palette, menus, chords), and the Tab order stays filter ↔ list (`connections_explorer.rs:510`). The ⋯ button keeps its own Tab stop.
  - Height: `t.spacing.panel_header_height` (30). Margins: `mx(t.spacing.md)`.
  - No background: the row sits on the explorer's `side`.
- New `+▾` dropdown: Connection… → `connection.new`; Connection from URL… → `connection.paste_url`; Import pg_service.conf… → `connection.import_pg_service`.
- The overflow breakpoint is the Overflow Rule's own fit, with no fixed width. At the 276 px default every button shows. At 120 px only New ▾ and ⋯ remain.
- Fluent IDs:
  - `hv-explorer-toolbar-label` = Explorer actions
  - `hv-explorer-new-connection` = Connection…
  - `hv-explorer-new-from-url` = Connection from URL…
  - `hv-explorer-new-import` = Import pg_service.conf…
  - `hv-explorer-new-button` = New

- [ ] **Step 1: Write the failing tests.**

```rust
// crates/app/hacivat-app/tests/explorer_toolbar.rs
#[gpui::test] fn toolbar_buttons_run_their_commands_and_share_enabled_state(cx) {
    for b in explorer::TOOL_BUTTONS { assert_eq!(button_disabled(vcx, b.id), !enabled(vcx, b.command), "{}", b.id); }
    click(vcx, "explorer-tb-connect");
    assert_eq!(connect_calls(vcx), ["a"]);
}
#[gpui::test] fn disabled_button_tooltip_says_why(cx) {
    hover(vcx, "explorer-tb-disconnect");
    assert_eq!(tooltip_text(vcx).as_deref(), Some("Disconnect: Not connected"));
}
#[gpui::test] fn enabled_button_tooltip_names_command_and_chord(cx) {
    if cfg!(target_os = "macos") { hover(vcx, "explorer-tb-console");
        assert_eq!(tooltip_text(vcx).as_deref(), Some("New query console (⇧⌘L)")); }
}
#[gpui::test] fn new_button_opens_the_new_menu_under_it(cx) {
    click(vcx, "explorer-tb-new");
    assert_eq!(menu_labels(vcx), ["Connection…", "Connection from URL…", "Import pg_service.conf…"]);
    assert!(menu_top(vcx) >= debug_bounds(vcx, "explorer-tb-new").bottom());
}
#[gpui::test] fn narrow_explorer_moves_rightmost_buttons_into_overflow_in_priority_order(cx) { // RF 5
    set_explorer_width(vcx, 180.0);
    let staged = probe(vcx).by_bar[explorer::TOOLBAR_ID].clone();
    assert_eq!(staged.fit.overflow, [6, 7, 8]);        // Locate, Expand all, Collapse all (sep = 5)
    set_explorer_width(vcx, tiles::MIN_TILE_PX);
    assert_eq!(probe(vcx).by_bar[explorer::TOOLBAR_ID].fit.shown, [0]); // New ▾ (+ ⋯)
    open_overflow(vcx);
    assert_eq!(menu_labels(vcx)[0], "Collapse all in the explorer"); // lowest priority first
    assert!(menu_row(vcx, "Disconnect").disabled && menu_row(vcx, "Disconnect").hint == Some("Not connected".into()));
}
#[gpui::test] fn overflow_menu_fits_the_window_in_tr_and_pseudo(cx) {             // RF 5
    for lang in ["tr", "en-XA", "tr-XT"] { /* MIN_TILE_PX, open ⋯ */ assert!(vcx.cx.read(MenuLayout::violations).is_empty(), "{lang}"); }
}
#[gpui::test] fn selection_change_never_refits_the_toolbar(cx) {                  // Still Focus Rule
    let before = probe(vcx).by_bar[explorer::TOOLBAR_ID].clone();
    vcx.simulate_keystrokes("down"); // a connected row: Connect disabled, Disconnect enabled
    assert_eq!(probe(vcx).by_bar[explorer::TOOLBAR_ID], before);
}
#[gpui::test] fn light_theme_header_and_filter_sit_on_the_side_token(cx) {
    set_theme(vcx, ThemeMode::Light);
    let within = debug_bounds(vcx, "explorer-header");
    let white = in_window(vcx, |w, _| named_rules::solid_quads_within(w, LIGHT.colors.panel.to_hsla(), within));
    assert!(white.is_empty(), "{white:?}");
}
// crates/ui/hacivat-ui/tests/chrome.rs
#[gpui::test] fn disabled_icon_button_keeps_its_tooltip(cx) { /* hover → Tip text == disabled_tip; not focusable */ }
// crates/ui/hacivat-ui/tests/toolbar.rs
#[gpui::test] fn overflow_row_of_a_disabled_command_is_greyed_with_its_reason(cx) { /* entries[i].disabled */ }
#[gpui::test] fn probe_records_each_bar_by_id(cx) { /* two bars → two keys */ }
```

`set_explorer_width` needs a test seam: `#[cfg(feature = "test-support")] pub fn set_explorer_width(&mut self, w: f32, cx: &mut Context<Self>)` on `Workspace`. It goes through `set_seam_size(Seam::Explorer, ..)` (`workspace.rs:2264`) plus the existing clamp.

- [ ] **Step 2: Run and see them fail.**
  `cargo test -p hacivat-app --features scene-check,pseudo --test explorer_toolbar toolbar`, `cargo test -p hacivat-ui --features scene-check --test toolbar --test chrome`.

- [ ] **Step 3: Implement.**
  - `button.rs`: the disabled early return (`:528-532`) keeps an `id`'d hover target and attaches `Tip::view(disabled_tip)` when set.
  - `toolbar.rs`:
    - `ToolbarState::open` marks the row disabled when `action` is set and `ActionRegistry` reports it disabled, with `reason` as the hint;
    - the probe write (`:1295`) also inserts `by_bar`.
  - `explorer.rs`:
    - `fn toolbar(&self, theme, window, cx) -> AnyElement` builds one `ToolbarItem::new(b.priority, item_fn, label).action(RunCommand{id: b.command}).reason(..)` per button. Each item's element is `Button::new(b.id, command_tip(b.command, cx)).kind(Icon).icon(b.icon).icon_only(true).tab_stop(false).disabled(!enabled).disabled_tip(..)`;
    - New records its bounds with a `canvas` into `Rc<Cell<Option<Bounds<Pixels>>>>` so `open_new_menu(None, ..)` can anchor under it;
    - remove the light-only `.bg(c.panel)` at `:1333-1335`.
  - `DESIGN.md`: add an "Explorer toolbar" bullet:
    - one row under the title;
    - icon buttons;
    - Overflow Rule ⋯;
    - disabled buttons carry their reason in the tooltip;
    - no fill of its own.

    Also add a "Filter row: on `side` in both themes; the field keeps its seam-strong outline" line.

- [ ] **Step 4: Run and see them pass.** Run the Step 2 commands, then `--test connections_explorer tab_moves_between_the_filter_and_the_list`, `cargo test -p hacivat-app --features shots --test shots` (self-checks without `--ignored`, so the label paths at `shots.rs:3522-3539` still match).

- [ ] **Step 5: Commit** with `feat(explorer): toolbar row with overflow and reasoned tooltips; light theme header on side (xtb-t2)`.

---

## Task 3: Connection-row and object-row menus with a New ▸ submenu

`MenuItemSpec` has no submenu today. `menu.rs:41-77` has no children field, and nothing nests a `PopupMenu`. This task adds one inside `PopupMenu`, so the workspace still holds a single `"menu"` layer (`workspace.rs:1979-1984`).

**Files:**
- Modify:
  - `crates/ui/hacivat-ui/src/menu.rs`
  - `crates/app/hacivat-app/src/connections/explorer.rs` (`menu_items`, `:325-385`)
  - `crates/app/hacivat-app/src/explorer/actions.rs` (`node_menu`, `:637-802`, and its private `item` moved onto `reasons::command_item`)
  - `crates/app/hacivat-app/src/shell/workspace.rs` (`open_popup_menu`, `:1944`: a `Chosen` from a child arrives through the parent, so nothing else changes; add a test only)
  - `locales/{en,tr}/hacivat-ui.ftl`
- Create: `crates/ui/hacivat-ui/tests/menu_submenu.rs`
- Modify tests: `crates/app/hacivat-app/tests/connections_explorer.rs:405-423` (`context_menu_items` new expectation), `crates/app/hacivat-app/tests/explorer_actions.rs` (new tests), `crates/app/hacivat-app/tests/explorer_toolbar.rs`

**Interfaces:**
- Consumes: `reasons::command_item`, every Task 1 command ID, `crate::scripts::database_menu_items` (`scripts/mod.rs:140`).
- Produces:
  ```rust
  // hacivat-ui menu.rs (## xtb-t3-submenu)
  pub struct MenuItemSpec { /* existing */ pub submenu: Option<Rc<Vec<MenuItemSpec>>> }
  impl MenuItemSpec {
      pub fn submenu(label: TextFn, items: Vec<MenuItemSpec>) -> Self; // action "", chevron-right in the keys column;
                                                                       // disabled when no child is selectable
  }
  impl PopupMenu { pub fn open_child(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>); }
  // a child's Chosen(action) is re-emitted by its parent; ←/Escape in the child closes only the child
  ```
- Submenu behaviour:
  - **Opening.** → or Enter or Space on the row, a click, or hovering the row with the pointer (no delay timer). The child renders inside the parent as `deferred(anchored())` at the row's top-right, x = parent right − 2, y = row top − 4.
  - **Side.** Decided once at open: the child flips to the parent's left when the window lacks room (Still Focus Rule).
  - **Focus.** The child takes the focus. ← or Escape closes it, and the parent's highlight stays on the row.
  - **Pointer.** Hovering another parent row closes the child. A click outside both menus dismisses both.
  - **Accessibility.** The row is announced as a menu item with `expanded` and `has_popup`.
  - Access keys work inside the child.
- Connection menu (`connections/explorer.rs::menu_items`), in this order with separators (`—`). Every row is built with `command_item`.
  1. New ▸ [Query console `console.new_for_selection` · Connection… `connection.new` · Connection from URL… `connection.paste_url`]
  2. —
  3. Connect `connection.connect` · Disconnect `connection.disconnect` · Query console `console.new_for_selection` · Refresh `explorer.refresh`
  4. —
  5. Edit… · Duplicate · Copy as URL
  6. —
  7. Clear query history… · then, for SQLite, the Scripts items (`:362-382`)
  8. —
  9. Delete… (danger, last)
- Object menus (`node_menu`):
  - `Database`, `Schema`, `Object` with `opens_data(kind)` (table, view, materialized view, foreign table) get "New ▸ [Query console]" first, then a separator, then the existing items unchanged.
  - `Group`, `BuiltIn`, `Contributed` and column rows are unchanged.
  - The submenu row runs `console.new_for_selection`; Task 1's `context_of_selection` reads the cursor row, which `open_node_menu` already moved (`actions.rs:810`).
- Fluent IDs:
  - `hv-menu-new` = New
  - `hv-menu-query-console` = Query console
  - `hv-conn-menu-new-connection` = Connection…
  - `hv-conn-menu-new-from-url` = Connection from URL…
  - `hv-conn-menu-refresh` = Refresh
  - Reused: `hv-conn-menu-connect`, `hv-conn-menu-disconnect` (`:214-215`).

- [ ] **Step 1: Write the failing tests.**

```rust
// crates/ui/hacivat-ui/tests/menu_submenu.rs
#[gpui::test] fn right_arrow_opens_the_submenu_and_left_returns_to_its_row(cx) {
    // items: [A, New ▸ [X, Y], B]; highlight New; "right" → child focused, X highlighted;
    // "left" → child gone, parent.selected() == Some(1), parent anchor unchanged
}
#[gpui::test] fn choosing_in_the_submenu_emits_chosen_from_the_parent(cx) {
    assert_eq!(events(vcx), [PopupMenuEvent::Chosen("y".into())]);
}
#[gpui::test] fn submenu_flips_left_at_the_window_edge_and_keeps_its_side(cx) { /* side fixed after rows change */ }
#[gpui::test] fn escape_in_the_submenu_closes_only_the_submenu(cx) {}
#[gpui::test] fn submenu_row_with_no_selectable_child_is_disabled(cx) {}
// crates/app/hacivat-app/tests/connections_explorer.rs (context_menu_items, named update)
assert_eq!(menu_items(vcx), ["New ▸", "—", "Connect", "Disconnect", "Query console", "Refresh", "—",
    "Edit…", "Duplicate", "Copy as URL", "—", "Clear query history…", "—", "Delete…"]);
// crates/app/hacivat-app/tests/explorer_toolbar.rs
#[gpui::test] fn connection_menu_greys_connect_or_disconnect_by_state(cx) {
    // disconnected: Connect enabled, Disconnect disabled with hint "Not connected"; connected: the reverse
}
#[gpui::test] fn read_only_store_greys_the_new_submenu_rows(cx) {                   // RF 2
    open_submenu(vcx, "New");
    assert_eq!(disabled_rows(vcx), ["Connection…", "Connection from URL…"]);
    assert!(!row(vcx, "Query console").disabled);
}
#[gpui::test] fn sqlite_connection_menu_keeps_scripts_items_before_delete(cx) { /* Scripts group, then — Delete… last */ }
// crates/app/hacivat-app/tests/explorer_actions.rs
#[gpui::test] fn schema_table_and_view_menus_lead_with_new_query_console(cx) {
    for label in ["public", "users", "active_users"] { assert_eq!(menu_lines(vcx, &menu_of(vcx, label))[0], "New ▸"); }
    assert_ne!(menu_lines(vcx, &menu_of(vcx, "id" /* a column */))[0], "New ▸");
}
#[gpui::test] fn new_query_console_from_a_table_row_opens_in_its_schema(cx) {
    // choose New ▸ Query console on app.audit.log: a console bound to app-dev, SET search_path TO audit sent once
}
```

- [ ] **Step 2: Run and see them fail.**
  `cargo test -p hacivat-ui --features scene-check --test menu_submenu`; `cargo test -p hacivat-app --features scene-check,pseudo --test connections_explorer context_menu_items --test explorer_actions --test explorer_toolbar menu`.

- [ ] **Step 3: Implement.**
  - `menu.rs`:
    - add the `submenu` field (and to `separator()`, `:101-119`);
    - render a `ChevronRight` 12 px in the keys column;
    - `child: Option<(usize, Entity<PopupMenu>, Side)>`;
    - `on_key_down` routes `right`, `left` and `escape`;
    - forward the child's events.
  - Build both menus with `reasons::command_item`. Remove the duplicate `item` closures (`explorer.rs:337-351`, `actions.rs:600-622`), keeping `item_if_enabled`'s hide-when-disabled behaviour for PO-Q16 rows.

- [ ] **Step 4: Run and see them pass.** Run the Step 2 commands, then `--test results_menu --test scripts_projection --test explorer_tree`, the other menu users, to confirm nothing regressed.

- [ ] **Step 5: Commit** with `feat(explorer): DataGrip-style connection and object menus with a New submenu (xtb-t3)`.

---

## Task 4: Engine marks

**Files:**
- Create:
  - `crates/ui/hacivat-ui-core/assets/icons/hacivat/engine-postgresql.svg`, `engine-mysql.svg`, `engine-mariadb.svg`, `engine-sqlite.svg`
  - `crates/ui/hacivat-ui-core/assets/icons/hacivat/NOTICE.md`
- Modify:
  - `crates/ui/hacivat-ui-core/src/assets.rs` (`:139-162`: a `HACIVAT_ICONS` table serving `hv-mark` and the four marks, listed by `list`)
  - `crates/ui/hacivat-ui/src/icon.rs` (`## xtb-t4-marks`)
  - `crates/ui/hacivat-ui/src/tree/mod.rs` (`TreeRowData`, `:167-232`)
  - `crates/ui/hacivat-ui/src/tree/view/row.rs` (icon at `:411-424`)
  - `crates/ui/hacivat-ui/src/segmented.rs` (`SegmentContent`, `:32-42`, and its matches at `:191-230`)
  - `crates/app/hacivat-app/src/explorer/adapter.rs` (`profile_row`, `:1459-1470`)
  - `crates/app/hacivat-app/src/connections/explorer.rs` (`profile_input`, `:460-478`)
  - `crates/app/hacivat-app/src/connections/capsule.rs` (new `engine_icon`, `engine_tip`)
  - `crates/app/hacivat-app/src/connections/dialog/form.rs` (`:1450-1468`)
  - `DESIGN.md` (`### Explorer Tree` and `### Connection Flow (M2a)`)
  - `locales/{en,tr}/hacivat-ui.ftl`
- Tests:
  - `crates/app/hacivat-app/tests/explorer_toolbar.rs`, `crates/app/hacivat-app/tests/connection_dialog.rs`
  - `crates/ui/hacivat-ui/tests/tree.rs`
  - `crates/app/hacivat-app/tests/m3b_routing.rs:876` (`IconName::ALL` assets load; no edit expected)

**Interfaces:**
- Consumes: `DbmsKind` (`hacivat-proto/src/lib.rs:37`), `LiveInfo.server: ServerInfo { product, version: Option<SemVerLoose>, raw_version }` (`hacivat-driver/src/server.rs:90`).
- Produces:
  ```rust
  // icon.rs
  IconName::EnginePostgres => "icons/hacivat/engine-postgresql.svg",
  IconName::EngineMySql    => "icons/hacivat/engine-mysql.svg",
  IconName::EngineMariaDb  => "icons/hacivat/engine-mariadb.svg",
  IconName::EngineSqlite   => "icons/hacivat/engine-sqlite.svg",
  // tree/mod.rs
  pub struct TreeRowData { /* existing */ pub icon_tip: Option<SharedString> } // hover tooltip on the kind icon only
  // segmented.rs
  pub enum SegmentContent { /* existing */ Mark(IconName, SharedString) } // icon, then the name as data
  // capsule.rs
  pub fn engine_icon(kind: DbmsKind) -> IconName; // PG family → EnginePostgres; MySql|TiDb → EngineMySql;
                                                  // MariaDb → EngineMariaDb; Sqlite → EngineSqlite; else Database
  pub fn engine_tip(cx: &App, p: &Profile, info: Option<&LiveInfo>) -> SharedString;
  ```
- Engine marks:
  - Four marks, one per engine the app offers (`connections/dialog/mod.rs:535` `ENGINES`: Postgres, MySql, MariaDb, Sqlite). Each is drawn from scratch: a geometric single-colour mark on the 16×16 grid with `currentColor` strokes. The stroke weight follows the Lucide set (1.6 at 24, so about 1.1 at 16).
  - Each is recognisable by one engine-evoking motif, not by any vendor shape:
    - PostgreSQL: a cylinder whose top ellipse ends in a curled trunk stroke.
    - MySQL: a cylinder under a single fin arc.
    - MariaDB: a cylinder under a rounded head-and-whisker arc.
    - SQLite: a file outline with a quill stroke.
  - `NOTICE.md` states for each file: "drawn for Hacivat, no vendor artwork used or traced", the date, and that the marks are tinted like every icon (`text_2`, blue while selected).
  - The design call on the exact motifs is the builder's, reviewed in the Task 5 shots.
- Profile row:
  - `row.icon = Some(engine_icon(engine))` replaces `FileCode` and `Database`.
  - `row.icon_tip = Some(engine_tip(..))`.
  - `meta` is `None` where it was `engine()` (`explorer.rs:460-478`), so the latency and the marks stay.
  - The engine name joins `words` (the a11y description), since the right-side word is gone.
- Fluent IDs:
  - `hv-explorer-engine-tip` = `{ $engine }`
  - `hv-explorer-engine-tip-version` = `{ $engine } { $version }` (`$version` is `raw_version`'s first token, else `major.minor`)

- [ ] **Step 1: Write the failing tests.**

```rust
// crates/app/hacivat-app/tests/explorer_toolbar.rs
#[gpui::test] fn profile_rows_show_their_engine_mark_and_no_engine_word(cx) {
    // list over PG, MySQL, MariaDB, SQLite (explorer::fixtures shape)
    let icons: Vec<_> = root_rows(vcx).iter().map(|r| r.data.icon).collect();
    assert_eq!(icons, [Some(EnginePostgres), Some(EngineMySql), Some(EngineMariaDb), Some(EngineSqlite)]);
    for r in root_rows(vcx) { assert!(r.data.meta.as_deref().is_none_or(|m| !["PostgreSQL","MySQL","MariaDB","SQLite"].contains(&m))); }
    assert!(root_rows(vcx)[0].data.a11y_description.as_deref().unwrap().contains("PostgreSQL"));
}
#[gpui::test] fn engine_tip_adds_the_server_version_when_connected(cx) {
    assert_eq!(row_of(vcx, "a").icon_tip.as_deref(), Some("PostgreSQL"));
    connect(vcx, "a");
    assert_eq!(row_of(vcx, "a").icon_tip.as_deref(), Some("PostgreSQL 16.4")); // fake ServerInfo
    assert!(row_of(vcx, "a").meta.is_some(), "latency stays");
}
// crates/ui/hacivat-ui/tests/tree.rs
#[gpui::test] fn icon_tip_shows_on_icon_hover_only(cx) { /* hover hv-tree-icon-<key> → Tip; hover name → row tooltip */ }
// crates/app/hacivat-app/tests/connection_dialog.rs
#[gpui::test] fn engine_selector_draws_each_engine_mark_with_its_name(cx) {
    icon_record(); vcx.run_until_parked(); /* force a frame */
    let drawn: Vec<_> = icon_take().into_iter().map(|d| d.name).collect();
    for m in [EnginePostgres, EngineMySql, EngineMariaDb, EngineSqlite] { assert!(drawn.contains(&m), "{m:?}"); }
    assert!(registry_frame(vcx).iter().any(|r| &*r.text == "PostgreSQL" && r.source == TextSource::Data));
}
// crates/ui/hacivat-ui-core/src/assets.rs (unit)
#[test] fn bundled_icons_include_the_engine_marks() { /* load each path; contains "currentColor"; no <image>, no fill colour literal */ }
```

- [ ] **Step 2: Run and see them fail.**
  `cargo test -p hacivat-app --features scene-check,pseudo --test explorer_toolbar engine --test connection_dialog engine_selector`; `cargo test -p hacivat-ui --features scene-check --test tree icon_tip`; `cargo test -p hacivat-ui-core bundled_icons`.

- [ ] **Step 3: Implement.** Draw the SVGs, then do the asset table, the `IconName` rows, the `icon_tip` render (a hover target wrapping the icon with `.tooltip(Tip::view)`), the `Mark` segment (icon 12 px, then a `Verbatim` label) and the adapter and explorer changes. In `DESIGN.md`, add: "Engine marks: own drawn single-colour marks, one per engine, in place of the profile row's kind icon and beside each engine in the connection dialog; tooltip gives the engine and, connected, its server version."

- [ ] **Step 4: Run and see them pass.** Run the Step 2 commands, then `--test connections_explorer --test explorer_tree --test m3b_routing` (every `IconName` asset loads).

- [ ] **Step 5: Commit** with `feat(explorer): own engine marks on profile rows and in the engine selector (xtb-t4)`.

---

## Task 5: Shots

**Files:**
- Modify:
  - `crates/app/hacivat-app/tests/shots/m4b.rs`: new `M4b` variants under `## xtb-t5-shots`, appended to `M4B_STATES` (`:183`, size 45 → 53), plus their `name()`, `open` and `steps`.
  - `crates/app/hacivat-app/tests/shots.rs`: the surface marker paths for the new states, and the matrix count comments at `:2507-2538`, which move automatically with `M4B_STATES.len()`.
  - `crates/app/hacivat-app/src/connections/explorer.rs` `fixtures` (`:1651-1773`): `toolbar_fixture`, `narrow_toolbar_fixture`, `engines_fixture`.

**Interfaces:**
- Consumes: Tasks 1–4. `Workspace::set_explorer_width` (Task 2, `test-support`; the shots feature enables `hacivat-ui-core/test-support`, so gate the seam on `any(feature = "test-support", feature = "shots")`).
- Produces: eight states, each rendered by the existing matrix at 1280×800 and 960×600, dark and light, in `en`, `tr`, `en-XA` and `tr-XT`.

  | State | Name | What it shows |
  |---|---|---|
  | `ExplorerToolbar` | `explorer-toolbar` | Default width. A connected PG profile selected: Connect disabled, Disconnect enabled. |
  | `ExplorerToolbarTip` | `explorer-toolbar-tip` | The disabled Connect's tooltip open ("Connect: Already connected"). |
  | `ExplorerToolbarNarrow` | `explorer-toolbar-narrow` | Explorer at 180 px with ⋯ open: Locate, Expand all, Collapse all, lowest first. |
  | `ExplorerToolbarMin` | `explorer-toolbar-min` | Explorer at `MIN_TILE_PX` with ⋯ open: every row but New ▾, disabled ones with their reasons. |
  | `ExplorerConnMenu` | `explorer-conn-menu` | The connection menu with New ▸ open. |
  | `ExplorerSchemaMenu` | `explorer-schema-menu` | A schema row's menu with New ▸ Query console open. |
  | `ExplorerEngineMarks` | `explorer-engine-marks` | PG, MySQL, MariaDB and SQLite rows, one connected, its engine tooltip open with the version. |
  | `DialogEngineMarks` | `dialog-engine-marks` | The new-connection dialog's engine selector with the four marks. |

- Existing shots that change on purpose: `explorer-list`, `explorer-menu` and every M4 and M4b explorer state. Profile rows lose the engine word and gain marks, the toolbar row appears, and the light filter area loses its white. The PO reviews them in one pass.

- [ ] **Step 1: Write the failing check.** Add the states to `M4B_STATES`, each with a surface marker the frame must show:
  - toolbar states: `hacivat-ui/src/toolbar.rs` (the ⋯ menu) or the explorer's `explorer-tb-*` buttons;
  - menu states: `hacivat-ui/src/menu.rs`;
  - `ExplorerEngineMarks`: the tree's `hv-tree-icon-<key>`;
  - `DialogEngineMarks`: `segmented.rs`.

  `the_matrix_covers_every_surface_locale_and_theme` fails until `open` and `steps` exist.

- [ ] **Step 2: Run and see it fail.** `cargo test -p hacivat-app --features shots --test shots` (self-checks).

- [ ] **Step 3: Implement** the fixtures and steps. Each step waits until its state shows (the m4b pattern, `Step` from `shots/m3a.rs`): the probe's `by_bar` overflow, `layer_ids == ["menu"]` with the child open, a tooltip visible.

- [ ] **Step 4: Run the render and the frame checks.**
  `cargo test -p hacivat-app --features shots --test shots -- --ignored explorer-toolbar explorer-conn-menu explorer-schema-menu explorer-engine-marks dialog-engine-marks explorer-list explorer-menu`. Every frame passes checks (a)–(h): pseudo brackets, nothing clipped, ≥ 11 px, One Filled Badge, no escaped isolation marks. Then look at the light PNGs of `explorer-toolbar` and confirm no white slab behind the filter.

- [ ] **Step 5: Commit** with `test(shots): explorer toolbar, overflow, menus and engine marks in every theme and locale (xtb-t5)`. Hand the PNG list to the controller for the PO's review.

---

## Self-review (done before hand-off)

- **Spec coverage:**
  - toolbar order 1–9, tooltips with name and chord, disabled reason, ⋯ overflow (Task 2);
  - New ▾ items (Task 2);
  - Connect, Disconnect, Query console with context, Refresh's else-branch, Locate (console and script today; `LocateTarget` is the M6 seam), Expand all loaded only, Collapse all (Task 1);
  - the double-click and Enter rule (Task 1);
  - connection menu in the spec's order, with New ▸ (Task 3);
  - object rows' New ▸ Query console (Task 3);
  - engine marks replacing the left icon, tooltip with version, engine word removed, dialog selector (Task 4);
  - light-theme fix (Task 2);
  - EN and TR strings in every task;
  - tests for every command, the double-click rules and the overflow (Tasks 1–3);
  - shots (Task 5).
- **Names used across tasks:**
  - `connection.connect`, `connection.disconnect`, `connection.open`, `connection.new_menu`;
  - `console.new_for_selection`;
  - `explorer.refresh`, `explorer.locate_active`, `explorer.expand_all`, `explorer.collapse_all`;
  - `reasons::{command_item, command_tip, disabled_reason}`;
  - `TOOL_BUTTONS`, `TOOLBAR_ID`, `open_new_menu`, `new_menu_items`;
  - `ConsoleContext`, `context_of_selection`, `open_in_context`;
  - `LocateTarget`, `live::{opens_without_reading, reveal_context}`;
  - `MenuItemSpec::submenu`, `TreeRowData::icon_tip`, `SegmentContent::Mark`, `engine_icon`, `engine_tip`.
- **Order:**
  - Task 1 first.
  - Tasks 2 and 3 consume its commands and reasons, and may run in parallel. They share `explorer.rs`, `connections_explorer.rs` and the FTL files as append-only blocks.
  - Task 4 is independent and can run beside Task 1. Its `icon.rs` and `assets.rs` blocks are append-only beside Task 2's.
  - Task 5 runs last.
