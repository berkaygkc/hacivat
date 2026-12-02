# `correctness.null-comparison`: Comparison with NULL

| | |
|---|---|
| Group | `correctness` |
| Default severity | `warning` |
| Analysis level | Syntax |
| Dialects | all |
| Fix | Safe: `null-comparison.is-null` turns `= NULL` into `IS NULL`; `null-comparison.is-not-null` turns `<> NULL` and `!= NULL` into `IS NOT NULL`. The fix is verified: the fixed statement differs from the original only by that word. |

`x = NULL` and `x <> NULL` are never true (they are NULL), so a WHERE clause with them keeps no row. `==` counts only on SQLite, where it means `=`.

## Examples

Reported:

```sql
SELECT a FROM t WHERE b = NULL;
```

Not reported:

```sql
SELECT a FROM t WHERE b IS NULL;
SELECT a FROM t WHERE b <=> NULL;
```

## Notes

On MySQL and MariaDB, next to `||` (whose meaning depends on `sql_mode`), the fix is offered only once the session's `sql_mode` is known.

## Turning it off

`-- hacivat-ignore correctness.null-comparison` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start correctness.null-comparison` … `-- hacivat-ignore-end correctness.null-comparison` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
