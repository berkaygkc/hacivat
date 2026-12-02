# `correctness.identifier-too-long`: Identifier longer than 63 bytes

| | |
|---|---|
| Group | `correctness` |
| Default severity | `warning` |
| Analysis level | Syntax |
| Dialects | PostgreSQL |
| Fix | None |

A name longer than 63 bytes. PostgreSQL silently keeps only the first 63 bytes, so two long names that start alike can name the same object.

## Examples

Reported:

```sql
SELECT 1 AS a_name_that_goes_on_and_on_well_past_the_sixty_three_byte_limit;
```

Not reported:

```sql
SELECT 1 AS a_short_name;
```

## Notes

Bytes, not characters: a letter such as `ş` takes two.

## Turning it off

`-- hacivat-ignore correctness.identifier-too-long` on its own line silences the rule for the next statement (after code on the same line: that line only); `-- hacivat-ignore-start correctness.identifier-too-long` … `-- hacivat-ignore-end correctness.identifier-too-long` silences a range. The rule's level (`off`, `info`, `warning`, `error`) is a setting, and a project's `.hacivat/sql.toml` can set it too.
