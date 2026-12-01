# Database engine logos

PO ruling R-EX-10 (2026-12-01, the trademark risk accepted knowingly): the explorer's connection rows and the connection dialog's engine selector show each engine's official logo, as DBeaver and DataGrip do. The research behind it is `docs/research/branding/01-engine-logos.md`.

These logos are trademarks of their respective owners and are used only to identify the database each connection points to. They appear only inside the app's UI, beside the engine's name (the tooltip names it too); never in Hacivat's own branding or marketing. The artwork licences below cover the artwork only; none of them grants trademark rights.

The logos are never recoloured or reshaped. The only edits are listed per file: a crop to the mark (a wordmark left out), a backdrop that is not part of the logo removed, and the root `width`/`height` (GPUI rasterises an SVG image at its own size, then scales it: 28 px tall is the 14 px it is drawn at on a 2x screen, so it is not resampled there). The one place that maps an engine to its logo is `engine_icon` in `crates/app/hacivat-app/src/connections/capsule.rs`; mapping an engine to `IconName::Database` there puts it back on the neutral glyph, which every engine without a logo keeps.

All files were fetched on 2026-12-01.

## `postgresql.svg` (light themes)

- Source: https://wiki.postgresql.org/images/a/a4/PostgreSQL_logo.3colors.svg (from https://wiki.postgresql.org/wiki/Logo).
- Edits: the root `width`/`height` only (`432.071pt`/`445.383pt` to `27.16`/`28`, the same aspect). The file is the Slonik mark alone (no wordmark), in its three colours.
- Artwork licence: none stated; the PostgreSQL trademark policy governs.
- Trademark: Postgres, PostgreSQL and the Slonik Logo are trademarks or registered trademarks of the PostgreSQL Community Association of Canada, and used with their permission.

## `postgresql-dark.svg` (dark themes)

- Source: https://wiki.postgresql.org/images/7/72/PostgreSQL_logo.1color_white.svg, the vendor's own one-colour white variant.
- Edits: the Inkscape page backdrop `rect3653` (a `#494ada` rectangle behind the drawing, not part of the logo) is removed, and the root `width`/`height` set as above; nothing else.
- Licence and trademark: as above.

## `sqlite.svg`

- Source: https://www.sqlite.org/images/sqlite370_banner.svg.
- Edits: cropped to the feather mark. The wordmark paths (`path23` to `path33`) and the banner's white background `rect366` are removed, and the `viewBox` is set to the mark (`0.4 -0.4 43.6 46.3`); the mark's paths, gradient and colours are untouched. On the dark themes it sits on a small neutral tile of ours (its navy feather is too dark on `side`), the logo itself unchanged.
- Artwork licence: public domain (as the SQLite sources are).
- Trademark: SQLite is a registered trademark of Hipp, Wyrick & Company, Inc.

## `mysql.svg`

- Source: https://cdn.jsdelivr.net/npm/simple-icons@13.21.0/icons/mysql.svg (Simple Icons' redraw of the MySQL dolphin; Oracle publishes no SVG).
- Edits: the brand colour `#4479A1` set as the fill (Simple Icons ships the path uncoloured and lists this colour), and the `viewBox` cropped to the dolphin (`14 2.6 10 10`), leaving the "MySQL" wordmark of the same path outside it; the path is untouched. On the dark themes it sits on a small neutral tile of ours (its thin outline in `#4479A1` is faint on `side` at 14 px), the logo itself unchanged.
- Artwork licence: CC0 1.0 (Simple Icons).
- Trademark: MySQL is a registered trademark of Oracle and/or its affiliates.

## `mariadb.svg`

- Source: https://cdn.jsdelivr.net/npm/simple-icons@13.21.0/icons/mariadb.svg (Simple Icons' redraw of the MariaDB plc sea-lion mark).
- Edits: the brand colour `#003545` set as the fill; the path is untouched. On the dark themes it sits on a small neutral tile of ours (its colour is too dark on `side`), the logo itself unchanged.
- Artwork licence: CC0 1.0 (Simple Icons).
- Trademark: MariaDB is a trademark of MariaDB plc.
