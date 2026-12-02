# `correctness.unknown-column`: Unknown column

| | |
|---|---|
| Group | `correctness` |
| Default severity | `error` |
| Analysis level | Catalog: off without a catalog snapshot |
| Dialects | all |
| Fix | None |

A column reference that no table of the query has, when every table's columns are known.

## Examples

Reported:

```sql
SELECT nope FROM customers;
```

Not reported:

```sql
SELECT city FROM customers;
```

## Notes

On PostgreSQL a qualified `c.nope` may be a function call in attribute notation (`nope(c)`), so it is not reported. On SQLite a double-quoted name that is no column is read as a string, so it is not reported either.

## Turning it off

`-- hacivat-ignore correctness.unknown-column` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start correctness.unknown-column` … `-- hacivat-ignore-end correctness.unknown-column` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
