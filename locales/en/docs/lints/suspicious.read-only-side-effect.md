# `suspicious.read-only-side-effect`: Side effect on a read-only connection

| | |
|---|---|
| Group | `suspicious` |
| Default severity | `error` |
| Analysis level | Syntax (the safety classifier's reading) |
| Dialects | all |
| Fix | None |

A statement the safety classifier says does more than read (it writes, changes the schema, runs an administrative command, or its effects cannot be read) on a connection marked read-only. Running it would be refused; the lint says so while you type.

## Examples

Reported:

```sql
-- on a read-only connection
UPDATE customers SET city = 'x' WHERE id = 1;
```

Not reported:

```sql
-- on a read-only connection
SELECT * FROM customers;
```

## Notes

It uses the classifier's own reading, so it agrees with what Run refuses, including a `SELECT` that calls a function with side effects.

## Turning it off

`-- hacivat-ignore suspicious.read-only-side-effect` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start suspicious.read-only-side-effect` … `-- hacivat-ignore-end suspicious.read-only-side-effect` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
