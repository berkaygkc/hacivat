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

(Written by Task 1a; corrected in its fix round 1 with rulings R-M5-43, -44 and -45 and Task 1d's
spike report, `spike-m5-report.md`.)

### Crates (all `crates/sql`, Core layer)

| Crate | Holds | May depend on |
|---|---|---|
| `sql-syntax` | `SyntaxKind`, the rowan language and aliases, the typed AST, `StmtKind`, the own-tree visitors (R-M5-32), the machine `Diag` | `rowan`, `sql-lexer`, `sql-dialect`, `sql-text` |
| `sql-parser` | the event parser, limits, modes, grammars, `statement_head`, `parse_fragment`, the green cache, the parse pool, the own refinement oracle | `sql-syntax`, `sql-split` (oracle), `lru`, `twox-hash` |
| `sql-resolve` | scopes, resolution, `QueryShape`, effects, resolve modes, touched objects, the M8 facade, and the subquery oracle `subquery::TreeSubqueryOracle` (R-M5-43) | `sql-parser`, `sql-catalog`, `sql-split` (the oracle trait), `rpds`; never `sql-safety` |
| `sql-sema` | the salsa query graph, `Analysis` snapshots | `salsa` (exempt by name), `sql-resolve`, `sql-lint`, `sql-safety` |
| `sql-ide` | completion, hover, diagnostics aggregation, syntax roles, folds | `salsa` and `sql-sema` (exempt by name) |
| `sql-lint` | the lint engine and rules, salsa-free (R-M5-3) | `sql-resolve`; `sql-sema` in tests only |
| `sql-fmt` | the formatter and its verification, salsa-free | `sql-parser`, `sql-oracle-pg` (PG fingerprint); `sql-sema` in tests only |

`check-deps` enforces it:
- `SqlNotRuntimeFree` keeps `salsa`, `salsa-macros`, `salsa-macro-rules` and `sql-sema` out of every
  `crates/sql` crate's normal closure but `sql-sema`'s and `sql-ide`'s (by name, ADR 0005
  `m5-t01a`).
- `SemaOutsideApp`: only `sql-ide`, `hacivat-sql-editor` and the tests of `sql-lint`/`sql-fmt`
  depend on `sql-sema`; no `crates/core` crate reaches it; only `sql-sema` and `sql-ide` name a
  salsa crate, by any edge kind; no Core-layer crate names `sql-ide`, by any edge kind.
- `ResolveBelowSafety` keeps `sql-resolve` (dev edges included) off `sql-safety`.
- `RowanOutsideSql` keeps `rowan` inside `crates/sql`, by any edge kind.
- `SqlEditorReachesExec` (follow-up N6) keeps `hacivat-sql-editor` off `hacivat-exec`, by any
  direct edge or a normal path.

`sql-split` cannot depend on `sql-parser` or `sql-resolve` (`sql-parser -> sql-split` for the
refinement oracle would make a cycle), so the subquery oracle lives in `sql-resolve`, which reaches
both the parser and `is_self_contained` (R-M5-43); `sql-split` keeps only the `SubqueryOracle`
trait and has no M5 edge.

**What Karagöz links.** `sql-safety -> sql-parser -> sql-syntax -> rowan` and
`sql-safety -> sql-resolve -> rpds`: from Task 1a on, `rowan` (and its `countme`, `hashbrown`,
`rustc-hash`, `text-size`) and `rpds` (and `archery`, `triomphe`) are in the classifier's graph,
so they reach Karagöz with it. `salsa` does not (`SemaOutsideApp`, `SqlNotRuntimeFree`).

