# Database engine logos

PO ruling R-EX-10 (2026-12-01, the trademark risk accepted knowingly): the explorer's connection rows and the connection dialog's engine selector show each engine's official logo, as DBeaver and DataGrip do. The research behind it is `docs/research/branding/01-engine-logos.md`.

These logos are trademarks of their respective owners and are used only to identify the database each connection points to. They appear only inside the app's UI, beside the engine's name (the tooltip names it too); never in Hacivat's own branding or marketing. The artwork licences below cover the artwork only; none of them grants trademark rights.

The logos are never recoloured or reshaped. The only edits are listed per file: a crop to the mark (a wordmark removed), a backdrop that is not part of the logo removed, and the root `width`/`height`. GPUI rasterises an SVG image once, at its root size in device pixels, then scales that bitmap to the box it is drawn in: 28 px tall is the 14 px row icon on a 2x screen, drawn 1:1 there; elsewhere (the 12 px engine selector, a 1x screen) the bitmap is scaled down. On the dark themes every logo sits on a small light neutral tile of ours (the vendors' colours and thin outlines are too faint on the dark `side`), the logo itself unchanged. The one place that maps an engine to its logo is `engine_icon` in `crates/app/hacivat-app/src/connections/capsule.rs`; mapping an engine to `IconName::Database` there puts it back on the neutral glyph, which every engine without a logo keeps.

All files were fetched on 2026-12-01.

## `postgresql.svg`

- Source: https://wiki.postgresql.org/images/a/a4/PostgreSQL_logo.3colors.svg (from https://wiki.postgresql.org/wiki/Logo).
- Edits: the root `width`/`height` only (`432.071pt`/`445.383pt` to `27.16`/`28`, the same aspect). The file is the Slonik mark alone (no wordmark), in its three colours.
- Artwork licence: none stated; the PostgreSQL trademark policy governs.
- Trademark: Postgres, PostgreSQL and the Slonik Logo are trademarks or registered trademarks of the PostgreSQL Community Association of Canada.

## `sqlite.svg`

- Source: https://www.sqlite.org/images/sqlite370_banner.svg.
- Edits: cropped to the feather mark. The wordmark paths (`path23` to `path33`) and the banner's white background `rect366` are removed, the `viewBox` is set to the mark (`0.4 -0.4 43.6 46.3`) and the root size to `26.37`/`28`; the mark's paths, gradient and colours are untouched.
- Artwork licence: public domain (as the SQLite sources are).
- Trademark: SQLite is a registered trademark of Hipp, Wyrick & Company, Inc.

## `mysql.svg`

- Source: https://cdn.jsdelivr.net/npm/simple-icons@13.21.0/icons/mysql.svg (Simple Icons' redraw of the MySQL dolphin; Oracle publishes no SVG).
- Edits: the "MySQL" wordmark's subpaths (the six starting `M5.77 18.695`, `m4.017-4.08`, `m12.325 4.08`, `m-3.32.135`, `M15.5 17.588`, `m-1.658-.425`) are removed from the path's `d`, keeping the dolphin's two (its eye, `M16.405 5.501…`, and its body, whose relative `m9.382-5.852` becomes the same point written absolute, `M23.224 11.311`; the rest of both is byte for byte the original). The `viewBox` is set to the dolphin's bounds (`14 3.5 10 10`, tail included), the brand colour `#4479A1` set as the fill (Simple Icons ships the path uncoloured and lists this colour), and the root size to `28`/`28`.
- Artwork licence: CC0 1.0 (Simple Icons).
- Trademark: MySQL is a registered trademark of Oracle and/or its affiliates.

## `mariadb.svg`

- Source: https://cdn.jsdelivr.net/npm/simple-icons@13.21.0/icons/mariadb.svg (Simple Icons' redraw of the MariaDB plc sea-lion mark).
- Edits: the brand colour `#003545` set as the fill and the root size to `28`/`28`; the path is untouched.
- Artwork licence: CC0 1.0 (Simple Icons).
- Trademark: MariaDB is a trademark of MariaDB plc.
