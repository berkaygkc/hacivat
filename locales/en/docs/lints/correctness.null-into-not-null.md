# `correctness.null-into-not-null`: NULL into a NOT NULL column

| | |
|---|---|
| Group | `correctness` |
| Default severity | `warning` |
| Analysis level | Catalog: off without a catalog snapshot |
| Dialects | all |
| Fix | None |

A literal `NULL` in `VALUES` for a column declared NOT NULL, where the server would refuse the row.

## Examples

Reported:

```sql
INSERT INTO customers(email, full_name) VALUES (NULL, 'Ada');
```

Not reported:

```sql
INSERT INTO customers(email, full_name) VALUES ('ada@example.com', 'Ada');
```

## Notes

Not reported where the server turns the NULL into a value or keeps the row: MySQL and MariaDB `AUTO_INCREMENT` and `TIMESTAMP` columns, `INSERT IGNORE`, multi-row inserts outside strict mode; SQLite rowid aliases, primary-key columns, `INSERT OR IGNORE`, and `OR REPLACE` into a column with a default.

## Turning it off

`-- hacivat-ignore correctness.null-into-not-null` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start correctness.null-into-not-null` … `-- hacivat-ignore-end correctness.null-into-not-null` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
