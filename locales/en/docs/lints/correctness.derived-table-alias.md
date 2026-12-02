# `correctness.derived-table-alias`: Derived table without an alias

| | |
|---|---|
| Group | `correctness` |
| Default severity | `error` |
| Analysis level | Syntax |
| Dialects | MySQL, MariaDB, PostgreSQL before 16 |
| Fix | Safe: `derived-table-alias.add-alias` adds `AS t1` (the first `tN` name the statement does not use). |

A subquery in FROM without an alias, which these servers refuse.

## Examples

Reported:

```sql
SELECT * FROM (SELECT 1);
```

Not reported:

```sql
SELECT * FROM (SELECT 1) AS t1;
```

## Notes

PostgreSQL 16 made the alias optional; with an unknown PostgreSQL version the rule says nothing.

## Turning it off

`-- hacivat-ignore correctness.derived-table-alias` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start correctness.derived-table-alias` … `-- hacivat-ignore-end correctness.derived-table-alias` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
