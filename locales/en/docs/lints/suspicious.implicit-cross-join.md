# `suspicious.implicit-cross-join`: Implicit cross join

| | |
|---|---|
| Group | `suspicious` |
| Default severity | `info` (a weak warning) |
| Analysis level | Semantic |
| Dialects | all |
| Fix | None |

Tables joined with a comma in FROM that no WHERE condition links, so every row of one pairs with every row of the other. A weak warning: a cross join is sometimes what you want; write `CROSS JOIN` to say so.

## Examples

Reported:

```sql
SELECT * FROM customers, orders;
```

Not reported:

```sql
SELECT * FROM customers c, orders o WHERE o.customer_id = c.id;
SELECT * FROM customers CROSS JOIN orders;
```

## Notes

A column the resolver cannot place may link anything, so then nothing is reported; `LATERAL` subqueries and table functions are never reported.

## Turning it off

`-- hacivat-ignore suspicious.implicit-cross-join` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start suspicious.implicit-cross-join` … `-- hacivat-ignore-end suspicious.implicit-cross-join` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