**Binary size (follow-up N7).** M3b had no size budget; it recorded `sqlparser` at ≈ 6.5 MiB of
the release binary by symbol attribution (`docs/benchmarks/m3b.md` §4.3). Measured on
`m5-t01a-fu` (release rlibs, `size` of their object code; no `cargo bloat`): `rowan` 56 KiB of
non-generic code, `countme` 3 KiB, `triomphe` 2 KiB, `text-size` < 1 KiB; `hashbrown 0.14`,
`rpds`, `archery` and `rustc-hash` are generic, so their code is instantiated in the crates that
use them and grows with use. Today the classifier calls none of the new code (the own backend is
a stub outside `plan_for`), so the linker drops it and the Karagöz-side delta is about zero. The
estimate once Task 23's own backend runs: the own parser and grammars plus a few hundred KiB of
`rowan`/`rpds` instances, an order of magnitude under `sqlparser`'s 6.5 MiB. Task 45 measures the
real delta with M3b's method (§4.3) and reports it next to `sqlparser`'s.

**The app crates.** `hacivat-sql-editor` depends on every M5 SQL crate, `hacivat-meta` (`catalog`
feature only), `hacivat-scripts` (`DocOrigin`'s ids), `hacivat-settings` and `sql-oracle-pg`, but
**not on `hacivat-exec`** (fix round 1). Usage recording (R-M5-15) goes through a `UsageSink`
trait that `hacivat-sql-editor` declares and `hacivat-app` implements over the history store;
execution errors reach `exec_diagnostics` as data from the app. `hacivat-app` depends on
`sql-ide`, `sql-lint`, `sql-fmt`, `sql-resolve` and `sql-syntax` to render their results.

### Pins (`Cargo.lock` is the record)

- `rowan =0.17.0`: the newest crates.io release (not the `0.18.0-alpha` git line; alg/10 §0.4
  "pin one"). MIT OR Apache-2.0.
- `salsa =0.28.7`, `default-features = false, features = ["macros", "inventory"]`, with
  `salsa-macros =0.28.7` and `salsa-macro-rules =0.28.7` pinned as workspace dependencies and held
  by direct edges from `sql-sema`. Task 1d (i) found that `salsa =0.28.5` (the research-time
  release) resolves `salsa-macros 0.28.5` with `salsa-macro-rules 0.28.7` (salsa asks for both
  with a caret) and fails on `lru` tracked functions (`no rules expected 'lru'`). MSRV 1.95 fits
  the 1.98.1 toolchain. 0.28.7 was three days old at pinning; the controller accepted that over
  the skew. Without the default features there is no `rayon` (its threads have default stacks,
  R-M5-25), so `salsa::par_map` does not exist; `accumulator` and `salsa_unstable` are off too.
  `macros` and `inventory` drive the jar registration. Tests: `sql-sema/tests/salsa_pin.rs`
  compiles an input and an `lru` tracked function; check-deps `salsa_resolves_without_rayon`.
- `rpds 1.2.1` (MIT; 1.1.1 and earlier were MPL-2.0, also allowed). `ungrammar =1.16.1`, xtask only.
- New transitive packages: `archery`, `boxcar`, `countme`, `intrusive-collections`, `thin-vec`,
  `triomphe`, `parking_lot 0.13`, `parking_lot_core 0.10`, `lock_api 0.5`, `redox_syscall 0.9`.
  Every licence passes `deny.toml` unchanged (`cargo deny check licenses bans sources`; the xtask
  test `new_licences_pass_deny` pins the same fact offline).
- **Lockfile bases.** Task 1a's manifest commits are `ce6165a4`, `4f5782f4` and `9736f45e`. The
  root `Cargo.lock` of `4f5782f4` already records `sql-catalog`'s `serde`/`serde_json`/`toml`
  edges that its manifest gains only in `9736f45e`, so `--locked` refuses `4f5782f4`. Every later
  base is `9736f45e` or newer.

### salsa snapshots (R-M5-5 clarification, Task 1d (i))

The snapshot is a moved clone of the database: `SqlDb` is `Send` and not `Sync`, and
`sql_sema::Analysis` has the same shape (it is not `Clone` either). The seam types have that shape
now (`PhantomData<Cell<()>>`), with compile-time tests for not `Sync` and not `Clone` (follow-up
N4). A HIGH-durability write sets
the cancellation flag and **blocks until every clone is dropped**; readers see
`Cancelled::{PendingWrite, Local, PropagatedPanic}`, which `sql_sema::Cancelled` names. A panic in
a query does not poison the database. Rules Tasks 25 and 36 follow:
1. A reader job owns its clone and drops it as soon as the job ends or is cancelled. No clone is
   cached in the pool.
2. The host thread never holds a clone while it writes (a clone on the writing thread deadlocks).
3. A long step inside a query (a 2 MB statement's parse, lint over many nodes) calls
   `db.unwind_if_revision_cancelled()` periodically; otherwise the host's write waits for it.
4. Every scalar query uses `returns(copy)` or `returns(clone)`; in 0.28 a getter otherwise
   returns a reference.

### Big stacks and the parse pool (R-M5-25, controller ruling C1)

- `sql_text::stack` (the lowest crate every user reaches: `sql-parser`, `sql-safety`,
  `sql-oracle-pg`, `hacivat-sql-editor`) is the only way to start a big-stack thread:
  `spawn_big_stack(name, f)` and `scoped_big_stack(scope, name, f)` start a thread with
  `BIG_STACK_BYTES = 16 MiB` and mark it **inside** the thread; the mark is private, so
  `on_big_stack()` never answers true on a small stack. Users: the parse pool's threads and its
  `run_blocking` threads, the analysis host (Task 36), `sql-safety`'s classifier threads
  (`spawn_classifier_thread` and the scoped classifier thread) and `sql-oracle-pg`'s libpg_query
  thread (fix round 1 moved both onto it; their own thread-locals stay).
- `sql_parser::pool::PARSER_STACK_BYTES` is `BIG_STACK_BYTES`; `pool::on_big_stack` is
  `sql_text::stack::on_big_stack`.
- `ParsePool::new(n)` starts `n` big-stack threads (`min(4, cores / 2)` in the app, Task 36).
  `spawn` queues a `'static` job (a panic in it is caught; the thread survives) and returns
  `Err(PoolError::SpawnFailed)` only if no thread can run it. `run` queues an owned job on the
  pool's threads and waits; `run_blocking` runs a job that borrows from its caller on a scoped
  big-stack thread (a borrowed job cannot be sent to a pool thread without `unsafe`). Both return
  `Result<R, PoolError>`: `SpawnFailed` when no thread starts, `JobPanicked` when the job panics;
  neither panics itself.
- **Hot paths use `run`** (follow-up N10): completion, hover, per-statement diagnostics and the
  worker's statement parses send owned jobs to the pool's threads; `run_blocking` starts a fresh
  16 MiB thread per call and is for rare borrowed work.
- **libpg_query never runs inline on a pool thread** (follow-up N11): its calls always hop to its
  own thread (stderr redirection serialises them); `on_parser_stack` is inline only inside a
  libpg_query job. A pool job that needs libpg_query waits on the oracle's queue (Task 29's
  priorities decide the order).
- **Inline nesting headroom.** A caller already on a big stack (a pool job, the host) that calls
  `run` or `run_blocking` runs the nested job inline, on its own 16 MiB stack, so no pool thread
  waits on another. The nested parse gets what the caller left. `Limits::EDITOR.max_depth = 1000`
  is accepted only if `max_depth_fits_half_the_parser_stack` passes (Tasks 4a/4b), so a caller
  may use up to half the stack (8 MiB) before it nests a parse; deeper callers (a parse that
  parses again from deep inside its own recursion) are not allowed. Task 4a checks the half by
  measuring stack addresses (a local's address at the job's entry and at the deepest frame), in
  debug and release (follow-up N1). `sql-parser/tests/seams.rs` runs about 12 MiB of frames on a
  pool thread in release (N9).
- **Why not the GPUI background executor** (Task 1d (iv); GPUI fork `e9dd32a`):

| Thread | macOS arm64 (measured) | Linux (from code; CI probe pending) | Windows (from code; CI probe pending) |
|---|---|---|---|
| GPUI background executor | **524 KiB** (GCD worker; 522 KiB free at task entry) | 2 MiB (std default; `RUST_MIN_STACK` overrides) | 1 MiB (PE default reserve; no `/STACK`) |
| `std::thread::spawn` default | 2 MiB | 2 MiB | 2 MiB |
| main / UI thread | 8 MiB (ulimit) | ulimit, usually 8 MiB | 1 MiB (PE default) |
| big-stack threads (parse pool, `run_blocking`, analysis host, classifier, libpg_query) | 16 MiB | 16 MiB | 16 MiB |

  The executor's stack is set by the OS (macOS, Windows) or an environment variable (Linux),
  never by Hacivat, and is smallest on macOS; a stack overflow aborts the process and
  `catch_unwind` cannot catch it. So nothing parses on it (R-M5-25 unchanged).

### The green cache key (R-M5-44)

`GreenKey` holds everything a parse's result depends on: the whole `DialectCtx` (dialect, server
version, lex modes; grammar gates reach the patch level, e.g. MySQL 8.0.19 row aliases), parse
mode (a Probe marker included), limits profile, and the XXH3-128 of the text. A cached entry is the
whole `Parse` (`CachedParse = Parse`): `limits_hit` and `expected_at_marker` included, so a hit
never answers less than a parse would. Each entry keeps its text, and `GreenCache::get(&key,
text)` serves a hit only when the texts are equal byte for byte (follow-up N2): a hash collision
is a miss, never another statement's tree. Probe-mode parses skip the cache (Task 18, N8).
**Lex-mode candidate for Tasks 15/16 (N3):** MySQL `IGNORE_SPACE` changes whether `f (x)` is a call
(built-in names become reserved words); if the grammar reads it, it belongs in `LexModes`, which
the key already holds through `DialectCtx`.

