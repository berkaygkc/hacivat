# ADR 0010 — Language intelligence

- Status: Accepted (skeleton; later M5 tasks append `## m5-tNN — <topic>` sections)
- Date: 2026-12-01
- Scope: M5 (SQL-PARSE-02..04, SQL-SEM-01/02, SQL-RES-01..05, SQL-COMPL-01..05, SQL-LINT-01/02,
  SQL-FMT-01..03 in `docs/research/algorithms/10-…` to `13-…`; plan
  `docs/superpowers/plans/2026-12-01-m5-language-intelligence.md`, rulings R-M5-1 onwards)
- Number: M4 is 0008, M4b 0009, M5 0010 (cross-plan X-1, R-M4b-33).

## Context

M5 adds Hacivat's own lossless SQL parser, salsa-based semantics, completion, hover,
diagnostics, lint and the formatter. The classifier keeps libpg_query for PostgreSQL and moves the
other dialects from the interim `sqlparser` path to the own Strict parser with sqlparser as a
second opinion (Task 26, ADR 0005). Two constraints shape the crates: Karagöz must link the
parser, resolver and classifier without salsa (D-10, §5.1 rule 3), and no parse may run on a
thread whose stack Hacivat does not control (a stack overflow aborts the process).

## m5-t01a — crates, pins and the parse pool

### Crates (all `crates/sql`, Core layer)

| Crate | Holds | May depend on |
|---|---|---|
| `sql-syntax` | `SyntaxKind`, the rowan language and aliases, the typed AST, `StmtKind`, the own-tree visitors (R-M5-32), the machine `Diag` | `rowan`, `sql-lexer`, `sql-dialect`, `sql-text` |
| `sql-parser` | the event parser, limits, modes, grammars, `statement_head`, `parse_fragment`, the green cache, the parse pool, the own refinement oracle | `sql-syntax`, `sql-split` (oracle), `lru`, `twox-hash` |
| `sql-resolve` | scopes, resolution, `QueryShape`, effects, resolve modes, touched objects and the M8 facade | `sql-parser`, `sql-catalog`, `rpds`; never `sql-safety` |
| `sql-sema` | the salsa query graph, `Analysis` snapshots | `salsa` (exempt by name), `sql-resolve`, `sql-lint`, `sql-safety` |
| `sql-ide` | completion, hover, diagnostics aggregation, syntax roles, folds | `salsa` and `sql-sema` (exempt by name) |
| `sql-lint` | the lint engine and rules, salsa-free (R-M5-3) | `sql-resolve`; `sql-sema` in tests only |
| `sql-fmt` | the formatter and its verification, salsa-free | `sql-parser`, `sql-oracle-pg` (PG fingerprint); `sql-sema` in tests only |

`check-deps` enforces it: `SqlNotRuntimeFree` keeps salsa out of every `crates/sql` crate but
`sql-sema` and `sql-ide` (by name, ADR 0005 `m5-t01a`); `SemaOutsideApp` lets only `sql-ide`,
`hacivat-sql-editor` and the tests of `sql-lint`/`sql-fmt` depend on `sql-sema`, and no
`crates/core` crate reach it; `ResolveBelowSafety` keeps `sql-resolve` (dev edges included) off
`sql-safety`; `RowanOutsideSql` keeps `rowan` inside `crates/sql`. `sql-split` cannot depend on
`sql-parser` or `sql-resolve` (`sql-parser -> sql-split` for the refinement oracle would make a
cycle); the subquery candidate's oracle is built where both are reachable (Task 28).

### Pins (`Cargo.lock` is the record)

- `rowan =0.17.0`: the newest crates.io release (not the `0.18.0-alpha` git line; alg/10 §0.4
  "pin one"). MIT OR Apache-2.0.
