# `suspicious.unused-cte`: Unused CTE

| | |
|---|---|
| Group | `suspicious` |
| Default severity | `warning` |
| Analysis level | Semantic |
| Dialects | all |
| Fix | Unsafe: `unused-cte.remove` deletes the CTE (or the whole `WITH` when it is the only one). It is applied only when you choose it, never by "fix all". It is not offered when the CTE holds a comment. |

A CTE that nothing in the statement refers to.

## Examples

Reported:

```sql
WITH x AS (SELECT 1) SELECT 2;
```

Not reported:

```sql
WITH x AS (SELECT 1) SELECT * FROM x;
```

## Notes

A data-modifying CTE (PostgreSQL `WITH d AS (DELETE …)`) runs whether or not it is referenced, so it is never reported. A name that might be the CTE (a case-different spelling, a reference the resolver cannot place) counts as a use.

## Turning it off

`-- hacivat-ignore suspicious.unused-cte` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start suspicious.unused-cte` … `-- hacivat-ignore-end suspicious.unused-cte` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
