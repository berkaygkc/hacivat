# Database engine marks

PO ruling R-EX-10 (2026-12-01, the trademark risk accepted knowingly): the explorer's connection rows and the connection dialog's engine selector show each engine's official mark, as DBeaver and DataGrip do. The research behind it is `docs/research/branding/01-engine-logos.md`.

PO ruling R-EX-11 (2026-12-01, after the release-build demo): the multi-colour logo files read as mush at row size (PostgreSQL's three-colour Slonik with its black outline, a hairline MySQL dolphin, all blurred by GPUI's image path, which rasterised a 28 px bitmap and scaled it). They are replaced by each mark's **single-colour silhouette**, Simple Icons' CC0 redraw, drawn like our monochrome icons: GPUI's `svg()` path renders it at the exact pixel size asked (16 px on a connection row, 14 px in the engine selector), tinted with the brand's own official colour. The colour is the brand's, so the mark is not recoloured. Where that colour keeps less than 3:1 against the theme's `side` (MariaDB's and SQLite's dark blues in the dark theme), the mark sits unmodified on a small light neutral tile of ours; it is never lightened (the research lists no light or reversed colour of either brand to use instead). PostgreSQL's and MySQL's blues keep 3:1 on the dark `side` and sit on it bare.

These marks are trademarks of their respective owners and are used only to identify the database each connection points to. They appear only inside the app's UI, beside the engine's name (the tooltip names it too); never in Hacivat's own branding or marketing. The artwork licence below (CC0 1.0) covers the artwork only; it grants no trademark rights (Simple Icons' DISCLAIMER says so).

The one place that maps an engine to its mark is `engine_icon` in `crates/app/hacivat-app/src/connections/capsule.rs`; mapping an engine to `IconName::Database` there puts it back on the neutral glyph, which every engine without a mark keeps. The brand colours are `IconName::engine_mark` in `crates/ui/hacivat-ui/src/icon.rs` (a test checks each file's one `fill` matches it).

All four files come from Simple Icons 16.39.0, fetched on 2026-12-01 from `https://cdn.jsdelivr.net/npm/simple-icons@16.39.0/icons/<slug>.svg`; each slug's colour is the `hex` of its entry in the same release's `data/simple-icons.json`. Simple Icons ships each path uncoloured, in a `0 0 24 24` box. Every file's edits: the brand colour set as the `fill` on the root (Simple Icons lists it, the file leaves it out); the path data is otherwise byte for byte Simple Icons'.

## `postgresql.svg`

- Source: Simple Icons `postgresql` (title "PostgreSQL", hex `4169E1`, source https://wiki.postgresql.org/wiki/Logo, guidelines https://www.postgresql.org/about/policies/trademarks/).
- Edits: the fill `#4169E1` only.
- Artwork licence: CC0 1.0 (Simple Icons).
- Trademark: Postgres, PostgreSQL and the Slonik Logo are trademarks or registered trademarks of the PostgreSQL Community Association of Canada.

## `mysql.svg`

- Source: Simple Icons `mysql` (title "MySQL", hex `4479A1`, source and guidelines https://www.mysql.com/about/legal/logos.html; Oracle publishes no SVG).
- Edits: the dolphin's subpaths only, no wordmark: the "MySQL" wordmark's subpaths (the six starting `M5.77 18.695`, `m4.017-4.08`, `m12.325 4.08`, `m-3.32.135`, `M15.5 17.588`, `m-1.658-.425`) are removed from the path's `d`, keeping the dolphin's two (its eye, `M16.405 5.501…`, and its body, whose relative `m9.382-5.852` becomes the same point written absolute, `M23.224 11.311`; the rest of both is byte for byte the original). The `viewBox` is set to the dolphin's bounds (`14 3.5 10 10`, tail included), and the fill `#4479A1`. The 16.39.0 path is the same as the 13.21.0 one this crop was first made from.
- Artwork licence: CC0 1.0 (Simple Icons).
- Trademark: MySQL is a registered trademark of Oracle and/or its affiliates.

## `mariadb.svg`

- Source: Simple Icons `mariadb` (title "MariaDB", hex `003545`, source and guidelines https://mariadb.com/about-us/logos/; the MariaDB plc sea-lion mark).
- Edits: the fill `#003545` only. In the dark theme it sits on the neutral tile (1.2:1 on the dark `side`).
- Artwork licence: CC0 1.0 (Simple Icons).
- Trademark: MariaDB is a trademark of MariaDB plc.

## `sqlite.svg`

- Source: Simple Icons `sqlite` (title "SQLite", hex `003B57`, source https://github.com/sqlite/sqlite/blob/43e862723ec680542ca6f608f9963c0993dd7324/art/sqlite370.eps; the feather mark).
- Edits: the fill `#003B57` only. In the dark theme it sits on the neutral tile (1.4:1 on the dark `side`).
- Artwork licence: CC0 1.0 (Simple Icons; the SQLite artwork it redraws is itself in the public domain).
- Trademark: SQLite is a registered trademark of Hipp, Wyrick & Company, Inc.

## Replaced (R-EX-10's files)

The first files (the PostgreSQL wiki's three-colour `PostgreSQL_logo.3colors.svg`, SQLite's `sqlite370_banner.svg` cropped to its gradient feather) are deleted; `mysql.svg` and `mariadb.svg` were already Simple Icons' and keep their paths.
