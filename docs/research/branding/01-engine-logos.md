# Database engine logos: assets, artwork licences, trademark terms

Researched 2026-12-01 for the explorer slice (engine marks on connection rows and in the engine selector). This is not legal advice. Sources are listed at the end.

## Key point

The artwork licence and permission to use the trademark are separate questions.

- A free artwork licence covers copyright only. Examples: SQLite's public-domain art, Simple Icons' CC0 redraws, Devicon (MIT), the MariaDB Foundation logo (CC-BY-SA).
- None of these grants trademark rights. Simple Icons' DISCLAIMER and Devicon's README both say so.
- Nominative (referential) use reliably covers engine **names** (e.g. the tooltip "PostgreSQL").
- **Logos** are weaker ground: most vendors require permission for them.

## Per engine

| Engine | Official asset | Artwork licence | Trademark owner | Use in our UI | Conditions / contact |
|---|---|---|---|---|---|
| PostgreSQL | wiki.postgresql.org/wiki/Logo, e.g. `PostgreSQL_logo.3colors.svg`, `PostgreSQL_logo.1color_blue.svg` (Slonik = icon-only mark) | none stated; the trademark policy governs | PostgreSQL Community Association of Canada | Yes in practice. Strictly, logo use (and showing it beside other logos) needs approval | Ask board@lists.postgres.ca. Use unmodified (colour or B/W). Notice: "Postgres, PostgreSQL and the Slonik Logo are trademarks or registered trademarks of the PostgreSQL Community Association of Canada, and used with their permission." |
| MySQL | mysql.com/about/legal/logos.html (EPS/PNG, no SVG) | Oracle proprietary | Oracle | **No** without a written agreement ("may only be used by MySQL representatives and companies having a written agreement") | Neutral glyph + "MySQL". Ask trademar_us@oracle.com |
| MariaDB | mariadb.com/about-us/logos (Corporation sea lion); mariadb.org Foundation logo | Corporation: proprietary. Foundation: CC-BY-SA 4.0, but "Don't use it to refer to other MariaDB … entities" | MariaDB plc | **Unclear**: ask first | Neutral glyph until permission. Ask marketing@mariadb.com / foundation@mariadb.org |
| SQLite | sqlite.org/images/sqlite370_banner.svg (crop to the feather mark) | public domain (D. R. Hipp; Commons) | Hipp, Wyrick & Company, Inc. (word mark reg. 3451983; drh: logo "is a registered trademark") | Yes, low risk | Unmodified apart from cropping the wordmark. Notice: "SQLite is a registered trademark of Hipp, Wyrick & Company, Inc." |
| SQL Server (later) | — | proprietary | Microsoft | **No** ("can never be used without an express license"; Simple Icons removed MS icons after legal contact) | Neutral glyph + text |
| Oracle (later) | — | proprietary | Oracle | **No** (written authorisation required) | Neutral glyph + text |
| ClickHouse (later) | repo `website/images/logo-clickhouse.svg` | proprietary | ClickHouse, Inc. | **No** without a licence ("word mark, but not the logo") | trademarks@clickhouse.com |
| Redis (later) | brand.redis.io | proprietary | Redis Ltd. | Probably yes ("identify Redis … truthful, fair") | Unmodified; notice; never for Valkey; our brand more prominent |
| MongoDB (later) | brandfolder.com/mongodb/press-kit | proprietary | MongoDB, Inc. | Probably yes ("identify and distinguish MongoDB products") | Unmodified leaf, no recolour; ®; ask trademark@mongodb.com |

## What other tools do

- **DBeaver** (Apache-2.0) ships vendor PNG icons per plugin, MySQL, MariaDB and Oracle included. It has no NOTICE credit for them.
- **Beekeeper Studio** uses Simple Icons and Devicon artwork. It recolours them monochrome, which conflicts with several no-recolour rules. Its ATTRIBUTIONS.md has a good general line: "These licenses cover the icon artwork only. The logos themselves remain the trademarks of their respective owners, and are used here solely to identify the database each connection points to."
- **pgAdmin** is a PostgreSQL project, so it is covered by the project's own rights.
- **DataGrip and TablePlus** show vendor logos. Their agreements are not public.

## Implementation rules, whatever we ship

- Use the official colour files, never recoloured. In dark themes, use the vendor's own reversed variant.
- Always name the engine in the tooltip.
- Add an About/NOTICE section with each vendor's required notice, plus the general line above.
- Never use engine logos in Hacivat branding or marketing.
- Use one consistent neutral fallback glyph for engines without a cleared logo.

## Uncertain points

- Oracle's logo page returned 403. Those findings come from search snippets.
- No registration record was found for the SQLite logo; the "registered trademark" claim rests on drh's statement.
- MongoDB's "prior written consent" clause was seen only in a search snippet.
- The Redis asset portal could not be opened.
- EU and Turkish referential-use exceptions favour word marks; how they apply to logos was not verified.

## Sources

- postgresql.org/about/policies/trademarks
- wiki.postgresql.org/wiki/Logo
- mysql.com/about/legal/logos.html
- oracle.com/legal/logos
- mariadb.com/trademarks
- mariadb.com/about-us/logos
- mariadb.org/about
- mariadb.org/en/trademark
- github.com/MariaDB/.github
- sqlite.org/copyright.html
- sqlite.org/forum/forumpost/8b24aa8189
- commons.wikimedia.org/wiki/File:SQLite370.svg
- trademarks.justia.com/771/04/sqlite-77104711.html
- microsoft.com/en-us/legal/intellectualproperty/trademarks
- github.com/simple-icons/simple-icons/issues/11236
- clickhouse.com/legal/trademark-policy
- redis.io/legal/trademark-guidelines
- mongodb.com/legal/trademark-usage-guidelines
- mongodb.com/company/newsroom/brand-resources
- Simple Icons: DISCLAIMER, CONTRIBUTING (Forbidden Brands), LICENSE (CC0)
- Devicon README
- The dbeaver, beekeeper-studio and pgadmin4 repositories