### The search order (R-M5-33, R-M5-45)

`CatalogView::search_path()` answers `Lookup<Arc<[SearchPathEntry]>>`: each entry is the schema's
`IdentKey` with `relations_only` (PostgreSQL's temporary schema: relations and types only) and
`must_exist` (`pg_catalog`, a reported temporary schema: never skipped as absent). The default is
`Unknown(NotLoaded)`; `SnapshotView` answers from the path it already holds, and any unknown entry
makes the whole order unknown.

### Fail-closed seams until their tasks

`parse_statement` returns one `UNKNOWN_STMT` over every token with `NotImplemented`;
`validate_strict` is `Err(NotImplemented)`; `parse_fragment` is one `ERROR` node;
`statement_head` is `None`; every catalog stub and `CatalogView::search_path`'s default answer
`Unknown(NotLoaded)`; resolution is `Unknown`, `QueryShape::Unknown`, effects unknown (no
`Default` claims a known, empty effect set), `touched_objects_for_text` `Err(NotImplemented)`;
completion is an empty complete list, hover `None`, lint nothing, `apply_fixes`
`Err(NotImplemented)`, `format_range` skips every statement (no `Default` claims a formatted
result), `verify::check` refuses; the own classifier backend is `Unknown` + `NotImplemented`
(reached only through the hidden test hook `own_backend_classify`) and the second opinion
`parsed = false`, `kind = None`, every effect and flag, `token_agreement = Err`;
`sql_split::refine::refine` returns the items unchanged and both refinement oracles answer
`Unavailable`; `sql_resolve::subquery::TreeSubqueryOracle` names no subquery. Nothing new is
wired into the classifier's `plan_for` or into Run. (`sql_dialect::purpose::parse_plan` is the
SQL-PARSE-01 data table, named apart from that `plan_for`.)

