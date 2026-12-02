# `correctness.set-op-column-count`: Set operation column count differs

| | |
|---|---|
| Group | `correctness` |
| Default severity | `error` |
| Analysis level | Semantic |
| Dialects | all |
| Fix | None |

A query of `UNION`, `INTERSECT` or `EXCEPT` that returns a different number of columns than the first one, when every width is known from the text.

## Examples

Reported:

```sql
SELECT 1 UNION SELECT 2, 3;
```

Not reported:

```sql
SELECT 1 UNION SELECT 2;
```

## Turning it off

`-- hacivat-ignore correctness.set-op-column-count` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start correctness.set-op-column-count` … `-- hacivat-ignore-end correctness.set-op-column-count` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