- `salsa =0.28.7`, with `salsa-macros =0.28.7` and `salsa-macro-rules =0.28.7` pinned as
  workspace dependencies and held by direct edges from `sql-sema`. Task 1d (i) found that
  `salsa =0.28.5` (the research-time release) resolves `salsa-macros 0.28.5` with
  `salsa-macro-rules 0.28.7` (salsa asks for both with a caret) and fails on `lru` tracked
  functions (`no rules expected 'lru'`). MSRV 1.95 fits the 1.98.1 toolchain.
  `sql-sema/tests/salsa_pin.rs` compiles an input and an `lru` tracked function. Default features.
  0.28.7 is three days old at pinning; the controller accepted that over the skew.
- `rpds 1.2.1` (MIT; 1.1.1 and earlier were MPL-2.0, also allowed). `ungrammar =1.16.1`, xtask only.
- New transitive packages: `archery`, `boxcar`, `countme`, `intrusive-collections`, `thin-vec`,
  `triomphe`, `parking_lot 0.13`, `parking_lot_core 0.10`, `lock_api 0.5`, `redox_syscall 0.9`.
  Every licence passes `deny.toml` unchanged (`cargo deny check licenses bans sources`; the xtask
  test `new_licences_pass_deny` pins the same fact offline).

### The parse pool (R-M5-25, controller ruling C1)

- `sql_parser::pool::PARSER_STACK_BYTES = 16 MiB` is the smallest stack any parse runs on. The
  pool's threads, the analysis host, the classifier pool and libpg_query's thread mark
  themselves with `mark_big_stack()`; `on_big_stack()` answers for the current thread.
- `ParsePool::new(n)` starts `n` std threads (`min(4, cores / 2)` in the app, Task 36). `spawn`
  queues a `'static` job; a panic in it is caught and the thread survives.
- `run_blocking(job)` runs inline when the caller is already on a big stack (no nested wait).
  Otherwise, because `job` may borrow from the caller and `unsafe` is not allowed outside
  `hacivat-ui-core/src/platform/**`, it runs on a scoped std thread with a 16 MiB stack, not on a
  pool thread; a panic in it resumes on the caller. Task 4a may route `'static` jobs through the
  pool queue instead; the stack guarantee is the contract.
- **Why not the GPUI background executor:** its threads' stacks are the platform default, which
  Hacivat does not set. Task 1d (iv) measures them on macOS, Windows and Linux; its table is
  added here when the spike report lands (`spike-m5-report.md`). `Limits::EDITOR.max_depth = 1000`
  stays only if `max_depth_fits_half_the_parser_stack` passes (Tasks 4a/4b).

### Fail-closed seams until their tasks

`parse_statement` returns one `UNKNOWN_STMT` over every token with `NotImplemented`;
`validate_strict` is `Err(NotImplemented)`; `parse_fragment` is one `ERROR` node;
`statement_head` is `None`; every catalog stub and `CatalogView::search_path`'s default answer
`Unknown(NotLoaded)`; resolution is `Unknown`, `QueryShape::Unknown`, effects unknown,
`touched_objects_for_text` `Err(NotImplemented)`; completion is an empty complete list, hover
`None`, lint nothing, `apply_fixes` `Err(NotImplemented)`, `format_range` skips every statement,
`verify::check` refuses; the own classifier backend is `Unknown` + `NotImplemented` and the second
opinion `parsed = false`, `kind = None`, every effect and flag, `token_agreement = Err`;
`sql_split::refine::refine` returns the items unchanged and both refinement oracles answer
`Unavailable`; `NoSubquery` names no subquery. Nothing new is wired into the classifier's
`plan_for` or into Run.

### The grammar

`crates/sql/sql-parser/grammar/core.ungram` is complete: every shared rule with every v1
dialect's optional children. Keywords are not token kinds (PG alone has ~500; token kinds must
fit a 256-wide `TokenSet`): an upper-case quoted word is a `WORD` token checked by keyword id. A
rule that is only an alternation of other rules is a typed enum without a kind. `SyntaxKind` is
hand-written from the rule names, plus the dialect statement nodes declared ahead for Tasks 13-17
(`SyntaxKind::DECLARED_AHEAD`); Task 3's generator must produce the same names.