### The grammar

`crates/sql/sql-parser/grammar/core.ungram` is complete: every shared rule with every v1
dialect's optional children. Keywords are not token kinds (PG alone has ~500; token kinds must
fit a 256-wide `TokenSet`): an upper-case quoted word is a `WORD` token checked by keyword id. A
rule that is only an alternation of other rules is a typed enum without a kind. `SyntaxKind` is
hand-written from the rule names, plus the dialect statement nodes declared ahead for Tasks 13-17
(`SyntaxKind::DECLARED_AHEAD`); Task 3's generator must produce the same names. ungrammar has no
`+`; the file uses `X X*`.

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

## m5-t06 — position-aware quoting and completion-side key tests

Task 6 adds, as named exceptions in M4's `sql-ident/src/quote.rs` (block `m5-t06`):
`quote::Position { Relation, Column, Alias, ColumnLabel, Function }`,
`needs_quoting_at(d, text, Position, &QuoteCtx) -> bool`,
`quote_at(d, text, Position, &QuoteCtx) -> Result<String, QuoteError>` and
`has_bidi_or_invisible(text) -> bool`. `key.rs` only widens two private helpers to
`pub(crate)` (`has_pg_rule`, `is_titlecase`, the latter split out of `has_non_ascii_cased`);
no key rule changes, and no lowercase table is generated (A-21).

