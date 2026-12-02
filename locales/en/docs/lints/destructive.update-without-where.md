# `destructive.update-without-where`: UPDATE without WHERE

| | |
|---|---|
| Group | `destructive` |
| Default severity | `warning` |
| Analysis level | Syntax |
| Dialects | all |
| Fix | None |

An `UPDATE` with no WHERE clause: it changes every row of the table. The same reason the safety check gives before running it (SQL-SAFE-07 `NoWhere`).

## Examples

Reported:

```sql
UPDATE customers SET city = 'x';
```

Not reported:

```sql
UPDATE customers SET city = 'x' WHERE id = 1;
```

## Turning it off

`-- hacivat-ignore destructive.update-without-where` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start destructive.update-without-where` … `-- hacivat-ignore-end destructive.update-without-where` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
