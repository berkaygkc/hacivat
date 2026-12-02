# `destructive.delete-without-where`: DELETE without WHERE

| | |
|---|---|
| Group | `destructive` |
| Default severity | `warning` |
| Analysis level | Syntax |
| Dialects | all |
| Fix | None |

A `DELETE` with no WHERE clause: it deletes every row of the table. The same reason the safety check gives before running it (SQL-SAFE-07 `NoWhere`): running it still asks for confirmation.

## Examples

Reported:

```sql
DELETE FROM audit_log;
WITH x AS (SELECT 1) DELETE FROM audit_log;
```

Not reported:

```sql
DELETE FROM audit_log WHERE happened_at < now() - interval '1 year';
```

## Turning it off

`-- hacivat-ignore destructive.delete-without-where` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start destructive.delete-without-where` … `-- hacivat-ignore-end destructive.delete-without-where` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
