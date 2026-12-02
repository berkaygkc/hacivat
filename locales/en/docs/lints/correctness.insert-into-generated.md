# `correctness.insert-into-generated`: Value for a generated column

| | |
|---|---|
| Group | `correctness` |
| Default severity | `warning` |
| Analysis level | Catalog: off without a catalog snapshot |
| Dialects | PostgreSQL, MySQL, MariaDB, SQLite |
| Fix | None |

A column in an `INSERT` column list that the server computes itself (a generated column, or `GENERATED ALWAYS AS IDENTITY` without `OVERRIDING`), unless every row gives it `DEFAULT`.

## Examples

Reported:

```sql
INSERT INTO order_items(order_id, line_no, line_total) VALUES (1, 1, 10);
```

Not reported:

```sql
INSERT INTO order_items(order_id, line_no, line_total) VALUES (1, 1, DEFAULT);
```

## Turning it off

`-- hacivat-ignore correctness.insert-into-generated` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start correctness.insert-into-generated` … `-- hacivat-ignore-end correctness.insert-into-generated` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
