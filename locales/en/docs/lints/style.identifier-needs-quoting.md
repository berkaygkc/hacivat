# `style.identifier-needs-quoting`: Identifier needs quoting

| | |
|---|---|
| Group | `style` |
| Default severity | `warning` |
| Analysis level | Syntax (also on statements with syntax errors) |
| Dialects | PostgreSQL, MySQL, MariaDB, SQLite |
| Fix | Safe: `identifier-needs-quoting.quote` quotes the word as the server stores the name (`"select"` on PostgreSQL and SQLite, backticks on MySQL and MariaDB; PostgreSQL folds the bare word to lower case first). The fix is verified. On SQLite it is offered only when the catalog shows the quoted name exists: SQLite reads a `"…"` that names no column as a string, so `WHERE "all" <> 1` would keep every row. |

A reserved word written without quotes where a name goes: the server refuses it.

## Examples

Reported:

```sql
CREATE TABLE "select"(id int);
SELECT * FROM select;
```

Not reported:

```sql
SELECT * FROM "select";
```

## Turning it off

`-- hacivat-ignore style.identifier-needs-quoting` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start style.identifier-needs-quoting` … `-- hacivat-ignore-end style.identifier-needs-quoting` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