### PostgreSQL keyword classes per position (verified)

On PostgreSQL and the forks that run its parser (Timescale, Yugabyte YSQL; `key.rs`'s
`has_pg_rule` set): a relation, a column and an alias take unreserved and column-name keywords
bare (`ColId`); an unqualified function call takes unreserved and type/function-name keywords
(`type_function_name`); a column label **after `AS`** takes every keyword (`ColLabel`;
without `AS` the stricter `BareColLabel` applies, so callers pass `Column`). Task 6 ran a
throwaway libpg_query (PG 18) probe over every keyword of the PG table at every position, with
7–10 statement templates per position and a check that the parsed tree names the word: no
category admitted here failed, and no excluded word parsed everywhere. The probe found one
exception, now coded and tested: `operator` is unreserved but `operator(` is the
`OPERATOR(schema.op)` construct, so it is quoted as a function name. This is the only case
where `needs_quoting_at` quotes what M4's `needs_quoting` leaves bare. CockroachDB, Redshift
and other forks have their own grammars and keep `needs_quoting` at every position. The
keyword categories are the table's single (PG 18) snapshot, the same assumption M4's
`needs_quoting` makes. MySQL quotes its reserved words at every position; MariaDB's and
SQLite's tables have no reserved flag, so every keyword stays quoted (over-quoting is never
wrong). **Carry (T33b/T34):** SQLite built-ins named like keywords (`replace`, `like`) render
quoted under `quote_at(…, Function, …)`; a built-in function list may insert its canonical
spelling instead.

### Deviation: PostgreSQL non-ASCII letters may stay bare (plan row 5)

