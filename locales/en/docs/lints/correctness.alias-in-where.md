# `correctness.alias-in-where`: Select alias used in WHERE

| | |
|---|---|
| Group | `correctness` |
| Default severity | `error` |
| Analysis level | Semantic |
| Dialects | PostgreSQL, MySQL, MariaDB, SQL Server, Oracle (SQLite allows it) |
| Fix | None |

A name in WHERE that is an alias of the same query's select list and no column of its tables. The server reads WHERE before the select list, so the alias does not exist there yet.

## Examples

Reported:

```sql
SELECT full_name AS n FROM customers WHERE n = 'Ada';
```

Not reported:

```sql
SELECT full_name AS n FROM customers WHERE full_name = 'Ada';
SELECT full_name AS n FROM customers ORDER BY n;
```

## Notes

When a table of the query has a column of the same name, WHERE reads that column and nothing is reported. When the tables' columns are not known, nothing is reported either. On MySQL and MariaDB a name that may be `_rowid` (the integer primary key) is never reported.

## Turning it off

`-- hacivat-ignore correctness.alias-in-where` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start correctness.alias-in-where` … `-- hacivat-ignore-end correctness.alias-in-where` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
