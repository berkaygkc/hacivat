# `correctness.insert-values-count`: Wrong number of values

| | |
|---|---|
| Group | `correctness` |
| Default severity | `error` |
| Analysis level | Catalog: off without a catalog snapshot |
| Dialects | all |
| Fix | None |

An `INSERT` row (or `INSERT … SELECT`) with more or fewer values than the columns it writes: the listed columns, or, without a list, the table's columns.

## Examples

Reported:

```sql
INSERT INTO warehouses(code, name) VALUES ('A');
```

Not reported:

```sql
INSERT INTO warehouses(code, name) VALUES ('A', 'Main');
```

## Notes

Without a column list, PostgreSQL, MySQL and MariaDB accept fewer values (the first columns are written), so only too many values are reported there.

## Turning it off

`-- hacivat-ignore correctness.insert-values-count` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start correctness.insert-values-count` … `-- hacivat-ignore-end correctness.insert-values-count` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