## m5-t01c — core seams: settings, the history migration, completion usage

### Settings keys (`hacivat-settings`)

`[completion]` (with `completion.qualify.*`), `[format]`, `[lint]` (`lint.rules.<rule id>`) and
the `[editor]` keys `soft_wrap` and `resolve_mode.{console,file}`, with the defaults of D-055,
D-056, D-060, D-071, R-M5-15 and R-M5-24. The `[completion]` section of `profiles/<uuid>.toml`
(`vfk_rules`, R-M5-11) is `hacivat_settings::completion_data`, changed with
`completion_data::update` (a read-modify-write under the profile file's writer lock).

- **Saves write only what the user changed (R-M5-46, revised in fix round 2: a three-way
  compare).** The app's `SettingsWriter` keeps `base`: the settings as loaded, advanced to a
  state only after that state was written. `save_changes(path, base, new)` writes key k only
  when `new.k != base.k` (an option set back to the preset's is removed likewise); a changed key
  the file already means is left as it is. Keys the user did not change are never written, so a
  newer build's values and hand edits made while the app runs survive unrelated saves. This
  holds for every key, M1–M4's included; `results.max_value_bytes` reads clamped from the file
  on both load and save, so it needs no exception.
- **Invalid values stay (accepted trade-off, fix round 2 I-3).** A value this build cannot read
  is used as the default and stays in the file as written until the user changes that setting;
  the startup warning (`hv-settings-invalid-value`) says so.
- **A value is never replaced by a table (fix round 2, M-a).** When `lint`, `lint.rules`,
  `completion.qualify`, `editor.resolve_mode` or any other table on a key's path holds a plain
  value, the value stays and that key is not written (`settings-not-saved`, logged by the app;
  the file still loads with `settings-invalid-value` for it). Where TOML allows another
  spelling, it is used: a rule whose `lint.rules` group holds a value becomes the quoted key
  `"group.name"`. A table emptied by a removal goes, unless a comment sits above its header.
- **The 16 formatter options (ruling, fix round 1 M6).** The plan's "~30 options" (R-M5-19)
  are not listed anywhere; `alg/13` SQL-FMT-01's `FormatOptions` names 14, and `literal_case`
  and `final_newline` make 16. Each is an `Option` (`None`: the preset's value) and only a
  chosen one is in the file. The option list is append-only: Task 30 adds the options its
  builders need as new fields with their read and write lines, with no named exception; no
  option is renamed or removed. Limits are types (`IndentSpaces` 2 or 4, `LineWidth` 20–1000,
  `BlankLines` 1–2, `IdentifierCase::Preserve` alone in v1), so a save cannot carry a value
  out of range.

### The history file's migrations (`hacivat-exec/src/history/schema.rs`)

Schema 1 → 2 adds `completion_usage` (names and kinds per profile, never values). Steps run in
one `BEGIN IMMEDIATE` transaction with the version read again under the lock; step 1 is frozen
by a pinned hash and every step is `IF NOT EXISTS`. A crash or a failed step leaves the v1 file
readable; a newer file is refused untouched. **Downgrade:** an M3b–M4b build refuses a v2 file
("newer than this build") and leaves it as it is, so history is unavailable in that build and
nothing is lost; `PRAGMA user_version = 1` by hand gives the file back to it, and this build
keeps the table's rows when it opens the file again.

### Completion usage is cleared with the history (R-M5-47, controller)

"Clear query history" for a connection (`HistoryStore::clear`) and deleting a profile also
delete that profile's `completion_usage` rows (`history::usage::clear(store, Some(profile))`).
Task 1c ships the stub API only. **Carry:** Task 36 writes the body and deletes the rows in
`HistoryStore::clear`'s transaction; Task 42 calls it from profile deletion.
