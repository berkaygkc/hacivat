# `correctness.ambiguous-column`: Ambiguous column

| | |
|---|---|
| Group | `correctness` |
| Default severity | `error` |
| Analysis level | Semantic |
| Dialects | all |
| Fix | Safe: `ambiguous-column.qualify` writes one of the tables' names before the column. One fix is offered per table that has the column, so you choose; "fix all" never chooses for you. |

An unqualified column that more than one table of the query has.

## Examples

Reported:

```sql
SELECT id FROM customers JOIN orders ON orders.customer_id = customers.id;
```

Not reported:

```sql
SELECT customers.id FROM customers JOIN orders ON orders.customer_id = customers.id;
```

## Turning it off

`-- hacivat-ignore correctness.ambiguous-column` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start correctness.ambiguous-column` … `-- hacivat-ignore-end correctness.ambiguous-column` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
