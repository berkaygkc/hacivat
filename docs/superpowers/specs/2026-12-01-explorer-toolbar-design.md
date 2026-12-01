# Explorer toolbar, menus and engine logos (short design)

Date: 2026-12-01. Status: approved by the PO in the 421578d4 demo session. Size: a small change (one slice).

## Intent

The PO wants the explorer to work like DataGrip's Database Explorer or SSMS's Object Explorer. Frequent actions become visible buttons and menu items, so users no longer guess what a double-click does.

Today a double-click toggles a connection, and the first connect opens a query editor. Both surprise the PO.

## Goals

- A toolbar row in the explorer.
- A fuller connection context menu.
- A double-click that never disconnects and never opens an editor.
- Engine logos on the rows.
- A light-theme background fix.

## Non-goals

- The table data view (WHERE/ORDER BY boxes, cell edit, Submit with DML preview). It stays in M6 (HV-EDIT), as the v1 spec says. The PO confirmed the order is unchanged: M5, then M6.
- New engines.
- Drag and drop in the tree.

## Anti-goals

- Toolbar buttons that behave differently from the same action in the menu or the palette.
- An "Expand all" that loads every catalog of a large server.
- Vendor logo copies, which carry a trademark risk in an open product.

## Approach

**Commands first.** Every button is a registered command. The toolbar, the context menus and the palette show the same command, with the same enabled state, disabled reason and shortcut.

Per-surface handlers were rejected: they drift apart.

## Design (as approved)

- **Toolbar.** One row under the "EXPLORER" title, above the filter field. Icon-only buttons, each with a tooltip giving the name and chord. A disabled button says why (e.g. "Select a connection"). When the explorer is narrow, the rightmost buttons move into a "⋯" overflow menu. Order:
  1. `+▾` New: Connection…, Connection from URL…, Import pg_service.conf…
  2. Connect: the selected connection.
  3. Disconnect: the selected connection.
  4. Query console: a new console on the selected connection, or on the selected database or schema node's context.
  5. Refresh: the selected node's subtree, else every connected profile.
  6. Separator.
  7. Locate: select and scroll to the active tab's counterpart in the tree.
     - Today: the script file, or the console's connection, database and schema.
     - From M6: the table data tab's table.
  8. Expand all: expands loaded nodes only, and never triggers a catalog load.
  9. Collapse all.
- **Double-click and Enter on a profile row.** When disconnected, it connects and expands. When connected, it toggles expand. It never disconnects and never opens a console.
- **Connection row menu**, modelled on DataGrip:
  - New ▸ Query console / Connection… / Connection from URL…
  - Connect · Disconnect · Query console · Refresh (Connect or Disconnect disabled per state)
  - Edit… · Duplicate · Copy as URL
  - Clear history · the existing Scripts items for SQLite
  - Delete… (danger, last)
- **Object rows.** Database, schema, table and view rows gain "New ▸ Query console", which opens with that database and schema context. Existing items stay.
- **Engine logos.** Our own drawn marks: recognisable, not copies.
  - The logo **replaces the existing left row icon** (the one glyph per row today, e.g. the database or SQLite file icon), so each row has a single icon showing its engine.
  - Hovering the logo shows the engine name, plus the server version when connected.
  - The engine word on the row's right goes; latency and status stay.
  - The same marks appear in the new-connection dialog's engine selector.
- **Light theme.** The explorer header and filter area currently sit on a solid white background. They move to the panel's own surface token (check DESIGN.md tokens).
- **All new strings** in EN and TR (TR marked "Review: PO").
- **Tests and shots**: tests for every command, the double-click rules and the overflow. Shots cover light and dark, EN, TR and pseudo, and the normal and narrow explorer widths.

## Left to the builder

- Default chords: DataGrip uses ⇧⌘L for Query console. Pick only collision-free chords that the Mac layout gate accepts; otherwise palette only.
- Exact icons for the toolbar glyphs (from the existing icon set where possible).
- The overflow breakpoint.
- How "Locate" maps console context to tree nodes.
