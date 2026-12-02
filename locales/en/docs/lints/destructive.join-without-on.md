# `destructive.join-without-on`: Join without a condition on the target

| | |
|---|---|
| Group | `destructive` |
| Default severity | `warning` |
| Analysis level | Syntax |
| Dialects | PostgreSQL, MySQL, MariaDB (where UPDATE and DELETE take joins) |
| Fix | None |

An `UPDATE` or `DELETE` over a join whose conditions never limit the rows of the table it changes, so every row can change. The same reason the safety check gives (SQL-SAFE-07 `JoinWithoutOn`).

## Examples

Reported:

```sql
-- MySQL
DELETE o FROM orders o JOIN customers c;
```

Not reported:

```sql
-- MySQL
DELETE o FROM orders o JOIN customers c ON c.id = o.customer_id WHERE c.is_active = 0;
```

## Turning it off

`-- hacivat-ignore destructive.join-without-on` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start destructive.join-without-on` … `-- hacivat-ignore-end destructive.join-without-on` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
