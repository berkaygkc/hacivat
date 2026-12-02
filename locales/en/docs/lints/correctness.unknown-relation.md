# `correctness.unknown-relation`: Unknown table or view

| | |
|---|---|
| Group | `correctness` |
| Default severity | `error` |
| Analysis level | Catalog: off without a catalog snapshot |
| Dialects | all |
| Fix | None |

A table, view or `INSERT` target that the catalog certainly does not have. The name is looked up as the server would look it up: the statement's CTEs, the session's search path, the tables the same script created before it, the catalog snapshot and the built-ins. When any of these is not known (a schema not loaded, a search path not known yet, an earlier statement whose effects could not be read), the rule says nothing: it reports only what is certain.

## Examples

Reported:

```sql
SELECT * FROM nope_table;
```

Not reported:

```sql
SELECT * FROM customers;
WITH x AS (SELECT 1) SELECT * FROM x;
```

## Turning it off

`-- hacivat-ignore correctness.unknown-relation` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start correctness.unknown-relation` … `-- hacivat-ignore-end correctness.unknown-relation` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
