# `correctness.missing-group-by`: Column missing from GROUP BY

| | |
|---|---|
| Group | `correctness` |
| Default severity | `warning` |
| Analysis level | Semantic |
| Dialects | all |
| Fix | None |

A select list with an aggregate and a plain column, and no GROUP BY.

## Examples

Reported:

```sql
SELECT city, count(*) FROM customers;
```

Not reported:

```sql
SELECT city, count(*) FROM customers GROUP BY city;
```

## Notes

On MySQL and MariaDB it is reported only when the session's `sql_mode` is known to hold `ONLY_FULL_GROUP_BY`. SQLite accepts such queries; one setting turns the rule off there.

## Turning it off

`-- hacivat-ignore correctness.missing-group-by` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start correctness.missing-group-by` … `-- hacivat-ignore-end correctness.missing-group-by` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