The plan's RES-02 row 5 expects `needs_quoting(pg, "müşteri") = false`, while M4's
`needs_quoting` (following the server's `quote_identifier`) quotes every non-ASCII name, and
M4's test pins that. M4's function is unchanged; row 5 is asserted through `needs_quoting_at`
at every non-label position. On the PG-rule dialects, a non-ASCII character stays bare when it
is a letter (`Alphabetic`) that is neither upper nor title case: the scanner takes every
high-bit byte as an identifier character, a UTF-8 server lowers only `A`–`Z`, and a single-byte
server lowers only bytes its locale calls upper case. `QuoteCtx` carries no server encoding
(adding a field would break four struct literals outside this crate), so a non-ASCII upper or
title case letter (`Ünvan`) stays quoted. **Carry (T33b):** `match_key` still answers
`ServerDependent` for unquoted non-ASCII text when the encoding is not known UTF-8, so the
re-resolution check of a bare `müşteri` escalates once to the quoted form there; on a UTF-8
server it resolves bare.

### Bidi and invisible characters

`has_bidi_or_invisible` is Unicode `Default_Ignorable_Code_Point` (DerivedCoreProperties 16.0,
17 ranges), which holds every `Bidi_Control` character and the Hangul fillers (letters, so the
PG non-ASCII rule alone would leave them bare). Such a name is quoted at every position on
every dialect, byte for byte, and the function is public so the UI can flag it (alg/12 RES-02
step 3, "always quote + warn").

### Tests and rows

`tests/key_m5.rs` and `tests/quote_m5.rs`. Row 7 asserts M4 Task 17's recorded pairs (copied
verbatim from M4's `RECORDED`, CI 44649745390) through `pinned_column_eq`, `ServerDependent`
for every non-ASCII cased MySQL/MariaDB column name, and no claim for unprobed letters
(`MÜŞTERİ`/`Müşteri`); alg/12's `İD`/`ID` and `MÜŞTERİ`/`Müşteri` "equal" values are not
asserted because no probe recorded them. Rows 10–12 (SQL Server) and the Oracle row are data
only (`#[ignore = "v1.x dialect"]`, asserting today's fail-closed answers). Row 14 has no
`Truncated` notice: M4's API has none, and the cut is asserted. Row 15 is M4's existing
`hacivat-introspect/tests/pg_rows.rs` check. `same_results_under_tr_tr_and_c_locale` re-runs a
dump of every key and quoting answer in child processes under `tr_TR.UTF-8` and `C` and
compares it with the parent's.

## m5-t06-fr1 — review fix round 1 (supersedes the m5-t06 points named below)

- **Labels without `AS` (I1).** New `Position::BareLabel`: a select-list output name right
  after its expression quotes **every** keyword of the dialect (PG: `SELECT interval '1' day`
  reads `day` as the interval's field; `over`, `filter`, `char` continue the expression).
  `ColumnLabel` means after `AS` only. **Guidance (supersedes "callers pass `Column`"):**
  completion inserts `AS <label>` and uses `ColumnLabel`; `BareLabel` is for a label typed
  without `AS`. `Column` is never an output name.
- **Grammar exceptions (I2, M2).** As a function name, `operator`, `cube` and `rollup` are
  quoted: `GROUP BY cube(a)` / `rollup(a)` are grouping sets, not calls (a user function of
  that name is called as `"cube"(a)`). As an alias, `set` is quoted (`UPDATE t set SET a = 1`
  reads it as the `SET` clause). So `needs_quoting_at` may now add quotes M4's `needs_quoting`
  leaves out in exactly these cases plus any keyword as a `BareLabel`
  (`position_adds_quotes_only_where_documented`).
- **R-M5-52 revised (controller; supersedes "Deviation: PostgreSQL non-ASCII letters may stay
  bare").** A non-ASCII letter that is neither upper nor title case stays bare on the PG-rule
  dialects only when the server encoding is known to be multibyte: `QuoteCtx` gains
  `pg_server_encoding: Option<PgEncodingClass>` (`Multibyte`: `UTF8`, `EUC_CN`, `EUC_JP`,
  `EUC_JIS_2004`, `EUC_KR`, `EUC_TW`, `MULE_INTERNAL`; `SingleByte`: `SQL_ASCII`, `LATIN*`,
  `WIN*`, `KOI8*`, `ISO_8859_*`), built with `PgEncodingClass::of(server_encoding)`. The
  default is `None` (unknown), which quotes every non-ASCII name; `SQL_ASCII` and every
  single-byte encoding quote too (the server lowers the high-bit bytes its locale calls upper
  case). Named exceptions: the `QuoteCtx` struct literals in
  `hacivat-introspect/src/mysql/server.rs`, `hacivat-ddl/tests/render_ir.rs`,
  `sql-safety/tests/quote_roundtrip.rs` and `sql-ident/tests/quote.rs` set it to `None`.
  **Carry (T33b):** build the completion `QuoteCtx` with
  `pg_server_encoding: PgEncodingClass::of(<ServerFacts' IdentCtx.encoding>)`; nothing sets it
  yet, so until then every non-ASCII PG name is quoted.
- **The grammar check is a committed test (I4).** `sql-safety/tests/quote_position_pg.rs`
  (named exception, new file: the one crate depending on both `sql-ident` and
  `sql-oracle-pg`, and reading TOML; no manifest change) takes every word of
  `sql-dialect/data/keywords/pg.toml` plus plain and non-ASCII names, at every position,
  through 4–11 templates per position (including `GROUP BY f(…)`, `UPDATE t <alias> SET`,
  `SELECT <expr> <label>`, `SELECT interval '1' <label>`). It asserts that a name declared
  bare parses with libpg_query (PG 18) and the tree names it in that role (`relname`, `sval`,
  `aliasname`, `ctename`, `name`, `colname`), and that its `quote_at` form does too.
- **Locale test (M1).** No `setlocale`: it needs `unsafe` FFI, which the workspace denies
  outside `hacivat-ui-core`'s platform code. The comments now say what the test proves: Rust
  never calls `setlocale`, so the C locale stays `"C"`, and the child processes show that no
  answer depends on `LANG`/`LC_ALL`/`LC_CTYPE`.
- **Hidden characters (M5).** `has_bidi_or_invisible` also flags the non-ASCII spaces that
  look like U+0020 (U+00A0, U+2000–U+200A, U+202F, U+205F, U+3000) and U+2028/U+2029.
- **Carry (T33b/T34, M3; extends the SQLite carry).** Built-in functions named like keywords:
  on PostgreSQL schema-qualify (`pg_catalog.left(…)`) rather than quote where quoting would be
  needed; on MySQL/MariaDB built-ins resolve before stored functions of the same name, so a
  user function named like a built-in is inserted schema-qualified, never quoted alone; SQLite
  as before.
- **Carry (T33b, M4).** SQLite's double-quoted-string fallback (DQS): a `"name"` that matches
  no column silently becomes a string literal. SQLite completion inserts should prefer
  backtick or `[name]` quoting, which never falls back; `quote`/`quote_at` keep `"` (M4's
  DDL contract) until T33b decides.

## m5-t10 — the COMPL/JOIN/ALIAS/QUAL/INSP/FMT corpus as Hacivat goldens

- **Where.** `crates/sql/sql-testkit/corpus/datagrip/{compl,join,alias,qual,insp,fmt}.toml`
  (one row per `datagrip/13` §3.11–§3.13 ID; `ids/<family>.txt` lists them), the register
  `divergences.toml` (appended), `corpus/fixtures/FX-FMT-01.sql` (verbatim from §3.3), the
  runner `sql-testkit/src/golden/ide.rs`, and one runner per feature crate
  (`sql-{ide,lint,fmt}/tests/corpus.rs`). `sql-testkit` sits below the IDE crates (they
  dev-depend on it), so it owns the rows, the checks and the bookkeeping, and each crate's
  test owns only the call into its seam (on a 16 MiB thread).
- **Status per row.** `pending` (runnable, waiting for the task in `flip`), `active` (runs),
  `skipped` (with `skip`), `divergent` (registered; runs nothing). Feature tasks flip
  `pending` → `active` for exactly the ids the plan names (T33a 34, T33b 15, T34 15, T31 8,
  T32 4, T29 FMT-08/-10, T30 the other 12 FMT rows); the meta-test pins those lists. The
  gate's "0 pending" is an `#[ignore]` test per crate (`no_pending_*_rows_at_the_gate`).
- **Counts (R-M5-9).** COMPL 50: 3 skipped (43, 44 mssql; 45 oracle), 5 divergent (07, 10, 17,
  22, 48), 42 run. JOIN 17: 7 divergent (10–13, 15–17), 10 run. ALIAS 8: ALIAS-08 divergent.
  QUAL 6: **QUAL-06 divergent**, because M4's explorer offers no drag source at `110aa56d`
  (the only drag is the tab drag). INSP 30: the 12 parity rows of the 20 v1 rules run (01–08,
  12, 13, 14, 26), 18 are `v1.x-rule` skips. FMT 15: FMT-15 skipped (mssql), 14 run.
- **F31 for data.** A meta-test runs every runnable row against a fail-closed seam's answer
  (no item, no diagnostic, every statement verbatim) and requires it to fail. Rows whose
  answer is an absence (COMPL-29 nothing in a string, COMPL-50 no `a` in Playground) name a
  `control` row flipped by the same task that the fail-closed answer fails (COMPL-20, -49).
- **Completion expectations** are the first labels in order (`top`, up to three), the
  preselected item and the text after accepting (`inserts`, `┃` at the caret), plus
  `includes`/`excludes`/`exactly`/`items`/`order`/`absent_kinds` where the row's question is a
  property. The orders come from `alg/12` SQL-COMPL-05 under one written reading (header of
  `compl.toml`, A1–A7): scores as written with an empty prefix in the Prefix tier and +100 for
  the position's first role; no type or usage score; `label.len()` in UTF-8 bytes; in JOIN
  position "+10 not yet mentioned" replaces "+20 mentioned"; the seed's `pg_catalog` is not
  loaded, so built-in functions, types and settings are Unknown. Where `alg/12` leaves the
  order open (tier-4 ties, keyword sets, self-FK aliases) a row records fewer than three and
  says why in `note`.
- **Lint expectations** compare the diagnostics of the row's parity rule exactly (rule id,
  default severity, range given as the covered text), so a row flipped by T31 does not depend
  on a T32 rule firing on the same text. alg/13 fixes no ranges: each row names the smallest
  construct carrying the problem.
- **Format expectations.** Token equivalence (SQL-FMT-02 steps 2–3) is re-specified in the
  runner and checked on every format row, independent of `sql_fmt::verify`. Exact outputs
  where the spec fixes them: FMT-08 (SQL-FMT-03 over FX-FMT-01), FMT-09, -10, -12. The
  reformat rows of FX-FMT-01 (FMT-01..07, -11, -14) are text-dump goldens under
  `corpus/datagrip/fmt/`, written by T30 with `HACIVAT_BLESS=1` when it flips them and checked
  by its review; what the spec fixes is asserted now (all statements formatted, idempotent,
  width 100 for Default, the dollar body verbatim, FMT-13 unpadded).
- **Deviations.** (1) **FMT-02..07**: DataGrip's named schemes have no Hacivat counterpart
  (R-M5-19 ships three presets) and R-M5-9 lists no FMT divergence, so the rows run Hacivat's
  presets and options instead: 02 Compact, 03 Aligned, 04 leading commas, 05 AND/OR after,
  06 indent 2, 07 lower-case keywords (the controller may re-rule; the rows are pending).
  (2) **FMT-08/-10** run the keyword-case normaliser (SQL-FMT-03, `editor.keyword_case`),
  reading "category Reserved" as `KwCategory::Reserved` only (`left`, `join`, `is` stay as
  typed); T29 confirms the reading. (3) **INSP-06** runs as PostgreSQL 15 so the rule's
  positive is pinned (PG ≥ 16 makes the alias optional). (4) The full layout of the reformat
  rows is a text-dump golden, not hand-written here: alg/13 SQ-7 leaves the defaults open and
  R-M5-19 fixes options, not every break. (5) Two edits outside the Files line, both forced
  by it: `sql-testkit/src/golden/mod.rs` declares `pub mod ide;`, and
  `sql-split/tests/d011_goldens.rs` counts the IDE families' ids as real corpus ids for the
  appended register.
- **Carries.** The seed fixture is Task 5's (`corpus/catalog/seed.json`, on `m5-t05`, not yet
  in `m5`); an `active` row needs its catalog file (meta-test). COMPL-41/-42 need a MySQL seed
  (`corpus/catalog/seed-mysql.json`, FX-SEED-PG's MySQL equivalent with `SHOW VARIABLES`
  names) that no task owns yet. COMPL-27 needs `row_number` known as window-only (T34's
  curated flag; the seed has no `pg_catalog`). COMPL-31 needs a settings list the seed lacks.
  Settings without a Task 1c key: `completion.custom_aliases` (ALIAS-05),
  `completion.suggest_scope` (QUAL-01..03), `connection.read_only` (INSP-26). The runners
  refuse any setting they cannot pass to the seam, so a flipped row fails until its task wires
  it.
