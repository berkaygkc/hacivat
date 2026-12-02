# `destructive.always-true-where`: WHERE that is always true

| | |
|---|---|
| Group | `destructive` |
| Default severity | `warning` |
| Analysis level | Syntax |
| Dialects | all |
| Fix | None |

An `UPDATE` or `DELETE` whose WHERE clause is true for every row (`1 = 1`, `TRUE`, `'a' = 'a'`, `NULL IS NULL`, `… OR 1 = 1`, a condition that reads no column of the table). The same reason the safety check gives (SQL-SAFE-07 `AlwaysTrue`).

## Examples

Reported:

```sql
UPDATE customers SET city = 'x' WHERE 1 = 1;
DELETE FROM audit_log WHERE NULL IS NULL;
```

Not reported:

```sql
UPDATE customers SET city = 'x' WHERE id = 1;
```

## Turning it off

`-- hacivat-ignore destructive.always-true-where` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start destructive.always-true-where` … `-- hacivat-ignore-end destructive.always-true-where` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
