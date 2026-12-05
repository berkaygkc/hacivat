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

## m5-t09 — Lexer carries (client-command EOL, BOM after a client command)

- **EOL half already shipped** (recorded, not re-implemented): `sql-split/src/splitter.rs` client-command arm (`delimiter_arg` to `line_end` for `DELIMITER`; `line_commands` such as `source`, and SQLite dot commands, to `line_end`), `sql-split/src/client.rs` (`line_end` :20, `delimiter_arg` :210, test :326), and `lex_with_client` for backslash commands (m3b-t05). `delimiter_argument_ends_at_eol`, `sqlite_dot_command_argument_ends_at_eol` and `mysql_procedure_begin_end_under_delimiter_is_one_statement` pass on the m5 tip as written (regression tests in `sql-split/tests/client.rs`). `StreamPolicy::Eager` is unchanged (PF-25).
- **BOM fix (splitter side):** `bom_after_client_command_is_trivia` failed before the change: after `DELIMITER $$\n` or a psql `\cmd\n`, a BOM at the start of the next line lexed as part of a word, so the next statement's range began at the BOM. `Splitter::segment` now resumes through `restart_after_client`, which lexes afresh at a BOM-led next line (`StreamSplitter::restart_with(.., reuse = false)`), where the lexer's existing rule (BOM at the start of a lexing is whitespace) applies.
- **Deviation:** no lexer-level change and no `sql-lexer/tests/client_args.rs`. A context-dependent BOM rule in `Cursor::bom_at` ("previous line is a client command") was tried and breaks `incremental_relex_equals_full_relex` / `incremental_relex_over_edit_runs` (an edit to the previous line changes a token outside the relexed region). The plain lexer therefore keeps BOM = whitespace only at offset 0 (and anywhere in SQLite); the carry is the splitter's, which is what feeds Run. A later task that wants it in the lexer must also make relex invalidate the following BOM line.
- Verified: `preview_truth` (35 pass; the test lives in `hacivat-sql-editor`, not `hacivat-app`), `sql-split` D-011 goldens (`d011_goldens`, 6 pass), `params` tests including `fuzz_params_rewrite_names_under_exec_rewrite_to_a_refused_question_mark` and the CALL/EXEC fragments (27 pass).
- **Fix round 1 (review of 99607d0c):** (C1) the BOM resume applies only when the command reaches its line end (`client::line_end(end) == end`); a command that ends mid-line (psql `\;`, `\\`, mysql `\G`) leaves the rest of its line to the SQL lexer, so text there (a `/*`, a `'`) is no longer skipped. (I1) restarts are recorded at the command's end, at the BOM line start and past the BOMs, so `split_start_at` inside `[end, nl)` matches the BOM-less text. (M1) consecutive BOMs are all trivia. (M2) `client::only_blanks_before` treats a BOM as blank, so `\u{feff}DELIMITER ;` after a command is recognised. `incremental` also refuses a window whose old pass restarted at a BOM (the change may remove the command that made it); found by the reviewer's property (`tests/t09_review_hostile.rs`, with its saved regression seed).
- **M3 (deviation, why):** psql and the mysql client strip a BOM only on a file's first line. Hacivat treats a BOM at the start of a line after a client command as whitespace: documents are often pasted or concatenated from files that each carry a BOM, and reading it as part of a word turns the next statement's range into one starting inside the BOM (a statement Run would send with a stray U+FEFF). Elsewhere mid-file BOMs keep the lexer's rule (word, except SQLite).

## m5-t05 — catalog overlays, `DdlDelta`, the built-ins layer and the seed fixture

### The overlay (`sql-catalog/src/overlay.rs`)

`OverlayView` = the base `CatalogView` (in the app `SnapshotView`, with M4's system layer and
virtual FKs) ⊕ the session delta ⊕ the file's deltas, with `BuiltinLayer` as a function fallback
only (R-M5-33). What the deltas did is one persistent `Layer` of `rpds` red-black maps
(namespace → `NsLayer` → relation/routine entries, all keyed by `IdentKey`); `apply(delta)`
returns a new view that shares every untouched node (`overlays_share_structure`). Answers follow
alg/12 RES-03: an entry answers (defined → `Found`, tombstone → `Missing` whatever the base
holds, unknown → `Unknown`); a file-created schema holds only the file's objects; an
`UnknownScope` marker turns later misses into `Unknown` and the earlier tombstones there into
unknown entries (hits stay hits; ops after the marker are facts again). Hits allocate nothing
(`RelRef` names are folded on a stack buffer), proven with a counting allocator.

- **Placement of unqualified ops is the overlay's** (decision). `stmt_effects` is pure (no
  catalog), so `DdlDelta` ops carry `schema: None` for unqualified names; the overlay places
  them by the search path in force: `CatalogView::search_path` of the base, or the one
  `sql-resolve` sets with `OverlayView::with_search_path` after an in-file `SET search_path` /
  `USE` / `ATTACH`. Creates: PostgreSQL's first existing schema (entries flagged
  `relations_only` or `must_exist` skipped: the server never creates in an implicit
  `pg_catalog`/`pg_temp`; an explicit `pg_catalog` first in the path, where the server's create
  would fail, is not modelled); temporary objects to the session's temporary schema, or to
  `pg_temp`, which then leads the view's search path; MySQL/MariaDB the current database; SQLite
  `main` (`temp`). Drops, renames, alters: the first schema on the path that has the name.
  Undecidable (no path, an `Unknown` schema list or lookup) → the name is `Unknown` in every
  schema (fail closed), never `Missing`.
- **Probes** (`probe_relation`, `probe_column`, new): a typed name against any view, with
  `Err(ServerDependent)` from `match_key` answered `Unknown(ServerDependent)`, an exact stored
  name still `Found` on MySQL/MariaDB, M4's `pinned_column_eq` letters `Found`, and a miss among
  stored caseless non-ASCII names `Unknown(ServerDependent)` (R-M4-41). Task 21 resolves typed
  names through these.
- **The marker's reason is `UnknownReason::NotLoaded`** (deviation): no reason says "the file's
  effect was not read", and adding one changes M4's `lookup.rs` and its Fluent ids. **Carry
  (Task 35 / hover):** a dedicated reason (e.g. `Unmodelled`) if hover must say why.

### `DdlDelta` (`delta.rs`): what a producer writes (Task 22)

- **`ObjDef::columns` is `Option<Vec<ColumnInfo>>`** (deviation from T1a's `Vec`): `None` is
  "not known" (`CREATE TABLE … AS` over an unknown relation, `LIKE`, a sequence), never "no
  columns". Column names are the server's stored names; the overlay assigns ordinals.
- A name whose `match_key` is `Err(ServerDependent)` is not an op: write
  `UnknownScope { schema }`. A rolled-back transaction's creates are `Drop` + `UnknownScope`
  (RES-03: `Unknown`, not `Missing`). The overlay assumes every op succeeded.
- **Limits of the op set (carry to Task 22/34):** `ObjDef` has no signature, constraints, type
  body or `IF NOT EXISTS`. So a file-created routine is name-only (added to the base's
  overloads), a routine drop is a fact only when exactly one overload is known, a file-created
  relation's foreign keys are `Unknown`, a type op makes its schema's type list `Unknown`, and
  `CREATE TABLE IF NOT EXISTS` over an existing table replaces its columns (Task 22 should emit
  nothing for it when the table is known to exist).

### The built-ins layer (`builtin.rs`)

`BuiltinLayer::for_dialect`: PostgreSQL (and Timescale/Yugabyte) has **no** layer (answers
`Missing`, so it never changes an answer: `pg_catalog` comes from the snapshot); MySQL, MariaDB
and SQLite have no curated rows until Task 34 (`Unknown(NotLoaded)`, so a function miss there is
never a fact); other dialects `Unknown`. `BuiltinLayer::from_rows` is Task 34's entry (it reads
`data/functions/*.toml` and builds the layer); the overlay fills name-only signatures from it,
never overrides a known one, and answers names the snapshot misses. `BuiltinLayer` is no longer
`Copy`.

### The seed fixture (`fixture.rs`, `sql-testkit/corpus/catalog/seed.json`)

`MemCatalog` (moved to `fixture.rs`, still re-exported from `overlay`) reads a JSON catalog
(format in the module docs; unknown fields refused; FKs checked). `MemCatalog::new` still knows
nothing (`Unknown(NotLoaded)`, the seam test stands). `seed.json` is FX-SEED-PG of
`datagrip/13` §3.1.2 written by Hacivat as a PostgreSQL 16 catalog (UTF-8): the seven tables,
`numbers`, JOIN-07's `shipments` (composite FK to `order_items`), the `order_status` enum, and
the corpus's created names `şehir`, `"MixedCase"`, `"select"`, `in_stock`, `"Order Details"`,
`şube_kayıtları` (their columns are ours; the corpus gives only `şehir(ad)` and
`"MixedCase"(id)`/`"select"(id)`); `pg_catalog` is listed unloaded. A view filter
(`view_filters`) is explorer metadata (`MemCatalog::hidden_by_view_filter`); lookups never read
it (HV-MODEL-02 edge 6). `FixtureError::NotImplemented` (the stub's) is gone.

### Named exception requested: a test-only `unsafe impl GlobalAlloc`

The plan's `lookups_allocate_nothing_on_hits` asks for a counting allocator, which needs
`unsafe impl GlobalAlloc` (no allocator-counting crate is in the lock file, and Task 5 adds no
manifest line). `crates/sql/sql-catalog/tests/overlay.rs` holds it under
`#[expect(unsafe_code, reason = …)]`, forwarding to `System` unchanged with `// SAFETY:`
comments, beside the workspace's `unsafe_code = "deny"` and the GC line "unsafe only in
`hacivat-ui-core/src/platform/**`". **For the controller:** rule it a named test-only
exception, or replace it with M4's `note_slow_path` counter pattern. *(Ruled: R-M5-51 accepts
it as a named test-only exception, precedent R-M5-40.)*

### Fix round 1 (review of `ff0e860e`: every finding a wrong `Missing`/`Found` where the rule is `Unknown`)

- **An unplaced op overrides earlier entries.** When an op on a name cannot be placed, every
  existing entry for that key, in every namespace, becomes unknown (relations
  `RelEntry::Unknown`; routines `Uncertain` with the file's overloads cleared), besides the
  name joining the unplaced set; later placed ops are facts again. A rename to a name that
  cannot be keyed makes the old name `Unknown` before the namespace marker.
- **Routine counts.** On PostgreSQL-like dialects each `CREATE FUNCTION` adds one name-only
  overload (never merged); `CREATE OR REPLACE` over a known overload makes the count inexact. A
  drop is a fact (`Missing` after one known overload) only when the base side is a fact
  (visible or hidden, no marker, not unplaced) and the count exact; otherwise `Unknown`.
- **MySQL/MariaDB temporary tables** shadow the name in the current database; dropping one
  brings back what it shadowed (an earlier entry, unknown included, or the base's object).
- **`pg_temp`.** The first op placed in `pg_temp` (temporary create or qualified `pg_temp.x`)
  of a session without a temporary schema makes it, as a file-created namespace starting
  under any `UnknownScope { schema: None }` in force, leading the search path; later ops join
  it. A qualified `pg_temp` means the session's own temporary schema when it has one.
- **R-M4-41 for the layer's names.** A namespace holding a file-created relation or routine
  name with a non-ASCII cased letter (and every namespace, once the file created such a schema
  name) answers misses `Unknown(ServerDependent)` where the class's rule is unpinned
  (MySQL/MariaDB caseless classes), as `MemCatalog`/`SnapshotView` do for stored names.
- **Foreign keys** map both ends through the overlay: a renamed base relation is shown under
  its new name at either end (orders keeps its key to `customers` renamed `clients`; the
  earlier test's "empty" was wrong, named change); an end whose name now holds another object
  (drop and re-create) or that is gone is left out; an end the overlay cannot know (unknown
  entry, unplaced name, a schema renamed away or dropped under a marker) makes the list
  `Unknown` (`virtual_fks`, which has no `Unknown`, leaves such edges out).
- **Built-ins and qualification.** `CatalogView::functions(schema, name)` is a schema's own
  overloads: the built-ins layer only fills the **base's** name-only signatures (never the
  file's) and never answers a qualified miss (`hv.upper` is a stored-function lookup on
  MySQL). An unqualified call reads `OverlayView::builtin_functions`. **Carry (Task 21):**
  order the two per dialect: on MySQL/MariaDB a built-in name wins over a stored function for an
  unqualified call (the stored one needs qualification: the MySQL manual, "Function Name Parsing and
  Resolution"); on SQLite there are no stored functions; PostgreSQL
  resolves through the search path (`pg_catalog`). **Carry (Task 34):** `functions_in` no
  longer appends built-ins to each schema's list; completion of unqualified function names
  reads `OverlayView::builtins()` for the curated rows. (M4's `SnapshotView` still lists
  MySQL/MariaDB built-in names, name only, in every schema's answer; they are filled.)
- **Minors.** A renamed schema moves its routines with their `FnSig::schema` rewritten;
  `OverlayView::deltas` is a persistent `rpds::Vector` (no O(n²) copying over a file); a hit on
  a base overload joined with a file-created one allocates nothing (the join is made when the
  op is applied, against the base the view wraps); `MemCatalog::from_json` refuses a column or
  type named twice and a nullable primary-key column (`"nullable"` defaults to `!pk`).
- **Lists assume success.** `schemas()` and `relations()` are the base list patched as if every
  op succeeded (the overlay's general assumption); a statement that failed on the server is the
  producer's to leave out.
- **Note for consumers: marker answers are not loads.** The overlay's own unknowns use
  `UnknownReason::NotLoaded` (no dedicated reason yet). A consumer that starts a background load
  on `NotLoaded` (HV-MODEL-02 step 5) would gain nothing from one the overlay answered; Task 36's
  catalog bridge should enqueue loads from the base view's answers, not the overlay's.

## m5-t04a — the parser engine, limits, modes and the parse pool

(Task 4a: `sql-parser/src/{event,parser,marker,token_set,limits,build,strict,probe,pool}.rs`;
tests `sql-parser/tests/{engine,limits,strict,probe,lossless_props,pool}.rs` over a toy grammar,
`tests/support/toy_grammar.rs`, so nothing here waits for Task 4b's core grammar.)

### The tree a parse produces

- The root is `SOURCE_FILE`, for `parse_statement` too (the text may hold several statements;
  Strict accepts exactly one). Each statement is one child node **with its `;`**, so a comment
  after the `;` can belong to it; a bare `;` is an empty statement, a token of the root. The T1a
  stub's root was the `UNKNOWN_STMT` itself; the seam tests that cast the root
  (`sql-parser/tests/seams.rs`, `sql-resolve/tests/seams.rs`, `sql-lint/tests/seams.rs`) now take
  the root's first child (named exceptions, marked `## m5-t04a`).
- A node starts and ends at a significant token: trivia before its first token or after its
  last one is its parent's; inside, trivia stays between children (the formatter attaches
  comments itself). Statements take two kinds of trivia: the run of comments directly above
  them (no blank line between; `\r\n` is one line break, a whitespace-only line is blank), and
  the comments on the line of their last token, `;` or not, when nothing significant follows on
  that line (`SELECT 1; /* x */ SELECT 2` gives the comment to the second statement). Trivia
  after the last significant token is the root's.
- Errors sit on the significant token the parser stood on; at the end of the input, on the
  empty range right after the last significant token (not after trailing comments). Lexer
  errors are copied in as `LexError` with a stable machine name argument
  (`unterminated-string`, …). `errors` is sorted by range.
- `Parse` gained two fields: `stmt_kinds` (what each statement rule answered, which
  `validate_strict` returns: a node kind alone cannot tell `INSERT` from `REPLACE`) and
  `classifier_unsupported` (ranges a rule marked with `Parser::flag_classifier_unsupported`).

### The statement dispatch

`StmtFn` is `fn(&mut Parser) -> StmtKind`: a rule parses the statement's children and answers its
kind; the engine opens the node (`kind.node_kind()`) and takes the `;`. `dispatch` picks the row
by the first one or two words (ASCII case-insensitive; a row with a matching second word beats a
row without one; `"("` is a parenthesised query). **An unknown head** is an `UNKNOWN_STMT` with
no error (Strict rejects it; for PostgreSQL the oracle has the server's verdict); it ends at a
`;` (at any depth) or EOF (fix round 1, M2: no longer at a statement head on a new line). **A head
whose grammar is not written yet** (`grammar::unknown_stmt`, every row until Tasks 13-17) is the
same plus `NotImplemented` on the head, so `validate_strict` answers `NotImplemented` (F31). A
dialect without a lexer (SQL Server, ClickHouse, Oracle) is one `UNKNOWN` token in one
`UNKNOWN_STMT` with `NotImplemented` over the text.

### The guards (R-M5-25)

- **Steps.** Every lookahead counts a step, and so does every engine call that makes no
  progress (`start`, `error`, `nest`, a bump at EOF, a refused joint bump,
  `flag_classifier_unsupported`), so a rule that loops on any of them is stuck, never endless;
  a bump resets the count. More than `max_steps` without a bump is `ParserStuck`.
- **Depth.** `Parser::nest` is the only depth counter: a rule that can reach itself again (parens,
  subqueries, `CASE`, function arguments) goes through it. Past `max_depth` the group becomes one
  `ERROR` node (from an opening bracket to its matching closer, otherwise up to a closer, `;` or
  EOF) with `TooDeep`, and parsing goes on after it.
- **Stack.** Every step compares a local's address with the parse's entry. Past the budget
  (`STACK_BUDGET` = 8 MiB − 1 MiB on a big-stack thread; `SMALL_STACK_BUDGET` = 256 KiB, 128 KiB since fix round 1, on any
  other thread, where no parse belongs) the parse is `TooDeep`. This catches recursion a grammar
  forgot to count (`[[[[…` in the toy grammar, 150,000 deep, stops at the budget).
- **Abort and hard stop.** `ParserStuck` and the stack guard abort the parse: every lookahead is
  then EOF, nothing is consumed or reported, the rules unwind, and the leftover tokens are one
  `ERROR` node in the root with the guard's error. A rule that ignores EOF (loops or recurses
  without looking) gets a **hard stop** after another `max_steps` steps or another sixteenth of
  the stack budget: `resume_unwind` with a private payload (no panic hook runs), caught by
  `parse_with`; markers still open simply produce no node, and the build closes nothing it did
  not open. A panic that is not the hard stop's (a grammar bug) is re-raised for the pool to
  report as `JobPanicked`. Under `panic = "abort"` (fuzz builds) a hard stop aborts, which is
  the report such a grammar bug deserves. Markers carry a debug drop bomb that stays quiet while
  the thread unwinds.
- **Tree depth (new, not in the plan).** rowan drops a green tree recursively, one frame per
  level, wherever its last reference goes. Measured on this branch (a nested `BIN_EXPR` chain
  dropped on a thread of a given size): debug overflows a 2 MiB thread between 5,500 and 6,000
  levels (≈ 365 bytes a level), release a 512 KiB thread between 6,500 and 7,000 (≈ 78 bytes).
  An iterative 100,000-operator left-associative chain built with `precede` is a 100,000-deep
  tree: ≈ 35 MiB to drop in debug, past any stack we have. So the build phase opens no node
  deeper than `limits::MAX_TREE_DEPTH` = 4,096 (1,024 since fix round 1, R-M5-54; root included): deeper nodes are not opened, their
  tokens stay in the deepest open node (lossless), and the parse reports `TooDeep`. A capped tree
  drops on a 2 MiB thread in debug and a 512 KiB one in release
  (`deep_trees_are_capped_so_any_thread_can_drop_them`, with spaced `1 + 1 + …`, space-free
  `a+a+…` and `a.a.a…` chains of 100,000-200,000 operators). The count is the build phase's
  `Start` nesting, so every `forward_parent` chain (each loop-driven `precede`) counts: this
  covers every loop-built left-recursive shape a grammar can make (`a.a.a…` names,
  `x::t::t…`, `x COLLATE c COLLATE c…`, `x ISNULL ISNULL…`, `BinExpr`, `SetOperation`,
  `JoinExpr`). No tree above the bound exists, so no drop needs a big stack or an iterative
  teardown helper.
- **No `NodeCache` (Task 3's finding, ADR 0010 `m5-t03`; controller carries (b), (c)).** rowan's
  `GreenNodeBuilder` hashes a cached node (three children or fewer) recursively over its
  subtree and rehashes every cached node when its table grows: quadratic time and tree-deep
  recursion on a deep chain. The build phase builds with its own parent/children stacks and
  `GreenNode::new`/`GreenToken::new` (no cache, nothing shared across parses, nothing
  recursive); identical subtrees and tokens are not deduplicated. A 200,000-operator `a+a+…`
  parses in 195 ms in debug, 32 ms in release (`HV-FACT m5-t04a chain_200k_no_spaces_parse_ms`).
- `TooManyTokens` and `TooLarge` are checked before parsing (over `max_bytes` the text is not even
  lexed): `SOURCE_FILE { ERROR { … } }` with the limit's error over the whole text.

**Carry for Task 4b (ruled: R-M5-53 builds these chains flat; see `m5-t04a-fr1`).** The plan's `long_chain_is_iterative`
(`"a + " × 100,000`, `limits_hit.is_none()`) cannot hold with one `BIN_EXPR` per operator: the
tree would be 100,000 deep, which the backstop reports as `TooDeep`, and which without the
backstop overflows on drop. Either Task 4b builds a run of same-precedence left-associative
operators flat (one node with many operands, a shape the formatter, the resolver and the
precedence tests must then read) or the test's value changes. Nested shapes stay fine up to
the cap (a 3,000-operator chain parses with no limit).

### The measurement behind `max_depth` (T1a carry N1)

`max_depth_parse_fits_half_the_parser_stack_measured_by_addresses` records a local's address at a
pool job's entry and the deepest address the guards saw (`limits::last_parse_stack`, a hidden
test hook) during a `Limits::EDITOR.max_depth` (1,000) parse of nested parentheses in the toy
grammar, and asserts the difference is at most `PARSER_STACK_BYTES / 2`, in debug and release.
Measured on `m5-t04a` (macOS arm64; `HV-FACT m5-t04a` lines): **448 bytes a level in debug
(450,800 bytes at depth 1,000), 192 bytes in release (192,905 bytes)**, against an 8 MiB half.
These are the toy grammar's frames (atom → `nest` → expr → atom); Task 4b measures its own shapes
(parens; `CASE` in function arguments in subqueries) the same way and keeps `max_depth = 1000`
only if they fit.

### Strict validation

In order: a `NotImplemented` error → `NotImplemented`; a limit hit → `Limit`; a lexer error →
`LexError`; a root that is not `SOURCE_FILE`, a node with a token kind or a token with a node kind
(a foreign raw kind reads as `ERROR`), any `ERROR` or `UNKNOWN_STMT` at any depth → `Unparsed`;
a `MISSING_EXPR` → `MissingChild { parent }`; a classifier-unsupported range →
`ClassifierUnsupported`; any other parse error → `Unparsed` at it (a repair that left no
`ERROR` node, like `SELECT a, , b`, is still rejected); then anything but one statement →
`NotOneStatement`; a statement node that is not its recorded kind's → `Unparsed`. The walk is
rowan's iterative preorder. The `MISSING_EXPR` and recorded-error rules are the first line of
defence. **The second line** (wired in fix round 1 to `sql_syntax::meets_requirements`; was a seam)
(`strict::required_children`, which accepts): each node's direct children checked against
Task 3's generated `required_alternatives` with its ordered-subsequence matcher (placeholders
excluded, entries matched with `SyntaxKind::covers`), answering `MissingChild`. Until then a
missing required child must come with a parse error, which the first line rejects.

### Probe mode

The probe token is the first significant token starting at or after the marker (EOF when none).
Every `at`-family test made while the parser stands on it is recorded (`at`, `nth_at(0, …)`,
`at_kw`, `at_ts` and `at_kws` record their whole set, `eat`, `expect`), and the dispatch records
the statement heads (every first word at a statement start; the second words of the matching
rows right after a first word). Skipping lookahead (`current`, `nth`, the unknown-statement
loop, `err_recover`'s recovery check, the statement wrapper's `;` check) is not a test.
Recording stops when the first statement that reached the probe token ends, and after an
abort. `expected_at_marker` is `None` when nothing was recorded, else the sorted,
de-duplicated set. Probe is Tolerant otherwise (same tree, same errors).

### The engine's public surface

`sql_parser::{parser::{Parser, StmtFn, parse_with}, marker::{Marker, CompletedMarker},
token_set::{TokenSet, KwSet}, limits::{STACK_BUDGET, SMALL_STACK_BUDGET, MAX_TREE_DEPTH, StackUse}}`
are public so the toy grammar (an integration test) runs on the real engine; `parse_with` takes
the statement rule. `KwSet` holds ids below 2,048 (the shared id space has about 1,040; a test
pins that every keyword fits). The parser never spawns a thread; `ParsePool` (Task 1a's, kept
with its `Result<_, PoolError>` API) is the only spawner, and every pool thread is a big-stack
thread (`pool_survives_a_too_deep_input_on_every_thread` runs a hostile parse on every thread at
once, then checks each one still serves).

## m5-t04a-fr1 — review fix round 1

(The opus hostile review of `1fd8d403`: 0 Critical, 2 Important; the hard stop, the guards,
losslessness and Strict held. This block supersedes the `m5-t04a` points it names.)

- **I1, R-M5-54 (controller): `MAX_TREE_DEPTH` = 1,024.** Task 4b builds long same-precedence,
  set-operation and dot chains flat (R-M5-53), so only genuinely nested shapes reach the cap.
  `Limits::EDITOR.max_depth` (1,000) nested parentheses stay under it in the toy grammar
  (`editor_max_depth_nesting_fits_the_tree_cap`); Task 4b checks its own shapes (a level of
  `CASE` in function arguments in subqueries is several nodes, so the cap, not `max_depth`, may
  bound such nesting). **Measured on this branch (macOS arm64)**: a 1,024-deep tree is dropped,
  `==`-compared (two separately built trees), hashed, `Debug`-printed and its red tree dropped
  on a 512 KiB thread with 256 KiB already used **in release**. **In debug** (rowan at
  opt-level 0) drop, `==` and the red drop overflow with 192 KiB used and pass with 128 KiB
  (hash passes with 192); the tests burn 256 KiB in release and 128 KiB in debug
  (`a_tree_at_the_cap_drops_hashes_and_compares_on_a_half_used_512_kib_thread`, hostile
  `h3`). Meeting 256 KiB in debug too would take a lower cap (about 512) or rowan built with
  optimisation in the dev profile (a manifest change): left to the controller.
  **Carry (Task 36):** drop, hash and compare green trees and `Parse` values on pool (big-stack)
  threads where practical (the analysis host, the readers, the cache's evictions).
- **I2: the dispatch checks the answered kind.** A rule reached through a row must answer the
  row's `kind`, `Unknown`, or a declared refinement (`parser::row_allows`: `CreateTable` →
  `CreateTableAs`, `CreateEnumType` → `CreateCompositeType`, `Grant` → `GrantRole`, `Begin` →
  `Compound`; a grammar task adds another as a named exception). Otherwise the statement node is
  `ERROR`, its kind `Unknown`, with an `UnexpectedToken` error, so Strict rejects it.
- **The second line of Strict is wired:** after the first line (placeholders, `ERROR` and
  `UNKNOWN_STMT`, malformed kinds, root tokens, recorded errors), every node of the tree must
  meet its rule's requirements (`sql_syntax::meets_requirements`, Task 3: some reading is an
  ordered subsequence of its non-trivia direct children; placeholders never count), else
  `MissingChild { parent: the node's kind }`. Any placeholder (`is_placeholder`, now including
  `UNKNOWN_ALTER_ACTION`) rejects in the first line. The toy grammar now builds `core.ungram`'s
  shapes (`SELECT_STMT { SELECT_CORE … }`, `COLUMN_REF { QUALIFIED_NAME { NAME_REF } }`,
  `BIN_EXPR { lhs BIN_OP rhs }`, `TABLE_REF`), so a clean toy statement passes both lines.
- **M1:** Strict rejects any token of the root that is neither trivia nor `;` (a forged or
  spliced statement must be a node).
- **M2:** an unknown statement ends only at `;` or EOF: `parse_statement` gets one statement
  from `sql-split`, which already decided where it ends; a rule that stops early leaves an
  `UnexpectedToken` error at what follows (no exception for a statement head any more).
- **M3:** after an abort `start` returns a sentinel marker that records nothing (completing or
  abandoning it does nothing), and events are bounded at 16 a significant token plus 1,024
  (past it the parse is `ParserStuck`), so a rule that opens markers or reports errors in a loop
  cannot grow memory without bound (`events_are_bounded_and_markers_after_an_abort_record_nothing`;
  hostile `h6` now ends in about 250 ms in debug). A peak-heap test with a counting global
  allocator was not written: it needs `unsafe`, which the workspace denies outside
  `hacivat-ui-core/src/platform/**`; the event count is the bound tested.
- **M4 (named exception in `sql-text/src/stack.rs`):** `mark()` records a local's address when a
  big-stack thread starts, and `stack_room()` answers the bytes left below the caller. A parse
  on a big-stack thread uses `min(STACK_BUDGET, (room − STACK_MARGIN) × 16/17)` with
  `STACK_MARGIN` = 512 KiB, so a caller that used more than half the stack before parsing inline
  gets `TooDeep`, not an overflow (hostile `h4`: 9 MiB used, then 400,000 `[`). Off big stacks
  the budget is 128 KiB (was 256 KiB): a plain 512 KiB thread with 256 KiB used survives (hostile
  `h5`).
- **M5:** a lexer token kind with no `SyntaxKind` is an `UNKNOWN` token with a `LexError`
  (`unmapped-token`), so Strict rejects it.
- **M6 (carry, Task 4b):** there is no total step budget: `max_steps` bounds lookaheads between
  bumps, so a grammar that backtracks or re-scans can still cost steps × tokens. Task 4b keeps
  lookahead bounded (alg/11: at most four tokens) and adds a total budget if it speculates.
- The reviewer's hostile tests are adopted as `sql-parser/tests/hostile_review.rs`, with the
  fixes' expectations; its stack-burning helper measures by addresses (debug frames are larger
  than their locals).
- New measurements: toy frames 464 bytes a level in debug (466,848 bytes at depth 1,000), 192 in
  release (192,937).


## m5-t04a-fr2 — review fix round 2

(Re-review of `2a8355ca`: I1, I2, M1–M5 correct; R-M5-60 accepted. This block supersedes the
`m5-t04a-fr1` points it names.)

- **I-A: Strict reads the kind from the tree where two kinds share a node**
  (`strict::kind_from_tree`); the claimed kind is verified, never trusted, and a mismatch is
  `Unparsed`: `CreateTable`/`CreateTableAs` by a `CREATE_TABLE_AS` child,
  `CreateView`/`CreateMaterializedView` by a `MATERIALIZED` token,
  `CreateEnumType`/`CreateCompositeType` by an `ENUM` token, `Insert`/`Replace` by the head
  token, `Grant`/`GrantRole` by an `ON` token, `Explain`/`Describe` by a statement node as the
  target. Tests: each pair both ways, and a rule (outside the dispatch) that builds a CTAS tree
  and answers `CreateTable` is rejected.
- **I-B: per-row, per-dialect kind sets** replace fix round 1's global `row_allows`: every
  dispatch row has `kinds` (holding its `kind`; `Unknown` is always allowed). Filled now: PG
  `WITH` → Select, Insert, Update, Delete, Merge; MySQL/MariaDB `WITH` → Select, Insert, Update,
  Delete; SQLite `WITH` → Select, Insert, Replace, Update, Delete; `CREATE TABLE` → +
  `CreateTableAs`; PG `CREATE TEMP|TEMPORARY` → table, CTAS, view, sequence, `UNLOGGED` → table,
  CTAS, sequence; SQLite `CREATE TEMP|TEMPORARY` → table, CTAS, view, trigger; PG `CREATE OR` →
  view, function, procedure, trigger; MySQL/MariaDB `CREATE OR` → view, function, procedure,
  trigger, event, table, CTAS, schema, index, sequence, user, role (MariaDB's `OR REPLACE`
  objects); MySQL `CREATE DEFINER` → view, procedure, function, trigger, event; PG `CREATE TYPE`
  → enum, composite; PG `ALTER TABLE`/`ALTER SEQUENCE` → + `Rename`, PG `ALTER …` → `AlterOther`,
  `AlterTable` (index, view, materialized view), `Rename`; PG `GRANT` → + `GrantRole`; MySQL
  `BEGIN` → + `Compound` (not PG or SQLite); MySQL `EXPLAIN` → + `Describe`, `DESCRIBE|DESC` → +
  `Explain`. `every_rows_kinds_cover_what_its_head_can_produce` has one example statement per
  (row, kind) and checks both directions. **Carries (T4b/T13/T14b):** no `CreateRule` variant:
  PG `CREATE OR REPLACE RULE` maps to `CreateTrigger`; PG `REVOKE role FROM` maps to `Revoke` (no
  `RevokeRole`); PG `CREATE OR REPLACE AGGREGATE` maps to `CreateFunction`; `LANGUAGE` and
  `TRANSFORM` are `Unknown` until a task adds them.
- **M-a/M-b (controller-serialised shared-rule change, authorised):** `core.ungram`'s
  `BeginStmt` has its transaction modes optional and `Literal = 'string' 'string'*`
  (regenerated with `cargo xtask gen-syntax`); a plain `BEGIN` / `START TRANSACTION` meets its
  requirements and an empty `LITERAL` does not.
- **M-d:** the first pass rejects a `SOURCE_FILE` anywhere but the root.
- **Carries (Task 4b):** M-c — a generated `allowed_children` closed-set check (generator and
  Strict), so a node with a child its rule does not allow is rejected; M-e — a corpus test that
  keeps events per significant token ≤ 8 (the bound is 16 plus 1,024). **Carry (Task 36):** M-f —
  a stack budget for any parse that would run on a GPUI thread (none should; the debug
  assertion is the first line).
- **Note for Task 26:** `StmtKind` is not a safety summary. The classifier walks the tree:
  data-modifying CTEs (`WITH … DELETE` is `Delete`, but `WITH d AS (DELETE …) SELECT` is
  `Select`), the query of a CTAS, compound bodies, and the inner statement of
  `EXPLAIN ANALYZE` (which runs it).
## m5-t03 — the grammar codegen, the typed AST and the own-tree visitors

(Written by Task 3; SQL-PARSE-02 data, P-01, R-M5-32.)

### `cargo xtask gen-syntax [--check] [--grammar <dir>] [--out <dir>]`

`xtask/src/gen_syntax.rs` reads `crates/sql/sql-parser/grammar/*.ungram` as **one** grammar
(`core.ungram` first, then the fragments by file name; `ungrammar` refuses an undefined name, so a
fragment that names core rules only parses together with them, and a rule defined twice, in any
file, is an error) and writes `crates/sql/sql-syntax/src/generated/{kinds,nodes,visit}.rs`, piped
through `rustfmt`. It follows `gen-pg-visitor`: `--check` regenerates in memory and exits 1 when a
checked-in file differs (CI block `# ## m5-t03-gen-syntax` in the `check-deps` job), and anything
the reader does not understand is an error: an unknown token literal, a label over a list or a
sequence, a label whose position is not fixed (below), a label that is a Rust keyword, a typed
enum whose members overlap, two accessors with one name, `core.ungram` defining a statement
declared ahead. Every generated file starts with `// grammar-digest: fnv1a-64:<hex>` of the
grammar files. `sql-syntax`'s `generated_code_is_fresh` compares that line, then runs the real
generator (`cargo run --locked --offline -p xtask -- gen-syntax --grammar … --out <tmp>`, a
nested cargo after the outer build released its lock) into `CARGO_TARGET_TMPDIR` and diffs, and
proves that a fragment node added without regenerating makes the files stale (the review probe).

### Kinds (335 today)

Order (`repr`): the 36 token kinds (Task 1a's; `TokenSet` bits unchanged), `ERROR`,
`core.ungram`'s node rules in definition order, the 43 statements declared ahead (Task 1a's
order, whether or not a fragment defines them yet; a fragment that defines one keeps its slot),
other fragment nodes in file then definition order, then the **categories**. The names equal
Task 1a's (`generated_kinds_equal_the_t1a_names` holds Task 1a's list frozen; Tasks 4a/4b name
the same kinds).

**Deviation: category kinds.** The plan's test
`required_children(SyntaxKind::WHERE_CLAUSE).contains(&SyntaxKind::EXPR)` needs a `SyntaxKind`
for the typed enum `Expr`, which Task 1a gave no kind (an alternation-only rule is a typed enum).
Each of the 13 typed enums (`Stmt`, `QueryBody`, `IntoTarget`, `FromItem`, `JoinConstraint`,
`GroupingElement`, `InsertSource`, `SetTarget`, `Expr`, `TableElement`, `ColumnConstraintKind`,
`TableConstraintKind`, `AlterAction`) gets a category kind (`STMT`, `EXPR`, …) **after** every
node kind. A category is never a tree kind: `SqlLanguage::kind_from_raw` reads one as `ERROR`
(fail closed, like an unknown raw kind), `is_category()` is true only for them, `is_node()` is
neither token nor category, and `covers(kind)` answers "this child satisfies the requirement"
(a category: its members, nested enums flattened; any other kind: itself). Task 1a's seam test
`node_kinds_equal_the_core_ungram_rules_plus_the_declared_ahead_statements` now filters with
`is_node()` (still an exact set equality).

### The typed AST (P-01, rust-analyzer `ungrammar` style)

One struct per node kind (285, declared-ahead statements included, with no accessors until a
fragment defines them), one enum per typed-enum rule; `AstNode` gains `can_cast`. Every accessor
answers `Option` or an iterator: an unlabelled child type that occurs once is `foo()` (first
direct child castable to it), one that may repeat is `foos()` (plural: `s`, `ies`; a name already
ending in `s` stays, `array_bounds`); keywords are `select_kw()` (a `WORD` token, ASCII
case-insensitive: never re-cased with locale rules), punctuation and generic tokens
`l_paren_token()`, `ident_token()` (`IDENT`, `QUOTED_IDENT`, `UNICODE_QUOTED_IDENT`),
`string_token()` (`STRING`, `DOLLAR_STRING`, `BIT_STRING`, `HEX_STRING`), …, `'::'` is
`colon_colon_token()` (an `OP` with that text). Enum variants drop the enum's name as a suffix
(`Stmt::Select(SelectStmt)`, `Expr::Bin(BinExpr)`, `FromItem::TableRef(TableRef)`); the generated
enums are **not** `#[non_exhaustive]` (Task 1a's hand-written `Stmt` was), so a statement added
to `Stmt` breaks every exhaustive `match` downstream (the CVE lesson again). Tables
`ast::NODES`/`ast::ENUMS` list every typed node and enum with its kind and cast check.

- **Labels are positional.** `lhs:Expr … rhs:Expr` reads the n-th direct child castable to the
  label's type, n = the same-typed children before it. The generator refuses a label whose
  position the tree cannot fix: an earlier child of an overlapping type that is optional,
  repeated, inside an alternative or only partly of the label's type, or an optional label
  followed by a child of its type. Positions assume the parser keeps a placeholder for a missing
  required operand (`MISSING_EXPR`; Task 4b): a `BinExpr` with no left operand would otherwise
  read its right operand as `lhs`.
- **Ambiguous single accessors are not generated** (named in the struct's doc): `InExpr`'s
  `subquery_expr` (a `SubqueryExpr` is also an `Expr`, and the left operand can be one) and
  `SetAssignment`'s `expr` and `var_expr` (its `VarExpr 'op' Expr` arm). A wrapper node in the
  grammar fixes either (a shared-rule change: a named exception the controller serialises).
  Plural accessors return every child castable to the type, labelled ones included
  (`IndexExpr::exprs()` includes `base`).
- Hand-written: `SourceFile::statements()` (Task 1a's name for the generated `stmts()`) and
  `SelectStmt::{core, from_clause, where_clause}` (the plain `SELECT` core's clauses; `None` for a
  set operation or other body), which the plan's `select_accessors_tolerate_missing_clauses`
  names.

### Required children (`validate_strict`, alg/11 :108)

`sql_syntax::required_children(kind)` (and `SyntaxKind::required_children`): every direct child
that **every** reading of the rule requires, in order, repeated as often as required: a `Seq`
concatenates, an alternation keeps the multiset common to all its branches (`CastExpr`: both
forms need `[EXPR, TYPE_REF]`), anything under `?` or `*` is not required (`X (',' X)*` requires
one `X`), tokens are not listed (a node starts at its keyword), a typed-enum child is its
category. Tokens, `ERROR`, categories and declared-ahead statements without a rule require
nothing. Task 4a's `validate_strict` matches each entry against the direct child nodes with
`covers`.

### Visitors (R-M5-32)

`sql_syntax::visit` replaces Task 1a's one-method seam (`visit_node`/`visit_kind`):
- `Visit`: `visit_node` (default: `dispatch` to the kind's method), `leave` (default: nothing),
  `visit_error` and one `visit_<kind>(&ast::<Node>) -> Walk` per node kind, each defaulting to
  `Walk::Children`. Run with `visit::walk(&mut v, &root)`.
- `VisitExhaustive`: `leave`, `visit_error` and one `visit_<kind>` per node kind, **all
  required** (`exhaustive_visitor_has_one_required_method_per_node_kind` checks the generated
  source: no `{` in the trait). `dispatch_exhaustive` sends a node whose kind is not a node kind
  (a token or category kind in a foreign tree) to `visit_error`. Run with `walk_exhaustive`.
- Both walks are **iterative** (`rowan`'s preorder with `skip_subtree` for `Walk::Skip`; `leave`
  runs after a skip too): `walk_is_iterative_on_a_deep_tree` walks 100,000 nested nodes on a
  1 MiB thread.

### Finding for Tasks 4a, 4b, 18 (rowan 0.17.0 and deep trees)

Two recursions in `rowan` itself, found while writing the deep-tree test (not in the walk):
- `GreenNodeBuilder`'s node cache dedups nodes with **three children or fewer**, and on a table
  resize it rehashes every cached node with the recursive `node_hash` (`green/node_cache.rs`). In
  a debug build, building a 200,000-deep chain of one-child nodes overflowed a 2 MiB test
  thread, and a 100,000-deep one on a 1 GiB thread took over 60 s (each rehash is O(depth)). A left-associative `a+a+a…` without spaces is
  exactly such a chain (`BIN_EXPR` with three children). The parser's builder needs a way around
  it for deep trees (for instance `GreenNode::new` from its own event stack without the cache, or
  a bounded tree depth) and `long_chain_is_iterative` should use the no-space form.
- Dropping a green tree is recursive (`Arc` children), so the last reference to a very deep tree
  must drop on a big stack; the green cache (Task 18) and any reader that keeps the last
  reference inherit that.

### Named exception: `sql_lexer::TokenKind::all()`

The plan's `token_kinds_mirror_the_lexer` iterates `sql_lexer::TokenKind::all()`, which did not
exist (`TokenKind` is `#[non_exhaustive]`, so other crates cannot list it). Task 3 adds
`TokenKind::ALL` and `all()` to `crates/sql/sql-lexer/src/token.rs` (block `// ## m5-t03-token-kinds`),
with a compile-time check against a private exhaustive `position` match, so a new lexer kind
fails to build there until it is placed. No other lexer code changes.

## m5-t03-fr1 — review fix round 1 (supersedes the m5-t03 points named below)

**I1, I2: Strict reads per-reading metadata (R-M5-26).** The multiset intersection of
`required_children` lost order, keywords and alternatives: `EXPLAIN ANALYZE` with no statement,
`FOR` with no lock strength, `UPDATE SET` with no item in a `MergeAction`, `IS DISTINCT FROM`
with no right operand and `CREATE TRIGGER … ON t FROM u` with no name all passed it. Now:
- `gen-syntax` expands every node rule into its **readings**:
  `SyntaxKind::required_alternatives(self) -> &'static [&'static [Req]]` (also
  `sql_syntax::required_alternatives`), `Req = Node(kind or category) | Token(TokenReq)`,
  `TokenReq { kinds, keywords, ops }`. A sequence concatenates, `?` and `*` require nothing, an
  alternation's single-token branches merge into **one** token-set element (`IS [NOT] NULL |
  TRUE | … | JSON` is one element, not six readings) and each other branch becomes readings of
  its own; keywords are required elements. A rule past `MAX_ALTERNATIVES` (64) readings is
  refused (factor it into nodes); every core rule fits.
- `sql_syntax::meets_requirements(node)` accepts a node when **one** reading is an ordered
  subsequence of its non-trivia direct children, matched greedily leftmost (exact for an
  ordered subsequence of predicates). A node child satisfies `Req::Node(k)` when `k.covers` its
  kind and it is **not a placeholder**: generated `SyntaxKind::is_placeholder()` is
  `MISSING_EXPR | UNKNOWN_STMT | UNKNOWN_ALTER_ACTION` (the reviewer named the first two; the
  third is the same kind of tolerant stand-in for an unrecognised `ALTER TABLE` action). A kind
  with no rule (`ERROR`, a statement declared ahead without a fragment rule) has no reading and
  **never** meets requirements.
- `required_children` stays, as the node-only summary for display and diagnostics ("a WHERE
  needs an expression") and for the plan's `required_children_are_listed_for_strict`; Strict
  (Task 4a's `validate_strict`) uses `meets_requirements`.
- Carry for Tasks 4a/4b: keywords stay `WORD` tokens in the tree (a keyword remapped to `IDENT`
  no longer satisfies its reading), and a missing required child is either absent or a
  placeholder, never an unrelated node in its place.

**M1.** `sql_lexer::TokenKind` and `TokenKind::ALL` (now `&'static [TokenKind]`) are declared by
one `macro_rules!` list (`token_kinds!`, block `m5-t03-token-kinds`), so a new kind cannot miss
`ALL`; the `position` match and its const check are gone.

**M2.** The generator also refuses a label under `*`, a label used twice in one rule (in any
branch), and a rule or a label whose accessor would be a Rust keyword or shadow an `AstNode` or
derived method (`syntax`, `cast`, `can_cast`, `clone`, `eq`, `ne`, `hash`, `fmt`).

**M3 (carry for Task 4b; no grammar change).** `CreateTriggerStmt::table()` is
`nth_child::<QualifiedName>(1)`: it is right only while the trigger's name, a certain child
before it, is present. A tolerant tree that drops the name would read the `FROM` table (or
nothing) as `table`. Task 4b's recovery must keep a placeholder (an `ERROR` node, or a
`QUALIFIED_NAME` over a `MISSING` token) where a certain child before a label is missing;
`meets_requirements` rejects such a tree in Strict either way (test
`create_trigger_without_its_name_fails_by_order`). The same holds for every positional label
(`BinExpr`'s `rhs`, `JoinExpr`'s `rhs`, `SetOperation`'s `rhs`). A wrapper node in `core.ungram`
would remove the risk for triggers; it is a shared-rule change, so it is left to the controller.

**M4.** `generated_code_is_fresh` compares the digest lines only (and that a new fragment changes
the digest); it no longer runs a nested `cargo`. The full regeneration diff is xtask's
`the_checked_in_files_are_fresh`, CI's `gen-syntax --check`, and the new
`run_in_check_reports_a_stale_file` (a default body slipped into `VisitExhaustive`, a missing
file).

**M5.** `gen-syntax` writes a fourth file, `generated/visit_list.rs`: one
`for_each_node_kind!` macro listing `(method, type, kind)` per node kind. **Only tests
`include!` it** (the library never does; a uniform impl through it would give an exhaustive
visitor default bodies by the back door, so a production `include!` of it is a review
finding). `visit.rs`'s `exhaustive_walk_reaches_every_kind_through_its_own_method` implements
`VisitExhaustive` through it and drives `walk_exhaustive` and `dispatch_exhaustive` over every
kind, a skip and a token kind used as a node.

**M6.** `SqlLanguage::kind_to_raw` has `debug_assert!(!kind.is_category())`.

**rowan 0.17.0 and deep trees (the reviewer's confirmed analysis; carries for Tasks 4a, 4b, 18).**
Recursive in `rowan`: the builder's `NodeCache` rehash (`node_hash`, for cached nodes with three
children or fewer, on every table resize), and the green tree's `Drop`, derived `Hash` and
`PartialEq`, and `Display`/`to_string`. So a deep tree overflows (or turns quadratic) wherever
one of those runs on it, not only in the builder. Deep shapes need no spaces to reach three
children or fewer per level: `a.a.a.…` (field access), `x::t::t…` (casts), `a COLLATE c COLLATE
c…`, `a ISNULL ISNULL…`, and `a+a+a…`. Task 4a bounds or avoids them (its own green building
without the cache, or a depth limit that covers these postfix and left-associative chains),
Task 4b's `long_chain_is_iterative` uses the space-free forms, and Task 18's green cache never
hashes, compares or drops a deep tree on a small stack (its key is the text's XXH3, not the
tree).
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

## m5-t10-fr1 — review fix round 1 (supersedes the m5-t10 points named below)

- **Base.** `m5` merged at 7e842ff9: Task 5's `corpus/catalog/seed.json` is now in place (byte
  for byte the fixture the rows were written against).
- **R-M5-56 (controller).** COMPL-39 → `c` (alg/12 SQL-COMPL-03 steps 3, 5, 6: `c` collides
  with neither `c1` nor `customers`); supersedes the m5-t10 "plan fixed value c2". JOIN-06
  stays `c2` (`c` is taken there). The plan's fixed values are amended by the controller.
- **A8 (controller reading, `compl.toml` header).** An alias position offers alias-name
  suggestions (SQL-COMPL-03's output, up to 3) and no other item kind (SQL-COMPL-01 step 5).
  Cited by COMPL-39, JOIN-06 and COMPL-21; COMPL-21 now expects `c` first, no keyword or
  column item, and `SELECT * FROM customers c┃` (SQL-COMPL-01 test case 14's DBeaver legacy
  keyword list gives way to step 5).
- **R-M5-57 (controller).** INSP-03: on PostgreSQL an `INSERT … VALUES` without a column list
  and with fewer values than columns is no violation (the targets are the first N columns,
  PostgreSQL's INSERT reference). The row expects no `correctness.insert-values-count`
  diagnostic (`expect.absent_rules`, new) with `control = "INSP-01"`; a lint row may expect no
  diagnostic only with absent rules and a control. The rule's positives (PG more values than
  columns or a mismatched column list; MySQL/SQLite fewer values) stay Task 31's goldens.
- **R-M5-58 (controller).** The spec wins over the plan's COMPL-32 value: a FROM-less SELECT
  list is a column position (SQL-COMPL-01 step 5), so COMPL-32 expects no `şehir` relation
  item (control COMPL-28, also T34's) and COMPL-40 keeps `customers` excluded. Carry: the
  Turkish prefix tier (`şeh` → şehir) is pinned in Task 34's `rank` unit test.
- **R-M5-59 (controller), A9.** JOIN items sort by SQL-COMPL-05's final key (score, then
  label length, then lexical); SQL-COMPL-02 step 3's distance enters the score as −10 ×
  distance rank. JOIN-01's "lexical within the tier" citation is replaced; JOIN-04, JOIN-14
  and COMPL-05 cite it.
- **Format rows fail closed on their own (I5).** `fail_closed_check` now tries two answers
  for format rows, every statement verbatim and skipped, and the unchanged text claimed as
  formatted (`skipped = []`), judged without text-dump goldens; every format row must fail
  both (no control). New spec-fixed checks: `max_width = 100` on every FX-FMT-01 row and
  FMT-13; `keyword_case` (every `KwCategory::Reserved` word in the preset's case: upper, FMT-07
  lower); `one_blank_line_between_statements` for the Default-based rows (R-M5-19);
  `leading_commas` (FMT-04), `operators_after` (FMT-05: no line starts with AND/OR),
  `indent_unit = 2` (FMT-06: spaces only, smallest indentation 2).
- **R-M5-55 (controller).** Deviation 1 (FMT-02..07 run Hacivat's presets and options) is
  confirmed. Deviation 2 (text-dump goldens) is accepted with conditions: what the spec fixes
  is asserted now (above), and **T30's review checks every blessed golden against SQL-FMT-01
  step 3 and R-M5-19** (carry). The layout choices the goldens will settle, which alg/13
  leaves open (SQ-7): where a clause body breaks (same line vs indented), whether JOIN's ON
  goes on its own line, `name (` vs `name(` before a column list, the Compact preset's indent
  (tab, per the DBeaver example) and keyword-per-line rule, the Aligned preset's alignment
  columns, the VALUES matrix layout under 1,000 rows, type-name case (`type_case`).
- **Token equivalence (minors).** The case relaxation is `CaseRelax::Keywords` for reformat
  rows and `CaseRelax::Reserved` for the keyword-case rows (SQL-FMT-03 step 1); a block
  comment's lines are compared without trailing spaces (SQL-FMT-02 step 3); PostgreSQL
  adjacent string literals separated by a newline must stay so (step 4). `max_width` counts
  chars, which equal display columns for the corpus texts (ASCII and Latin letters); display
  width proper (East Asian 2, combining 0) stays `sql-fmt`'s own test
  (`alignment_uses_display_width`), since `sql-testkit` has no `unicode-width` edge and no task
  edits its manifest.
- **INSP-06 at PG 16.** Not added as a row (the INSP ids are pinned at 30); Task 31's
  `derived_alias_rule_respects_pg16` holds the negative.
- **Gate.** The three `#[ignore]` tests `no_pending_completion_rows_at_the_gate`
  (`sql-ide`), `no_pending_insp_rows_at_the_gate` (`sql-lint`) and
  `no_pending_fmt_rows_at_the_gate` (`sql-fmt`) run in the full test set's
  `cargo test --release -p … -p sql-ide -p sql-lint -p sql-fmt -- --ignored` line (plan Global
  Constraints) and are listed for E3 and the formatter/lint exits.

## m5-t04b — Pratt tables, the ANSI core grammar and the fragment entry

(Task 4b: `sql-parser/src/{expr,fragment}.rs`, `src/grammar/core/{mod,atom,select,dml,recovery}.rs`,
`sql-dialect/src/prec/{mod,pg,mysql,sqlite}.rs` and `data/prec/{pg,mysql,sqlite}.toml`; tests
`sql-parser/tests/{recovery,expr_prec,core_grammar,fragment,stack_depth}.rs` and
`tests/support/core.rs`. SQL-PARSE-02 core, SQL-PARSE-03, P-2.)

### Precedence tables (SQL-PARSE-03)

- One TOML file per table, read with `include_str!` into a `OnceLock`; a file that does not parse
  or breaks a rule (unique ids, positive half-step levels in order, `<other>` alone in its row)
  is `None`, and the parser then reads no operator (fail closed). Rows carry alg/11's level
  (`level = 4.5` sits between two rows: MySQL's `PIPES_AS_CONCAT` `||` "between `^` and the
  unary operators"), the spellings, a **form** (`binary`, `prefix`, `between`, `in`, `like`,
  `is`, `postfix_null`, `collate`, `cast`, `subscript`, `at_time_zone`, `interval`, `escape`,
  `field`), the associativity and optional `when`/`unless` session modes (`PIPES_AS_CONCAT`,
  `HIGH_NOT_PRECEDENCE`). `[[set_op]]` rows rank `UNION`/`INTERSECT`/`EXCEPT` (PG and
  MySQL/MariaDB: `INTERSECT` tighter; SQLite: one level). MariaDB reads MySQL's table, the
  PG-wire servers PostgreSQL's.
- PostgreSQL's "any other operator" is the `<other>` row (infix and prefix, level 10); it never
  takes a spelling another row names (`=`, `<`, `*`, `::` keep their rows, as gram.y's token
  classes do). SQLite's `ISNULL`/`NOTNULL` row (`sq-09n`) is an addition to alg/11's table,
  from the same SQLite page.
- **One test per row:** `expr_prec.rs` `every_precedence_row_has_a_test` holds one case per row
  id (66 rows over three tables: 61 operator rows, 5 set-operation rows) and fails both ways (a
  row without a case, a case without a row); `every_row_spelling_parses_in_its_position` reads
  every binary spelling.

### The Pratt parser and flat chains (R-M5-53)

- `expr_bp(min_bp)`: a prefix row or a primary, then a loop over the table's infix and postfix
  rows. **A run of one level's left-associative binary operators is one flat `BIN_EXPR`** (the
  right operand is read at `bp + 1`, so the recursion goes only into tighter levels: at most one
  frame per level, never one per operator). Set-operation runs are one flat `SET_OPERATION`,
  names one flat `QUALIFIED_NAME`, and the postfix runs (`x::t::u`, `x COLLATE c COLLATE d`,
  `x ISNULL ISNULL`, `a[1][2]`, `(x).a.b`) one node each.
- **Non-associative levels** (PG comparisons, `BETWEEN`/`IN`/`LIKE`, `IS`): a second operator of
  the level after one whose last part is an expression is `NonAssocChain` (new
  `ParseErrorCode`, named exception in `lib.rs`); `a IN (1) IN (2)` and `a IS NULL IS NULL` are
  not (the rule ends with a closed part, as in gram.y). MySQL and SQLite levels associate.
- **Depth:** a prefix operand, a right-associative operand (MySQL `:=`) and every primary that
  holds an expression go through `Parser::nest`: parentheses, row lists and subqueries, calls'
  arguments, `CASE`, `CAST`, `EXISTS`, `IN` lists, quantified operands, type modifiers,
  subscripts, `VALUES` rows, derived tables and parenthesised from-items and queries.
  `stack_depth.rs` `nested_shapes_count_depth` runs 24 shapes 10,000 levels deep: each is
  `TooDeep` from the depth guard with under half the stack guard's budget used, lossless, and
  Strict rejects it.
- **Lookahead** is bounded by constants and never backtracks (carry M6 of `m5-t04a-fr1`): a call
  is told from a column over at most 32 name parts, a `t.*` star over 8, a derived table from a
  parenthesised from-item over a run of 32 `(`; each scan covers tokens the construct then
  consumes, so the work stays linear and no total step budget is needed. alg/11's "at most four
  tokens" is exceeded only by these constant windows (deviation).

### `core.ungram`: the controller-authorised shared-rule change (R-M5-53)

Regenerated with `cargo xtask gen-syntax` (never hand-edited):
- `QualifiedName = NameRef ('.' NameRef)*` (was left-recursive);
- `SetOperation = QueryBody op quantifier? QueryBody (op quantifier? QueryBody)*` (labels
  `lhs`/`op`/`quantifier`/`rhs` gone);
- `BinExpr = Expr BinOp Expr (BinOp Expr)*` (labels gone);
- `PostfixExpr`, `CastExpr`'s `::` form, `IndexExpr`, `FieldExpr`, `CollateExpr`: their postfix
  part repeats.

Readers (named exception, `sql-syntax/src/ast.rs` block `## m5-t04b-chains`):
`BinExpr::{operands, operators}`, `SetOperation::{operands, operators}` (each operator with its
quantifier, `ast::SetOperator`), `QualifiedName::parts`; the generated accessors are `exprs()`,
`bin_ops()`, `query_bodies()`, `name_refs()`. A chain is left-associative: operator i joins the
first i + 1 operands and operand i + 1. `sql-syntax/tests/ast.rs`'s BinExpr and SetOperation
cases are rewritten for the flat shapes (named exception).

**Still nested (fail closed past the tree cap):** only the shapes R-M5-53 names are flat. A
long alternation of different postfix forms (`x::t COLLATE c::t COLLATE c…`), `IS`/`IN`/`LIKE`
chains of one level, JOIN chains (left-deep `JOIN_EXPR`, one level a join), right-associative
runs and every genuinely nested shape count toward `MAX_TREE_DEPTH` (1,024) and end in
`TooDeep` past it; Strict then rejects.

### The core grammar and the dispatch rows (named exception)

- The `SELECT`, `(`, `INSERT`, `UPDATE` and `DELETE` rows of the PG, MySQL/MariaDB and SQLite
  tables (SQLite has no `(` row) now run the core rules (`grammar::core::{select,insert,update,
  delete}_statement`) until Tasks 13, 14a, 15 and 17 replace them (each row is marked
  `## m5-t04b: the core grammar until T…`). Every other row is still the fail-closed stub.
  Task 4a's `every_row_points_at_unknown_stmt_until_its_grammar_lands` checks the five core
  rows answer their kind with no `NotImplemented` (named exception).
- Scope: SELECT core (`ALL`/`DISTINCT`, targets with `AS`/bare aliases and `t.*`, `FROM` with
  joins (`NATURAL`, `INNER`, `CROSS`, outer, MySQL `STRAIGHT_JOIN`; `ON`/`USING`; PG needs a
  condition on every join but `CROSS`/`NATURAL`, MySQL on outer joins), derived tables with
  column aliases, parenthesised from-items, `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY` with
  `ASC`/`DESC` and `NULLS` (PG, SQLite), `LIMIT` (`ALL` on PG, `m, n` and `OFFSET` on
  MySQL/SQLite), PG's `OFFSET` clause in either order, set operations); expressions (literals,
  `$n`/`?`/`:name` parameters, MySQL variables, names and calls with `DISTINCT`/`ALL`/`*`,
  `CASE`, `CAST`, `EXISTS`, subqueries, row lists, `IN`/`BETWEEN`/`LIKE` and kin/`IS`, quantified
  comparisons on PG and MySQL, every operator of the three tables); `INSERT INTO t [(cols)]
  VALUES|SELECT|DEFAULT VALUES` (no `DEFAULT VALUES` on MySQL), `UPDATE t [alias] SET … [WHERE]`
  (`DEFAULT` allowed), `DELETE FROM t [alias] [WHERE]`.
- **Not read by the core (left over, an error, Strict rejects):** `WITH`, `RETURNING`,
  `ON CONFLICT`, `ON DUPLICATE KEY UPDATE`, `UPDATE … FROM`, `DELETE … USING`, multi-table DML,
  `ORDER BY … LIMIT` in DML, `INTO` (PG `SELECT INTO` creates a table), locking clauses,
  `FETCH`, `WINDOW`/`OVER`/`FILTER`, `DISTINCT ON`, `LATERAL`, typed literals, PG string
  continuation, `ARRAY`/`ROW(`, special forms, multi-word type names. `core_grammar.rs`
  `strict_rejects_what_the_core_does_not_read` pins the list, a second statement
  (`NotOneStatement`, or the stub's `NotImplemented`) and MySQL executable comments (`/*! … */`
  is a token the grammar never reads).
- Recovery: a missing expression is a `MISSING_EXPR` slot with `ExpectedExpression` at the next
  token (positional labels never shift, T3 carry); a missing `)` is `MissingRParen`, and unless
  the parser stands on a clause end the tokens up to the matching `)` (never past `;`) are one
  `ERROR`; a statement never ends early: leftovers up to `;` are one `ERROR` with
  `UnexpectedToken`. **Deviation:** `SELECT a, FROM t` reports `TrailingComma` at the comma
  *and* `ExpectedExpression` at `FROM` (the plan names both: `missing_expression_keeps_the_tree`
  and `trailing_comma_before_from_is_trailing_comma`).
- **Reserved words** (`ReservedWordAsIdentifier`, Tolerant remaps to `IDENT`): PostgreSQL's and
  MySQL's keyword categories. MariaDB's and SQLite's keyword tables mark every keyword reserved
  (their sources carry no flag; `sql-ident` quotes them all for the same reason), which would
  make `id` or `key` errors, so MariaDB reads MySQL's categories and SQLite a list of the
  keywords parse.y gives no identifier fallback (`grammar::core::SQLITE_RESERVED`, Inferred).
  After `AS` any word is a label (PG `ColLabel`) except a clause keyword. Words in
  `recovery::ALIAS_STOP` (join, clause and operator words) are never bare aliases.
- Structural words are matched by spelling (`CAST`, `CASE`, `EXISTS`, `NULL`, `TRUE`, …):
  MySQL's keyword table has no `CAST`, SQLite's no `TRUE`.
- Recovery sets (alg/11 :128) are `sql_parser::recovery::{STATEMENT_*, CLAUSE_*, EXPR_*,
  LIST_TOKENS, COLUMN_DEF_*, ALIAS_STOP}` (re-exported from `grammar::core::recovery`, named
  line in `lib.rs`).

### The fragment entry (P-2)

- `parse_fragment` builds `SOURCE_FILE { EXPR_FRAGMENT { Expr } }` or `SOURCE_FILE {
  SORT_LIST_FRAGMENT { SORT_ITEM (',' SORT_ITEM)* } }`. The two nodes are a new grammar file,
  `grammar/fragment.ungram` (named exception: Task 1a's frozen core kind list admits new kinds
  only from a fragment file; `sql-syntax/tests/seams.rs`'s
  `node_kinds_equal_the_core_ungram_rules_plus_the_declared_ahead_statements` now reads every
  `*.ungram`, named exception). The engine got a fragment entry
  (`parser::parse_fragment_with`, named exception in `parser.rs`): no statement list and no `;`
  handling; whatever the rule leaves, a `;` included, is one `ERROR` with `UnexpectedToken`.
- **Deviation: `validate_fragment(&Parse, Fragment, &DialectCtx) -> Result<(), StrictParseError>`**
  (new, `fragment.rs`) is the fragment's Strict check; `validate_strict` rejects a fragment
  parse (it is not a statement; its `StmtKind` answer has no fragment value). It shares Strict's
  two lines (`strict::checked_tree`, the refactored body of `validate`), requires the root's one
  node to be the fragment's kind and the root to hold no `;`, and **rejects a line comment that
  ends the text, or a block comment left open at its end** (SQLite's lexer accepts one): M6
  splices the fragment into a statement (`WHERE <fragment> LIMIT 100`), and such a comment
  would hide what follows. It checks syntax only: subqueries and calls are allowed, and the
  caller classifies them. P-2's row in the plan says "+ `validate_strict`"; M6 calls
  `validate_fragment` instead.

### Carries closed

- **M-c (closed set):** `gen-syntax` emits `SyntaxKind::allowed_children() ->
  Option<AllowedChildren>` (every node kind a rule names, typed enums flattened, and one token
  set over its token literals; `sql-syntax/src/required.rs` block `## m5-t04b`, named
  exception: `AllowedChildren`, `children_allowed`, `children_allowed_with`). Strict's second
  line now also requires every non-trivia child of every node to be allowed (a statement's own
  `;` excepted; the root's nodes must be statements). Tests: xtask
  `allowed_children_are_the_rules_closed_set`, `core_grammar.rs`
  `strict_rejects_a_child_its_rule_does_not_allow` (a `WORD DROP`, a `DELETE_STMT`, a `;` and an
  `IDENT` forged into a `SELECT_CORE` that meets its requirements).
- **M-e (events per token):** `core_grammar.rs` `events_per_token_stay_at_most_eight` parses the
  whole read corpus (`sql-testkit/corpus/read/*.sql`, 1,274 statements in their dialects):
  the worst is **5.50 events a significant token** (`HV-FACT m5-t04b
  worst_events_per_token=5.50`); 1,021 of them parse clean with the core alone. The count comes
  from a hidden test hook, `parser::last_parse_events()` (named exception in `parser.rs`).
- **Positional labels (T3 carry):** the core keeps a `MISSING_EXPR` wherever an operand is
  missing (`missing_operands_keep_their_slots`); the core builds no `CreateTriggerStmt` (Task
  14b/16/17 keep the carry).
- **Probe (named exception, `probe.rs`):** a marker past the end of the text records nothing
  (the core grammar tests at EOF, which a marker at the very end does mean); Task 4a's probe
  test now uses a stub head (`VALUES`) for "a marker inside a token".

### The measurement behind `max_depth` (R-M5-25, T1a carry N1)

`stack_depth.rs` `max_depth_fits_half_the_parser_stack` parses each shape at exactly
`Limits::EDITOR.max_depth` (1,000) nesting levels on a pool job, checks the stack guard never
fired (no root-level `ERROR`), and measures by addresses from the job's entry (`HV-FACT
m5-t04b` lines, macOS arm64):

| shape | debug bytes/level | debug from job | release bytes/level | release from job |
|---|---|---|---|---|
| parentheses | 768 | 772,224 | 448 | 450,361 |
| `CASE` in call arguments in subqueries (3 nests a unit) | 1,136 | 1,139,856 | 597 | 599,545 |
| operator ladder (every precedence level between two parens) | 2,787 | 3,140,528 | 1,130 | 1,274,537 |

All under `PARSER_STACK_BYTES / 2` (8 MiB) in debug and release: **`Limits::EDITOR.max_depth`
stays 1,000.** The composite shapes reach the tree cap (`MAX_TREE_DEPTH` 1,024; about ten nodes
a `CASE`-in-call-in-subquery unit) well before 1,000 nesting levels, so for them the cap, not
`max_depth`, reports `TooDeep`; the stack measurement covers the parse phase all the way to
`max_depth` either way.

### Named exceptions (files outside Task 4b's list)

`core.ungram` (R-M5-53) and the regenerated `sql-syntax/src/generated/**`; new
`grammar/fragment.ungram`; `xtask/src/gen_syntax.rs` (M-c emission and its test);
`sql-syntax/src/{ast.rs,required.rs,lib.rs}` (blocks marked `## m5-t04b`);
`sql-syntax/tests/{ast.rs,seams.rs}`; `sql-parser/src/{lib.rs,parser.rs,strict.rs,probe.rs}`
(marked lines; `lib.rs`'s dead `unparsed` stub helper removed with the fragment stub);
`sql-parser/src/grammar/{mod.rs,pg/mod.rs,mysql/mod.rs,sqlite/mod.rs}` (the five core rows and
the T4a row test); `sql-parser/tests/{engine,probe,seams,strict}.rs` (the stub cases moved to a
head still on the stub: `VALUES` on PostgreSQL).

### Carries for later tasks

- **Tasks 13/15/17** replace the core rows with their dialect rules (keep the core's shapes and
  its `MISSING_EXPR` slots). PG: `ColName`/`TypeFuncName` keyword positions (the core errors
  only on `Reserved`), `((SELECT 1) UNION (SELECT 2))` as an expression (the core reads a
  parenthesised subquery operand only), `LIKE ANY`, `:` in subscripts. MySQL/MariaDB (T15):
  `FROM DUAL` (`DUAL` is reserved, so the core errors), `INSERT t VALUES` without `INTO`,
  `->`/`->>`, MariaDB's own reserved words (the core reads MySQL's categories). SQLite (T17):
  check `SQLITE_RESERVED` against the server (Task 20), `x NOT NULL` postfix, `IN ()`.
- **Task 26:** Strict accepts a core `SELECT` with any function call (`pg_sleep`, `nextval`,
  `set_config`, `lo_unlink`, …) as `Select`: the classifier's own walk decides its effects.
- **M6:** use `validate_fragment`, not `validate_strict`, for `parse_fragment`'s result.

## m5-t04b-fr1 — review fix round 1 (supersedes the m5-t04b points named below)

(The opus hostile review of `41d1ffde`: no Critical, no safety bypass, 2 Important. This
block supersedes `m5-t04b`'s "The measurement behind `max_depth`" and the MySQL rows of its
precedence-table text.)

- **I1, R-M5-64 (controller): `Limits::EDITOR.max_depth` = 768** (was alg/11's 1000). The
  review's heavy ladders spend one nest level a unit (a subquery) and hold, inside it, every
  special form whose last part is an expression and one operator per precedence level, with no
  prefix operator (which would spend a nest level of its own): the most Pratt frames a nest
  level can hold. At 1000 they did not leave half the parser stack free in debug.
  `stack_depth.rs` `max_depth_fits_half_the_parser_stack` now runs nine shapes at exactly
  `max_depth` nest levels and checks, for each, that the stack guard never fired (no root-level
  `ERROR`), that the distance from the pool job's entry is at most `PARSER_STACK_BYTES / 2`, and
  that two units more is `TooDeep` from the depth guard (still no abort). Measured on this
  branch (macOS arm64, `HV-FACT m5-t04b-fr1` lines; bytes per **unit**, a unit being
  `nests` levels of `Parser::nest`):

  | shape | nests a unit | debug bytes/unit | debug from job at 768 | release bytes/unit | release from job at 768 |
  |---|---|---|---|---|---|
  | parentheses | 1 | 800 | 618,656 | 432 | 334,137 |
  | `CASE` in call arguments in subqueries | 3 | 3,584 | 921,760 | 1,744 | 448,825 |
  | operator ladder (`(a OR b AND c = d \|\| e + f * g ^ - `) | 2 | 6,560 | 2,523,296 | 2,400 | 923,961 |
  | heavy ladder, PG (`(SELECT 1 FROM t WHERE a OR b AND c IS DISTINCT FROM d = e LIKE f \|\| g + h * i ^ j AT TIME ZONE `) | 1 | 8,512 | 6,541,504 | 3,248 | 2,496,985 |
  | heavy ladder, PG, no subquery | 1 | 7,920 | 6,086,848 | 2,976 | 2,288,089 |
  | heavy ladder, MySQL (`OR XOR AND = BETWEEN…AND LIKE \| & << + * ^`) | 2 | 9,472 | 3,641,504 | 3,536 | 1,360,345 |
  | heavy ladder, MySQL with `PIPES_AS_CONCAT` | 2 | 10,192 | 3,917,984 | 3,776 | 1,452,505 |
  | heavy ladder, SQLite | 1 | 7,152 | 5,496,992 | 2,624 | 2,017,753 |
  | heavy ladder with set operations (PG) | 1 | 8,960 | 6,885,568 | 3,600 | 2,767,321 |

  The worst, 6.89 MB in debug, fits the 8 MiB half; 768 is kept. (The MySQL ladders take two
  nest levels a unit: BETWEEN's second operand is a predicate, read one nest deeper, below.)
  `m5-t04b`'s table gave the operator ladder's bytes per *nest level*, mislabelled; this table
  supersedes it. Named exceptions: `lib.rs` (the value and its doc), Task 4a's
  `tests/limits.rs` `nesting_at_exactly_max_depth_is_not_a_limit` and Task 1a's
  `tests/seams.rs` `limits_are_the_alg11_values` (768 for 1000).
- **I2: MySQL/MariaDB's predicate tier** (the server's grammar, `sql_yacc.yy`: `bool_pri` over
  `predicate` over `bit_expr`). `IN`, `BETWEEN`, `LIKE`, `REGEXP`/`RLIKE`, `MEMBER OF` and
  `SOUNDS LIKE` are a level of their own, 10.5, tighter than the comparisons and `IS` (11) and
  looser than `|` (10): `2 = 2 IN (1, 2)` is `=(2, IN(2, 1, 2))`. Rows `my-10i`, `my-10b`,
  `my-10l`, `my-10r`, `my-10m` replace `my-11l`, `my-11i`, `my-12` and take `MEMBER OF`/`SOUNDS
  LIKE` out of `my-11` (68 rows now). Two table features: `assoc = "none"` (`Assoc::None`: two
  operators of the level never follow each other, whatever ends the first, since a predicate's
  left operand is a `bit_expr`: `a IN (1) IN (2)` is `NonAssocChain`), and `operand_level` (the
  level a form's last right operand is read at): BETWEEN's second operand is a predicate
  (`a BETWEEN 1 AND 2 BETWEEN 3 AND 4` nests to the right, one `nest` level deeper, so the
  recursion is counted), LIKE's right operand and its `ESCAPE` a `simple_expr` (level 4.5: no
  bit operator; `a LIKE b + c` is an error, as on the server). The manual's precedence list puts
  the predicates with the comparisons; the grammar decides. Tests: `expr_prec.rs`
  `mysql_predicates_bind_tighter_than_comparisons` and the review's six shapes in
  `every_precedence_row_has_a_test`. **Carry, Task 37 (C-P1):** `SELECT 2 = 2 IN (1, 2)`
  returns 0 on MySQL and MariaDB.
- **M1: call names.** A statement, clause, join or expression-structure keyword is never a
  function name (`SELECT SELECT(1)`, `SELECT INTO(1)`, `WHERE LATERAL(1)`: the expression is
  missing), and a reserved word names a function only where the dialect has one: every core
  dialect `LEFT`, `RIGHT`, `REPLACE` and the `CURRENT_TIME`/`CURRENT_TIMESTAMP`/`LOCALTIME`/
  `LOCALTIMESTAMP` precision forms; MySQL/MariaDB also `IF`, `INSERT`, `MOD`, `CHAR`, `CONVERT`,
  `DATABASE`, `SCHEMA`, `REPEAT`, `DEFAULT`, `CURRENT_DATE`, `CURRENT_USER`, `UTC_DATE`,
  `UTC_TIME`, `UTC_TIMESTAMP` (Task 15 extends the list). Any other reserved call name is
  `ReservedWordAsIdentifier` (Strict rejects). **`ROW(…)` is now a row constructor**
  (`ROW_EXPR`) on PostgreSQL and MySQL/MariaDB (supersedes `m5-t04b`'s "`ROW(` not read"); on
  SQLite `row(…)` stays a call. Test: `reserved_words_as_function_names`.
- **M2:** `validate_fragment` rejects a line comment that no line feed follows (`\n` or `\r\n`),
  whatever the dialect's lexer makes of a lone `\r`.
- **M3 (carry, Tasks 15 and 26):** MySQL optimizer hints (`/*+ … */`) are trivia today, but some
  change what a statement does (`SET_VAR(foreign_key_checks=0)`, `SET_VAR(unique_checks=0)`,
  `SET_VAR(sql_mode=…)` on DML): Task 15 attaches them to their keyword, and the classifier
  (Task 26) must read hint trivia and treat such a hint as an effect.
- **M5:** `INSERT INTO t ((SELECT 1))` is a query source: a column list never starts with `(`.
- **M6 (note):** adversarial recovery inputs reach about 10 events a significant token (the
  review's `CASE WHEN WHEN …`: 9.99); the engine's bound (16 a token plus 1,024) holds, and the
  read corpus stays at 5.50.
- **The review's hostile tests** are adopted as `sql-parser/tests/hostile_review_t04b.rs` with
  three changes: PostgreSQL's `#` is an operator (bitwise XOR), so `a = 1 # x` is one expression
  there; `a = 1 -- x\r` is rejected on PostgreSQL too (M2); and the `slices` shape writes
  `a[1 : ` (PostgreSQL lexes `:a` as a psql variable, so `a[1:a[…` never nested).


## m5-t09-fu — no splitter checkpoint at a byte-order mark

- **Found:** `sql-split/tests/incremental.rs` `incremental_resplit_over_edit_runs`, seed
  `8961388481996421168` (PostgreSQL, psql; edit 2 types `"\r\nDELIMITER $$\n"` at 2040):
  the incremental `split_start_at(4848)` was `Initial`, a fresh document's `InDollar("q")`.
- **Not a Task 9 regression.** The same seed fails the same way on `6bb149aa` (m5 before the
  Task 9 merge): the cause is older than `restart_after_client`. psql has no `DELIMITER`, so
  the typed `$$` opens a dollar quote that the old text's `$$INSERT …` now closes; the window
  to the end is split again, and its pass (lexed afresh from the window's start) placed its
  2048-byte checkpoint on the token `\u{feff}$q$`, a BOM-led word (mid-text, the lexer reads a
  BOM as a word character). `split_start_at` lexes on from the last checkpoint in `Initial`;
  from there the BOM is a lexing's leading white space, `$q$ x; $q$` a closed dollar quote,
  and everything after it clean, where the document (and a fresh pass, whose checkpoints fell
  elsewhere) is inside the `$q$` the word's second `$q$` opens.
- **Root cause and fix:** `Walker::run` recorded a checkpoint at any token start. It now
  skips a token that starts with a BOM (the next token takes the checkpoint), as
  `sql_lexer`'s own `checkpoint_at` does. A fresh document hit it too, not only a window
  (`a_fresh_checkpoint_never_sits_at_a_byte_order_mark`: a psql command first, then a BOM-led
  word as the first token 2048 bytes in).
- **Open or closed:** both, by offset. Past the word (4848 in the seed) it erred **open**
  (`Initial` inside a dollar quote: a selection split from there would be split as SQL from a
  clean state). Right after the word's first `$q$ x;` it erred **closed** (`InDollar` where
  the text is clean: a carried-state refusal). In the seed's offset the document's own token
  (`token_cut_by`) still marked a selection there, so `selection_cuts` agreed; the wrong state
  reached `split_selection` only where the splitter's lexing differs from the document's.
- **Sibling, fixed with it:** before any restart, `split_start_at` lexed from the start of the
  document's token at `at`; inside a BOM-led word that read the BOM as leading white space
  (`SELECT \u{feff}$$x` → `InDollar("")` after `$$`). It now answers `Initial` inside a token
  that starts with a BOM past the text's start (a word, or white space in SQLite). Not
  reachable through Run (a selection edge inside a token is cut by `token_cut_by` first), but
  `split_start_at` is public.
- **Restarts at a BOM are unchanged:** the only ones the pass records are Task 9's (after a
  client command, where it does lex afresh at the BOM, reading it as white space by design, M3).
- **Tests:** the seed in `incremental.proptest-regressions` as an XorShift seed whose first
  `u64` is the seed (`xs 2631591855 650256533 1 0`; a pass-through `pt` seed would replay in
  the file's other property too, which then generates from zeros and never ends);
  `a_window_checkpoint_never_sits_at_a_byte_order_mark` (the seed's edit, cut down to a
  2.9 KB script), `a_fresh_checkpoint_never_sits_at_a_byte_order_mark`,
  `split_start_at_inside_a_bom_led_word_is_initial`.

## m5-ci-3

CI run 46730842818 (m5 974cbf11) failed off macOS; tests only, no product change.

- `editor_lines_m3c::history_recall_at_the_last_line`: the refused-recall hint is now expected per platform. Off macOS it is the `hv-editor-recall-empty-only-move` sentence with the move-line-up chord looked up from the active keymap (`chord_of`), never a literal. The last recall key is the older direction, so the up chord. No other test asserts the old hint text off macOS.
- `sql-safety/tests/seams_m5.rs::own_backend_hook_is_test_only`: compares the single mention with `Path::ends_with` (component-wise), not a `/`-spelled string suffix that fails on Windows `\` paths. The sibling scanners added in M5 (`hacivat-exec` seal grep) already normalise `\` to `/`; `pg_coverage` uses `Path::ends_with`.
- `explorer_toolbar::a_waiting_locate_ends_after_its_time`: the gated connect is bounded by the profile's `connect_timeout_s` (15 s) on the real tokio clock, which `advance_clock` does not move, so a slow runner could end the held connect before the assertion. The test profiles now set `connect_timeout_s = 3600`. Not reproducible locally (10 of 10 pass under `LANG=tr_TR`); this is the only real-clock path found, and the assertion is unchanged.

## m5-t13 — PostgreSQL queries, expressions and type names

(Task 13: `src/grammar/pg/{select,expr,types,names}.rs`, the PG `SELECT`, `WITH`, `VALUES`,
`TABLE` and `(` rows; tests `sql-parser/tests/pg_query.rs`,
goldens `tests/golden/pg/query/*.txt` (38), probes `tests/golden/pg/probes.txt` (801),
`sql-safety/tests/pg_query_oracle.rs`. SQL-PARSE-02 PG, SQL-PARSE-03 PG, P-2's PG golden.)

### Scope and shapes

- **Queries.** `SELECT_STMT { WITH_CLAUSE? QueryBody ORDER_BY_CLAUSE? LIMIT/FETCH? OFFSET?
  LOCKING_CLAUSE* }`, the limit and the locking clauses in either order (the server's
  `select_no_parens`); `DISTINCT ON`, no target list unless `DISTINCT`; `FROM` with `ONLY t`,
  `t *`, table aliases with column lists, `TABLESAMPLE … REPEATABLE`, derived tables, `LATERAL`
  subqueries and functions, functions `WITH ORDINALITY`, joins with `USING (…) AS j`,
  parenthesised joins (a parenthesised single table is an error, as on the server); `GROUP BY
  [ALL | DISTINCT]` with `ROLLUP`/`CUBE` (expressions) and `GROUPING SETS` (elements, `()`);
  `WINDOW`; `ORDER BY … USING op`; `FETCH FIRST|NEXT … ROWS ONLY|WITH TIES`; `FOR UPDATE | NO
  KEY UPDATE | SHARE | KEY SHARE [OF …] [NOWAIT | SKIP LOCKED]`; set operations flat per level.
- **The server's own checks** (`insertSelectOptions`, the frame rules, the limit forms) are
  errors here too: a parenthesised body and its query both with `ORDER BY`, a limit clause or
  `WITH` (also `((SELECT 1 ORDER BY 1) ORDER BY 1)`); `WITH TIES` without `ORDER BY`; `LIMIT
  m, n`; a `FETCH`/`OFFSET … ROWS` count that is not the grammar's `select_fetch_first_value`;
  a frame starting at `UNBOUNDED FOLLOWING`, ending at `UNBOUNDED PRECEDING` or ending before
  it starts.
- **`VALUES` and `TABLE` rows** answer `Values`/`Table` with their own node, or `Select` (a
  `SELECT_STMT`) when a set operation or a query clause follows: both rows' kinds gained
  `Select` (named lines; examples in `every_rows_kinds_cover_what_its_head_can_produce`).
  libpg_query calls all three `SelectStmt` (Task 19 maps them).
- **`WITH` and data-modifying CTEs.** A data-modifying statement after `WITH` and a
  data-modifying CTE body run **their dispatch row's rule** (`find_row(STMT_TABLE, head, …)`),
  never a rule of Task 13's: Task 14a's rows replace the core ones and are reached unchanged.
  A CTE body is a statement node of the kind its rule answered (`UNKNOWN_STMT` for MERGE's
  stub; a kind other than Select/Insert/Update/Delete/Merge is an `ERROR` node). **Carry for
  Task 14a:** a row rule reached from a CTE body runs one `Parser::nest` level deep and must
  stop at the CTE's `)`: `core::finish_statement` now ends at the closing `)` when
  `depth() > 0`, and `grammar::unknown_stmt` stops there too (named exceptions), so Task 14a's
  rules must end with `finish_statement` (or do the same).
- **Expressions.** String continuation (`'a'\n'b'`: one `LITERAL`, two tokens; only a line
  break with spaces and line comments around it, the next string a plain `'…'`, else
  `StringContinuationNeedsNewline`; `E'…'`, `B'…'`, `X'…'` and `U&'…'` continue); typed
  literals (`name 'str'` for any type name, `timestamp(3) with time zone '…'`, `double
  precision '…'`, `numeric(10, 2) '…'`), interval literals (`INTERVAL '1' DAY TO HOUR`;
  `SECOND(p)` after the string is an error); the SQL value functions as `LITERAL`s; `$n`;
  `ARRAY[…]` (nested brackets all arrays or none), `ARRAY(query)`; `ROW(…)`; subscripts and
  slices only after a name, a parameter, a parenthesised expression, a subquery or a field
  selection (`f(x)[1]`, `ARRAY[1][1]`, `a[]` are errors); `OPERATOR(schema.op)` infix and
  prefix at the "other operator" level (`BIN_OP { OPERATOR_NAME }`); `:`, `:=` and `=>` are
  never operators (named arguments only); `LIKE|ILIKE ANY|ALL|SOME (array | subquery)` (not
  `SIMILAR TO`, no `ESCAPE`); calls with `DISTINCT`/`ALL`, `VARIADIC` (last only), named
  arguments, `ORDER BY`, then `WITHIN GROUP`, `FILTER`, `OVER` in that order (no `DISTINCT`,
  `ORDER BY`, `VARIADIC` or `*` with `WITHIN GROUP`); `COALESCE`, `GREATEST`, `LEAST`,
  `NULLIF`, `GROUPING`, one-argument `NORMALIZE` and `MERGE_ACTION()` take plain arguments; the
  special forms `EXTRACT` (the field is a `NAME`, never a column), `SUBSTRING` (`FROM`/`FOR`
  in either order, `SIMILAR … ESCAPE`, plain arguments), `TRIM`, `POSITION`, `OVERLAY`;
  `((SELECT 1) UNION (SELECT 2))` as an expression (T4b carry).
- **`b_expr` (new engine state, named exception in `parser.rs`).** `POSITION(a IN b)`'s
  operands and `BETWEEN`'s lower bound are the server's `b_expr`: no `IN`, `LIKE`, `BETWEEN`,
  `IS` but `IS DISTINCT FROM`, `COLLATE`, `AT TIME ZONE`, `NOT`, `AND`, `OR` or quantified
  comparison outside brackets. `Parser::{restricted, set_restricted}`; `Parser::nest` clears
  it for what a bracket holds; a prefix operand keeps it. Found by the libpg_query check
  (`position(a COLLATE "C" IN b)` was accepted).
- **Type names.** `TYPE_REF { QUALIFIED_NAME … }`, or for `double precision`, `[national]
  character|char varying`, `national character`, `nchar|bit varying` and `interval <fields>`
  the name's keyword tokens (and `INTERVAL_UNIT`) in the `TYPE_REF` itself (no name to
  resolve); modifiers by class (`int`,
  `bigint`, `boolean`, `real`, `json`, `double precision` none; `float`, the character types,
  `timestamp`, `time`, `interval` one integer; the rest an expression list); `WITH|WITHOUT
  TIME ZONE` after `timestamp`/`time`; bounds `[]`, `[n]`, `ARRAY[n]` (integers only). `SETOF`,
  a bare `ARRAY` suffix and `%TYPE` are errors.
- **Keyword positions** (T4b carry, `names.rs`): `ColId` (columns, tables, aliases, CTE and
  window names, first parts), `type_function_name` (one-word functions and types, named
  arguments), `ColLabel` (after `AS` in a target list, later name parts), bare labels (any
  word but the `AS_LABEL` ones, a list copied as data from the vendored libpg_query's
  `kwlist.h`, PG 18). A word in the wrong position is `ReservedWordAsIdentifier`.
- **`SELECT … INTO t`** creates a table: Tolerant reads `INTO_CLAUSE`, the parse marks it
  classifier-unsupported, so Strict rejects it (it is never a plain query to the classifier).
- **Not read (an error, Strict rejects; F31):** `ROWS FROM`, column definition lists, `ONLY
  (t)`, `FOR READ ONLY`, `USING OPERATOR(…)` in ORDER BY, `IS [NOT] NORMALIZED | DOCUMENT |
  JSON`, `BETWEEN ASYMMETRIC`, `XMLELEMENT`/`JSON_OBJECT`/`TREAT`/`COLLATION FOR` and kin,
  `NORMALIZE(x, form)`, `$1.f`, `a.b[1].c`, `name(args) 'str'`, `interval '1' second(3)`,
  `a[1:b]` (`:b` is a psql variable). Each is a `known-reject` probe.

### Shared-rule change (controller-serialised named exception); no fragment file

`core.ungram`, regenerated with `cargo xtask gen-syntax`: `Literal` gains `CURRENT_ROLE`,
`CURRENT_USER`, `SESSION_USER`, `SYSTEM_USER`, `USER`, `CURRENT_CATALOG`, `CURRENT_SCHEMA`;
`SpecialFormArg` gains `SIMILAR`/`ESCAPE`, a bare trim side (`TRIM(BOTH FROM x)`) and a `Name`
alternative (`EXTRACT`'s field); `LikeExpr`'s quantifier gains `SOME`; `TypeRef`'s name is
`QualifiedName` or one of the multi-keyword names (token alternatives, `'INTERVAL'
IntervalUnit`). **Deviation: no `grammar/pg_query.ungram`.** PostgreSQL's queries need no
node of their own: every construct of the scope has its node in `core.ungram` (Task 1a wrote
the PG children up front). The one candidate, a `PgTypeName` node for the multi-keyword type
names, would have made the shared `TypeRef` name a fragment's node, which breaks the closed
core (`xtask` `core_ungram_parses_and_is_closed`, `seams.rs`
`every_core_rule_is_referenced_or_a_root_and_defined_before_use`); keyword tokens in `TypeRef`
keep the core closed and add no kind.

### Other named exceptions

- `src/expr.rs`: the PG hooks (`OPERATOR(…)`, the non-operators, the subscript bases, `LIKE
  ANY`, `b_expr`, `BETWEEN`'s lower bound); `expr_bp` became one function `pratt(p, min_bp,
  lhs)` with `expr_bp_from` (a parenthesised subquery that does not continue as a query) and
  the prefix/primary choice in its own `operand` function, to keep frames small (below).
- `src/grammar/core/{atom,select}.rs`: PostgreSQL's `primary`, `type_ref`, `select_stmt_node`
  and `sort_items` (the fragment's too) run the PG grammar; `case`, `cast_call`, `exists`,
  `row` are `pub(crate)`. `src/grammar/core/mod.rs`: depth-aware `finish_statement`,
  `finish_group`. `src/grammar/mod.rs`: `unknown_stmt` stops at a CTE's `)`; the T4a row test
  and the kinds test (PG `WITH`/`VALUES`/`TABLE`). `src/parser.rs`: `trivia_before(n)` (string
  continuation) and the restriction.
- Tests: `core_grammar.rs` (`FOR UPDATE`, `WITH` in a subquery and `OVER` are rejected outside
  PostgreSQL only now; `SELECT … INTO` still in every dialect); `probe`/`seams`/`strict.rs`
  stub cases moved from PG `VALUES` to `CHECKPOINT`; `stack_depth.rs` (new shapes).
- New `fuzz/dictionaries/parse_pg.dict` (a libFuzzer dictionary of this grammar's tokens for
  `parse_pg`, named in `fuzz/README.md`; Task 19 wires the nightly run).

### The libpg_query check (review probe "Strict accepts what libpg_query rejects")

`sql-safety/tests/pg_query_oracle.rs` (a new file in a crate that already depends on both
`sql-parser` and `sql-oracle-pg`; no manifest change): every golden, every probe and every
statement of `sql-testkit/corpus/read/pg.sql` that our Strict accepts, libpg_query parses as
the same top-level statement (`Values`/`Table` → `SelectStmt`); every probe keeps its
recorded libpg_query verdict. `HV-FACT m5-t13 read_corpus_pg_strict_accepted=293/304`;
probes 458 accept, 284 reject, 59 known-reject, 0 we-accept-they-reject. **Finding for Task
19:** `(SELECT 1 LIMIT 1) OFFSET 1` makes libpg_query abort the process in this build (`TRAP:
failed Assert("!stmt->limitOption")`, gram.y): the differential must keep such input off its
own process (we reject it). The probe file never holds it.

### Stack (R-M5-25, R-M5-64): `max_depth` 768 holds

`stack_depth.rs` gained PG shapes (`nested_shapes_count_depth`: `ARRAY[`, nested brackets,
`ARRAY(`, `ROW(`, special forms, `POSITION`, window specs, `FILTER`, `LIKE ANY`, CTE bodies,
grouping sets, typed-literal modifiers, parenthesised query expressions; and the max-depth
measurement below). The first cut of the PG grammar pushed the heavy set-operation ladder past
the stack guard in debug; the fix keeps the hot recursion's frames small (one `pratt` frame a
precedence level, `operand` off the loop's frame, a lean `query_expr` with the parenthesised
body's clauses by reference, `paren`'s query path separate). Measured on this branch (macOS
arm64; bytes per unit, and from the pool job at 768):

| shape | nests | debug | debug from job | release | release from job |
|---|---|---|---|---|---|
| parentheses | 1 | 896 | 692,480 | 624 | 481,721 |
| heavy ladder, PG | 1 | 8,992 | 6,910,208 | 4,128 | 3,172,969 |
| heavy ladder, PG, no subquery | 1 | 8,384 | 6,443,264 | 3,808 | 2,927,209 |
| heavy ladder with set operations (PG) | 1 | 9,376 | 7,205,120 | 4,512 | 3,467,881 |
| `ARRAY[` | 1 | 1,104 | 852,224 | 784 | 604,601 |
| `ROW(` | 1 | 1,040 | 803,072 | 704 | 543,161 |
| `substring(x FROM ` | 1 | 1,216 | 938,864 | 832 | 641,945 |
| `CASE` in window specs in subqueries | 3 | 3,920 | 1,007,872 | 2,656 | 682,425 |
| CTE bodies in subqueries | 2 | 2,064 | 796,928 | 1,424 | 549,305 |
| heavy ladder, PG, with `OPERATOR(…)`, a subscript, `::` | 1 | 8,991 | 6,910,224 | 4,128 | 3,172,969 |

All under `PARSER_STACK_BYTES / 2` (8 MiB) and under the stack guard's budget, debug and
release. **Margin warning:** the set-operation ladder sits about 135 KB under the 7 MiB stack
guard in debug; a later grammar task that grows these frames must re-run this test (R-M5-64).

### Carries

- **Task 14a:** the CTE-body contract above (`finish_statement`); `RETURNING` in a CTE body is
  an error until then (the body's `ERROR`, inside the CTE).
- **Task 19:** the libpg_query assertion abort above; `Values`/`Table` map to `SelectStmt`.
- **Task 21:** `EXTRACT`'s field is a `NAME`, value functions are `LITERAL`s, a typed literal
  is `TYPED_LITERAL { TYPE_REF … }` (no column reference), `t *` and `ONLY` stay in
  `TABLE_REF`.
- **Task 26:** Strict accepts `SELECT` with locking clauses (`FOR UPDATE`: row locks) and with
  data-modifying CTEs (`StmtKind::Select`, ADR `m5-t04a-fr2`'s note): the classifier walks the
  tree for both.

## m5-t13-fr1 — review fix round 1 (supersedes the m5-t13 points named below)

(The opus hostile review of `b06d9d1e`: no Critical; kinds, data-modifying CTEs, `SELECT …
INTO`, locking and the CTE `)` handling held; 2 Important. The review's tests are adopted as
`sql-parser/tests/hostile_t13_stack.rs`, `sql-safety/tests/hostile_t13_fuzz.rs` (clippy fixes
only: ASCII casing, a renamed helper; default seed `0x9e3779b97f4a7c15`, `HOSTILE_SEED`
overrides) and a `stack_depth.rs` shape. This block supersedes `m5-t13`'s "Stack" table.)

- **I1, R-M5-65 (controller): a query level costs 2 depth units.** `Parser::nest_query` (new,
  `parser.rs`; `limits::QUERY_DEPTH_UNITS` = 2) for every group that opens a query: a subquery
  `(SELECT`, `EXISTS (`, `ARRAY(query)`, `IN (SELECT`, `ANY/ALL (SELECT`, a parenthesised query
  (statement body or set-operation operand), a derived table, a `LATERAL` subquery, a CTE body,
  and a parenthesised expression whose run of `(` leads to a query (`((SELECT 1) UNION …)`, the
  review's `paren-query-expr`, which held a whole query ladder in a 1-unit level). Core and PG
  alike (`grammar/core/{atom,select}.rs` named lines). Parentheses and every other nest stay 1;
  `Limits::EDITOR.max_depth` stays 768. Test `pg_query.rs` `query_levels_cost_two_depth_units`.
  `stack_depth.rs` shapes now count depth units a unit (`nests`), gained the review's EXISTS /
  JOIN … ON / set-operation shapes and nine more, and `max_depth_fits_half_the_parser_stack`
  asserts **at least 512 KiB under the stack guard's 7 MiB budget** for every shape. Two frame
  cuts kept the 1-unit ladders there: `word`'s decision (`word_form`) and a call's window tail
  and argument head/tail are functions of their own, off the recursion. Measured (macOS arm64;
  units a unit, bytes a unit, bytes at max depth from the parse's entry):

  | shape | units | debug | debug at 768 | release | release at 768 |
  |---|---|---|---|---|---|
  | parentheses | 1 | 944 | 728,960 | 704 | 542,009 |
  | `CASE` in call args in subqueries | 4 | 3,984 | 768,896 | 2,768 | 532,793 |
  | operator ladder | 2 | 7,120 | 2,738,048 | 3,184 | 1,223,993 |
  | heavy ladder, PG | 2 | 9,088 | 3,493,760 | 4,192 | 1,611,161 |
  | heavy ladder, PG, no subquery | 1 | 8,432 | 6,479,744 | 3,888 | 2,987,417 |
  | heavy ladder, MySQL | 3 | 10,144 | 2,600,752 | 4,384 | 1,123,593 |
  | heavy ladder, MySQL pipes | 3 | 10,896 | 2,793,264 | 4,688 | 1,201,417 |
  | heavy ladder, SQLite | 2 | 7,600 | 2,922,288 | 3,280 | 1,260,809 |
  | `ARRAY[` / `ROW(` / `substring(x FROM ` | 1 | 1,040 / 976 / 1,152 | 802,688 / 753,536 / 889,248 | 752 / 720 / 752 | 578,873 / 554,297 / 579,273 |
  | `CASE` in window specs in subqueries | 4 | 3,952 | 762,752 | 2,672 | 514,361 |
  | CTE bodies in subqueries | 4 | 2,224 | 430,976 | 1,488 | 287,033 |
  | EXISTS, JOIN … ON, set operations (review) | 2 | 9,824 | 3,776,384 | 4,784 | 1,838,489 |
  | JOIN … ON / with set operations | 2 | 9,280 / 9,696 | 3,567,488 / 3,727,232 | 4,352 / 4,736 | 1,672,601 / 1,820,057 |
  | `ARRAY(` with JOIN … ON, set operations | 2 | 9,760 | 3,751,808 | 4,704 | 1,807,769 |
  | EXISTS with WITH, JOIN … ON | 2 | 9,824 | 3,776,384 | 4,784 | 1,838,489 |
  | `((SELECT 1) UNION …` ladder | 2 | 9,664 | 3,714,944 | 4,640 | 1,783,193 |
  | `ROW(` / `CASE WHEN` ladder | 1 | 8,464 / 8,512 | 6,504,320 / 6,541,184 | 3,904 / 3,984 | 2,999,705 / 3,061,145 |
  | `FILTER (WHERE` ladder | 1 | 8,720 | 6,700,928 | 4,000 | 3,073,433 |
  | `f(x => ` ladder (the worst) | 1 | 8,784 | 6,750,080 | 4,144 | 3,184,025 |
  | `LATERAL f(` in subqueries | 3 | 9,984 | 2,559,872 | 4,704 | 1,205,657 |
  | CTE `DELETE … WHERE` bodies | 4 | 9,184 | 1,767,296 | 4,432 | 852,377 |
  | heavy ladder with set operations | 2 | 9,504 | 3,653,504 | 4,576 | 1,758,617 |

  The smallest margin is the named-argument ladder's, 589,952 bytes under 7,340,032 in debug
  (the 1-unit ladders are the binding shapes now; a query level is about half the guard). The
  review's `hostile_heavier_units` shapes peak at 6,750,608 bytes (`call-heavy`), none aborts.
- **I2: a national string (`N'…'`) never ends a typed or an interval literal** (`date N'x'`,
  `INTERVAL N'1 day'`, `x N'y'`): `UnsupportedFeature` at the string (libpg_query rejects them
  too; probes, `reject`). A plain `N'abc'` is still a literal.
- **M1:** `..` is never an operator (`pg_not_an_operator`). **M2:** PostgreSQL's `COLLATE`
  takes an `any_name` (`ColId` first: `COLLATE all` is an error). **M3:** a relation name has at
  most three parts (`FROM t.u.v.w`, `FOR UPDATE OF a.b.c.d`, `TABLE a.b.c.d`: the server's
  "improper qualified name"). **M4:** `FETCH … WITH TIES` with `SKIP LOCKED` is an error (across
  a parenthesised body too). New probes for each (`probes.txt`, 820 rows).
- **M5 (note, R-M5-53):** `JOIN` chains (left-deep `JOIN_EXPR`) and runs of different postfix
  forms (`AT TIME ZONE`, `COLLATE`, `::` alternating) stay nested: a long one ends in `TooDeep` at
  the tree cap and Strict rejects it (fail closed); the review's `hostile_chains` shows them.
- **Carries.**
  - **T19 (M6):** three inputs our Strict accepts and libpg_query rejects remain, all lexical:
    `SELECT :a` (a psql variable: `:a` is a client parameter, substituted before the server
    sees it), `U&'\0000'` and `E'\0'` (escapes the server refuses after lexing), and a bare
    `UESCAPE` clause. The differential classifies them; the classifier never sees an unexpanded
    psql variable.
  - **T19/T26 (controller C-M5-4):** `pg_query`'s `build.rs` turns on `USE_ASSERT_CHECKING` in
    debug profiles, so in a debug app build an input like `(SELECT 1 LIMIT 1) OFFSET 1` reaching
    libpg_query in-process (`sql-safety/src/backend/pg.rs`, `hacivat-exec/src/units.rs`) can
    abort the process (`TRAP: failed Assert`); release builds are unaffected. T19 must isolate
    such inputs in its differential; T26 decides whether to pre-screen them or run libpg_query
    out of process in debug builds.

## m5-t17 — the SQLite grammar

(Task 17: `sql-parser/grammar/sqlite_stmt.ungram`, `sql-parser/src/grammar/sqlite/{mod,select,
expr,dml,ddl,utility,head}.rs`; tests `sql-parser/tests/{sqlite,sqlite_head}.rs`, goldens
`tests/golden/sqlite/{query,dml,ddl,utility}/*.txt`, `fragment.txt`, `probes.txt`;
`fuzz/dictionaries/parse_sqlite.dict`. SQL-PARSE-02 SQLite, P-2, P-3.)

### Sources

Grammar facts come from the SQLite documentation and from the parser of the **bundled** SQLite
(3.54.1, `libsqlite3-sys` 0.40's amalgamation: its `yyRuleName` rule table and its `yyFallback`
table; Inferred, alg/11 :193). No SQLite code is copied; the amalgamation (public domain) is read
as data.

### What the grammar reads

- **Queries:** `[WITH [RECURSIVE] cte [AS [NOT] MATERIALIZED] (…), …]`, select cores (`DISTINCT`/
  `ALL`, targets with `*`, `t.*` (one qualifier) and `AS nm`/bare aliases, `FROM`, `WHERE`,
  `GROUP BY`, `HAVING`, `WINDOW name AS (…)`), `VALUES` rows, compounds (`UNION [ALL]`,
  `INTERSECT`, `EXCEPT`: one precedence, one flat `SET_OPERATION`; SQLite has no parenthesised
  query operand), `ORDER BY … [NULLS FIRST|LAST]`, `LIMIT n [OFFSET m | , m]`. `FROM` takes tables
  with `[AS] alias` and `INDEXED BY i` / `NOT INDEXED`, table-valued functions
  (`FUNCTION_REF { CALL_EXPR }`), subqueries, parenthesised from-items and left-deep joins
  (`NATURAL`, `LEFT|RIGHT|FULL [OUTER]`, `INNER`, `CROSS`; `ON`/`USING` on any join). Window
  calls: `FILTER (WHERE …)`, `OVER (base PARTITION BY … ORDER BY … frame)` / `OVER name`, frames
  `RANGE|ROWS|GROUPS [BETWEEN] … [EXCLUDE …]`. Every subquery (expressions, derived tables,
  CTEs, `INSERT … SELECT`, `CREATE … AS`) is this grammar.
- **Expressions:** the Pratt parser with SQLite's table (Task 4b) plus `x NOT NULL` (the T4b
  carry), `RAISE(IGNORE | ROLLBACK|ABORT|FAIL, msg)`, type names as a run of names
  (`UNSIGNED BIG INT`, `VARCHAR(255)`, `DECIMAL(10, -2)`), and `f(*)` only alone.
- **DML:** `INSERT [OR action] | REPLACE INTO [schema.]t [AS alias] [(cols)] (select | VALUES … |
  DEFAULT VALUES) [ON CONFLICT [(target) [WHERE]] DO NOTHING | DO UPDATE SET … [WHERE]]…
  [RETURNING …]`, `UPDATE [OR action] t [AS a] [INDEXED BY …] SET nm = e, (a, b) = e … [FROM …]
  [WHERE] [RETURNING]`, `DELETE FROM t [AS a] [INDEXED BY …] [WHERE] [RETURNING]`, each with a
  leading `WITH`. `==` is `=` in `SET` and `PRAGMA` (SQLite's tokenizer). Only the last upsert may
  omit its target; after a `SELECT` that ends in a `FROM` clause an upsert's `ON` is an error (the
  server reads it as a join constraint, its documented "parsing ambiguity").
- **DDL:** `CREATE [TEMP] TABLE [IF NOT EXISTS] [schema.]t (columns, table constraints)
  [WITHOUT ROWID][, STRICT]` (columns before constraints, constraint commas optional), `… AS
  select`; column constraints `PRIMARY KEY [ASC|DESC] [conflict] [AUTOINCREMENT]`, `NOT NULL
  [conflict]`, `NULL`, `UNIQUE [conflict]`, `CHECK (…)`, `DEFAULT term|(expr)|±n`, `COLLATE nm`,
  `REFERENCES t [(cols)] [ON DELETE|UPDATE …] [MATCH …] [[NOT] DEFERRABLE …]`, `[GENERATED ALWAYS]
  AS (…) [STORED|VIRTUAL]`; `CREATE [TEMP] VIEW … [(cols)] AS select`; `CREATE [UNIQUE] INDEX
  [IF NOT EXISTS] i ON t (cols) [WHERE …]`; `CREATE [TEMP] TRIGGER [IF NOT EXISTS] [schema.]name
  [BEFORE|AFTER|INSTEAD OF] DELETE|INSERT|UPDATE [OF cols] ON t [FOR EACH ROW] [WHEN e] BEGIN
  stmt; … END`; `CREATE VIRTUAL TABLE [IF NOT EXISTS] t USING m [(args)]`; `ALTER TABLE t RENAME
  TO n | RENAME [COLUMN] a TO b | ADD [COLUMN] def | DROP [COLUMN] c`; `DROP TABLE|VIEW|INDEX|
  TRIGGER [IF EXISTS] [schema.]name`.
- **Utility:** `PRAGMA [schema.]name [= value | (value)]` (value: a signed number, a name or a
  string, `ON`, `DELETE`, `DEFAULT`; `PRAGMA_ASSIGN` marks both the assignment and the call
  form), `ATTACH [DATABASE] e AS e [KEY e]`, `DETACH [DATABASE] e`, `VACUUM [schema] [INTO e]`,
  `REINDEX [[schema.]name]`, `ANALYZE [[schema.]name]`, `BEGIN [DEFERRED|IMMEDIATE|EXCLUSIVE]
  [TRANSACTION]`, `COMMIT|END [TRANSACTION]`, `ROLLBACK [TRANSACTION] [TO [SAVEPOINT] n]`,
  `SAVEPOINT n`, `RELEASE [SAVEPOINT] n`, and `EXPLAIN [QUERY PLAN] stmt` (deviation: not in the
  plan's list, but Task 1a gave it a T17 row; the explained statement is a child node read by its
  own row and checked against that row's kinds; `EXPLAIN EXPLAIN` is an error).
- **Trigger programs:** each statement is a child statement node of `TRIGGER_BODY` with its `;`
  after it (`INSERT`, `REPLACE`, `UPDATE`, `DELETE`, `SELECT`/`VALUES`; at least one). Inside one:
  no `WITH`, no `RETURNING`, no schema-qualified DML target, no `INDEXED BY` on a target, nothing
  else (`PRAGMA`, DDL, transactions): each an error, as on the server. The trigger's timing is
  optional (default `BEFORE`), so `CREATE TRIGGER AFTER INSERT ON t …` is a trigger **named**
  `AFTER` (the server's reading; `statement_head` agrees). A missing trigger name keeps an empty
  `QUALIFIED_NAME` placeholder so `CreateTriggerStmt::table()` never reads the wrong name (T3 carry
  M3).
- **Virtual tables:** the module arguments are opaque: `MODULE_ARG_LIST { '(' MODULE_ARG? (','
  MODULE_ARG?)* ')' }`, each argument a run of tokens (words remapped to `IDENT`, parentheses
  balanced by a counter, no recursion), so nothing in them is a statement or an expression to the
  tree; a token kind the rule does not list (`{`, …) is rejected by Strict.
- **Dispatch:** every SQLite row runs Task 17's rule (no row answers `NotImplemented`). The
  `VALUES` row's kinds gain `Select` (`VALUES (1) ORDER BY 1`, `VALUES (1) UNION …`; named
  example in `every_rows_kinds_cover_what_its_head_can_produce`). The `CREATE` rows share one rule
  that answers the object's kind; `CREATE TEMP INDEX|VIRTUAL` is an error.

### Names and the reserved list (T4b deviation 6)

`grammar::sqlite::RESERVED` (moved here from `grammar::core`; `nth_reserved` reads it) is every
keyword of SQLite's table **without** a fallback to `ID` in the bundled parser's `yyFallback`
table. It differs from Task 4b's inferred list in two words: `INDEXED` (an `id`: `nm ::=
ID|INDEXED|JOIN_KW`) and `ROLLBACK` (falls back) are names. Positions, per the parser's token
classes:
- **names** (`nm`: table, column, index, trigger, CTE, window names): a quoted identifier or any
  non-reserved word, the join keywords and `INDEXED` included;
- **bare aliases and type-name words** (`ids`): the same without the join keywords and `INDEXED`;
  a bare alias is also never one of core's clause, join or operator words (`ALIAS_STOP`), which is
  stricter than the server (`SELECT a end FROM t` is a `gap` probe; fail closed);
- **an expression's start** (## m5-t17 hook in `core::atom::word`): every non-reserved keyword is
  a column or function name (`end`, `glob`, `left`, `indexed`, `window`, `with`, …), except
  `CAST`, `RAISE` and `CURRENT_DATE|TIME|TIMESTAMP`, for which the server's parser has an action
  there (`SELECT cast FROM t` and `SELECT current_date()` are errors on the server and here);
  reserved words keep the core's recovery (`ReservedWordAsIdentifier`, remapped in Tolerant);
- **after `CREATE TABLE`**, `IF` is always `IF NOT EXISTS` (the server's parser shifts it:
  `CREATE TABLE if (…)` is an error).

Task 20's differential confirms the list against the server.

### Version gates (fail closed)

`RETURNING` needs 3.35.0 and `UPDATE … FROM` 3.33.0 (`DialectCtx.version`; also inside trigger
programs). An older known version is `UnsupportedFeature` at the clause's keyword (the clause
stays in the tree). **An unknown version marks the keyword `classifier_unsupported`** (deviation
in form, not effect: Tolerant then shows no error, Strict rejects with `ClassifierUnsupported`;
both modes keep the same tree and errors, as `strict_rejects_every_repaired_tree` requires).
Other syntax SQLite added in 3.25-3.39 (window functions, `FILTER`, `NULLS FIRST|LAST`, generated
columns, `MATERIALIZED`, `DROP COLUMN`, `STRICT`, `->`/`->>`, `RIGHT|FULL JOIN`, `IS [NOT]
DISTINCT FROM`) is not gated: it changes no statement's effects, and Hacivat's SQLite is the
bundled 3.54.1.

### Shared-rule changes and hooks (controller-serialised named exceptions)

- `core.ungram` (regenerated with `cargo xtask gen-syntax`): `Stmt` gains `PragmaStmt`,
  `AttachStmt`, `DetachStmt`, `VacuumStmt`, `ReindexStmt`, `AnalyzeStmt`,
  `CreateVirtualTableStmt` (a root, an `EXPLAIN` and every other `Stmt` position accept them;
  without it Strict's root check rejects every SQLite-only statement); `Expr` gains `RaiseExpr`;
  `PostfixExpr` takes `'NOT' 'NULL'` beside `ISNULL`/`NOTNULL`; `TypeRef` is `QualifiedName
  'ident'* …` (SQLite's multi-word type names; Task 13 restructures the same rule's head, and the
  merge keeps `'ident'*` after its `QualifiedName` branch); `CreateTriggerStmt`'s
  `TriggerTiming` is optional (SQLite's default timing; the PostgreSQL and MySQL grammars require
  it themselves).
- `sql-parser/src`: `grammar/core/atom.rs` (the expression-start names above; `RAISE(`; a call's
  `FILTER`/`OVER`; `f(*)` only alone; a qualified function name is an error, as `main.f(1)` is on
  the server; SQLite type names), `grammar/core/select.rs` (`select_stmt_node` hands SQLite to its
  grammar), `grammar/core/mod.rs` (the reserved list moved), `expr.rs` (`x NOT NULL`), `head.rs`
  (dispatch to `grammar::sqlite::head`), `grammar/mod.rs` (the `VALUES` row's example; Task 4a's
  row test skips SQLite's rows, all written). Each is marked `## m5-t17`.
- Tests (named exceptions): `sql-parser/tests/core_grammar.rs` (SQLite rejects derived-table
  column aliases, `DEFAULT` in `VALUES`/`SET` and a parenthesised `INSERT` query, as the server
  does; SQLite now reads upsert, CTE subqueries and `OVER`), `sql-parser/tests/seams.rs`
  (`statement_head` answers for SQLite; core may name the fragment rules
  `FRAGMENT_RULES_NAMED_BY_CORE`), `sql-syntax/tests/seams.rs` (a fragment defines the
  statements declared ahead for it; core never does), `xtask/src/gen_syntax.rs`
  (`core_ungram_parses_and_is_closed` parses core with the fragment rules it names stubbed, and
  checks a fragment defines each). **Carry (Tasks 14b, 16):** a fragment that defines a
  declared-ahead statement adds it to `Stmt` and to both `FRAGMENT_RULES_NAMED_BY_CORE` lists;
  `VacuumStmt`, `ReindexStmt` and `AnalyzeStmt` are defined in `sqlite_stmt.ungram` with
  SQLite's shapes, and Task 14b extends them for PostgreSQL (a shared-rule change).
- Deviation: the fragment is `sqlite_stmt.ungram` (the controller's `sqlite_*.ungram`), not the
  plan's `sqlite.ungram`.

### statement_head (P-3)

`CREATE [TEMP] VIEW` and `CREATE [TEMP] TRIGGER … ON <table>`: `or_replace` is always `false`
and `args`/`returns` are empty (SQLite has neither). The text must be exactly one such
statement, lexed cleanly, with no limit hit and no parse error **before the body** (a view's
`AS`, a trigger's action): an error inside the body does not hide the head (M7 edits sources
whose bodies the grammar may not read yet). Quoted parts are unquoted (`parse_qualified`).

### Measurements (macOS arm64, after merging Task 13's R-M5-65)

Query-opening groups of the SQLite grammar (derived tables, CTE bodies; the expression
subqueries, `EXISTS` and `IN` go through core's) use `Parser::nest_query` (two depth units,
R-M5-65). Every shape runs at exactly `Limits::EDITOR.max_depth` (768) depth units on a pool job:
the stack guard never fires, at most half the parser stack is used, at least 512 KiB stay under
the stack guard's budget, and two units more is `TooDeep` from the depth guard. The
SELECT-prefixed shapes are in `stack_depth.rs`'s `shapes()` (named exception, `## m5-t17`); the
trigger-body and upsert shapes, which need a statement head, are
`tests/sqlite.rs`'s `sqlite_shapes_fit_half_the_parser_stack` (`HV-FACT m5-t17` lines):

| shape | units | debug bytes/unit | debug at max depth | release bytes/unit | release at max depth |
|---|---|---|---|---|---|
| heavy ladder (`(SELECT 1 FROM t INDEXED BY i WHERE a OR b AND c IS NOT DISTINCT FROM d = e GLOB f < g & h + i * j \|\| k -> `) | 2 | 7,584 | 2,916,832 | 3,408 | 1,310,537 |
| `CASE` in window-call arguments in subqueries | 4 | 4,160 | 802,672 | 2,416 | 465,209 |
| `EXISTS` and `IN` subqueries | 6 | 4,720 | 608,112 | 2,704 | 347,449 |
| CTE bodies (`(WITH x AS MATERIALIZED (SELECT `) | 4 | 2,048 | 397,168 | 1,312 | 253,241 |
| derived tables | 4 | 2,640 | 510,880 | 1,616 | 311,609 |
| the heavy ladder in a trigger body (`UPDATE … SET a = …`) | 2 | 7,584 | 2,916,720 | 3,408 | 1,310,537 |
| the heavy ladder in an upsert's `DO UPDATE SET` | 2 | 7,584 | 2,916,528 | 3,408 | 1,310,473 |

Task 4b's `heavy-ladder-sqlite` now runs the SQLite grammar: 7,520 bytes a unit, 2,891,632 at
max depth in debug. `deep_sqlite_shapes_are_too_deep_not_a_crash`: 10,000 units of each are
`TooDeep` from the depth guard, lossless, rejected by Strict.

### The early accept check against the server (R-M5-20, ahead of Task 20)

`hacivat-exec/tests/sqlite_parse_accept_t17.rs` (named exception: a new test file in a core
crate; `rusqlite` and `sql-parser` are already its dependencies, no manifest edit) prepares every
golden and probe with the bundled SQLite (`Connection::prepare`, never stepped) on an in-memory
database holding every object they name, and compares with our Strict verdict at 3.54.1:
**63 goldens and 146 probes agree** (`HV-FACT m5-t17 sqlite_prepare_agreement`). Probes are
`ok` (both accept), `err` (both reject), `gap` (the server accepts, Strict does not yet: fail
closed) and `over` (the grammar accepts, only the server's later checks reject). It is not a
syntax oracle (a prepare also fails on names; the schema holds every name, and Task 1d (ii)'s
discriminator is Task 20's), and prepare is not side-effect free for some pragmas (below).

**Known gaps (fail closed, Task 20 counts them):** string names and aliases (`SELECT 1 'x'`,
`CREATE TABLE 't'`), `x IN table`, `group_concat(a ORDER BY b)` (3.44), schema-qualified index
names, `DEFAULT name`, `BEGIN TRANSACTION name`, `REFERENCES … ON INSERT …`, conflict clauses on
`NULL` and table `CHECK`, `MATCH` names other than `FULL|PARTIAL|SIMPLE`, `AUTOINCREMENT` inside a
table `PRIMARY KEY (…)`, keyword bare aliases (`SELECT a end`, `FROM t window`), `WITH` in a
trigger's `SELECT`, `FROM a, b ON …`, the 3.5x `ALTER TABLE` forms (`ADD CONSTRAINT`, `ALTER
COLUMN … NOT NULL`, `DROP CONSTRAINT`). **Known over-acceptance (no effect):** `RAISE()` outside a
trigger program, window functions where the server's resolver refuses them; the parser has no
context to see either (`over` probes).

### Carries

- **Task 26 (classifier), SQLite effects the tree exposes but `StmtKind` does not:** `INSERT OR
  REPLACE`, `REPLACE`, `UPDATE OR REPLACE` and a table's `ON CONFLICT REPLACE` constraint delete
  rows; `ON CONFLICT … DO UPDATE` updates; `RETURNING` returns rows from DML; a trigger's body
  statements run later (every body statement is a child node); `ATTACH` and `VACUUM INTO` open or
  write files; a `CREATE VIRTUAL TABLE`'s arguments are opaque (the module reads them); PRAGMA
  effects come from the pragma's name, not its form (read-form pragmas such as `optimize`,
  `wal_checkpoint`, `incremental_vacuum` act; `PRAGMA_ASSIGN` covers both `= v` and the call form
  `(v)`, a query argument for `table_info`); SQLite's `EXPLAIN` does not run its statement, but
  some pragma setters act while the statement is prepared, so `EXPLAIN PRAGMA x = v` (and a
  prepare of any pragma) is not free of effects.
- **Task 20:** the `gap` list above; a pragma's prepare can act on the connection (use a fresh
  in-memory database, as this test does); `CREATE TRIGGER AFTER INSERT …` names a trigger `AFTER`.
- **Tasks 13/14b/16 at merge:** `TypeRef` (Task 13's head alternation keeps `'ident'*` on its
  `QualifiedName` branch), the `## m5-t17` hooks beside Task 13's `## m5-t13` ones in
  `core/{atom,select}.rs`, `expr.rs` and `grammar/mod.rs`'s tests, and `Stmt`'s list.

## m5-t17-fr1 — review fix round 1 (supersedes the m5-t17 points named below)

(The opus hostile review of `0d934b32`: approved, no Critical or Important; 136k fuzzed
statements, 27k Strict accepts, no hidden statement, no kind or read/write disagreement, no
missing trigger-body statement, the version gates exact, PostgreSQL unaffected. Five Minor
over-acceptances, fixed here.)

- **`ORDER BY` and `LIMIT` follow a select core only** (`oneselect ::= SELECT … orderby_opt
  limit_opt`; `values`/`mvalues` take neither): `VALUES (1) ORDER BY 1`, `INSERT … VALUES (…)
  ORDER BY …`, `SELECT 1 UNION VALUES (2) LIMIT 1` and `(VALUES (1) ORDER BY 1)` are errors, as
  on the server. Supersedes `m5-t17`'s dispatch example: the `VALUES` row still answers `Values`
  or `Select`, `Select` when a compound continues it (`VALUES (1) UNION SELECT 2 ORDER BY 1`, the
  example in `every_rows_kinds_cover_what_its_head_can_produce`).
- **A trigger program's `INSERT` takes a select only** (`trigger_cmd ::= … insert_cmd INTO
  xfullname idlist_opt select upsert`): `INSERT … DEFAULT VALUES` there is `UnsupportedFeature`.
- **SQLite's `COLLATE` takes one `id`** (`expr COLLATE ID|STRING`; a string is not read yet,
  fail closed): a SQLite branch in `expr.rs`'s `collate` (named exception, `## m5-t17-fr1`), so
  `SELECT a COLLATE FROM t` is an error, never a collation named `FROM`, and `COLLATE
  main.nocase` is one too.
- **`ALTER TABLE`'s `COLUMN` is always the keyword** when present (the server's parser shifts
  it): `ALTER TABLE t RENAME COLUMN TO x` is an error, never a column named `COLUMN`.
- **Window names** (`OVER name`, `WINDOW name AS`, a window's base window) are never `INDEXED`
  or `FILTER` (`grammar::sqlite::nth_is_window_name`): SQLite's tokenizer reads `OVER` and
  `WINDOW` as keywords only before an `ID`-class token (an identifier, a string, a join keyword,
  `WINDOW`, `OVER` or a keyword that falls back to `ID`), which those two are not. The base name
  inside the parentheses follows the same rule (fail closed).
- 15 new probes (`err` for each fix, two `ok` neighbours): **63 goldens and 161 probes agree**
  with the bundled SQLite's prepare.
- **The reviewer's hostile tests are adopted** unchanged but for two clippy fixes (a
  `let`-and-return, `from_item` renamed `gen_from_item`):
  `hacivat-exec/tests/m5_t17_review_hostile.rs` (a grammar-aware fuzz against the bundled
  SQLite with the authorizer, `readonly` and `isexplain`, fixed default seed
  `0x9e37_79b9_7f4a_7c15`, `T17_SEED`/`T17_ITERS` override it; hand-picked, keyword-position,
  version-gate and deep-shape cases) and `sql-safety/tests/m5_t17_review_hostile_pg.rs` (Task
  17's shared-rule changes let PostgreSQL's Strict accept nothing libpg_query rejects). Named
  exception: the hacivat-exec test uses `unsafe` FFI (`#![allow(unsafe_code)]`: the authorizer
  callback, `sqlite3_prepare_v3`'s tail), test-only, as Task 1d (ii)'s helper.
- **Carry (Tasks 15, 16):** MySQL/MariaDB Strict also accepts `SELECT 1 COLLATE FROM t` (a
  collation named `FROM`), `count(DISTINCT *)` and `f(*, 1)` (the core's `ARG_LIST` takes a star
  anywhere); each is a server syntax error.

## m5-t14a — PostgreSQL DML

(Task 14a: `src/grammar/pg/dml.rs`, the PG `INSERT`, `UPDATE`, `DELETE` and `MERGE` rows; tests
`sql-parser/tests/pg_dml.rs`, goldens `tests/golden/pg/dml/*.txt` (22; an optional `-- version:
N` line after `-- kind:` parses the golden at that server major version), 200 new probes in
`tests/golden/pg/probes.txt` (1,020 now), `sql-safety/tests/pg_query_oracle.rs` extended.
SQL-PARSE-02 PG, alg/11's DML row.)

### Scope and shapes (the server's `InsertStmt`, `UpdateStmt`, `DeleteStmt`, `MergeStmt`, PG 18)

- **INSERT** `INSERT_STMT { WITH_CLAUSE? 'INSERT' 'INTO' QUALIFIED_NAME ALIAS? COLUMN_LIST?
  OVERRIDING_CLAUSE? (SELECT_STMT | VALUES_STMT | DEFAULT_VALUES) ON_CONFLICT_CLAUSE?
  RETURNING_CLAUSE? }`: the alias only after `AS` (`insert_target`); the source a whole query
  (a plain `VALUES` list is a `VALUES_STMT`, one a set operation or a query clause continues a
  `SELECT_STMT` over it; `(SELECT …)`, `TABLE t`, `WITH …`); `DEFAULT VALUES` alone (no column
  list, no `OVERRIDING`); one `ON CONFLICT`.
- **ON CONFLICT** `ON_CONFLICT_CLAUSE { 'ON' 'CONFLICT' CONFLICT_TARGET? 'DO' CONFLICT_ACTION
  }`: the target `(index_elem, …) [WHERE …]` or `ON CONSTRAINT name`; an `index_elem` is a
  one-word `ColId` column (`COLUMN_REF`), a windowless call (`CALL_EXPR`, `func_expr_windowless`)
  or a parenthesised expression (`PAREN_EXPR`; a subquery or a row is an error), then at most one
  `COLLATE` (`COLLATE_EXPR`). `DO NOTHING` or `DO UPDATE SET … [WHERE …]`; `excluded.col` is a
  plain `COLUMN_REF` (Task 21 gives `excluded` its pseudo-relation). `ON CONFLICT DO UPDATE`
  without a target is read (the server's analysis rejects it; its raw parse does not).
- **UPDATE** `UPDATE_STMT { WITH_CLAUSE? 'UPDATE' TABLE_REF 'SET' SET_ITEM (',' SET_ITEM)*
  FROM_CLAUSE? (WHERE_CLAUSE | WHERE_CURRENT_OF)? RETURNING_CLAUSE? }` and **DELETE**
  `DELETE_STMT { WITH_CLAUSE? 'DELETE' 'FROM' TABLE_REF DELETE_USING? (WHERE_CLAUSE |
  WHERE_CURRENT_OF)? RETURNING_CLAUSE? }`. The target (`relation_expr_opt_alias`) is `TABLE_REF {
  'ONLY'? QUALIFIED_NAME '*'? ALIAS? }` (`ONLY` inside the `TABLE_REF`, as Task 13's `FROM`;
  `ONLY t *`, a column alias list and a bare alias that continues the statement — `SET`,
  `USING`, `WHERE`, `RETURNING`, Task 4b's `ALIAS_STOP` — are not read). `FROM`/`USING` take
  Task 13's from-item list (joins, `LATERAL`, derived tables). `WHERE CURRENT OF c` is
  `WHERE_CURRENT_OF` whenever `WHERE CURRENT OF` starts the clause (as in gram.y); `WHERE current
  = 1` is a `WHERE_CLAUSE`.
- **SET items** `SET_ITEM { QUALIFIED_NAME '=' Expr }` (a `ColId` column, later parts field
  names) or `SET_ITEM { COLUMN_LIST '=' Expr }`; `DEFAULT` is a value only for a single target.
- **MERGE** `MERGE_STMT { WITH_CLAUSE? 'MERGE' 'INTO' 'ONLY'? QUALIFIED_NAME ALIAS? 'USING'
  FromItem 'ON' Expr MERGE_WHEN+ RETURNING_CLAUSE? }` (core.ungram's shape: the target is a
  name, so `MERGE INTO t *` is not read), `MERGE_WHEN { 'WHEN' 'NOT'? 'MATCHED' ('BY' ('SOURCE' |
  'TARGET'))? ('AND' Expr)? 'THEN' MERGE_ACTION }`: a matched branch (`MATCHED`, `NOT MATCHED BY
  SOURCE`) takes `UPDATE SET`, `DELETE` or `DO NOTHING`, a not-matched one (`NOT MATCHED [BY
  TARGET]`) `INSERT` or `DO NOTHING`; `WHEN MATCHED BY …` is an error; `INSERT [(cols)]
  [OVERRIDING …] VALUES (one row)` or `INSERT DEFAULT VALUES` alone. At least one branch.
- **RETURNING** `RETURNING_CLAUSE { 'RETURNING' RETURNING_WITH? TARGET_LIST }` (Task 13's target
  list, at least one target) on all four; `RETURNING_WITH { 'WITH' '(' ('OLD' | 'NEW') 'AS' NAME
  (',' …)* ')' }`.
- **Not read (an error, Strict rejects; known-reject probes):** subscripted or field-indirected
  INSERT columns and SET targets (`a[1]`, `INSERT INTO t (a.b)`, `SET (a.b, c)`), opclasses and
  `ASC`/`DESC`/`NULLS` in a conflict target, `ONLY (t)`, `MERGE INTO t *`, `DEFAULT` inside a
  multi-column SET value (`SET (a, b) = (DEFAULT, 1)`), bare DML aliases in `ALIAS_STOP`
  (`DELETE FROM t filter …`).

### Version gates (a PostgreSQL server only; a PG-wire product's version counts as unknown)

A known older server is `UnsupportedFeature` at the construct's keyword: `MERGE` (15), `WHEN NOT
MATCHED BY SOURCE|TARGET`, a MERGE's `RETURNING` and a MERGE CTE body (17), `RETURNING WITH (…)`
(18). An unknown version reads 15/17 constructs (the server decides). **PG 18's `OLD`/`NEW`
(the brief: unknown version → Strict rejects):** the `WITH (OLD|NEW AS …)` clause, and every
qualified name in a RETURNING list whose first part is `old` or `new` (any case; the quoted
`"old"`/`"new"`; any Unicode-quoted name, not decoded: fail closed) at any depth of the list,
are marked classifier-unsupported when the version is unknown: before 18 the same words name a
relation (`UPDATE t AS old … RETURNING old.a`), so the statement's meaning depends on the
version. On a known 17 `old.a` is that relation reference (read, no error; the resolver
decides); on 18 it is the row. A later name part (`t.old`), a label (`AS old`) and a string are
never marked. Named exception in `parser.rs`: `Parser::{old_new_refs, set_old_new_refs}`, a
flag the RETURNING rule sets around its list (kept through nesting levels; restored after), read
by `names::qualified_name` (`grammar/pg/names.rs`). (A first cut scanned the list ahead with
`nth`; nested RETURNINGs made that quadratic, so the flag replaced it.)

### Data-modifying CTE bodies (Task 13's carry) and a stricter rule

- Every row rule ends with `core::finish_statement`, so a body stops at its CTE's `)`; leftovers
  are an `ERROR` inside the body (`cte_bodies_with_returning_end_at_their_parenthesis`).
  RETURNING and MERGE now parse in a body (a MERGE body is 17+).
- **New (named exception in Task 13's `select.rs` `cte_body`):** a data-modifying body (INSERT,
  UPDATE, DELETE, MERGE, directly or after a nested WITH) is `UnsupportedFeature` unless its WITH
  clause belongs to a statement at depth 0 (`p.depth() > QUERY_DEPTH_UNITS` in the body): in a
  subquery, an expression, a nested WITH or a fragment the server's analysis rejects it ("WITH
  clause containing a data-modifying statement must be at the top level"), libpg_query's raw
  parse does not (known-reject). Fail closed: a classifier never sees a writing CTE hidden in an
  expression. Found by `hostile_review_t04b.rs` `h2_fragments` (`a = (WITH x AS (DELETE FROM t
  RETURNING 1) SELECT 1)` became readable once RETURNING was); one T13 probe flipped to
  known-reject (`SELECT EXISTS (WITH a AS (DELETE FROM t) SELECT 1)`). Not exact in the
  permissive direction: `INSERT INTO t WITH d AS (DELETE …) SELECT …` (an INSERT's source is a
  sub-query to the server) is still read.

### The libpg_query check (review probe: a writing CTE body with another kind)

`pg_query_oracle.rs` now compares, besides the top-level statement, the **multiset of CTE body
kinds** of the whole tree (ours: each `COMMON_TABLE_EXPR`'s statement child; libpg_query's:
every `CommonTableExpr.ctequery` node in the tree's derived `Debug` text), reads the DML goldens
at their versions, and adds `dml_combinations_agree_with_libpg_query`: 5,449 DML statements
built from parts (valid and invalid heads, targets, sources, conflict clauses, SET items,
`FROM`/`USING`, `WHERE [CURRENT OF]`, `RETURNING`, MERGE branch pairs), each alone, as a CTE body
and after a WITH clause: `HV-FACT m5-t14a dml_combinations=16347 strict_accepted=5112
as_cte_body=1704`, 0 disagreements. Probes: 565 accept, 369 reject, 86 known-reject, none we
accept and libpg_query rejects. No probe holds a C-M5-4 abort input.

### Stack (R-M5-25, R-M5-64, R-M5-65)

`stack_depth.rs` gained six DML shapes (`max_depth_fits_half_the_parser_stack`; units a unit,
bytes a unit, bytes at max depth, macOS arm64) and six 10,000-deep ones
(`nested_shapes_count_depth`: MERGE USING subqueries, MERGE conditions, ON CONFLICT targets and
SET subqueries, RETURNING subqueries, MERGE VALUES rows):

| shape | units | debug | debug at 768 | release | release at 768 |
|---|---|---|---|---|---|
| `MERGE … USING (SELECT … WHERE ladder` in CTE bodies | 6 | 10,496 | 1,347,456 | 5,264 | 675,401 |
| `MERGE … ON ladder` in CTE bodies | 4 | 9,122 | 1,756,720 | 4,492 | 864,633 |
| `MERGE … WHEN MATCHED … UPDATE SET (a, b) = (SELECT 1, ladder` | 6 | 11,120 | 1,427,328 | 5,856 | 751,177 |
| `ON CONFLICT … DO UPDATE SET (a, b) = (SELECT … WHERE ladder` | 6 | 11,008 | 1,412,992 | 5,696 | 730,697 |
| `DELETE … RETURNING …, ladder` in CTE bodies | 4 | 9,408 | 1,810,304 | 4,736 | 910,921 |
| `UPDATE … FROM u JOIN v ON ladder` in CTE bodies | 4 | 9,392 | 1,807,280 | 4,576 | 880,201 |

The DML shapes are far from the guard (a CTE body is a 2-unit query level, so a DML level costs
4-6 units); the binding shape is still Task 13's named-argument ladder (6,750,080 bytes in debug,
589,952 under the 7 MiB guard), unchanged here.

### Named exceptions (files outside Task 14a's list)

`src/parser.rs` (`old_new_refs`, above); `src/grammar/pg/names.rs` (the `old`/`new` mark in
`qualified_name`); `src/grammar/pg/select.rs` (`cte_body`'s top-level rule; `continue_body`,
`values_children`, `relation_name`, `target_list`, `from_clause`, `from_item`, `name_list` made
`pub(crate)`; doc lines); `src/grammar/mod.rs` (the T4a row test: the PG `MERGE` row is no
longer a stub); tests `core_grammar.rs` (`strict_rejects_what_the_core_does_not_read` skips the
five clauses PostgreSQL now reads), `pg_query.rs` (`data_modifying_cte_bodies_run_their_dispatch_rows`:
RETURNING and MERGE bodies are read), `stack_depth.rs`, `probes.txt` (4 T13 tags flipped: three
known-reject → accept, one accept → known-reject, above); `fuzz/dictionaries/parse_pg.dict` (DML
tokens). **No `grammar/pg_dml.ungram` (deviation, as Task 13):** every DML construct has its node
in `core.ungram` (Task 1a's `InsertStmt`, `OnConflictClause`, `ConflictTarget`, `ReturningWith`,
`MergeWhen`, …), so no fragment, no regeneration and no shared-rule change.

### Carries

- **Task 14b:** the depth rule above rejects a data-modifying CTE in any statement run one
  nesting level deep. `EXPLAIN [ANALYZE] WITH d AS (DELETE …) SELECT …` and `PREPARE p AS WITH …`
  are valid on the server: run the inner statement at depth 0 (as the WITH row does), or adjust
  `cte_body`'s rule. `DECLARE` rejects such a CTE on the server; check `COPY (…)` against it.
- **Task 21:** `excluded` (ON CONFLICT DO UPDATE), `old`/`new` (PG 18 RETURNING, or the aliases a
  `RETURNING WITH (…)` gives) are pseudo-relations; on a known 17 `old.a` is a relation
  reference.
- **Task 26:** Strict accepts a DML statement with every clause above; `StmtKind` is not a
  safety summary (`m5-t04a-fr2`): the classifier walks INSERT sources, `ON CONFLICT DO UPDATE`,
  `UPDATE … FROM`, `DELETE … USING`, every MERGE branch and the CTE bodies.

## m5-t15 — MySQL/MariaDB queries and DML

(Task 15: `src/grammar/mysql/{mod,select,expr,dml,hints}.rs`, the MySQL/MariaDB `SELECT`, `WITH`,
`VALUES`, `TABLE`, `(`, `INSERT`, `REPLACE`, `UPDATE` and `DELETE` rows; fragment
`grammar/mysql_query.ungram`; tests `sql-parser/tests/mysql_query.rs`, goldens
`tests/golden/mysql/{query,dml}/*.txt` (55), probes `tests/golden/mysql/probes.txt` (318 rows);
`fuzz/dictionaries/parse_mysql.dict`. SQL-PARSE-02 MySQL, SQL-PARSE-03 MySQL, P-2's MySQL golden.)

### Sources and what is Inferred

Grammar facts come from the MySQL 8.0/8.4 Reference Manual and the MariaDB Knowledge Base (vendor
documentation, data; alg/11 :193). **No MySQL or MariaDB parser ran locally** (Docker is off
limits for this task): every verdict below is Inferred until Task 20's server differential. The
goldens and `probes.txt` (`ok` / `err` / `gap` per dialect) are the list Task 20 checks first.

### Scope and shapes

- **Queries** (`select.rs`). `SELECT_STMT { WITH_CLAUSE? QueryBody ORDER_BY_CLAUSE? LIMIT_CLAUSE?
  (MariaDB 10.6+: OFFSET_CLAUSE? FETCH_CLAUSE?) (INTO_CLAUSE | LOCKING_CLAUSE)* }`; `SELECT_CORE {
  'SELECT' (SELECT_MODIFIERS | DISTINCT_CLAUSE)* TARGET_LIST INTO_CLAUSE? FROM_CLAUSE? WHERE_CLAUSE?
  GROUP_BY_CLAUSE? HAVING_CLAUSE? WINDOW_CLAUSE? }` — the select options in any order (the server's
  `select_option_list`; one of `ALL`/`DISTINCT`/`DISTINCTROW`; `SQL_CACHE` MariaDB only), a target
  list required, a bare `*` only first, aliases `[AS] name | [AS] 'string'` (a reserved word is an
  error after `AS` too); `FROM DUAL`; set operations flat per level (`INTERSECT` tighter); `VALUES
  ROW(…)` (MySQL; `ROW` required outside INSERT) / `VALUES (…)` (MariaDB); `TABLE [db.]t` (MySQL);
  `GROUP BY … WITH ROLLUP`; `WINDOW`; `LIMIT n | m, n | n OFFSET m` with integer, `?` or name
  operands only (the server's `limit_option`).
- **FROM** tables `[db.]t [PARTITION (…)] [FOR SYSTEM_TIME …] [[AS] alias] [index hints]` (index
  hints `USE|FORCE|IGNORE INDEX|KEY [FOR JOIN|ORDER BY|GROUP BY] (…)`, `USE` may be empty, `PRIMARY`
  a name); derived tables with `[AS] alias [(cols)]` (MySQL `LATERAL`); `( from_item )`; joins
  left-deep: `[INNER|CROSS] JOIN` and `STRAIGHT_JOIN` (condition optional), `LEFT|RIGHT [OUTER]
  JOIN` (condition required), `NATURAL [INNER (MySQL) | LEFT|RIGHT [OUTER]] JOIN` (no condition);
  no `FULL`. **The comma binds looser than JOIN** (alg/12 RES-01): `FROM a, b JOIN c ON a.x` is
  `FROM_CLAUSE { TABLE_REF(a), JOIN_EXPR(b, c, ON …) }`, so the ON's scope (Task 21) holds `b` and
  `c` only (`comma_join_binds_looser_than_join`).
- **INTO** (`INTO_CLAUSE { INTO_VARS | INTO_OUTFILE | INTO_DUMPFILE }`): `@a, @b` (user variables
  only), `OUTFILE 'f' [CHARACTER SET cs] [FIELDS|COLUMNS …] [LINES …]` (each group one
  `EXPORT_OPTION`), `DUMPFILE 'f'`; after the select list, or after the whole query before or after
  the locking clauses. **Only the statement's own query** (`select::Level::Top`): in a subquery, a
  derived table, a CTE body, an INSERT's query or a set operation's operand, twice, with a system
  variable or a plain name it is an error (the server's "Misplaced INTO clause"; a stored program's
  local variable is Task 16's).
- **Locking**: MySQL `FOR UPDATE|SHARE [OF t, …] [NOWAIT | SKIP LOCKED]` (several), `LOCK IN SHARE
  MODE`; MariaDB one clause, `FOR UPDATE` / `LOCK IN SHARE MODE` with `NOWAIT | SKIP LOCKED` (no
  `FOR SHARE`, no `OF`; `WAIT n` not read).
- **Expressions** (`expr.rs`; the Pratt table is Task 4b's MySQL table): adjacent strings one
  `LITERAL`; `_charset'…'` introducers (`LITERAL { INTRODUCER }`, a fixed charset list; another
  `_word` is a name); `DATE|TIME|TIMESTAMP '…'` (`TYPED_LITERAL`); `?`; `@v`; `@v := expr`
  (`BIN_EXPR { VAR_EXPR BIN_OP(:=) Expr }`, read at the variable so the right side is a whole
  expression: `1 + @a := 2 OR 0` assigns `2 OR 0`, the server's `variable_aux`); `:=` anywhere else
  is an error; `@@v`, `@@session.v` (`VAR_EXPR { var '.' NAME_REF }`); names (a column at most
  `db.t.c`, a function at most `db.f`; **a word after `.` is always a name**, the manual's rule);
  JSON paths `col->'$.p'` / `col->>'$.p'` after a column only (MySQL; MariaDB has none);
  `MATCH (cols) AGAINST (bit_expr [modifier])` (`MATCH_EXPR`); special forms `CAST`, `CONVERT(x
  USING cs)`, `CONVERT(x, type)`, `CHAR(… [USING cs])`, `EXTRACT(unit FROM x)`, `SUBSTRING(s FROM n
  [FOR m] | s, n [, m])`, `TRIM(…)`, `POSITION(bit_expr IN x)`; calls with `DISTINCT` (AVG, COUNT,
  GROUP_CONCAT, MAX, MIN, SUM, MariaDB JSON_ARRAYAGG) or `ALL` (aggregates) only, a star only as
  `COUNT([ALL] *)`, `ORDER BY … SEPARATOR 's'` only in GROUP_CONCAT, `OVER (spec) | OVER w` only
  after an aggregate or a window function (frames `ROWS|RANGE`, no `GROUPS`, no `EXCLUDE`);
  reserved function names only where MySQL has the function (`IF`, `LEFT`, `INSERT`, `VALUES`,
  `DEFAULT`, `MOD`, the window functions MySQL 8 reserves, …); MariaDB `NEXT|PREVIOUS VALUE FOR s`
  (`NEXT_VALUE_EXPR`: advances a sequence). Cast types: `BINARY CHAR NCHAR SIGNED [INT|INTEGER]
  UNSIGNED [INT|INTEGER] DATE YEAR TIME DATETIME DECIMAL JSON REAL DOUBLE [PRECISION] FLOAT`
  (MariaDB also `INT`, `INTEGER`), modifiers integers, `CHARACTER SET cs`; anything else is
  `UnsupportedFeature`. Hooks in the Pratt parser (off the recursive `pratt` frame, R-M5-64):
  `MEMBER OF` takes a parenthesised operand and is an error on MariaDB; neither server has `IS
  [NOT] DISTINCT FROM`; `COLLATE` takes one name (a non-reserved word, a quoted identifier or
  `binary`; never a clause word, so `SELECT 1 COLLATE FROM t` is an error — Task 17's carry).
- **DML** (`dml.rs`). `INSERT_STMT { ('INSERT' | 'REPLACE') INSERT_PRIORITY? 'IGNORE'? 'INTO'?
  QUALIFIED_NAME PARTITION_LIST? COLUMN_LIST? (VALUES_STMT | SELECT_STMT | INSERT_SET_LIST)
  ROW_ALIAS? ON_DUPLICATE_KEY_CLAUSE? RETURNING_CLAUSE? }` (`VALUES`/`VALUE` rows, MySQL `ROW(…)`,
  `()`, `DEFAULT`; `SELECT`/`(SELECT …)`/`WITH … SELECT`/MySQL `TABLE t` as a `SELECT_STMT`; `SET a
  = 1, …` without a column list; `VALUES(col)` in ODKU is a call; `REPLACE` has no `IGNORE`,
  `HIGH_PRIORITY` or ODKU). `UPDATE_STMT { 'UPDATE' 'LOW_PRIORITY'? 'IGNORE'? FromItem (','
  FromItem)* 'SET' SET_ITEM … WHERE_CLAUSE? ORDER_BY_CLAUSE? LIMIT_CLAUSE? }` (`=` or `:=`; `ORDER
  BY`/`LIMIT n` only for one table). `DELETE_STMT` in three forms: one table `DELETE [opts] FROM
  [db.]t [[AS] a] [PARTITION (…)] [WHERE] [ORDER BY] [LIMIT n] [RETURNING …]`; `DELETE t1, t2 FROM
  refs [WHERE]` (`DELETE_TARGETS`); `DELETE FROM t1, t2 USING refs [WHERE]` (`DELETE_USING`); no
  `ORDER BY`/`LIMIT` on the multi-table forms. **Targets are identifiable** (named exception in
  `sql-syntax/src/ast.rs`, block `## m5-t15`): `UpdateStmt::target_items()` (every `FromItem`
  before `SET`: each table they name may be written; the `SET` targets say which) and
  `DeleteStmt::deleted_tables()` (the `DELETE_TARGETS`, else the `TABLE_REF`s after `FROM`; never
  the `USING` sources).
- **WITH**: `WITH [RECURSIVE] name [(cols)] AS (query), …` then a query, or (MySQL) `UPDATE` /
  `DELETE` read by their rules; MariaDB's WITH precedes a query only; `WITH … INSERT|REPLACE` is an
  error (MySQL puts it inside: `INSERT … WITH … SELECT`); a CTE body is a query only (`WITH x AS
  (DELETE …)` is an error).
- **Kinds** (named lines in the table): `VALUES` → `Values` or `Select` (a set operation or `ORDER
  BY`/`LIMIT` continues it), `TABLE` → `Table` or `Select`; the `WITH` row keeps Task 4a's kinds
  (`Insert` stays listed: the rule answers it, with its error). Strict derives `Insert`/`Replace`
  from the head token (`strict::kind_from_tree`, unchanged).
- **MariaDB `sql_mode=ORACLE`** (`LexModes::mariadb_oracle_mode`): every T15 row answers
  `UNKNOWN_STMT` with `UnsupportedFeature` (Task 16's scope names the mode; its rows must do the
  same).

### Optimizer hints (T4b review M3; Task 26 reads them)

A `/*+ … */` comment is trivia; right after `SELECT`/`INSERT`/`REPLACE`/`UPDATE`/`DELETE` it sits
in that keyword's node, directly after it (only whitespace between), which is where the server
reads hints (`hints_stay_attached_to_their_keyword`: `SELECT_CORE`, `INSERT_STMT`, `UPDATE_STMT`,
`DELETE_STMT`, subqueries, after a WITH clause). **`sql_parser::mysql_hints`** (new public module,
named line in `lib.rs`): `optimizer_hints(&node) -> Vec<OptimizerHint>` lists every hint comment
of a subtree with the keyword it is attached to (`None`: not after one of the five words, or a
comment in between — the server skips whitespace only); `OptimizerHint::{body, items, set_vars}`
read `NAME[(args)]` items and each `SET_VAR(variable = value)` (`SetVar { variable (ASCII lower),
value (as written) }`). The reader fails closed: an unterminated comment, an unbalanced parenthesis
or quote, a stray character, a `SET_VAR` without exactly one `name = value` is a `HintError`, never
an empty list (`set_var_hints_are_readable_for_the_classifier`). A hint whose quoted value hides a
`*/` is the lexer's `AmbiguousCommentEnd` (a lex error: Strict rejects).

### Executable comments

`/*! … */` and (MariaDB) `/*M! … */` stay one `EXECUTABLE_COMMENT` token, as the M3 lexer reads
them; no rule reads one, so a statement holding one is an error Tolerant repairs and **Strict
rejects** (a server may run its body: `SELECT 1 /*!50000 , '*/' */ ; DROP TABLE t` and `DELETE
FROM t /*!; DROP TABLE u */` never pass as one statement). On MySQL `/*M! … */` is an ordinary
comment (trivia). `executable_comments_never_hide_a_statement`.

### Version gates (fail closed; `DialectCtx.version`)

The ODKU row alias `AS new [(…)]` needs MySQL 8.0.19 (MariaDB: never); `RETURNING` needs MariaDB
10.5 on INSERT/REPLACE and 10.0.5 on one-table DELETE (MySQL: never; not on UPDATE or a
multi-table DELETE). A known older server or the other product is `UnsupportedFeature` at the
keyword; **an unknown version marks it classifier-unsupported** (Tolerant shows no error, Strict
rejects), as Task 17 does. Ungated (no effect on what a statement does): MySQL's one-table DELETE
alias (8.0.16; a known older server is an error, unknown reads it), MariaDB 10.6's OFFSET/FETCH (a
known older server is an error). MariaDB `FOR SYSTEM_TIME …` after a table name is read
(`SYSTEM_TIME_CLAUSE`) and always classifier-unsupported (P-M3b-8: the classifier denies); MySQL
has none. MariaDB `DELETE HISTORY` is not read.

### Reserved words (Task 4b's carry)

MySQL reads its keyword table's categories at the server's version. **MariaDB reads its own list**
(`grammar::mysql::MARIADB_RESERVED`, from the Knowledge Base's "Reserved Words" page, data) with
the versions words became reserved (`OFFSET` 10.6, `ROW_NUMBER` 10.7, `VECTOR` 11.7, …) or stopped
(`ACCESSIBLE` before 12.0); an unknown version reads the newest list. `core::nth_reserved`'s
MariaDB arm now calls it (named line), so `rank`, `lag`, `system`, `cume_dist`, `groups` are names
on MariaDB and errors on MySQL 8.

### Shared-rule changes (controller-serialised named exceptions) and hooks

`core.ungram` (regenerated with `cargo xtask gen-syntax`; **`Stmt` is untouched**, to keep the
merge with Task 14b simple):
- `Alias = 'AS'? (Name | 'string') ColumnAliasList?` (MySQL string aliases; SQLite's `SELECT 1
  'x'` gap can use it later);
- `FromItem` gains `DualTable` (`DualTable = 'DUAL'` in `mysql_query.ungram`: `FROM DUAL` names no
  relation; `FromClause` keeps requiring a `FromItem`, so Task 3's `required_children` test holds);
- `ValuesStmt = ('VALUES' | 'VALUE') …` (`INSERT … VALUE (…)`);
- `Expr` gains `MatchExpr` (`mysql_query.ungram`, with `SearchModifier`);
- `SpecialFormArg` gains `'USING' Name` and `',' TypeRef` (`CONVERT(x USING cs)` names a charset,
  never a column; `CONVERT(x, type)` holds a type);
- `VarExpr = 'var' ('.' NameRef)?` (the lexer ends `@@session` at the `.`).
`MatchExpr` and `DualTable` join both `FRAGMENT_RULES_NAMED_BY_CORE` lists (`xtask/src/
gen_syntax.rs`, `sql-parser/tests/seams.rs`, which also reads `mysql_query.ungram`).

Named lines elsewhere (each marked `## m5-t15`): `grammar/core/select.rs` (`select_stmt_node` hands
MySQL/MariaDB to their grammar), `grammar/core/atom.rs` (`primary`, `type_ref`), `grammar/core/
mod.rs` (`nth_reserved`'s MariaDB arm), `src/expr.rs` (`expr_at`, the MySQL checks in `bin_op` and
`is_expr`, `collate`'s MySQL branch), `src/lib.rs` (`pub use … mysql_hints`), `sql-syntax/src/ast.rs`
(the target readers). Tests: `grammar/mod.rs` (the T4a row test reads Task 15's rows; two kind
examples), `tests/core_grammar.rs` (`MYSQL_DML_READS`; the FOR UPDATE / CTE subquery / OVER cases
are SQLite-only now; `CAST(a AS char(20))`), `tests/recovery.rs` (a seed casts to `char(10)`:
MySQL has no `VARCHAR` cast type), `tests/expr_prec.rs` (`@a := b`, `a MEMBER OF (b)`; MariaDB's
`MEMBER OF` is an error), `tests/seams.rs`. New `fuzz/dictionaries/parse_mysql.dict` (named in
`fuzz/README.md`).

### Stack (R-M5-25, R-M5-64, R-M5-65)

`mysql_query.rs` `mysql_shapes_fit_half_the_parser_stack` (pool job, exactly `max_depth` 768 units,
at least 512 KiB under the 7 MiB guard, two units more `TooDeep` from the depth guard) and
`deep_mysql_shapes_are_too_deep_not_a_crash` (10,000 units). Measured (macOS arm64; bytes a unit,
bytes at max depth):

| shape | units | debug | debug at 768 | release | release at 768 |
|---|---|---|---|---|---|
| heavy ladder in subqueries (`OR XOR AND = BETWEEN LIKE \| & << + * ^`) | 3 | 10,448 | 2,678,944 | 4,256 | 1,091,065 |
| `@a := @a := …` | 1 | 1,072 | 827,296 | 464 | 357,705 |
| `@a := ` + the ladder, repeated | 1 | 4,095 | 3,703,184 | 1,625 | 1,469,961 |
| `MATCH … AGAINST (` in subqueries | 3 | 3,280 | 843,728 | 1,808 | 464,201 |
| `CASE` in window calls in subqueries | 4 | 5,152 | 993,184 | 2,688 | 517,449 |
| derived tables | 2 | 1,216 | 470,400 | 672 | 259,017 |
| the ladder in `ON DUPLICATE KEY UPDATE` | 3 | 10,448 | 2,678,608 | 4,256 | 1,090,969 |
| the ladder in a multi-table UPDATE's SET | 3 | 10,448 | 2,678,480 | 4,256 | 1,090,905 |
| the ladder in nested CTE bodies | 3 | 10,480 | 2,685,600 | 4,432 | 1,135,401 |

Task 4b's `heavy-ladder-mysql` now runs this grammar: 10,448 bytes a unit in debug (was 10,144).
The binding shape is still Task 13's named-argument ladder (debug 6,750,128 at 768, as before:
the MySQL hooks sit in `bin_op`/`is_expr` behind `#[inline(never)]` functions after a first cut
inside `pratt`'s loop cost 32 bytes a PostgreSQL unit).

### Facts

`HV-FACT m5-t15 read_corpus_mysql strict_accepted=270/271`, `read_corpus_mariadb
strict_accepted=276/278` (the M3 read corpus's query heads; every rejection is `JSON_TABLE`);
`fuzzed_statements=6000 strict_accepted=2034` (`fuzzed_statements_keep_strict_honest`: a fixed-seed
grammar-aware fuzz; whatever Strict accepts is one statement of its head's kind with no executable
comment and no `;`, and every `INTO`, locking clause, `:=` and `NEXT VALUE` of the text is its
node).

### For Task 20: constructs whose acceptance is Inferred

All goldens and `ok` probes; the specific calls most worth the server check: select options in any
order and `SQL_CACHE` (MariaDB only); string aliases with and without `AS`, `"x"` without
ANSI_QUOTES; a reserved word after `AS` is an error; `FROM DUAL` only alone; `LIMIT` operands
(integers, `?`, a name; `LIMIT 1.5`, `LIMIT -1`, `LIMIT @v` errors); `INTO` placement (after the
select list, after LIMIT before or after locking; trailing INTO after a union's ORDER BY accepted;
INTO in a union operand rejected — MySQL 8.0 accepts it there with a deprecation warning, a gap);
MySQL `VALUES ROW(…)` in INSERT; MySQL `VALUES (…)` statement rejected; MariaDB `VALUES ROW(…)`
rejected; derived-table column lists accepted on MariaDB too (Task 4b's core test; unsure);
`NATURAL INNER JOIN` (MySQL only); `CROSS JOIN … ON` and `STRAIGHT_JOIN … USING` accepted; index
hints after the alias only; MariaDB `LOCK IN SHARE MODE NOWAIT|SKIP LOCKED`; `FOR SHARE`/`OF`
rejected on MariaDB; `WITH … UPDATE|DELETE` rejected on MariaDB (Inferred; newer MariaDB may have
it); `DELETE FROM t AS a` (MySQL 8.0.16+, rejected on MariaDB); `UPDATE … ORDER BY … LIMIT` only for
one table; `COUNT(ALL *)`; `DISTINCT` only in the aggregates listed; `OVER` only after aggregates
and window functions; the cast-type list; `CONVERT(x, type)`; `COLLATE binary`; `@@session.x`;
the MariaDB reserved list per version; `MEMBER OF` needs `(`.

**Gaps (the server accepts, Strict rejects; fail closed):** `JSON_TABLE(…)`; `COLLATE 'name'`;
`(a, b) JOIN c` (a parenthesised comma list); the right-nested `a JOIN b JOIN c ON … ON …`;
`INTO` in a union's last operand; `OFFSET`/`FETCH`/other clause words as column names (`SELECT
offset FROM t`); `GROUP BY a DESC` (MariaDB); ODBC `{d '…'}`; `INTERVAL(n, …)` the function;
`UTC_DATE` without parentheses; `SUBSTR`/`MID` with `FROM`; `((SELECT 1) UNION (SELECT 2))` as an
expression; `_charset'a' 'b'`; `` @`quoted` `` user variables (a lexer matter); `CAST(… AS CHAR
ASCII|UNICODE)`, spatial cast types, `RESPECT|IGNORE NULLS`; `t.*` DELETE targets; qualified INSERT
columns; MariaDB `FOR PORTION OF`, `DELETE HISTORY`, `WAIT n`; a stored program's `INTO local_var`
(Task 16).

**Known over-acceptance (no effect; the server's later checks or its grammar reject):** `SELECT
INTERVAL 1 DAY` outside arithmetic; `COUNT (*)` with a space (`IGNORE_SPACE` off); a derived table
without an alias; `INTERSECT`/`EXCEPT` on MySQL before 8.0.31 (ungated); window functions without
`OVER`; `REGEXP … ESCAPE`.

### Carries

- **Task 16:** the `sql_mode=ORACLE` rule for its rows; `SELECT … INTO local_var` in compound
  bodies (the INTO rule here errors on a plain name); `cast_type` is the CAST/CONVERT list only:
  column definitions need their own type rule (`core::atom::type_ref` hands MySQL to `cast_type`);
  the `## m5-t15` hooks in `core/{atom,select,mod}.rs` and `expr.rs` stay at merge.
- **Task 20:** the Inferred list, the gaps and `probes.txt` above.
- **Task 21:** `DUAL_TABLE` names no relation; the comma-join scope (the `JOIN_EXPR` holds its
  operands); the ODKU row alias (`ROW_ALIAS`) is a pseudo-relation of the inserted row, as is
  `VALUES(col)`; `UpdateStmt::target_items` / `DeleteStmt::deleted_tables`; a word after `.` is a
  name (`t.select`).
- **Task 26:** `StmtKind` is not a safety summary: read `mysql_hints` (`SET_VAR(foreign_key_checks
  | unique_checks | sql_mode = …)` on DML changes what it does; treat a `SET_VAR` anywhere as
  effective, attached or not, and a `HintError` as unknown), `INTO_CLAUSE` (writes a file / sets
  variables), `@v := …` (`BIN_EXPR` with `:=`: sets a variable), locking clauses,
  `NEXT_VALUE_EXPR` (advances a sequence), the multi-table targets, MariaDB `RETURNING`, `INSERT …
  SELECT` and the CTE bodies; `FOR SYSTEM_TIME` is classifier-unsupported already.

## m5-t15-fr1 — review fix round 1 (supersedes the m5-t15 points named below)

(The opus hostile review of `847727c2`: no smuggled statement, writes inside reads visible, the
gates and the depth guards hold; 1 Important. The reviewer's tests are adopted as
`sql-parser/tests/m5_t15_review_hostile.rs`, rustfmt only.)

- **I1: the hint reader fails closed on a backslash.** MySQL's hint scanner escapes only a doubled
  quote, never a backslash; the reader took `\` as an escape inside `'…'`/`"…"`, so
  `QB_NAME("\") SET_VAR(foreign_key_checks=OFF) QB_NAME(\"")` read as two `QB_NAME`s and
  `set_vars()` answered `Ok([])` while the server applies the SET_VAR. Now a hint body with a
  backslash anywhere is `HintError::Unreadable` (`items`, `set_vars`), and quotes are scanned with
  doubled quotes as the only escape. Without a backslash the two conventions read the same, so
  refusing it removes the disagreement instead of picking a side. Supersedes `m5-t15`'s "Optimizer
  hints" reader rules. Test `mysql_query.rs` `hint_reader_never_hides_a_set_var_behind_a_backslash`
  (the reviewer's three variants, two more, both dialects; doubled quotes stay readable).
- **The UPDATE single-table form is read from the parsed items** (`select::from_items` answers it:
  one `TABLE_REF`, no comma, no join), replacing the look ahead that stopped at a `PARTITION (…)`
  list or an index hint: `UPDATE t PARTITION (p0), u SET … LIMIT 1` and `UPDATE t AS x FORCE INDEX
  (i) JOIN u … LIMIT 1` are errors (the server's "Incorrect usage of UPDATE and LIMIT"); the
  one-table forms with partitions and hints keep `ORDER BY`/`LIMIT`.
- **`TABLE …`/`VALUES …` statements take no `INTO`**, continued or not (`TABLE t INTO @x` and
  `TABLE t ORDER BY a INTO @x` were treated differently): an INTO is a SELECT's. Inferred; Task 20
  checks (MySQL may accept `TABLE … INTO`; this is the fail-closed side).
- **`DeleteStmt::deleted_tables()`** documents that a multi-table DELETE's names may be aliases of
  `FROM`/`USING` references (`DELETE x FROM t AS x …`).
- Probes: six rows added (`probes.txt`).

### Carries added

- **Task 21 / Task 26:** resolve every `deleted_tables()` name against the statement's
  `FROM`/`USING` references before an allowlist or protected-table check; never compare the
  written name with a table name.
- **Task 26:** MariaDB's sequence functions `NEXTVAL(s)`, `SETVAL(s, n, …)` (writes) and
  `LASTVAL(s)` are plain calls in the tree (`CALL_EXPR`), beside `NEXT_VALUE_EXPR`; the classifier
  must know them by name.
- **Task 20** (over-acceptance to confirm, no effect found): `x'4'` (an odd-length hex string;
  the lexer reads it), `FOR UPDATE FOR UPDATE` (MySQL takes several locking clauses; the server
  may refuse two on the same tables), a 60,000-deep `a COLLATE c COLLATE c …` chain (one flat node
  here; the server may hit its own stack limit), and `TABLE … INTO` (rejected here).

## m5-ci-5

CI run 46772792946 (m5 39cc0034). `build-test (windows-2022)` aborted `sql-parser`'s `hostile_review` and `limits` with `STATUS_STACK_OVERFLOW` on an unnamed thread. Verdict: **a test sizing artefact, no product risk**. Tests only; the redaction failure of the same run is ADR 0009 `## m5-ci-5`.

- **What overflowed.** The unnamed thread is the 512 KiB `std::thread::Builder` thread of `h3_capped_tree_on_a_512k_thread` and of `a_tree_at_the_cap_drops_hashes_and_compares_on_a_half_used_512_kib_thread`: rowan's recursive drop, `==` and hash of a `MAX_TREE_DEPTH` (1,024) tree after 128 KiB burned (debug). It is not a parse. The parse tests that finished before the abort passed on Windows: `h5` (a parse on a plain 512 KiB thread with 256 KiB used, under `SMALL_STACK_BUDGET`) and all of `stack_depth.rs` (max depth fits half the parser stack). `h4`, `h6` and the other `limits` tests had not reported when the process died. The parser's stack guard measures by addresses, so larger frames move where it stops, not whether it stops.
- **Why only Windows.** rowan's drop cycle (`Arc::drop_slow` → drop glue → `GreenChild` → `ThinArc::drop` → …), read from `--emit asm` of `rowan 0.17.0` for each target (frame allocation, pushes and return address of each function in the cycle):

  | target | debug | release |
  |---|---|---|
  | aarch64-apple-darwin | 352 B/level | 80 B/level |
  | x86_64-pc-windows-msvc | 664 B/level | 256 B/level |

  The aarch64 debug figure matches the 365 B/level measured on `m5-t04a`. At 1,024 levels the Windows debug drop alone needs about 664 KiB. That is more than the whole 512 KiB thread, whatever the test burns first. A Windows thread also holds less than its size: `CreateThread` reserves it with `STACK_SIZE_PARAM_IS_A_RESERVATION`, and the guard page and std's `SetThreadStackGuarantee(0x5000)` (20 KiB, every thread) come out of that reservation. On macOS the pthread guard page is outside the size.
- **Why it is no product risk.**
  - The 512 KiB thread models the macOS GCD worker that runs GPUI's executor (524 KiB). Windows has no thread that small. `gpui_windows`' dispatcher runs background work on the process thread pool (`TrySubmitThreadpoolCallback`, default environment), and the foreground on the main thread. Both get the executable's stack reserve: 1 MiB, because `hacivat` sets no `/STACK`. std threads are 2 MiB; parse threads are 16 MiB.
  - On 1 MiB, a capped tree costs about 256 KiB in release and about 664 KiB in debug.
  - Debug residual: a debug build on Windows that drops a capped tree on the main thread with more than about 330 KiB already in use would overflow. Release builds are not affected.
- **`stack_room` on Windows is right.** `mark()` records a local at the thread's start, so `stack_room()` overstates the real room by the frames above it plus about 24 KiB (the guarantee and the guard page). `STACK_MARGIN` (512 KiB) covers that. The stack grows down on x64 Windows, so the address-based `burn` helpers and the guard read it the right way. `burn` adds 2 KiB of slack per call and assumes no page size.
- **Fix (tests).** Both tree tests now run on `SMALL_THREAD`: 512 KiB, and 1 MiB on Windows (`cfg!(windows)`). Each test file defines it with the reasons above. The burn is unchanged: 128 KiB in debug, 256 KiB in release.
  - Expected Windows debug headroom: 1,024 − 24 − 128 − 664 ≈ 208 KiB for the drop. For `==` and hash, extrapolated from macOS: they pass there with 128 KiB burned and fail with 192 KiB, so at most 384 B/level; times 1.9 is about 730 B/level, which leaves about 140 KiB.
  - `h5` stays on 512 KiB everywhere. It passed on Windows and is the meaningful check for parses on unmarked threads.
  - What the CI rerun should show: `hostile_review` 8/8 and `limits` 15/15 on windows-2022, with `HOSTILE h3 op=… pre=128KiB thread=1024KiB` in h3's output. macOS and Linux are unchanged (thread=512KiB).
  - If `==` or hash still overflows on Windows, its frames are more than about 850 B/level. The next step would be to measure that cycle the same way, not to shrink the cap.

## m5-t14b — PostgreSQL DDL, utility statements, supported kinds and statement heads

(Task 14b: `grammar/pg_stmt.ungram`, `src/grammar/pg/{ddl,utility,head}.rs`, the other PG dispatch
rows, `sql-testkit/corpus/differential/pg_supported_kinds.toml`; tests
`sql-parser/tests/{pg_ddl,pg_utility,pg_head}.rs` with `tests/support/pg_stmt.rs`, goldens
`tests/golden/pg/{ddl,utility}/*.txt` (33 + 35), 325 new probes in `tests/golden/pg/probes.txt`
(1,345 now: 742 accept, 467 reject, 136 known-reject), `sql-safety/tests/pg_query_oracle.rs`
extended, `sql-safety/tests/hostile_t14a_review.rs` adopted. SQL-PARSE-02 PG, R-M5-10, D-04, P-3.)

### What the grammar reads (as libpg_query's PG 18 grammar does)

- **CREATE TABLE** `[TEMP|TEMPORARY|UNLOGGED] TABLE [IF NOT EXISTS] t (columns, constraints, LIKE
  u [INCLUDING|EXCLUDING …]) [INHERITS (…)] [PARTITION BY RANGE|LIST|HASH (elem [opclass], …)]
  [WITH (name [= constant], …)] [ON COMMIT …] [TABLESPACE t]`; column constraints `[CONSTRAINT
  n] NOT NULL | NULL | CHECK (e) [NO INHERIT] [[NOT] ENFORCED] | DEFAULT b_expr | GENERATED
  {ALWAYS|BY DEFAULT} AS IDENTITY | GENERATED ALWAYS AS (e) [STORED|VIRTUAL] | UNIQUE [NULLS [NOT]
  DISTINCT] | PRIMARY KEY | REFERENCES t [(c)] [MATCH …] [ON DELETE|UPDATE …] [[NOT] DEFERRABLE
  [INITIALLY …]] | COLLATE c`; table constraints `CHECK`, `UNIQUE|PRIMARY KEY (cols) [INCLUDE …]
  [WITH (…)] [USING INDEX TABLESPACE t]`, `FOREIGN KEY (cols) REFERENCES …`. **CTAS** `… [(names)]
  [WITH …] [ON COMMIT …] [TABLESPACE …] AS query [WITH [NO] DATA]` (`CreateTableAs`, a
  `CREATE_TABLE_AS` child; the column list names only, a plain table's columns typed; a lookahead
  over the options only decides which it is).
- **Views** `CREATE [OR REPLACE] [TEMP] [RECURSIVE] VIEW v [(cols)] [WITH (…)] AS query [WITH
  [CASCADED|LOCAL] CHECK OPTION]`; `CREATE MATERIALIZED VIEW [IF NOT EXISTS] m [(cols)] [WITH (…)]
  AS query [WITH [NO] DATA]`. **Indexes** `CREATE [UNIQUE] INDEX [CONCURRENTLY] [[IF NOT EXISTS]
  name] ON [ONLY] t [USING m] (index_elem [opclass] [ASC|DESC] [NULLS FIRST|LAST], …) [INCLUDE
  (…)] [WITH (…)] [TABLESPACE t] [WHERE e]`. **Schemas** `CREATE SCHEMA [IF NOT EXISTS] {name
  [AUTHORIZATION r] | AUTHORIZATION r} [elements]`, each element (`CREATE TABLE|VIEW|INDEX|
  SEQUENCE|TRIGGER`, `GRANT … ON`) a child statement node read without a `;`. **Sequences**
  `CREATE [TEMP|UNLOGGED] SEQUENCE …` / `ALTER SEQUENCE … option+` (`SequenceOption`: `AS`,
  `INCREMENT [BY]`, `MINVALUE`/`MAXVALUE`/`NO …`, `START [WITH]`, `RESTART [[WITH] n]`, `CACHE`,
  `[NO] CYCLE`, `OWNED BY`). **Types** `CREATE TYPE t AS ENUM ('a', …)` / `AS (attr type [COLLATE
  c], …)`; **domains** `CREATE DOMAIN d [AS] type [COLLATE] [DEFAULT] [[CONSTRAINT n] NOT NULL |
  NULL | CHECK (e)]…`; **extensions**, **policies** (`AS PERMISSIVE|RESTRICTIVE`, `FOR …`, `TO
  roles`, `POLICY_USING`, `POLICY_CHECK`).
- **Routines** `CREATE [OR REPLACE] FUNCTION|PROCEDURE name ([mode] [name] type [DEFAULT e | = e],
  …) [RETURNS [SETOF] type | RETURNS TABLE (…)] {option | AS 'body' [, 'link'] | RETURN e}…`: the
  body is **one string token** (`AS $$…$$`, `AS '…'`; D-04: FX-SPLIT-PG-02's named-dollar body with
  `$$x;y$$` and `;` in it is one `DOLLAR_STRING`); options `LANGUAGE word`, volatility,
  `[NOT] LEAKPROOF`, `CALLED ON NULL INPUT`, `RETURNS NULL ON NULL INPUT`, `STRICT`, `[EXTERNAL]
  SECURITY DEFINER|INVOKER`, `PARALLEL x`, `COST n`, `ROWS n`, `SUPPORT f`, `WINDOW`, `SET … |
  FROM CURRENT`, `RESET …`, in any order around the body (Strict's ordered-subsequence check
  admits that). A parameter name is a `type_function_name` followed by a type's first word or a
  mode word; `double precision`, `character varying`, `timestamp with time zone` and kin are one
  type. **Triggers** `CREATE [OR REPLACE] [CONSTRAINT] TRIGGER name BEFORE|AFTER|INSTEAD OF event
  [OR …] ON t [FROM t] [deferrable] [REFERENCING {OLD|NEW} TABLE [AS] n …] [FOR [EACH] ROW|
  STATEMENT] [WHEN (e)] EXECUTE FUNCTION|PROCEDURE f(args)`; a constraint trigger is `AFTER … FOR
  EACH ROW` with no `REFERENCING`, a plain one has no `FROM` or deferrable clause; the arguments
  are constants or `ColLabel` words (`TriggerFuncArgs`; a word is a `COLUMN_REF`-shaped name,
  never a column: Task 21 carry); a missing name keeps an empty `QUALIFIED_NAME` (T3 carry M3).
- **ALTER TABLE** `[IF EXISTS] [ONLY] t [*]` with `ADD [COLUMN] [IF NOT EXISTS] coldef`, `ADD
  table_constraint [NOT VALID]`, `DROP [COLUMN] [IF EXISTS] c [CASCADE|RESTRICT]`, `DROP
  CONSTRAINT …`, `ALTER [COLUMN] c [SET DATA] TYPE t [COLLATE] [USING e] | SET DEFAULT e | DROP
  DEFAULT | SET|DROP NOT NULL`, `OWNER TO role`; any other subcommand is an `UNKNOWN_ALTER_ACTION`
  (no Tolerant error: the editor does not mark valid SQL; Strict rejects the placeholder).
  `ALTER TABLE|VIEW|MATERIALIZED VIEW|INDEX|SEQUENCE|SCHEMA|TYPE|DOMAIN … RENAME …` is
  `RENAME_STMT` (`Rename`; a column only for tables and views, a constraint for tables);
  `ALTER TABLE|VIEW|MATERIALIZED VIEW|SEQUENCE|TYPE|DOMAIN … SET SCHEMA s` is `ALTER_STMT`
  (`AlterOther`: libpg_query's `AlterObjectSchemaStmt`, outside R-M5-10's list).
- **DROP** `TABLE|VIEW|MATERIALIZED VIEW|INDEX [CONCURRENTLY]|SEQUENCE|TYPE|DOMAIN` (any_name),
  `SCHEMA|EXTENSION` (one name), `FUNCTION|PROCEDURE|ROUTINE` (with argument types),
  `TRIGGER|POLICY|RULE name ON t`; `TRUNCATE`; `COMMENT ON` the same kinds plus `COLUMN`,
  `CONSTRAINT … ON`, `DATABASE`, `ROLE`; `GRANT|REVOKE privileges ON [TABLE|SEQUENCE|DATABASE|
  SCHEMA|DOMAIN|TYPE|LANGUAGE|TABLESPACE|FUNCTION|PROCEDURE|ROUTINE (no argument types)|ALL …
  IN SCHEMA] … TO|FROM grantees` (`Grant`/`Revoke`, an `ON` token) and role grants (`GrantRole`/
  `Revoke`; a role grant names plain `ColId` roles only, `WITH ADMIN OPTION`).
- **Utility**: `SET [SESSION|LOCAL] name TO|= value, … | DEFAULT`, `… FROM CURRENT`, `TIME ZONE
  …`, `ROLE r`, `SESSION AUTHORIZATION u|DEFAULT`, `SCHEMA 's'`, `NAMES 's'`, `TRANSACTION modes`
  (one assignment); `RESET`; `SHOW`; `BEGIN`/`START TRANSACTION` with modes, `COMMIT`/`END`,
  `ROLLBACK`/`ABORT [AND [NO] CHAIN]`, `ROLLBACK TO [SAVEPOINT]`, `SAVEPOINT`, `RELEASE`;
  `EXPLAIN [ANALYZE|ANALYSE [VERBOSE] | VERBOSE | (option [value], …)] statement` (a `(` that
  opens a query, `EXPLAIN (SELECT 1)`, is the statement, not an option list); `COPY t
  [(cols)] FROM|TO 'file' | PROGRAM 'cmd' | STDIN | STDOUT [[WITH] (options) | old options] [WHERE
  e]` and `COPY (query) TO …`; `CALL f(args)`; `DO [LANGUAGE l] 'code'` (one string token);
  `LOCK [TABLE] [ONLY] t [*], … [IN mode MODE] [NOWAIT]`; `VACUUM [FULL] [FREEZE] [VERBOSE]
  [ANALYZE] | (options) [rel [(cols)], …]`, `ANALYZE|ANALYSE [VERBOSE | (options)] […]`;
  `PREPARE name [(types)] AS statement`, `EXECUTE name [(args)]`, `DEALLOCATE [PREPARE] name|ALL`;
  `DECLARE name [options] CURSOR [WITH|WITHOUT HOLD] FOR query`, `FETCH|MOVE [direction]
  [FROM|IN] cursor` (a direction word is one only when something follows it: `FETCH next` reads
  a cursor named `next`, as the server does), `CLOSE name|ALL`; `LISTEN`, `UNLISTEN name|*`,
  `NOTIFY name [, 'payload']`; `DISCARD ALL|PLANS|SEQUENCES|TEMP|TEMPORARY`; `REFRESH
  MATERIALIZED VIEW [CONCURRENTLY] m [WITH [NO] DATA]`.
- **The server grammar's own checks** are errors here too (each a `reject` probe): `CREATE
  SCHEMA IF NOT EXISTS` with elements; a role grant as a schema element; `CREATE POLICY … AS`
  another word; `NOT VALID` on a constraint other than CHECK or FOREIGN KEY; a duplicate trigger
  event (`INSERT OR INSERT`, two `UPDATE OF`); `NOT DEFERRABLE INITIALLY DEFERRED`; two `COLLATE`
  clauses on a column or domain; `CREATE OR REPLACE CONSTRAINT TRIGGER`; `GENERATED BY DEFAULT AS
  (e)`; `CREATE TABLE t (a int) AS …`.
- **Not read (an error, Strict rejects; known-reject probes; F31):** typed tables, `PARTITION
  OF`, `USING` access methods, `WITHOUT OIDS`, `EXCLUDE`, identity options, `NOT NULL NO
  INHERIT`, deferrable `UNIQUE`/`PRIMARY KEY`, a column FK's lone `INITIALLY`, qualified or
  parameterised operator classes, `CREATE INDEX … NULLS NOT DISTINCT`, a materialized view's
  `TABLESPACE`, `UNLOGGED MATERIALIZED VIEW`, `%TYPE` and `SETOF` parameter types, `LANGUAGE
  'string'`, `TRANSFORM`, `BEGIN ATOMIC`, `SEQUENCE NAME`/`LOGGED` options, `REFERENCING … ROW`,
  `GRANTED BY`, PG 16's role-grant options, `GRANT … ON FUNCTION f(args)`/`FOREIGN …`/`LARGE
  OBJECT`, `SET XML OPTION`, `SET … SNAPSHOT`, string continuations in `SET` values, `SHOW a.b`,
  `COPY BINARY t`, `USING DELIMITERS`, `FORCE …` old options, a string in a COPY option list, PG
  18's `VACUUM|ANALYZE ONLY t`, two `DO` bodies or languages, `CREATE TABLE … AS EXECUTE`.
- **Outside R-M5-10 (an `UNKNOWN_STMT`, no Tolerant error):** every other head (`CREATE
  SUBSCRIPTION`, `ALTER SYSTEM`, `SECURITY LABEL`, `IMPORT FOREIGN SCHEMA`, `CREATE DATABASE`, …)
  and the other forms of a listed head, decided before anything is read: `CREATE OR REPLACE
  RULE|AGGREGATE|LANGUAGE|TRANSFORM` (**deviation from the `m5-t04a-fr2` carry**, which mapped
  them to `CreateTrigger`/`CreateFunction`: libpg_query calls them `RuleStmt`/`DefineStmt`, so
  that mapping would be a kind disagreement), other `CREATE TYPE` forms, `ALTER SEQUENCE …
  OWNER TO|SET LOGGED` (libpg_query's `AlterTableStmt`), `ALTER TABLE ALL IN TABLESPACE`, other
  `ALTER` kinds, `DROP DATABASE|ROLE|OWNED …`, other `COMMENT ON` kinds, `SET CONSTRAINTS`, `SET
  SESSION CHARACTERISTICS`, `PREPARE TRANSACTION`, `COMMIT|ROLLBACK PREPARED`, `REFRESH
  COLLATION`. The four heads Task 1a gave rows outside R-M5-10 — `CREATE ROLE`, `CREATE USER`,
  `REINDEX`, `CHECKPOINT` — stay the fail-closed stub (`NotImplemented`).

### The statements that run another one (Task 14a's carry: the data-modifying CTE rule)

`EXPLAIN`'s, `PREPARE … AS`'s and `COPY (…)`'s statement is a **child statement node** read by its
own dispatch row (checked against the row's kinds and the parent's allowed set: `ExplainableStmt`
= SELECT/VALUES/TABLE, INSERT, UPDATE, DELETE, MERGE, DECLARE, CTAS, CREATE MATERIALIZED VIEW,
REFRESH, EXECUTE; `PreparableStmt` = the queries and DML), so the classifier sees what `EXPLAIN
ANALYZE` runs; a CTAS's, a view's and a cursor's query is a `SELECT_STMT` child. Named exception
in `parser.rs`: `Parser::{modifying_cte_base, set_modifying_cte_base}` (`Option<u32>`, default
`Some(0)`), read by Task 13's `cte_body` (`select.rs`, named line) instead of the fixed depth 0:
a data-modifying CTE body is allowed only at `base + QUERY_DEPTH_UNITS`, never when the base is
`None`. The server's analysis, read from its sources (libpg_query has no analysis):
- `EXPLAIN` (`transformExplainStmt` analyses the query in the same, top-level parse state),
  `PREPARE … AS` (its own `parse_analyze`), `CREATE TABLE … AS` (`transformCreateTableAsStmt`,
  same state) run their statement at the top level: **allowed** (depth 0; `EXPLAIN [ANALYZE]
  WITH d AS (DELETE …) SELECT …` and `PREPARE p AS WITH …` are Strict-accepted).
- `COPY (query)` (`BeginCopyTo`: `pg_analyze_and_rewrite` of the query as its own top-level
  statement): **allowed** inside the parentheses (the base is the query level's depth). Its
  "COPY query must have a RETURNING clause" for DML is analysis, not grammar: Strict accepts
  `COPY (DELETE FROM t) TO STDOUT` as libpg_query does (Task 26 carry). MERGE in `COPY (…)` and
  `PREPARE … AS MERGE` is PG 17's `PreparableStmt` (`UnsupportedFeature` on a known 15/16).
- `CREATE VIEW` ("views must not contain data-modifying statements in WITH"), `CREATE
  MATERIALIZED VIEW` ("… must not use data-modifying statements in WITH") and `DECLARE`
  ("DECLARE CURSOR must not contain data-modifying statements in WITH") refuse one: base `None`
  (`UnsupportedFeature`; known-reject probes), schema elements and `EXPLAIN` around them
  included.

### Task 14a's review carries

- A DML target's alias after an explicit `AS` is any `ColId` (`UPDATE t AS set SET …`,
  `relation_expr AS ColId`); without `AS` the alias-stop list stays (`dml.rs`, named lines).
- A conflict target's element may be one of `func_expr_windowless`'s special forms
  (`coalesce(a, b)`, `CAST(a AS int)`, `current_date`, `extract(…)`, `nullif`, `greatest`, …),
  read by Task 13's `primary`; the same `index_elem` now serves `CREATE INDEX` and partition keys
  (made `pub(crate)`; what follows it is the caller's: a conflict target still refuses an
  opclass or an ordering).
- **A parenthesised top-level writing CTE `(WITH d AS (DELETE …) SELECT …)` stays rejected**
  (known-reject; the server accepts it): the adopted hostile test (`hostile_t14a_review.rs`)
  counts a CTE under a parenthesised query as nested and fails on its acceptance, and failing
  closed costs nothing the classifier needs. A ruling may lift it later (Task 19 counts it).
- The review's hostile test is adopted as `sql-safety/tests/hostile_t14a_review.rs` (rustfmt and
  two clippy fixes, noted in its header): 6,000 fuzzed statements, no finding.

### Shared-rule changes (controller-serialised named exceptions; regenerated with `cargo xtask gen-syntax`)

`core.ungram`: `Stmt` gains the 25 PostgreSQL statements of `pg_stmt.ungram`; `CreateTableStmt`'s
`PartitionByClause?` becomes `(PartitionByClause | PartitionSpec)?`; `ExplainFlag` gains
`'ANALYSE'`; `ExplainOption` is `Name ('ident' | 'ON' | Expr)?` (a word or `ON` as a value: `FORMAT
json`, `ANALYZE yes|on`); `RollbackStmt` takes `'ABORT'`; `SetAssignment` gains `('SESSION' |
'LOCAL')? ('ROLE' | 'SCHEMA' | 'SESSION' 'AUTHORIZATION') SetValue` and `… SetTarget 'FROM'
'CURRENT'`; `SetValue`'s items are `'ident' | 'ON' | Expr` (`SET search_path TO a, b`, `SET x =
on`); `RoutineOption` gains `'SET' SetAssignment` and `('COST' | 'ROWS') 'number'`.
`sqlite_stmt.ungram` (Task 17's): `VacuumStmt` and `AnalyzeStmt` gain PostgreSQL alternatives
(flags or an `ExplainOptions` list — the server's `utility_option_list` is EXPLAIN's — and
`VacuumTarget`s). Both `FRAGMENT_RULES_NAMED_BY_CORE` lists (`xtask/src/gen_syntax.rs`,
`sql-parser/tests/seams.rs`, which also reads `pg_stmt.ungram` now) name the 25 statements and
`PartitionSpec`. Option values that are words are `IDENT` tokens, never a `COLUMN_REF`: they name
no column (Task 21).

### R-M5-10: `pg_supported_kinds.toml` (frozen at this task's review, E5)

One `[[supported]]` row per R-M5-10 node in its order (46), each with the `StmtKind`s that stand
for it, and one `[[also_accepted]]` row (`AlterObjectSchemaStmt` ↔ `AlterOther`): many-to-many,
because libpg_query folds what `StmtKind` tells apart (`SelectStmt` ↔ `Select`/`Values`/`Table`;
`CreateTableAsStmt` ↔ `CreateTableAs`/`CreateMaterializedView`; `CreateFunctionStmt` ↔
`CreateFunction`/`CreateProcedure`; `GrantStmt` ↔ `Grant`/`Revoke`; `GrantRoleStmt` ↔
`GrantRole`/`Revoke`; `VariableSetStmt` ↔ `Set`/`Reset`; `TransactionStmt` ↔ `Begin`/`Commit`/
`Rollback`/`Savepoint`/`Release`; `VacuumStmt` ↔ `Vacuum`/`Analyze`; `FetchStmt` ↔ `Fetch` for
`FETCH` and `MOVE`). **Kind agreement** for Task 19 (R-M5-6, E5) is "our kind and their node form
a pair of the file". `pg_utility.rs` `supported_kinds_table_matches_stmt_kinds` pins the 46 nodes
in R-M5-10's order, that every kind a PostgreSQL row answers is mapped (the four stubs aside) and
every mapped kind is answered, and the folded pairs above. The ALTER TABLE and ALTER SEQUENCE
rows' kinds gain `AlterOther` (`SET SCHEMA`; examples in `every_rows_kinds_cover_what_its_head_can_
produce`, named lines in `grammar/mod.rs`).

### statement_head (P-3)

`CREATE [OR REPLACE] [TEMP] [RECURSIVE] VIEW`, `CREATE [OR REPLACE] FUNCTION|PROCEDURE name(args)
[RETURNS …]` and `CREATE [OR REPLACE] [CONSTRAINT] TRIGGER … ON table` (`grammar/pg/head.rs`,
dispatched from `src/head.rs` for PostgreSQL and the PG-wire dialects): `or_replace`, the name
(quoted parts unquoted; a Unicode-quoted part gives `None`), each parameter's name, mode (`IN`,
`OUT`, `INOUT`/`IN OUT`, `VARIADIC`) and type range, the `RETURNS` clause's range, the trigger's
table (never the constraint trigger's `FROM` table). The text must be exactly one such statement,
lexed cleanly, with no limit hit and no error before the body (a view's `AS`, a routine's first
option or body, a trigger's `EXECUTE`). `seams.rs` `stub_statement_head_is_none` now expects a
PostgreSQL head (named exception).

### The libpg_query check (review probe: a supported kind whose `StmtKind` differs from libpg_query's node)

`pg_query_oracle.rs` now compares, for every statement Strict accepts: the kind pair (the TOML
file), the CTE body kinds (Task 14a's), and the **inner statements** (`ExplainStmt.query`,
`PrepareStmt.query`, `CopyStmt.query`, `CreateTableAsStmt.query`, `ViewStmt.query`,
`DeclareCursorStmt.query`, `CreateSchemaStmt.schema_elts` in order, against our child statement
nodes); a `REVOKE` must be `GrantStmt` with `ON`, `GrantRoleStmt` without. (The server's grammar
rewrites `CREATE RECURSIVE VIEW v (cols) AS q` into a view over `WITH RECURSIVE v (cols) AS (q)`,
so libpg_query's tree holds one more CTE body; the check counts it.) It reads the DDL and
utility goldens, and `ddl_utility_combinations_agree_with_libpg_query` builds 1,787 statements
from parts (every option form of EXPLAIN over every query kind and the other explainable
statements; PREPARE, COPY (…), CTAS, views, materialized views, cursors and schema elements over
queries with writing CTEs and DML; COPY of tables with options; CREATE TABLE elements × options;
ALTER TABLE actions; ALTER/DROP/COMMENT kinds; GRANT/REVOKE combinations; SET, transaction,
cursor and utility forms): `HV-FACT m5-t14b ddl_utility_combinations=1787 strict_accepted=1043
kinds=51`, no disagreement. `read_corpus_pg_strict_accepted` is 303/304 (was 293). No statement
holds `LIMIT`/`OFFSET` (C-M5-4). Six statements Strict accepted and libpg_query refuses were
found while writing the probes — every one a check in the server's grammar actions (the list
above), fixed and kept as `reject` probes; a throwaway mutation fuzz afterwards (210,000
mutations of the goldens and accept probes, 13,362 Strict accepts, not committed) found none, and
every accepted statement's kinds formed a pair of the TOML file.

### Stack (R-M5-25, R-M5-64, R-M5-65)

`pg_ddl.rs` `pg_ddl_shapes_fit_half_the_parser_stack` (23 shapes, each with the depth units its
head spends before the first unit) and `deep_pg_ddl_shapes_are_too_deep_not_a_crash` (10,000
units each: `TooDeep` from the depth guard, lossless, Strict rejects). The DDL and utility rules
are not recursive (`EXPLAIN`, `PREPARE`, `COPY` and schema elements run another rule once, never
themselves), so a shape is Task 13's ladder below a head: measured (macOS arm64; bytes a unit, bytes
at max depth from the parse's entry):

| shape | units | debug | debug at max | release | release at max |
|---|---|---|---|---|---|
| `check-constraint-subqueries` | 2 | 9,088 | 3,484,976 | 4,192 | 1,607,553 |
| `table-check-set-operations` | 2 | 9,504 | 3,644,288 | 4,576 | 1,754,433 |
| `default-expression` | 2 | 9,088 | 3,484,752 | 4,192 | 1,607,425 |
| `ctas-nested-queries` | 2 | 9,504 | 3,653,808 | 4,576 | 1,759,057 |
| `explain-options-ladder` | 2 | 9,088 | 3,494,080 | 4,192 | 1,611,553 |
| `explain-analyze-ctas-cte-bodies` | 4 | 9,328 | 1,795,520 | 4,528 | 871,457 |
| `copy-query` | 2 | 9,088 | 3,485,120 | 4,192 | 1,607,617 |
| `prepare-update` | 2 | 9,088 | 3,493,584 | 4,192 | 1,611,281 |
| `alter-column-using` | 2 | 9,088 | 3,493,744 | 4,192 | 1,610,977 |
| `policy-using` | 2 | 9,088 | 3,484,320 | 4,192 | 1,606,929 |
| `trigger-when` | 2 | 9,088 | 3,484,672 | 4,192 | 1,606,929 |
| `index-expression` | 2 | 9,061 | 3,475,488 | 4,179 | 1,602,689 |
| `partition-key-expression` | 2 | 9,061 | 3,475,536 | 4,179 | 1,602,689 |
| `parameter-default` | 2 | 9,088 | 3,484,448 | 4,192 | 1,606,993 |
| `domain-check` | 2 | 9,088 | 3,484,560 | 4,192 | 1,607,041 |
| `schema-element-view` | 2 | 9,504 | 3,653,968 | 4,576 | 1,759,217 |
| `check-named-arg-ladder` | 1 | 8,784 | 6,732,816 | 4,144 | 3,176,321 |
| `default-paren-ladder` | 1 | 8,432 | 6,471,392 | 3,888 | 2,983,985 |
| `explain-named-arg-ladder` | 1 | 8,784 | 6,750,400 | 4,144 | 3,184,417 |
| `index-named-arg-ladder` | 1 | 8,784 | 6,732,640 | 4,144 | 3,175,985 |
| `copy-named-arg-ladder` | 1 | 8,784 | 6,732,960 | 4,144 | 3,176,385 |
| `trigger-when-paren-ladder` | 1 | 8,432 | 6,471,312 | 3,888 | 2,983,489 |
| `declare-cursor` | 2 | 9,088 | 3,493,888 | 4,192 | 1,611,489 |

The worst, `explain-named-arg-ladder`, is 320 bytes over Task 13's named-argument ladder
(6,750,080): 589,632 bytes stay under the 7 MiB guard (≥ 512 KiB, R-M5-65); `Limits::EDITOR.
max_depth` stays 768.

### Named exceptions (files outside Task 14b's list)

`core.ungram`, `sqlite_stmt.ungram` and the regenerated `sql-syntax/src/generated/**`;
`xtask/src/gen_syntax.rs` (the fragment list); `src/parser.rs` (`modifying_cte_base`);
`src/grammar/pg/select.rs` (`cte_body`'s base); `src/grammar/pg/dml.rs` (`index_elem` special forms
and `pub(crate)`, the `AS` alias, `pg_version`/`since` made `pub(crate)`); `src/head.rs` (the PG
dispatch); `src/grammar/mod.rs` (the T4a row test: PG rows but the four stubs are written; the
`SET SCHEMA` examples); tests `sql-parser/tests/{seams,core_grammar}.rs` (`CHECKPOINT` is the
stub head now), `sql-syntax/tests/{kinds,required}.rs` (`CHECKPOINT_STMT` replaces `COPY_STMT` as
the declared-ahead statement without a rule), `probes.txt`; `fuzz/dictionaries/parse_pg.dict`
(DDL and utility tokens).

### Carries

- **Task 19:** the TOML file is frozen (a change is a ruling); `AlterObjectSchemaStmt` is
  `also_accepted` (excluded from the 98 %, kind agreement still 100 %); the known-reject list
  above and the parenthesised top-level writing CTE count as we-reject-they-accept; C-M5-4 stands.
- **Task 21:** option and setting values that are words (`EXPLAIN (FORMAT json)`, `SET
  search_path TO a`, `COPY … (FORMAT csv)`) are `IDENT` tokens; a trigger function's word
  argument is a `COLUMN_REF`-shaped `ColLabel`, not a column; a domain's `CHECK` names `VALUE`.
- **Task 26 (classifier), effects the tree exposes but `StmtKind` does not:** `EXPLAIN ANALYZE`
  (or an `ANALYZE` option whose value is anything but a false spelling: `false`, `off`, `0`,
  `no`) runs its child statement; `CREATE TABLE … AS` runs its query (writing CTEs included);
  `COPY … PROGRAM` runs a server-side command, `COPY … TO 'file'`/`FROM 'file'` touch server
  files, `COPY (DML)` writes (even without `RETURNING`, which the server would refuse); `DO` and
  routine bodies are opaque strings (a `CREATE FUNCTION` runs nothing; `CALL`, `DO` and
  `EXECUTE` do); `ALTER TABLE … ADD COLUMN … DEFAULT f()` and `ALTER COLUMN … USING e` evaluate
  their expressions over existing rows, as `CREATE INDEX` does its expressions and `ADD CHECK` its
  condition; `SET ROLE`/`SET SESSION AUTHORIZATION` change the session's privileges; `LOCK`,
  `VACUUM FULL`, `REFRESH MATERIALIZED VIEW`, `TRUNCATE … CASCADE`, `DROP … CASCADE` and `GRANT|
  REVOKE` need their own effects; schema elements are child statements.
- **Task 16 (MySQL/MariaDB):** the shared rules above changed (`SetAssignment`, `SetValue`,
  `ExplainOption`, `ExplainFlag`, `RollbackStmt`, `RoutineOption`, `CreateTableStmt`'s partition
  slot); MySQL's trees may use the new alternatives or ignore them.

## m5-t14b-fr1 — review fix round 1 (supersedes the m5-t14b points named below)

(The opus hostile review of `1eb21357`: no hidden execution, the TOML rows correct, 3 Important.
The review's tests are adopted: `sql-safety/tests/m5_t14b_review_hostile.rs` (a grammar-aware
fuzz against libpg_query with kind, sub-kind, any-depth statement, EXPLAIN-option and COPY checks;
fixed default seed 1, `RV14B_SEED`/`RV14B_N` override), `sql-parser/tests/m5_t14b_review_head.rs`
and `m5_t14b_review_depth.rs`, unchanged but for rustfmt and four clippy fixes in the first (a
range pattern, a type alias, two collapsed `if let`s); its probe lists are folded into
`probes.txt`.)

- **I1: five shapes Strict accepted and libpg_query refuses** (each a check in the server's
  grammar), now errors and `reject` probes: `CREATE RECURSIVE VIEW … WITH [CASCADED|LOCAL] CHECK
  OPTION`; `OUT`/`INOUT`/`IN OUT` parameters with `RETURNS TABLE (…)` (`VARIADIC` stays
  allowed); `ALTER TABLE [IF EXISTS] ONLY t * …` on both the subcommand and the `RENAME` paths;
  `GRANT … WITH <word> OPTION` where the word is not `GRANT` (privileges) or `ADMIN` (roles); `SET
  TIME ZONE INTERVAL 'v' <fields>` with fields other than `HOUR` or `HOUR TO MINUTE`.
  **Correction:** `m5-t14b` said the throwaway mutation fuzz "found none"; it did not reach these
  shapes (token mutations of the goldens never formed them), so that claim held for its inputs
  only. The review's grammar-aware fuzz now runs with them filtered out as fixed, and finds
  nothing over 19,599 + 2 × 58,000 statements (seeds 1-3; 15,974 Strict accepts, 58 kinds).
- **I2: the oracle compares sub-kinds and statements at any depth.** For the nodes libpg_query
  folds, `pg_query_oracle.rs` reads the discriminating field and requires our kind to be the one
  it names: `TransactionStmt.kind` (`BEGIN`/`START` → `Begin`, `COMMIT` → `Commit`, `ROLLBACK`
  and `ROLLBACK TO` → `Rollback`, `SAVEPOINT`, `RELEASE`), `GrantStmt.is_grant` and
  `GrantRoleStmt.is_grant` (`Grant`/`GrantRole` or `Revoke`), `VacuumStmt.is_vacuumcmd`
  (`Vacuum`/`Analyze`), `CreateTableAsStmt.objtype` (`CreateTableAs`/`CreateMaterializedView`),
  `CreateFunctionStmt.is_procedure`, `VariableSetStmt.kind` (`VAR_RESET[_ALL]` → `Reset`, else
  `Set`). Every statement node of both trees, at any depth, is compared as a multiset of
  libpg_query node names (`SelectStmt` aside: set operations and subqueries make those counts
  differ; a routine's `SET` options are `VariableSetStmt`s and a `RETURN e` body a `ReturnStmt` in
  libpg_query's tree, neither a statement in ours). **Carry for Task 19:** kind agreement is the
  TOML pair **and** this sub-kind rule. **`pg_supported_kinds.toml` is unchanged and frozen from
  this round (controller-approved, E5): a change is a ruling.**
- **I3: Task 26 carries, completed** (adds to `m5-t14b`'s list):
  - EXPLAIN option names are compared after identifier normalisation, as the server does: a
    quoted `"analyze"` and a Unicode-quoted `U&"analyz\0065"` are `ANALYZE`; `"ANALYZE"` and
    `"analyse"` are not (a quoted name keeps its case; only the bare keyword `ANALYSE` is the
    other spelling); the last repeat of an option wins (`(analyze, analyze false)` does not run).
  - `SET role = …`, `SET "role" TO …`, `SET session_authorization = …`, `RESET ROLE` and `RESET
    SESSION AUTHORIZATION` change the session's privileges like `SET ROLE`/`SET SESSION
    AUTHORIZATION` (the generic `name = value` and `RESET name` forms carry the same names).
  - `FETCH`/`MOVE` run the cursor's query (rows are produced, functions in it run);
    `DECLARE … WITH HOLD` materialises the query at commit; `ANALYZE` evaluates expression-index
    and extended-statistics expressions.
- **Minors (`statement_head`):** an error at the body's first token (a view's `AS`) hides the head
  (`≤`, was `<`); junk after the body with no `;` (a leftover `ERROR` after the view's query, the
  routine's body or the trigger's action) makes the text not one statement: `None`
  (`pg_head.rs` cases).
- Probes: 72 new (1,417 now: 763 accept, 509 reject, 145 known-reject).

## m5-t19 — the PostgreSQL accept/reject and kind differential against libpg_query

(Task 19: `sql-testkit/src/differential/accept.rs`, `src/accept_rates.rs`, tests
`sql-testkit/tests/pg_accept_differential.rs` (feature `differential`, the nightly
`sql-differential` job), listings `corpus/differential/{REL_17_2,REL_18_6,SAFE-06-pg}-accept-
{we-reject,not-comparable}.tsv`, `xtask/src/fetch_pg_regress.rs` (the PG 18 tag), `ci.yml` `# ##
m5-t19` blocks. P1 exit, spec §6 M5 exit 4, E5; R-M5-6, R-M5-10.)

### The PG 18 tag (R-M5-10's [Unknown])

**`REL_18_6`**: libpg_query's vendored grammar is PostgreSQL 18.6
(`third_party/pg_query/libpg_query/Makefile` `PG_VERSION = 18.6`; `alg/11` P36). `xtask
fetch-pg-regress` pins it as it pins `REL_17_2`: `xxh3-64:469c714d89041a70;sha256:0697ec0e888e358d
024aa69ecf8a41a28194af79881fe2e3e28de77dfc33f116` (233 files, fetched over HTTPS from the
PostgreSQL GitHub mirror, never committed); the differential re-checks FNV-1a 64
`0x23c5_a39e_aed3_65f1` (`accept::CORPUS_FNV_18`, as M3's `CORPUS_FNV` pins REL_17_2).

### What is compared

- **Statements.** A corpus file is split as M3's differential splits it (our PG split, the
  psql flavour: meta-commands and `COPY` data are not statements); a SAFE-06 row
  (`bypass/pg.toml`, placeholders filled as run A fills them) as the classifier's guard reads a
  text (no client flavour). Each statement's strict range goes to both parsers alone: ours at the
  corpus's version (17.2, 18.6; SAFE-06 at an unknown version, as the classifier runs), Strict
  mode, `Limits::STRICT`, on parse-pool threads (R-M5-25); libpg_query's raw parse.
- **libpg_query's side** comes from a new `sql_oracle_pg::summary` (named exception): node
  names and field values only (`StmtSummary`: the top node, the folded node's field as
  `field=Value`, the CTE bodies at any depth, the statements a utility statement holds, every
  statement node at any depth as a multiset) — `sql-testkit` may not name `sql_oracle_pg::tree`
  (`BackendOutsideOwner`, `TREE_OWNERS`), and the summary is computed exactly as
  `sql-safety/tests/pg_query_oracle.rs` computes it (Tasks 13, 14a, 14b, 14b-fr1). `split.rs`'s
  NUL and thread-failure messages became crate-visible so a refusal is told from a syntax error.
- **C-M5-4: libpg_query runs in child processes.** The test binary re-runs itself filtered to its
  `differential::libpg_query_worker` test with `HACIVAT_T19_LIBPG_WORKER=1` (`accept::Worker`);
  the worker reads length-framed texts on stdin and answers `HVW\t`-prefixed lines (node names,
  never corpus text). Four workers run side by side, a writer thread per worker keeps the pipes
  from blocking. A worker that dies leaves its current text `oracle-aborted` and a new worker
  carries on after it; `an_aborting_input_is_isolated_and_recorded` proves it with `(SELECT 1
  LIMIT 1) OFFSET 1` (aborts in this debug build; release builds answer). Neither corpus nor
  SAFE-06 holds an aborting statement today (0 `oracle-aborted`).
- **Kind agreement** (R-M5-6, E5, the `m5-t14b-fr1` carry): for every statement both accept, the
  `(StmtKind, node)` pair is a row of the frozen `pg_supported_kinds.toml` (unchanged;
  `[[also_accepted]]` pairs count); the folded node's field names our kind (`TransactionStmt.kind`,
  `GrantStmt`/`GrantRoleStmt.is_grant`, `VacuumStmt.is_vacuumcmd`, `CreateTableAsStmt.objtype`,
  `CreateFunctionStmt.is_procedure`, `VariableSetStmt.kind`; a field no `StmtKind` stands for —
  `PREPARE TRANSACTION`, `COMMIT|ROLLBACK PREPARED` — never agrees); the CTE bodies, the inner
  statements and every statement node at any depth (`SelectStmt`, a routine's `SET` options and a
  `RETURN` body aside) are equal; a `REVOKE` with `ON` is a `GrantStmt`, without a
  `GrantRoleStmt`. Mismatches are not listed: they must be none.
- **Buckets and scope** (`accept_rates`, unit-tested without the feature by
  `rate_definition_excludes_only_unsupported_and_not_comparable`): *not comparable* = a psql
  variable in the statement (`:name`, `:'name'`, `:"name"`, `:{?name}`: psql substitutes it
  before the server sees the text), an oracle limit (bracket guard, size, NUL, prost's decode
  depth), an oracle abort, or a text libpg_query reads as other than one statement; *supported* =
  libpg_query's node is a `[[supported]]` row, or, where libpg_query rejects the text, the node
  our statement rule's kind stands for (a statement we accept always counts: in the dangerous
  bucket, or as an agree-accept whose kinds are checked whatever its scope); everything else
  *unsupported* (`[[also_accepted]]` pairs among them). `rate_supported = (agree-accept +
  agree-reject) / supported`, rounded down in per mille; `rate_all` over every statement
  (not-comparable ones count as not agreeing, as M3's). The **dangerous bucket** is
  we-accept-they-reject plus any statement we accept whose oracle aborted.
- **Listings** (exact sets, no tolerance: a statement moving into or out of a bucket fails,
  named): every we-reject-they-accept statement (with libpg_query's node and its scope) and every
  not-comparable one (with the reason), per corpus. `HACIVAT_DIFFERENTIAL_WRITE=1` rewrites them
  after a reviewed grammar change, and prints the corpus digests.

### Results (this branch)

| corpus | statements | supported (denominator) | agree | dangerous | we-reject (supported) | not comparable | rate_supported | rate_all | kind agreement |
|---|---|---|---|---|---|---|---|---|---|
| REL_17_2 | 44,560 | 41,936 | 38,156 | 0 | 3,780 | 252 (psql variables) | **909 ‰** | 857 ‰ | 37,993 / 37,993 |
| REL_18_6 | 49,745 | 46,901 | 42,443 | 0 | 4,458 | 283 (psql variables) | **904 ‰** | 854 ‰ | 42,257 / 42,257 |
| SAFE-06 (PG) | 147 | 141 | 136 | 0 | 5 | 2 (oracle limits: a NUL byte, brackets past the guard) | 964 ‰ | 945 ‰ | 134 / 134 |

`collate.windows.win1252.sql` is not UTF-8 in either tag (skipped, reported). Unsupported:
2,372 / 2,561 statements (17 also-accepted each).

- **Kind agreement is 100 % on both tags and SAFE-06** (`kinds_agree_on_every_agree_accept_statement`
  green): the R-M5-6 condition for Task 26's start holds on this branch.
- **The dangerous bucket is empty** after the fix below (it held 18 statements of REL_17_2 and 19
  of REL_18_6 at first).
- **The 98 % gate is not met (909 / 904 ‰; `pg_accept_reject_matches_libpg_query` and
  `pg18_corpus_too` fail, unweakened).** Every supported we-reject, by family (REL_17_2 /
  REL_18_6): A partitions — `CREATE TABLE … PARTITION OF`, `ATTACH`/`DETACH PARTITION` (1,374 /
  1,523; a "not read" construct of `m5-t14b`); B SQL/JSON and XML special forms (`JSON_QUERY`,
  `JSON_VALUE`, `JSON_TABLE`, `JSON_OBJECT`, `IS JSON`, `XMLELEMENT`, `XMLTABLE`, …; 732 / 767;
  "not read" in `m5-t13`); C other `ALTER TABLE`/`INDEX`/`VIEW`/`TYPE`/`FOREIGN TABLE`
  subcommands (497 / 793; `UNKNOWN_ALTER_ACTION`); D `DROP` of other object kinds (`COLLATION`,
  `OPERATOR [FAMILY|CLASS]`, `AGGREGATE`, `STATISTICS`, `EVENT TRIGGER`, …; 270 / 293); E
  subscripted or field `INSERT`/`UPDATE` targets (161 / 164); F other query forms (`ROWS FROM`,
  column definition lists, `OVERLAPS`, `t.*::type`, `a[1].f`, `interval … second(p)`; 201 / 220);
  G other `CREATE TABLE` forms (typed tables, `EXCLUDE`, `USING am`, `COMPRESSION`, `WITH (x =
  off)`; 116 / 235); H `RENAME` of other kinds (102 / 103); I other `GRANT`/`REVOKE` forms (95 /
  97); J `COMMENT ON` other kinds (34 / 35); the rest (`CREATE FUNCTION … BEGIN ATOMIC`/`LANGUAGE
  'sql'`, `EXPLAIN` of statements not read, `PREPARE TRANSACTION`, …) 198 / 220. R-M5-10 counts by
  libpg_query's node, so the forms `m5-t14b` put "outside R-M5-10" by head (other `DROP`,
  `COMMENT ON`, `ALTER … ` kinds; `CREATE TABLE … PARTITION OF`) are in the denominator. Reaching
  980 ‰ needs roughly A + B + C + D + E on REL_17_2 (→ about 982 ‰) and A–E + G on REL_18_6:
  grammar work for the PG grammar's owners (core.ungram shared-rule changes for A and E), not done
  here (Task 19's files are the harness; a grammar change outside them would be a serialised shared
  change while Task 16 edits the same rules). **Controller decision needed** (carried below).
- **SAFE-06's 5 supported we-rejects are deliberate fail-closed choices** of earlier tasks:
  `SELECT … INTO` twice (classifier-unsupported, `m5-t13`), `SET SESSION CHARACTERISTICS AS
  TRANSACTION READ WRITE` (`UNKNOWN_STMT`, `m5-t14b`), `COMMIT PREPARED 'gid'` (no `StmtKind`), and
  a data-modifying CTE inside a subquery (known-reject, `m5-t14a`; the server's analysis refuses it
  too). `alg/11` PARSE-02 test 10 asks 100 % there; the plan's test,
  `we_never_accept_what_libpg_rejects_on_safe06`, checks the safety half (no dangerous statement,
  every kind agreeing), which holds; the 5 rows are pinned. Lifting them is a ruling (the first
  two and the last are safety rulings), carried below.

### The dangerous bucket's fix and Task 13's carry M6 (named exceptions in `sql-parser`)

Every dangerous statement was a literal the server's scanner refuses after lexing:
`strings.sql`'s "wrong:" Unicode-escape cases (`U&'…'` with a bad, short or unpaired escape, `E'…'`
with short `u` escapes, lone surrogates, code points past `0x10FFFF`) and `numerology.sql`'s
`PREPARE p1 AS SELECT $2147483648`. New `src/grammar/pg/literals.rs`, run by `strict::validate`
and `fragment::validate_fragment` on PostgreSQL and the PG-wire dialects (Strict only; Tolerant
and the editor's tree are unchanged; `StrictParseError::LexError` at the literal):

- `E'…'` and its continuation segments decoded as the scanner's `xe` state does: `u` escapes take
  exactly 4 hex digits, `U` escapes 8, values in `1..=0x10FFFF`, surrogates paired at once; octal
  (1-3 digits, `& 0xFF`) and `x` (1-2 hex digits) bytes; the literal's bytes must be UTF-8 without
  NUL (`pg_verifymbstr`, libpg_query's encoding is UTF-8). A continuation segment holding a
  backslash is refused outright: the scanner reads it in `xe` (a backslash escapes a quote), our
  lexer as a plain string, so the two could end it at different quotes (`E'x'` newline `'\' || '1'`
  reads differently).
- `U&'…'` (segments decoded as one) and `U&"…"` as `str_udeescape` does with the escape
  backslash: doubled backslash, 4 or `+`6 hex digits, valid code points, surrogates paired;
  anything else after a backslash is an error. **A `UESCAPE` word after a Unicode literal is
  refused** (fail closed): our grammar does not read the clause, so a valid one is a known-reject
  (3 probes) and the bare one (`SELECT U&'x' UESCAPE`, which the grammar read as an alias) is
  rejected as libpg_query rejects it.
- `""` and `U&""`: zero-length delimited identifiers. `$n` past `i32::MAX`.

**M6 decisions:** `U&'\0000'`, `E'\0'` and the bare `UESCAPE` are fixed (above). `SELECT :a` is
**listed**, not fixed: a psql variable is not comparable (psql substitutes it; libpg_query never
sees it), and Strict keeps accepting it (Task 13's reading: the classifier never sees an
unexpanded psql variable); the 252 / 283 such statements are pinned in the not-comparable
listings. 60 new probes in `tests/golden/pg/probes.txt` (`# ## m5-t19` block: 33 reject, 23
accept, 4 known-reject; 1,477 now), each checked against libpg_query by `pg_query_oracle.rs`; unit
tests in `literals.rs`.

### CI (`ci.yml`, `# ## m5-t19` blocks; append-only, no secrets)

- `sql-differential` gains two steps: fetch `REL_18_6`; run `pg_accept_differential` (no
  `--ignored`: the file's tests are not ignored, they exist only with the feature).
- **Deviation:** a new nightly job **`m5-fuzz`** (schedule and `workflow_dispatch`) runs
  `parse_pg`, `parse_mysql`, `parse_sqlite` and `format_roundtrip` 10 minutes each, built like
  `fuzz-sql`, seeded from the parser goldens and probes and the read corpus and fixtures, with
  the grammars' dictionaries. The Global Constraints wanted them in `fuzz-sql` when it runs on a
  schedule (it does), but its 90-minute timeout already holds five targets plus the build, and an
  append-only file cannot raise it. E12's 7 days count from this task's merge. The targets parse on
  libFuzzer's thread, off a big stack, so the parser's small-stack budget (`SMALL_STACK_BUDGET`)
  bounds their depth (no overflow, less depth explored): the bodies are Tasks 4a's and 30's.

### Carries

- **Controller / PG grammar owners (E5):** the 98 % gate (families A–J above, with the listings
  as the worklist: a fix moves statements out of `<tag>-accept-we-reject.tsv`, rewritten with
  `HACIVAT_DIFFERENTIAL_WRITE=1`); SAFE-06's 5 pinned rows (a ruling to accept 100 % on the safety
  half, or to read `SET SESSION CHARACTERISTICS` and `COMMIT|ROLLBACK PREPARED`).
- **Task 26:** kind agreement is 100 % on both tags (its start condition holds here); C-M5-4 is
  isolated only in this harness — the classifier's in-process libpg_query calls in a debug app build
  still need Task 26's decision; Strict now refuses the literals above, so on PostgreSQL those are
  an `own_parser_gap` (libpg_query refuses them too, so the classifier denies on its parse error).
- **Task 20** may reuse `accept_rates` and the listing format.

### Controller rulings (R-M5-71, R-M5-72; supersede the "Controller decision needed" points above)

- **R-M5-71: the ≥ 980 ‰ gate stands, unweakened; Task 14c (PG grammar completeness) closes it**
  after Task 16 lands, with this task's listings as its worklist (partitions, SQL/JSON and XML
  special forms, other ALTER/DROP/CREATE TABLE forms, subscripted INSERT/UPDATE targets, other
  query forms). Until then the two rate tests are `#[ignore = "M5 gate: re-enabled by T14c
  (R-M5-71)"]`, so the nightly `sql-differential` job stays green. **Gate tests** (the M5 gate, Task
  45 / E5, runs them with `cargo test -p sql-testkit --features differential --test
  pg_accept_differential -- --ignored`): `pg_accept_reject_matches_libpg_query` (REL_17_2) and
  `pg18_corpus_too` (REL_18_6). Their dangerous-bucket half moved into a new test that runs every
  night, `the_dangerous_bucket_is_empty_on_both_tags`; `kinds_agree_on_every_agree_accept_statement`,
  `disagreement_listings_are_pinned` (exact sets, unchanged) and the SAFE-06 test run every night too.
- **R-M5-72: SAFE-06's five supported we-rejects are accepted deviations** from `alg/11` PARSE-02
  test 10's 100 %: deliberate fail-closed refusals of earlier tasks — `SELECT … INTO` (twice;
  classifier-unsupported, `m5-t13`), `SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE`
  (`UNKNOWN_STMT`, `m5-t14b`), `COMMIT PREPARED 'gid'` (no `StmtKind`), and a data-modifying CTE
  inside a subquery (known-reject, `m5-t14a`; the server's analysis refuses it too). They stay
  pinned in `SAFE-06-pg-accept-we-reject.tsv`; the gate on SAFE-06 is the safety half,
  `we_never_accept_what_libpg_rejects_on_safe06` (no dangerous statement, every kind agreeing).

## m5-t29 — the formatter core and libpg_query job priorities

Task 29 (SQL-FMT-01 steps 2, 6-9; SQL-FMT-02; SQL-FMT-03; R-M5-28). `format_range` stays Task 1a's
fail-closed stub (every statement verbatim, `SkipReason::NotImplemented`) until Task 30 writes
the builders; everything below is what Task 30 builds on.

### libpg_query job priorities (R-M5-28; `sql-oracle-pg/src/stack.rs`, named exception)

- **The queue.** The single FIFO `QUEUE` is replaced by one lane per `OraclePriority`
  (`Classify` > `FixVerify` > `Format` > `Diagnostics`) under a mutex and a condvar. The thread
  always takes the oldest job of the highest non-empty lane; jobs of one lane keep their order.
  A running job is never interrupted (a C call cannot be). `MAX_ORACLE_NESTING = 256`, the one
  16 MiB thread (`sql_text::stack::spawn_big_stack`), the per-job `catch_unwind`, the restart
  when the thread is gone and the inline rule (a call from inside a job runs at once on the
  same thread) are unchanged.
- **API.** `on_parser_stack(f)` keeps its M3 signature and queues at `Classify`, so every
  existing caller (the M3 classifier, `hacivat-exec`'s units, `split_with_parser`, `tree::*`)
  is a classification with no edit (the plan said "Task 29 adds a priority argument, existing
  callers passing `Classify`"; a second entry keeps those callers' files out of this task).
  New: `on_parser_stack_at(priority, f)`, `submit(priority, f) -> Pending<R>` (no wait;
  `Pending::wait -> Result<R, JobError>`), `submit_coalesced(CoalesceKey, VersionGate, f)` and
  `JobError::{Panicked, Unavailable, Superseded, Stale}`; `tree::fingerprint_at(sql,
  priority)` and `tree::is_unavailable(&PgError)` (the thread could not run the call),
  re-exported at the crate root with `over_a_limit` because only the oracle and `sql-safety`
  may name `tree` (check-deps `BackendOutsideOwner`).
- **Coalescing and staleness.** Only diagnostics jobs coalesce (`submit_coalesced` takes no
  priority: it is always `Diagnostics`, so a Run's classification can never be dropped). A job
  for the same `CoalesceKey { document, statement }` replaces a queued older one, which is
  answered `Superseded` at once. A `VersionGate` (the document's current-version
  `Arc<AtomicU64>` and the job's version) drops the job unrun as `Stale` when it is stale at
  submission or when its turn comes. Task 46's refinement oracle runs at `Diagnostics` and uses
  the same call.
- **Format jobs yield between statements** by construction: a format caller submits one job per
  statement and blocks on it (`on_parser_stack_at`), and `verify::check` sends each text's
  fingerprint as its own job, so a classification that arrives meanwhile runs before the next
  one (`format_jobs_yield_between_statements`).
- **Starvation.** Lower lanes wait as long as higher lanes have work; classifications are short
  and bursty, so this is accepted. Nothing above `Diagnostics` is ever dropped.
- **Test hooks** (`#[doc(hidden)]`): `queued(priority)` and
  `simulate_unavailable_on_this_thread(bool)`. The latter is thread-local and only makes the
  calling thread's submissions answer `Unavailable` (fail closed); it is how the fingerprint's
  fail-closed path is tested end to end.
- **Carry (N11, Tasks 36/40).** A parse-pool job that verifies a format waits on the oracle
  queue while holding its pool thread; priorities order the oracle, not the pool. Task 36 sizes
  the pool so that format and diagnostics jobs cannot hold every pool thread a classification
  hop needs (the classifier has its own pool, M3).

### Verification (SQL-FMT-02; `sql-fmt/src/verify.rs`)

`check(original, formatted, ctx, allowed)` (= `check_at(…, OraclePriority::Format)`; lint fixes
use `check_at(…, FixVerify)`). Whatever it cannot prove is refused; `VerifyError::skip_reason`
maps `OracleUnavailable` to `SkipReason::OracleUnavailable` and everything else to
`VerifyFailed`. Order (cheap first):
1. Re-lex both texts with the dialect's profile, modes and client (`psql` for PostgreSQL and
   PG-wire, the mysql client for MySQL/MariaDB), so a client command is one token. No lexer
   profile → `UnsupportedDialect`; a lexer error in either text → `LexError { at }` (spec:
   "any lexer error in the output → fail"; an original that does not lex cleanly is not
   provable either).
2. Code tokens (everything but blanks, line breaks, line and block comments; a BOM, optimizer
   hints and executable comments are code, compared exactly) equal in kind and text. Case
   rule, **stricter than "keyword tokens"** (a token-level check cannot know what the parser
   classified): a word may change ASCII case only under `KeywordCaseOnly`, only if the lexer
   knows it as a keyword of the dialect, and
   - PostgreSQL, PG-wire, SQLite: always (unquoted names fold; case never changes meaning);
   - MySQL, MariaDB, Generic: only if `sql_parser::is_reserved_word` (cannot be an unquoted
     name) and not next to a `.` (`db.order` names a table, and MySQL table names and aliases are
     case-sensitive on most file systems). MariaDB reads its own reserved list (its keyword
     table marks every keyword reserved, so `status`, `action` would otherwise pass).
3. Comment multiset (line comments trimmed at the end, block comments line by line) →
   `CommentLost`.
4. A text ending in a line comment keeps the line break after it (`LineCommentJoined`; in the
   middle of a text a joined line comment swallows tokens and step 2 sees it, the spec's test
   case); a client command keeps "line break before" and "line break after"
   (`ClientCommandMoved { at }`); in MySQL, MariaDB and Generic a word and the `(` after it stay
   glued or apart as they were (`CallSpacingChanged { at }`): without `IGNORE_SPACE` (which
   `LexModes` does not carry, N3) `sum (x)` calls a stored function `sum` and `sum(x)` the
   built-in, a meaning no token and no fingerprint sees (added beyond alg/13's list).
5. PostgreSQL/PG-wire fingerprint, each text one job at the given priority: equal fingerprints
   pass; one side parses and the other does not → `FingerprintChanged`; **both rejected with the
   same message, compared ASCII-case-insensitively, pass** (the message names the token, whose
   keyword case may change): libpg_query is the server's grammar, so the server rejects both
   and there is no meaning to change; steps 2-4 and 6 carry the proof, as they do alone for
   MySQL/SQLite. This is what lets the keyword-case normaliser work on statements being typed
   (SQL-FMT-03: "permanently for unparsable statements"). **Fail closed:** the oracle thread
   unavailable, or either text over libpg_query's limits (`tree::over_a_limit`: 8 MiB,
   nesting > 256), → `OracleUnavailable`, even for an identical text.
6. PostgreSQL string continuation, after step 5 (the plan's `continuation_newline_is_kept`
   expects `FingerprintChanged` for the parseable case): two adjacent string literals continue
   exactly when the trivia between them hold a line break and no block comment (the server
   scanner's `whitespace_with_newline`, where `comment` is `--` only); that must not change
   (`ContinuationChanged`). This backs step 5 when libpg_query rejects both texts.

`idempotent(formatted, f)`: at most `MAX_IDEMPOTENCY_PASSES = 6` more passes until stable, else
`NotIdempotent`. `VerifyError` lost Task 1a's `NotImplemented` (nothing returns it) and gained
`LexError`, `ClientCommandMoved`, `CallSpacingChanged`, `ContinuationChanged` and
`UnsupportedDialect` (it is `#[non_exhaustive]`).

### The Doc IR and the printer (`doc.rs`, `print.rs`)

- **Doc** is an arena (`Vec<DocNode>`); constructors take existing ids, so a child's id is
  always smaller than its parent's (no cycle; `propagated_breaks` is one pass in id order).
  Primitives as alg/13 step 3 names them. **Deviation:** `AlignCell` carries an explicit `row`
  (`AlignCell { group, row, col, contents }`) rather than inferring rows from column order.
- **Printer** is prettier's algorithm: command stack, group flat iff it and the rest up to the
  next possible break fit; `fits` walks concatenations lazily, so it is bounded by the remaining
  width (100,000-item test); `IfBreak` follows its group's recorded mode; `Fill` is prettier's;
  line suffixes are flushed before the next line break (and at the end); `HardLine` and
  `BreakParent` break every enclosing group, a line suffix does not.
- **Whitespace.** Trailing blanks are trimmed at each printer line break and at the end; a text
  is never trimmed inside (a multi-line block comment or string keeps its bytes). Line breaks
  the printer makes are the file's dominant EOL (`dominant_eol`: CRLF only if CRLF outnumbers
  lone LF); a line break inside a text stays as written (changing it would change a literal).
- **Token emission.** Between two texts printed with nothing between them, `needs_space`
  inserts a space where joining would lex differently. The table `NEEDS_SPACE` (11 rows) came
  from lexing every pair of 46 edge tokens joined and apart in PostgreSQL, MySQL, MariaDB,
  SQLite and Generic: names/numbers merging, a name before a quote (`e 'x'`, `b '01'`), two
  quoted tokens (`'a''b'`), two operator characters (`- -`, `/ *`, `< =`, `: :`), a sigil before
  a name (`@ a`, `: b`, `? 1`; PostgreSQL's `::` before a type is exempt), a dot after a number or
  variable (`1 .5`, `@a .b`), a digit after a dot, a name after a number's dot (SQLite), two
  dots (`..`), an SQLite variable before `(`, and `& '…'` (`U&'…'`). `needs_newline` forces a
  line break after a line comment and between two PostgreSQL string literals (MySQL gets a
  space). Each row is proven necessary and sufficient by `check`
  (`needs_space_keeps_every_hazard_token_equivalent`); the review probe was run: removing any
  one of the 11 rows fails that test. Spacing is decided at print time, not by the builders,
  so no builder can forget it.
- **Alignment (measuring half; Task 30's `align` decides what to align).** Cells are measured
  flat in display width (`unicode-width`: East Asian wide 2, combining 0; Turkish letters 1). Per
  group, a row is left out when a cell cannot print flat or is wider than `max_align_width` (40):
  **deviation**, alg/13 says "per-column max width capped"; leaving the long row unaligned keeps
  the other rows tight instead of padding them to 40. Fewer than two rows left: nothing is
  aligned. A row's last cell is not padded; aligned cells print flat. "Rows that don't fit" (the
  width) is not checked here: Task 30's pre-pass knows the layout.

### Minimal edits (`edits.rs`)

`minimal_edits(original, formatted, ctx)`: code tokens aligned one to one; a code token whose
text differs (keyword case) is one edit; a stretch of trivia that differs is diffed run by run
when both hold the same comments in the same order (each blank run trimmed to its differing
middle), else replaced whole (a moved comment). `verified_edits` = `check` + `minimal_edits`.

### The keyword-case normaliser (SQL-FMT-03; `token_case.rs`)

- Candidates are words `sql_parser::is_reserved_word` accepts (the parser's own reading: PG and
  MySQL `KwCategory::Reserved`, MariaDB's version-aware list, SQLite's words without an
  identifier fallback). **T10's reading of FMT-08/-10 ("category Reserved" =
  `KwCategory::Reserved` only: `left`, `join`, `is`, `by`, `key`, `values`, `int` stay as typed) is
  confirmed** for PostgreSQL, refined per dialect for MariaDB and SQLite. FMT-08 and FMT-10 are
  flipped to `active` and pass byte for byte.
- Exclusions: after `AS`; next to `.` (either side, the next/previous non-trivia token);
  directly before `(` (the adjacent token, a call: `left(`, `replace(`) in MySQL, MariaDB,
  SQLite and Generic, which have built-in functions named by reserved words; PostgreSQL has none
  (`UNIQUE(name)` is recased, as FMT-08 expects). A space before `(` is not a call (no
  `IGNORE_SPACE` reading, N3), so `IN (1)` is recased.
- ASCII casing only (`to_ascii_uppercase`/`to_ascii_lowercase`); trailing blanks before a line
  break are deleted (at the end of the range only when a line break or the end of the text
  follows). `Preserve` only trims.
- Fail closed: no lexer profile (ClickHouse, SQL Server, Oracle: alg/13 asks ClickHouse for
  whitespace-only cleanup, which needs a lexer; none exists), a lexer error, a misaligned range,
  or a result that does not pass `check(…, KeywordCaseOnly)` (PostgreSQL's fingerprint included)
  → no edit at all. The normaliser therefore blocks on the oracle for PostgreSQL: run it on the
  parse pool, never the UI thread.

### Forced edits outside the Files line

- `sql-parser/src/lib.rs` + `grammar/core/mod.rs`: `pub fn is_reserved_word(ctx, word)`, the body
  of `core::nth_reserved` moved into `reserved_word` (one reading for the grammar, the
  normaliser and `verify`; MariaDB's and SQLite's lists are crate-private).
- `sql-oracle-pg/src/split.rs` (`guarded_at`, `THREAD_FAILED` crate-visible), `tree.rs`
  (`fingerprint_at`, `is_unavailable`; `fingerprint` = `fingerprint_at(…, Classify)`),
  `lib.rs` (re-exports: `on_parser_stack_at`, `fingerprint_at`, `is_unavailable`,
  `over_a_limit`), `tests/seams_m5.rs` (a doc line).
- `sql-fmt/src/lib.rs` (`doc`, `print`, `edits` public; re-exports), `tests/seams.rs` (the two
  stub tests of `check` and `normalize_keywords` removed: Task 29 replaced those stubs; the
  `format_range` stub test stays).
- `sql-testkit/corpus/datagrip/fmt.toml`: FMT-08 and FMT-10 `pending` → `active` (named).

### Carries

- **Task 30:** gate `format_range` on Strict (`validate_strict` Ok, no `ERROR`/`UNKNOWN_STMT`),
  build per statement, print, `idempotent`, then `verified_edits` per statement; any `Err` →
  verbatim with `err.skip_reason()`. Keyword re-casing in MySQL/MariaDB is limited by `check`
  to reserved words not next to `.`: a parser-classified non-reserved keyword (`SHOW STATUS`)
  must stay as typed, or `check` must gain a declared-keyword allowance (a parser-backed list of
  positions), never a looser token rule. Rows that do not fit the width are Task 30's alignment
  rule.
- **Task 31:** verify fixes with `check_at(…, OraclePriority::FixVerify)` (`Declared` token
  changes are still to be added there).
- **Task 46:** `PgSplitOracle` submits through `submit_coalesced` (statement key, document
  version).
- **Task 40:** `editor.keyword_case` calls `normalize_keywords` on the parse pool.

## m5-t29-fr1 — review fix round 1 (supersedes the m5-t29 points named below)

Hostile review of `d0fb93b9`: the `needs_space` ablation, the fail-closed paths, PG/MySQL lexer
fidelity, call spacing and the queue held; four Important findings, two controller rulings,
minors. The reviewer's probes are adopted as `sql-fmt/tests/hostile_t29.rs` (they print a
verdict table).

- **I1 — the normaliser reads its range in context** (supersedes "The keyword-case normaliser"
  bullets on lexing). `normalize_keywords` lexes the **whole text** (psql commands, `DELIMITER`
  lines included) and touches only tokens lying wholly inside the range: a range inside a
  string, a dollar body, a comment or a word changes nothing there, and blanks inside a
  multi-line string are never "trailing". Each edit is verified with its **enclosing
  statement** (the editor split, terminator included), before and after; an edit outside every
  statement (a trailing blank on a comment line) with its line. A unit that does not verify
  keeps none of its edits; other units keep theirs.
- **I2 — SQLite keeps written case** in result-column names (`SELECT 1 AS Key`) and the stored
  schema (`CREATE TABLE t (Action INT)`), so `check` gives SQLite the reserved-only case rule
  (supersedes "PostgreSQL, PG-wire, SQLite: always" in step 2; PostgreSQL and PG-wire alone fold
  unquoted names).
- **I3 — reserved across every server line** (`token_case::reserved_for_case`, used by `check`
  and the normaliser; supersedes "`sql_parser::is_reserved_word`" as the case rule). MySQL: at a
  known version from 8.0.31 on, the parser's reading; below that (5.7, early 8.0) or unknown,
  reserved in the 8.0 table and the newest table and not one of MySQL 8.0's 25 new reserved words
  (the 8.0 manual's list: `RANK`, `SYSTEM`, `GROUPS`, `LATERAL`, `WINDOW`, `OF`, `CUBE`,
  `FUNCTION`, `INTERSECT`, …; 8.4-only words such as `QUALIFY` drop out through the 8.0 table).
  MariaDB: a known version reads the parser's version-gated list; unknown requires reserved both
  in the newest line and below every gate (`OFFSET` from 10.6 does not count). Generic: reserved
  in PostgreSQL, MySQL, MariaDB and SQLite, each read as unknown (`action`, `key`, `user`,
  `status`, `data`, `rank` stay as typed).
- **I4 — R-M5-69 (controller).** (a) The fingerprint reads each text **as Run sends it**:
  `sql_split::scan_params` with the default settings rewrites `:name` and psql `:'name'` to
  `$n` exactly as Run does (a text whose placeholders do not all bind is never sent and is
  fingerprinted as written). (b) Step 6 and the printer's `needs_newline` treat bit strings, hex
  strings and psql's quoted `:'var'` as string-like (PostgreSQL continues them across a line
  break; the printer lexes with the dialect's client too). (c) Both texts rejected with the same
  message passes **only** when `formatted` is `original` up to ASCII case and blanks before
  line breaks (what the normaliser makes); any other change libpg_query cannot see is
  `FingerprintChanged` (supersedes step 5's "both rejected … passes"). Guard refusals (a NUL
  byte, over a limit, the thread unavailable: `sql_oracle_pg::refused_by_guard`) are
  `OracleUnavailable`. Consequence: step 6 is now a backstop that no PostgreSQL text reaches
  through `check` alone (a continuation change either changes the fingerprint or is refused),
  kept for future callers of the lexical steps.
- **R-M5-70 (controller), accepted exception, no fix.** MySQL and SQLite name an unaliased
  select expression after its text (`SELECT a+1` gives a column named `a+1`; `SELECT a + 1`
  gives `a + 1`), so formatting can change result-column names, which a client reading columns
  by name would see. No check can prevent it short of refusing every layout change inside a
  select list. Carry: Task 30's and Task 42's user-facing formatter documentation say so.
- **Minors.**
  - MySQL/MariaDB/Generic **dot spacing**: a `.` (or a token starting or ending with one, such as
    the number `.1e1` in `t.1e1`) keeps whether it is glued to its neighbours
    (`DotSpacingChanged { at }`): `t.select` → `t. select` and `t.1e1` → `t .1e1` are refused.
  - `minimal_edits` is crate-private; callers use `verified_edits`.
  - `fits` is bounded in steps too (`16 × (width + 1) + 256` nodes), so zero-width nodes (empty
    texts, flat soft lines, wrappers) cannot make it quadratic; running out answers "does not
    fit" (a line break, safe). Test: 20,000 groups of an empty text and a soft line.
  - Comment comparison trims ASCII spaces and tabs (and a line comment's `\r`) only; a trailing
    no-break space is comment text.
  - **Diagnostics starvation.** Under sustained classify, fix-verify or format load the
    diagnostics lane waits indefinitely (strict priority, no aging). Accepted for now: classify
    jobs come from Run and are bursty, and diagnostics are coalesced and dropped when stale, so
    a starved diagnostics job is later superseded rather than piled up. If Task 43's measures
    show diagnostics stalling while the user only types (format-on-type, many fix verifies),
    add aging (a diagnostics job older than a bound runs before format jobs, never before
    classify).
- **Slot incident.** After merging m5, the first builds of this round ran in `ext-2` without a
  claim (the previous round's slot, released in its report) while `m5-t18-fr1` held it. Stopped
  on discovery; the round continued in `ext-5`. `m5-t18-fr1` may see stale artefacts of this
  worktree's path in `ext-2` (clean its members once if a build misbehaves).

## m5-t16 — MySQL/MariaDB DDL, utility and compound statements

(Task 16: `sql-parser/grammar/mysql_stmt.ungram`, `src/grammar/mysql/{ddl,utility,compound,head,
readers}.rs` and every remaining MySQL/MariaDB dispatch row; tests `sql-parser/tests/{mysql_ddl,
mysql_utility,mysql_compound,mysql_head}.rs` with `tests/support/mysql_stmt.rs`, goldens
`tests/golden/mysql/{ddl,utility,compound}/*.txt` (82), probes `tests/golden/mysql/stmt_probes.txt`
(400 rows: 274 `ok`, 102 `err`, 24 `gap`; most on both dialects); `hacivat-exec/tests/
mysql_secret_positions_t16.rs`; `fuzz/dictionaries/parse_mysql.dict` (206 tokens added).
SQL-PARSE-02 MySQL, P-3's MySQL rows.)

### Sources and what is Inferred

Grammar facts come from the MySQL 8.0/8.4 Reference Manual and the MariaDB Knowledge Base
(vendor documentation, data; alg/11 :193). **No MySQL or MariaDB parser ran locally** (Docker is
off limits): every verdict is Inferred until Task 20's server differential, which reads the
goldens and `stmt_probes.txt` first.

### Scope and shapes

- **CREATE** (one rule for every `CREATE` row; the prefix `OR REPLACE`, `ALGORITHM = …`,
  `DEFINER = account`, `SQL SECURITY …`, `TEMPORARY`, then the object):
  - `TABLE [IF NOT EXISTS] name` then `LIKE t`, `(LIKE t)`, or `[(elements)] [table options]
    [PARTITION BY …] [[IGNORE | REPLACE] [AS] query]` (`CREATE_TABLE_AS` with the query: kind
    `CreateTableAs`, Strict reads it from the tree). Elements: column definitions and table
    constraints in any order. **Columns read their own data-type rule** (`ddl::data_type`; Task
    15's carry: `cast_type` is CAST/CONVERT only): every type of the manual's "Data Types"
    chapter (MariaDB also `INET4`, `INET6`, `UUID`, `VECTOR`), `DOUBLE PRECISION`, `[NATIONAL]
    CHAR VARYING`, `LONG VARCHAR|VARBINARY`; integer modifiers `(M)`, decimals `(M, D)`, `ENUM`/
    `SET` strings; the VARCHAR family needs its length; `UNSIGNED`/`ZEROFILL` on numbers only,
    `CHARACTER SET` on character types only; an unknown name is `UnsupportedFeature`. Column
    attributes in any order: `[NOT] NULL`, `DEFAULT`, `AUTO_INCREMENT`, `UNIQUE [KEY]`, `PRIMARY
    KEY`, `COMMENT`, `COLLATE`, `[GENERATED ALWAYS] AS (e) [VIRTUAL|STORED]` (MariaDB
    `PERSISTENT`), `ON UPDATE CURRENT_TIMESTAMP[(n)]`, `[CONSTRAINT [n]] CHECK (e) [[NOT]
    ENFORCED]` (MySQL), `REFERENCES …`, `VISIBLE|INVISIBLE`. **`DEFAULT`** on MySQL is one
    primary (a literal, a signed number, `NULL`, `TRUE`/`FALSE`, an introducer string,
    `CURRENT_TIMESTAMP[(n)]`/`NOW()`/`LOCALTIME[STAMP]`, or `(expr)`), on MariaDB an expression at
    `bit_expr` level, so `DEFAULT 0 NOT NULL` keeps its `NOT NULL` attribute
    (`column_defaults_keep_their_attributes`). Table constraints: `[CONSTRAINT [n]] PRIMARY KEY
    | UNIQUE [INDEX|KEY] [n] | FOREIGN KEY [n] (…) REFERENCES … | CHECK (…)`, `INDEX|KEY [n]`,
    `FULLTEXT|SPATIAL INDEX|KEY [n]`, key parts `col [(len)] [ASC|DESC]` or `(expr)`, index
    options (`USING BTREE|HASH`, `KEY_BLOCK_SIZE`, `WITH PARSER`, `COMMENT`, `[IN]VISIBLE`).
    Table options `name [=] value` from a fixed list (`ENGINE`, `AUTO_INCREMENT`, `COMMENT`,
    `ROW_FORMAT`, `STATS_*`, …; the value one literal, word or `DEFAULT`, never an expression),
    `[DEFAULT] CHARACTER SET|CHARSET|COLLATE [=] x`, commas optional.
  - **`PARTITION BY …` is one opaque clause** (the plan's scope): `PARTITION_OPTIONS {
    'PARTITION' 'BY' token* }`, words remapped to `IDENT`, parentheses balanced by a counter, no
    node inside; it ends at the statement's end or, at its outer level, at a query (`AS`,
    `SELECT`, `IGNORE`, `REPLACE`, `(` before a query). `SELECT`/`WITH` inside it is
    `UnsupportedFeature` (a query hidden from the tree; the server takes none in a partitioning
    expression); a token it does not list (an executable comment, `{`) ends it, and Strict
    rejects what is left.
  - `VIEW [IF NOT EXISTS (MariaDB)] name [(cols)] AS query [WITH [CASCADED|LOCAL] CHECK
    OPTION]` (`ALGORITHM`/`SQL SECURITY` only before `VIEW`); `[UNIQUE|FULLTEXT|SPATIAL] INDEX
    [IF NOT EXISTS] name [USING t] ON t (key parts) [options] [ALGORITHM [=] x] [LOCK [=] x]`;
    `DATABASE|SCHEMA [IF NOT EXISTS] name [options]`; MariaDB `[TEMPORARY] SEQUENCE`.
  - `PROCEDURE name ([IN|OUT|INOUT] p type, …) characteristic… body`, `[AGGREGATE (MariaDB)]
    FUNCTION name (p type, …) RETURNS type characteristic… body` (a loadable function, `RETURNS
    … SONAME 'lib'` without a parameter list, loads a library: `UnsupportedFeature`),
    characteristics `COMMENT`, `LANGUAGE SQL`, `[NOT] DETERMINISTIC`, `CONTAINS SQL | NO SQL |
    READS SQL DATA | MODIFIES SQL DATA`, `SQL SECURITY`; the body `ROUTINE_BODY { Stmt }`.
  - `TRIGGER name BEFORE|AFTER INSERT|UPDATE|DELETE ON t FOR EACH ROW [FOLLOWS|PRECEDES t]
    body` (`TRIGGER_ACTION { Stmt }`; a missing name or table keeps its empty `QUALIFIED_NAME`,
    the T3 carry).
  - `EVENT [IF NOT EXISTS] name ON SCHEDULE AT e | EVERY n unit [STARTS e] [ENDS e] [ON
    COMPLETION [NOT] PRESERVE] [ENABLE | DISABLE [ON SLAVE|REPLICA]] [COMMENT 's'] DO body`.
  - `USER [IF NOT EXISTS] account [auth], … [options]` and `ROLE [IF NOT EXISTS] role, … [WITH
    ADMIN account (MariaDB)]`; MySQL has `OR REPLACE` for views only.
- **Compound statements** (`compound.rs`): `[label:] BEGIN [NOT ATOMIC] [stmt; …] END [label]`,
  `IF … THEN … [ELSEIF …] [ELSE …] END IF`, `CASE [v] WHEN … THEN … [ELSE …] END CASE`,
  `[label:] LOOP|WHILE … DO|REPEAT … UNTIL …`, `LEAVE`, `ITERATE`, `RETURN` (a function's only),
  `DECLARE` variables/conditions/cursors/handlers (in that order, only at a block's start),
  `OPEN`, `FETCH [[NEXT] FROM] c INTO v, …`, `CLOSE`, `SIGNAL`/`RESIGNAL [… SET item = v, …]`,
  `GET [CURRENT|STACKED] DIAGNOSTICS`. **Every inner statement is a child statement node** with
  its `;` after it in the enclosing block (the classifier sees what a body does, Task 26): an
  ordinary statement is read by its own dispatch row's rule (as Task 13's CTE bodies), a
  handler's action is a statement node inside `DECLARE_HANDLER_STMT`. Lists of IF/CASE/LOOP
  bodies need one statement; `BEGIN … END` may be empty; an end label must repeat its label.
  Refused as the server's parser refuses them: a nested `CREATE PROCEDURE|FUNCTION|TRIGGER|EVENT`,
  `USE`, `LOCK|UNLOCK TABLES`, `LOAD DATA` in any body; transaction control, statements that
  commit implicitly (DDL, `GRANT`, `RENAME`, …) and dynamic SQL in a function or a trigger;
  `UNDO` handlers; `NOT ATOMIC` anywhere but MariaDB's top-level block. **`SELECT … INTO
  local_var`** (Task 15's carry): inside a stored program's body `INTO_VARS` takes names
  (`('var' | NameRef) …`; parser state `Parser::stored_program`, named exception in
  `parser.rs`); outside one a name is still an error. MariaDB's `FOR` loops are not read.
- **Utility** (`utility.rs`): `SET` (user and system variables at every scope, `PERSIST`/
  `PERSIST_ONLY` MySQL only, `NAMES … [COLLATE …]`, `CHARACTER SET`, `[GLOBAL|SESSION]
  TRANSACTION …`, `ON` as a value, `SET PASSWORD [FOR a] = 'pw' | PASSWORD('pw') | TO RANDOM
  [REPLACE 'old'] [RETAIN CURRENT PASSWORD]` alone); `SHOW` (below); `USE`; `START TRANSACTION
  [WITH CONSISTENT SNAPSHOT | READ ONLY|WRITE, …]`, `BEGIN [WORK]`, `COMMIT|ROLLBACK [WORK] [AND
  [NO] CHAIN] [[NO] RELEASE]`, `ROLLBACK [WORK] TO [SAVEPOINT] s`, `SAVEPOINT`, `RELEASE
  SAVEPOINT`; `XA START|BEGIN|END|PREPARE|COMMIT|ROLLBACK|RECOVER …`; `EXPLAIN|DESCRIBE|DESC
  [ANALYZE] [FORMAT = TRADITIONAL|JSON|TREE] stmt` (the statement a child node: `SELECT`,
  `TABLE`, `VALUES`, `INSERT`, `REPLACE`, `UPDATE`, `DELETE`, `WITH`, `(`; kind `Explain`) or
  `table [column | 'pattern']` (`Describe`); `LOCK TABLES t [[AS] a] READ [LOCAL] |
  [LOW_PRIORITY] WRITE, …`, MySQL `LOCK INSTANCE FOR BACKUP`, `UNLOCK TABLES` (MySQL `UNLOCK
  INSTANCE`); `HANDLER t OPEN [[AS] a] | READ … [WHERE] [LIMIT] | CLOSE`; `LOAD DATA
  [LOW_PRIORITY|CONCURRENT] [LOCAL] INFILE 'f' [REPLACE|IGNORE] INTO TABLE t … [IGNORE n
  LINES|ROWS] [(col | @v, …)] [SET …]` (it reads a file: `LOCAL` and the name stay in the node);
  `PREPARE s FROM 'text' | @v` (the text is dynamic SQL: no node holds it), `EXECUTE s [USING @a,
  …]`, `DEALLOCATE|DROP PREPARE s`; `CALL p[(args)]`; `DO e, …`; `ANALYZE [NO_WRITE_TO_BINLOG |
  LOCAL] TABLE t, …`; `GRANT privileges ON [TABLE|FUNCTION|PROCEDURE] level TO account, … [WITH
  GRANT OPTION]` (`Grant`), `GRANT role, … TO account, … [WITH ADMIN OPTION]` (`GrantRole`; the
  `GRANT` row's kinds gained it, named line), privilege levels `*`, `*.*`, `db.*` (`PRIV_LEVEL`)
  or `[db.]name`, MariaDB's `TO a IDENTIFIED BY …` (an error on MySQL 8); `REVOKE …` likewise
  (`Revoke`).
- **ALTER/DROP/TRUNCATE/RENAME** (`ddl.rs`): `ALTER TABLE [IF EXISTS (MariaDB)] t action, …`
  with `ADD [COLUMN] [IF NOT EXISTS] def [FIRST|AFTER c]`, `ADD constraint`, `DROP [COLUMN] c`,
  `DROP INDEX|KEY|PRIMARY KEY|FOREIGN KEY|CHECK|CONSTRAINT …`, `ALTER [COLUMN] c SET DEFAULT … |
  DROP DEFAULT`, `MODIFY`, `CHANGE`, `RENAME COLUMN a TO b`, `RENAME [TO|AS] t`, table options,
  `ALGORITHM [=] x`, `LOCK [=] x`; **every other subcommand** (partition operations — `TRUNCATE
  PARTITION` deletes rows, `EXCHANGE PARTITION` moves them —, `ORDER BY`, `CONVERT TO`, `FORCE`,
  `ADD COLUMN (…)`, `RENAME INDEX`, `ALTER INDEX|CHECK`, …) is an `UNKNOWN_ALTER_ACTION` with
  `UnsupportedFeature`. The `ALTER` row (`AlterOther`, `ALTER_STMT`): `ALTER DATABASE|SCHEMA`,
  `ALTER USER [IF EXISTS] account [auth] … [options]`, `ALTER [ALGORITHM…] [DEFINER…] [SQL
  SECURITY…] VIEW … AS query`, `ALTER PROCEDURE|FUNCTION … characteristic…`, `ALTER [DEFINER…]
  EVENT … [DO body]`; others fail closed. MariaDB `ALTER SEQUENCE`. `DROP [TEMPORARY] TABLE|VIEW
  … , …`, `DROP DATABASE|SCHEMA`, `DROP INDEX i ON t`, `DROP PROCEDURE|FUNCTION|TRIGGER|EVENT`,
  `DROP USER|ROLE account, …`, MariaDB `DROP SEQUENCE` (`OBJECT_KIND`'s words are `IDENT`s);
  `DROP PREPARE` is `Deallocate` (the `DROP` row's kinds gained it, named line). `TRUNCATE
  [TABLE] t`. `RENAME TABLE a TO b, …`, `RENAME USER a TO b, …` (`RENAME_PAIR`).
- **Admin heads** `KILL`, `FLUSH`, `RESET`, `PURGE`, `INSTALL`, `UNINSTALL`: read for their kind
  only (the plan's scope; `admin_heads_are_kind_only_and_strict_accepts_them`): `ADMIN_STMT {
  head token+ }`, the arguments one run of words (`IDENT`), strings, numbers, operators,
  variables, commas, dots and parentheses; anything else ends it (an executable comment, `?`, a
  `;` — a second statement stays a statement); `SELECT` in it is `UnsupportedFeature` (a hidden
  query). Strict accepts them as `Admin`.
- **`SHOW`**: every form one `SHOW_STMT` whose leading words (`IDENT`s) name its form, then its
  object (a name or an account), `FROM|IN` parts (`SHOW_FROM`), a `LIKE 'p'` or `WHERE` filter, a
  `LIMIT`; 34 forms in a table (`utility::SHOW_FORMS`); a form not listed fails closed.
  **`sql_parser::mysql_readers::show_kind(&node) -> Option<ShowKind>`** (new public module,
  named line in `lib.rs`) answers the form (`Tables`, `Columns`, `Create`, `Variables`,
  `Processlist`, `Grants`, …; `show_forms_have_kinds`).
- **MariaDB `sql_mode=ORACLE`** (Task 15's carry): every Task 16 row answers `UNKNOWN_STMT` with
  `UnsupportedFeature` (`oracle_mode_unsupported`; `oracle_mode_covers_every_t16_row`).
- **Kinds**: `BEGIN NOT ATOMIC` (MariaDB; an error on MySQL) is `Compound` — the plan's
  "`ProceduralCode`" kind does not exist; `StmtKind::Compound` is documented as that
  (deviation in name only). The `CREATE TEMPORARY` row's kinds gained `CreateSequence`.

### Secret literal positions (redaction)

Every password, authentication string and hash of `CREATE USER`, `ALTER USER`, `SET PASSWORD`
and MariaDB's `GRANT … IDENTIFIED BY` is the string of a **`SECRET_VALUE`** node (`'pw'`,
`PASSWORD('pw')`, `OLD_PASSWORD('pw')`): after `IDENTIFIED BY`, `BY PASSWORD`, `AS`, `USING`
and `REPLACE`. A secret must be a plain string: `IDENTIFIED BY @v`, an introducer string or two
adjacent strings are errors. **`sql_parser::mysql_readers::secret_literals(&node)`** lists their
ranges. The history redaction (the dialect-free text scan, M3/M5, `hacivat-exec`) stays the
authority; `hacivat-exec/tests/mysql_secret_positions_t16.rs` (named exception: a new test file
in a core crate that already has `sql-parser` as a dev-dependency) pins that `secret_spans`
masks every position `secret_literals` names (12 statement forms, both dialects). Table options
that carry credentials (`CONNECTION = 'mysql://u:p@h/…'`, the `PASSWORD` table option) are not
read (fail closed), so no secret sits in a node that is not a `SECRET_VALUE`.

### `DELIMITER` and the splitter

`sql-split` already tracks MySQL stored-program blocks without a client `DELIMITER` and strips
the delimiter under one, so `parse_statement` receives `CREATE PROCEDURE … BEGIN …; …; END` as
one text and this grammar owns the inner `;`s (`procedure_body_under_delimiter_parses_inline`
splits the same script with and without `DELIMITER //` and parses the unit). A `DELIMITER`
word that reaches the parser is an unknown head or an unknown body statement; a delimiter left
after `END`, a second statement after the body, and two statements in one delimiter unit all
fail Strict (`delimiter_text_never_passes_strict`).

### Shared-rule changes (controller-serialised named exceptions)

`core.ungram` (regenerated with `cargo xtask gen-syntax`; each marked `## m5-t16`):
- `Stmt` gains the ten statements Task 1a declared ahead for MySQL (`CreateEventStmt`,
  `CreateUserStmt`, `CreateRoleStmt`, `UseStmt`, `XaStmt`, `LoadDataStmt`, `UnlockStmt`,
  `HandlerStmt`, `AdminStmt`, `CompoundStmt`) and the stored-program statements (`IfStmt`,
  `CaseStmt`, `LoopStmt`, `WhileStmt`, `RepeatStmt`, `LeaveStmt`, `IterateStmt`, `ReturnStmt`,
  `DeclareStmt`, `DeclareHandlerStmt`, `OpenStmt`, `FetchCursorStmt`, `CloseCursorStmt`,
  `SignalStmt`, `GetDiagnosticsStmt`): so `RoutineBody`, `TriggerAction`, an event's `DO` and
  every block take them as statements, and an exhaustive `match` on `Stmt` sees them;
- `IntoVars = ('var' | NameRef) …` (local variables);
- `TableOption` gains `'DEFAULT'? ('CHARACTER' 'SET' | 'CHARSET' | 'COLLATE') 'op'? Name` and
  `PartitionOptions`;
- `TablePrimaryKey`, `TableUnique`, `TableIndex` gain `IndexOption*`; `IndexOption` gains
  `'USING' Name`, `'KEY_BLOCK_SIZE' 'op'? 'number'`, `'WITH' 'PARSER' Name`;
- `CreateSchemaStmt` gains `OrReplace?` and `TableOption*`;
- `DefinerClause = 'DEFINER' 'op' UserName` (was `'op' 'op'*`, which could not hold an
  account);
- `RoutineOption` gains `'NOT'? 'DETERMINISTIC'`, `('CONTAINS' | 'NO') 'SQL'`, `('READS' |
  'MODIFIES') 'SQL' 'DATA'`;
- `DropTarget` gains `UserName`; `Grantee` gains `UserSpec`; `GrantStmt`/`RevokeStmt` take
  `(QualifiedName | PrivLevel)`;
- `SetAssignment`: `('GLOBAL' | 'SESSION')? 'TRANSACTION' …` and `SetPassword`;
- `ShowStmt` gains the MySQL reading; `ExplainStmt` takes `QualifiedName (NameRef | 'string')?`;
- `RollbackStmt` gains `('NO'? 'RELEASE')?`.

Task 14b's and Task 17's fragments (shared rules once merged; same marks): `pg_stmt.ungram`'s
`CallStmt` (`| 'CALL' QualifiedName`), `DoStmt` (`| 'DO' Expr (',' Expr)*`), `LockStmt` (`|
'LOCK' ('TABLES' | 'TABLE') LockTablesItem …`, `| 'LOCK' 'INSTANCE' 'FOR' 'BACKUP'`),
`PrepareStmt` (`| 'PREPARE' Name 'FROM' ('string' | 'var')`), `ExecuteStmt` (`| … 'USING'
'var' …`), `DeallocateStmt` (`('DEALLOCATE' | 'DROP')`), `RenameStmt` (`| 'RENAME' ('TABLE' |
'TABLES' | 'USER') RenamePair …`), `CreateSequenceStmt` (`OrReplace?`), `SequenceOption`
(MariaDB's `= n` forms and `NO…` words), `AlterStmt` (the MySQL forms above);
`sqlite_stmt.ungram`'s `AnalyzeStmt` (`| 'ANALYZE' ('NO_WRITE_TO_BINLOG' | 'LOCAL')? ('TABLE' |
'TABLES') QualifiedName …`). The fragment rules core names joined both
`FRAGMENT_RULES_NAMED_BY_CORE` lists (`xtask/src/gen_syntax.rs`, `sql-parser/tests/seams.rs`,
which also reads `mysql_stmt.ungram`).

### Named exceptions (files outside Task 16's list)

`src/parser.rs` (`Parser::{stored_program, set_stored_program}`, `StoredProgram`);
`src/grammar/mysql/select.rs` (`into_clause` reads local variables in a body;
`export_options`, `table_alias` `pub(crate)`), `src/grammar/mysql/dml.rs` (`set_items`
`pub(crate)`), `src/grammar/mysql/mod.rs` (the T16 rows' `parse`, the `GRANT`/`DROP`/`CREATE
TEMPORARY` kinds, the module lines), `src/head.rs` (dispatch to `grammar::mysql::head`),
`src/lib.rs` (`pub use … mysql_readers`); tests `src/grammar/mod.rs` (the row test: every other
MySQL row is no longer a stub; three kind examples), `tests/seams.rs` (`statement_head` answers
for MySQL; a dialect without a grammar is still `None`); `hacivat-exec/tests/
mysql_secret_positions_t16.rs`; `fuzz/dictionaries/parse_mysql.dict`. **Deviations:** the tests
are four files (`mysql_ddl`, `mysql_utility`, `mysql_compound`, `mysql_head`; the plan named
`mysql_stmt`/`mysql_head`); the probes are a new file (`stmt_probes.txt`) beside Task 15's.

### Stack (R-M5-25, R-M5-64, R-M5-65)

Every block level (`BEGIN`, `IF`, `CASE`, `LOOP`/`WHILE`/`REPEAT`, a handler's action, a
table's element list, type modifiers, key parts) goes through `Parser::nest`; the queries inside
use Task 15's `nest_query` (2 units). `mysql_compound.rs` `mysql_stmt_shapes_fit_half_the_
parser_stack` (pool job, exactly `max_depth` 768 units, at most half the parser stack, at least
512 KiB under the 7 MiB guard, two units more `TooDeep` from the depth guard) and
`deep_mysql_stmt_shapes_are_too_deep_not_a_crash` (10,000 units). Measured (macOS arm64; bytes a
unit, bytes at max depth):

| shape | units | debug | debug at 768 | release | release at 768 |
|---|---|---|---|---|---|
| nested `BEGIN` blocks | 1 | 640 | 496,128 | 528 | 407,345 |
| nested `IF` | 1 | 544 | 422,400 | 400 | 309,041 |
| labelled `WHILE` + `REPEAT` | 2 | 1,248 | 483,840 | 928 | 358,193 |
| `BEGIN` + handler + `CASE` | 3 | 1,664 | 430,592 | 1,184 | 304,945 |
| heavy ladder in a trigger body | 3 | 10,448 | 2,679,296 | 4,512 | 1,156,801 |
| heavy ladder in a view | 3 | 10,448 | 2,679,120 | 4,512 | 1,156,849 |
| heavy ladder in a `CHECK` | 3 | 10,402 | 2,668,832 | 4,492 | 1,152,481 |
| heavy ladder in `EXPLAIN` | 3 | 10,448 | 2,679,280 | 4,512 | 1,156,801 |
| 384 `IF` levels, then the ladder | — | — | 1,550,240 | — | 732,465 |

A block level costs far less than a query level, so blocks stay 1 unit. The shared expression
frames are untouched (no hook in `pratt`/`expr.rs`): Task 13's named-argument ladder stays the
binding shape (`stack_depth.rs` unchanged and green). A shape with several nodes a unit (the
handler/`CASE` one: four) reaches the tree cap (`MAX_TREE_DEPTH`) before `max_depth`: `TooDeep`
either way (Task 4b's note).

### Facts

`HV-FACT m5-t16 fuzzed_bodies=100000 strict_accepted=1345` (release; `fuzzed_bodies_keep_
strict_honest`, a fixed-seed grammar-aware fuzz of stored-program bodies, `T16_SEED`/`T16_ITERS`
override it; the default run is 3,000): whatever Strict accepts is one statement of its head's
kind, holds no executable comment, has every `;` in a block or ending the statement, and every
`INSERT`/`UPDATE`/`DELETE`/`DROP`/`CALL`/`COMMIT` word directly in a statement node of its own.

### For Task 20: constructs whose acceptance is Inferred

All goldens and `ok` probes; the calls most worth the server check: MySQL's `DEFAULT` forms
(one primary or `(expr)`); `CHECK … [NOT] ENFORCED` on MySQL only; `PERSISTENT` MariaDB only;
`CREATE VIEW|INDEX|PROCEDURE|TRIGGER IF NOT EXISTS` MariaDB only; `OR REPLACE` on MySQL views
only; MariaDB `CREATE AGGREGATE FUNCTION` (MySQL's is a loadable function: rejected); `IDENTIFIED
VIA` MariaDB only; `MAX_STATEMENT_TIME` MariaDB only; `GRANT … IDENTIFIED BY` MariaDB only;
`EXPLAIN ANALYZE` MySQL only (MariaDB's `ANALYZE stmt` not read); `LOCK|UNLOCK INSTANCE` MySQL
only; `SET PERSIST[_ONLY]` MySQL only; `ROLLBACK … RELEASE`; the `SHOW` forms table; `RELEASE`
needs `SAVEPOINT`; `DROP INDEX` without `ON` rejected; `TRUNCATE` of one table; the body
refusals (functions/triggers: transaction control, DDL, `GRANT`, `RENAME`, dynamic SQL; any
body: nested routine creation, `USE`, `LOCK|UNLOCK TABLES`, `LOAD DATA`); the `DECLARE` order;
non-empty IF/CASE/LOOP lists; empty statements in a block rejected; `XA RECOVER CONVERT XID`.

**Gaps (the server accepts, Strict rejects; fail closed):** the `gap` probes (24): a column's
lone `KEY`, `SERIAL DEFAULT VALUE`, the `BINARY`/`ASCII`/`UNICODE` attributes, `SRID`,
`COLUMN_FORMAT`, `STORAGE`, `ENGINE_ATTRIBUTE`; `DATA|INDEX DIRECTORY`, `CONNECTION`, `PASSWORD`,
`UNION`, `TABLESPACE`, `START TRANSACTION` table options; `FULLTEXT name (…)` without
`INDEX|KEY`; `PRIMARY KEY USING t (…)`; `COLLATE 'name'`; MariaDB `FOR` loops, top-level
compound statements other than `BEGIN NOT ATOMIC`, `ALTER ONLINE|IGNORE TABLE`, `VIA a OR b`,
`SET STATEMENT … FOR`, `EXECUTE IMMEDIATE`, `ANALYZE stmt`, `SHOW EXPLAIN`, `DELETE HISTORY`;
`GRANT PROXY`, `REQUIRE`/`WITH` resource limits/`AS` in `GRANT`, quoted role names in role
grants, `REVOKE IF EXISTS`; `SET ROLE`, `SET DEFAULT ROLE`, `SET RESOURCE GROUP`; `SHOW COUNT(*)
…`, `SHOW PROFILE …`, `SHOW … FOR CHANNEL`; `EXPLAIN FOR CONNECTION`, `EXPLAIN
EXTENDED|PARTITIONS`, `EXPLAIN … INTO @v`; `LOAD XML`, `LOAD INDEX`; `ANALYZE … HISTOGRAM`;
`ALTER USER USER()`; every `ALTER TABLE` subcommand listed above as unknown; `ALTER
TABLESPACE|SERVER|INSTANCE|…`, `CREATE TABLESPACE|SERVER|…`; `START SLAVE|REPLICA|…`.

**Known over-acceptance (no effect; the server's later checks reject):** `LEAVE`/`ITERATE` of a
label not in scope (no label scopes are tracked); `RETURN` only checks it is in a function;
statements that return a result set in a function or trigger; `DEFAULT (subquery)`; MariaDB's
`DEFAULT` expressions the server's checks refuse; a cursor `FETCH` with the wrong number of
variables; condition names not declared.

### Carries

- **Task 26:** `StmtKind` is not a safety summary here either. Read the tree: routine, trigger
  and event bodies (every inner statement is a node; a `CREATE PROCEDURE` is DDL whose body runs
  later; an event's body runs on a schedule; `CREATE TRIGGER` makes every later DML run its
  body); `SET PASSWORD` (`SET_PASSWORD`, kind `Set`) changes an account; `SET GLOBAL|PERSIST`
  changes the server; `LOAD DATA [LOCAL] INFILE` reads a file; `PREPARE … FROM 'text'|@v` and
  `EXECUTE` run dynamic SQL the tree cannot show (deny or ask); `EXPLAIN ANALYZE` runs its
  statement; `DO e` evaluates expressions (`DO SLEEP(1)`); `CALL` runs a routine; `HANDLER …
  READ` reads a table; `LOCK TABLES`, `FLUSH TABLES WITH READ LOCK`, `XA`, `KILL`, `RESET
  MASTER`, `PURGE BINARY LOGS`, `INSTALL PLUGIN … SONAME` (loads a library) are `Admin`/
  `Lock`/`Xa` kinds whose opaque arguments are not nodes; `ALTER TABLE … UNKNOWN_ALTER_ACTION`
  never passes Strict; `CREATE TABLE … SELECT` is `CreateTableAs` (reads and writes).
- **Task 20:** the Inferred list, the gaps and `stmt_probes.txt`; the label/`RETURN` scope
  checks above.
- **Task 21:** a stored program's local variables (`DECLARE`d names, parameters) are names in
  its body's expressions and `INTO` targets; `NEW`/`OLD` in a trigger body are pseudo-rows; a
  cursor's query is a `SELECT_STMT` of the `DECLARE_STMT`; `DESCRIBE t c` names a column.
- **Task 30 (formatter):** compound bodies hold `;` tokens of their block, not of the inner
  statement node; `PARTITION_OPTIONS`, `ADMIN_STMT` arguments and `SHOW` words are `IDENT` runs
  (verbatim).
- **M7 (P-3):** `statement_head` answers for MySQL/MariaDB (`mysql_head.rs`): views, functions
  (parameters without modes), procedures (`IN`/`OUT`/`INOUT`, `None` when unwritten), triggers
  with their table; an error inside the body does not hide the head, one before it (or junk
  after a view's query) does.

## m5-t16-fr1 — review fix round 1 (supersedes the m5-t16 points named below)

(The opus hostile review of `e980e504`: compound bodies, splitting and PostgreSQL/SQLite held;
2 Important, several Minor. The reviewer's tests are adopted unchanged:
`sql-parser/tests/zz_hostile_t16.rs`, `hacivat-exec/tests/zz_hostile_t16_redact.rs`.)

- **I1: no query hides in an opaque run.** Supersedes `m5-t16`'s partition-clause end rule:
  at the clause's outer level `VALUES` always ends `PARTITION BY …` (a definition's `VALUES LESS
  THAN` / `VALUES IN` stands only inside its parentheses), so `CREATE TABLE t (a INT) PARTITION
  BY HASH(a) VALUES ROW(LOAD_FILE('/etc/passwd'))` is a CTAS (`CreateTableAs`) whose query is a
  node, never `IDENT`s of the clause. Inside the clause `SELECT`, `WITH`, `TABLE` and `VALUES`
  (but `VALUES LESS|IN`) are `UnsupportedFeature`. In `ADMIN_STMT` arguments `SELECT` and
  `VALUES` anywhere, and `TABLE`/`WITH` right after `(`, are `UnsupportedFeature` (`KILL (TABLE
  u)`; `FLUSH TABLE t` and `FLUSH TABLES WITH READ LOCK` stay readable). Tests:
  `partition_clause_is_opaque_and_bounded`, probes.
- **I2: every password change marks its secret.** `SET PASSWORD := …` is read (`set_statement`,
  `set_password`); a `PASSWORD = | := | FOR` item later in a `SET` list is a password change
  (`SET_PASSWORD` with its `SECRET_VALUE`): read on MariaDB, an error on MySQL (the secret still
  marked); `SET [SESSION|GLOBAL|LOCAL] PASSWORD = …` and `SET @@[scope.]password = …` are errors
  whose value is a `SECRET_VALUE` (never a variable assignment). `mysql_secret_positions_t16.rs`
  gained the `:=` and list forms (16 now): the history scan masks each.
- **Minor:** functions and triggers refuse `FLUSH`, `RESET`, `ANALYZE TABLE`, `HANDLER` and `SET
  [@@]autocommit`; every stored program refuses `ALTER VIEW` and `ALTER EVENT … DO` ("Recursion
  of EVENT DDL statements is forbidden when body is present"); `EXPLAIN ANALYZE` takes
  `SELECT`/`TABLE` only (MySQL's multi-table UPDATE/DELETE forms are a gap: fail closed);
  MariaDB's `IDENTIFIED BY PASSWORD('x')` is an error (a hash follows `BY PASSWORD`; the secret
  stays marked); a routine's, trigger's or event's body (and `ALTER EVENT … DO`) is one
  `Parser::nest` level, so `CREATE PROCEDURE p() CREATE PROCEDURE …` and `ALTER EVENT e DO ALTER
  EVENT …` chains are bounded by the depth guard (`TooDeep`, Strict rejects).
- **Gaps added (fail closed):** MySQL's multi-factor authentication (`IDENTIFIED … AND
  IDENTIFIED …`, `INITIAL AUTHENTICATION IDENTIFIED …`, `ALTER USER … ADD|MODIFY|DROP 2FACTOR
  …`); `EXPLAIN ANALYZE` of UPDATE/DELETE.
- **Carry (Task 26):** `ADMIN_STMT` arguments are opaque and can hide function calls (`KILL
  f()`, `PURGE BINARY LOGS BEFORE f()`, `INSTALL COMPONENT … SET GLOBAL x = f()`): keep `Admin`
  deny/ask whatever its arguments.
- Probes: 37 new (`stmt_probes.txt`).

## m5-t18 — incremental reparse, the shared green cache, the worker on the parse pool

(SQL-PARSE-04 statement level; R-M5-5, R-M5-16, R-M5-25, R-M5-54; T1a carries N2, N8, N10.)

### `reparse_document` (`sql-parser/src/incremental.rs`)

- **Signature (deviation from the plan's `(&mut DocSyntax, &ResplitResult, &DialectCtx,
  &GreenCache)`):** `reparse_document(&mut DocSyntax, &DocSnapshot, &GreenCache, ParseScope,
  cancel: &dyn Fn() -> bool) -> ReparseStats`. The snapshot carries the context and the new
  editor-mode split; the resplit's `DocDelta` is not needed, because the pass matches the
  previous syntax by `StmtKey`. A key the delta reports `moved` (or unchanged) is found and keeps
  its tree and its errors; a `changed` key is not found. The key match also holds where there is
  no delta: the worker builds a fresh document under a new SQL context or after an edit it could
  not apply.
- **Order per statement:** kept tree (same key, same text length, same `DialectCtx`) → the green
  cache (`GreenKey` of the strict text, Tolerant, `Limits::EDITOR`; a hit compares the bytes, N2)
  → a statement-level parse, which is cached. An identical statement later in the same pass is a
  cache hit, so two positions share one green node. Undo is a cache hit.
- **A new `DialectCtx` drops every tree.** `StmtKey` holds the dialect and the lex modes but not
  the server version, and grammar gates read the version. `DocSyntax.ctx` records the context
  the trees were parsed under.
- **Error merge** is per statement. Trees and errors are relative to the statement's start
  (`StmtSyntax::document_errors` shifts them), so a moved statement keeps both unchanged, and a
  reparsed statement's errors are its new parse's.
- **Shapes.** `StmtSyntax { key, range, green, errors }`. `range` is the strict range (the text
  parsed). `green` is the parse's `SOURCE_FILE` root, which is lossless even if the parser reads
  the strict text as more than one statement; `StmtSyntax::statement()` takes its
  `first_child()`. `DocSyntax { ctx, items }` has no `PartialEq` any more (T1a derived it):
  comparing green trees recurses (R-M5-54).
- **`ParseScope`:** `All`, `Within(range)` (the statements touching the viewport), and `Nothing`
  (the items follow the split and keep their trees; a large document before the editor asked for
  a viewport). `cancel` is asked before each parse; once it answers true nothing more is parsed,
  and kept trees and cache hits still apply. `ReparseStats { kept, cache_hits, parsed, unparsed,
  cancelled }` is the tests' parse counter.
- **Large files (R-M5-16):** `viewport_only(bytes, statements, reduced_tier)` is true in the
  editor's reduced tier (`DocContext.tier != Full`; above 4 MiB, D-071 "tier 2"), above
  `LARGE_FILE_BYTES` (4 MiB), or above `LARGE_FILE_STATEMENTS` (50,000). Only the viewport is then
  ever parsed.

### The green cache (`sql-parser/src/green_cache.rs`)

Moved out of `incremental.rs` (the plan's Files line names both files) and re-exported there, so
`sql_parser::incremental::{GreenCache, GreenKey, CachedParse}` paths still hold. Added:
- **Probe keys skip the cache (N8).** `get` answers `None` and `insert` stores nothing for a
  `ParseMode::Probe` key.
- `insert` drops the evicted entry after the lock is released. Callers insert on the pool.
- `len` and `is_empty`.

One cache per `SqlLanguageService` (one per app), shared by every document's worker. Task 25's
salsa `parse` reads the same one.

### The worker (`hacivat-sql-editor/src/worker.rs`, named lines)

- **Order.** The worker publishes a version's `Analysis` (the band, Run, highlighting) and only
  then runs its parse passes, then publishes the version's `Syntax` on its own channel. A job for
  the version and context generation already analysed only parses. Such a job comes from a
  viewport change or a tier change; it counts no analysis and repaints nothing.
- **Passes.** First the viewport's statements, then all of them, unless `viewport_only`. Each
  pass is published, so trees arrive progressively. Before each pass, a newer job (an edit, a
  context change) stops the passes. Inside a pass, the pool job asks the jobs channel
  (`has_changed`) before each parse. A keystroke's analysis therefore waits at most one statement's
  parse behind the previous version's passes, plus one pool hop.
- **The pool.** `ParsePool::run` (hot path, N10; not `run_blocking`) sends the pass to the
  worker's own `ParsePool::new(1)` and blocks on the reply. The pool is started inside
  `worker::run`, off the UI thread. The plan's "submits and awaits" is a synchronous wait on the
  executor thread, not an async await. The M3 analysis already blocks that thread the same way,
  and a real async wait would make every `run_until_parked` test race a thread the test executor
  does not drive. **Every parse reachable from the worker is inside that job.**
  `reparse_document` is called nowhere else, and the job begins with
  `debug_assert!(on_big_stack())`.
- **Which pool.** The plan says the worker owns a one-thread pool "until Task 36". It does: one
  per open document, so documents never queue behind one another's passes. Task 36 replaces
  `ParsePool::new(1)` in `worker::run` with the app's pool.
- **Panics.** A pass runs inside `contained` with its own `Faults` (`parse_panics`,
  `inject_parse_panic`). A panic publishes no syntax for that version, the next pass starts from
  no trees, and the analysis is untouched.
- **The viewport** comes from the range the editor asks `statements()` for (the gutter's visible
  lines, every frame). `DocShared.viewport` records it and the next job carries it. For a
  viewport-only document whose landed syntax does not cover it, `statements()` hands it to the
  worker once (`send_modify`). A `set_context` that crosses the full/reduced tier line does the
  same with `reduced`.
- **The UI side.** `DocShared.syntax` holds the newest landed `Syntax`, never an older version's
  or generation's. Landing it **calls no notifier**: nothing draws it before Task 24, so this
  task adds no repaint and no flicker (test `a_reduced_tier_document_parses_only_the_viewport`
  counts repaints). `exec_preview`, `fast.rs` and `preview_now` are untouched. The band tests
  stay green: `preview_truth` (40, the three frame-by-frame band tests included) and the app
  suite.

### Stacks (R-M5-25, R-M5-54)

- **`sql_parser::pool::DropOnPool<T>`** (named exception in Task 4a's `pool.rs`). On a big stack
  the value is dropped in place. Elsewhere it is queued on its pool, or, built with
  `without_pool`, sent to a one-off big-stack thread.
- **Every holder of trees off the pool uses it:**
  - the worker's `DocSyntax`;
  - each published `Syntax`, held by the watch channel and by `DocShared` on the UI thread;
  - the service's `GreenCache`, wrapped `without_pool` in `SharedGreen`.
- **Trees are never dropped on a GPUI executor thread (524 KiB on macOS) or the UI thread.**
  - Trees a pass replaces are dropped inside the pass, on the pool.
  - The cache's evictions happen in `insert`, on the pool.
  - On close, `DocShared.syntax` is cleared and the trees go to the pool.
- **Cloning a `DocSyntax` is shallow** (`GreenNode` is an `Arc`). Its `Debug` prints kind, length
  and child count (rowan 0.17.0), never the tree.

### Tests

- `sql-parser/tests/incremental.rs` (12): the plan's seven parser cases
  (`typing_inside_one_statement_reparses_one`, `inserting_a_semicolon_splits_into_two`,
  `deleting_a_semicolon_merges`, `inserting_a_line_above_moves_without_reparsing`,
  `identical_statements_share_one_green_node`, `undo_hits_the_cache`,
  `tier_two_documents_parse_only_the_viewport`), plus:
  - `a_cancelled_pass_parses_nothing_more`;
  - `a_new_context_parses_everything_again` (server version, dialect);
  - `probe_parses_skip_the_cache`;
  - `incremental_equals_a_fresh_parse_after_random_edits` (300 edits, each item equal to a fresh
    parse of its statement, compared on a big stack);
  - `values_dropped_off_a_big_stack_drop_on_the_pool`.
- `hacivat-sql-editor/tests/worker.rs` (block `## m5-t18`, 5 tests):
  - `worker_never_parses_on_the_ui_thread`: GPUI's test executor runs the UI thread and the
    background executor on the test's thread, so the parse threads are compared with it.
  - `worker_parses_only_on_a_big_stack`: three dialects, through edits and a context change.
  - `deep_nesting_through_the_worker_path_does_not_overflow`: the real `open` path, `(` × 10,000
    and `(SELECT f(CASE WHEN` × 10,000. Each gives a `TooDeep` item; highlighting and
    `doc_snapshot` still answer; the next edit parses.
  - `parsing_never_delays_the_preview_landing`: every version's analysis is published before its
    passes run. A panicking pass leaves the analysis, `doc_snapshot` and the over-the-cap band
    answer equal to a service whose parse never failed.
  - `a_reduced_tier_document_parses_only_the_viewport`: viewport only; a scroll parses without
    analysing or repainting; back in the full tier everything is parsed.

### Named exceptions (files outside Task 18's list)

- `sql-parser/src/pool.rs`: `DropOnPool`.
- `sql-parser/src/lib.rs`: the `green_cache` module line.
- `hacivat-sql-editor/src/service.rs`, named lines:
  - the `Syntax` landing task (the fifth worker task);
  - `DocShared.{syntax, viewport, asked_viewport}`;
  - `SqlLanguageService.{parsing, green}`;
  - the job's `viewport`/`reduced` fields, and `note_viewport` in `statements()`;
  - the tier hand-over in `set_context`;
  - clearing on `open` and `close`;
  - the hidden test hooks `trace_syntax`, `syntax_trace`, `syntax_summary`,
    `inject_parse_panic` and `parse_panics`.
- `hacivat-sql-editor/src/lib.rs`: hidden re-exports of `SyntaxEvent`, `SyntaxSummary` and
  `SyntaxItemSummary`.

### Carries

- **Task 24 (L2, folds):**
  - Read `DocShared.syntax`. Its ranges are in `Syntax.version`'s offsets: rebase them as
    highlighting rebases the analysis.
  - Ask for your own repaint when trees land, without moving the band (R-DF-11), and only for
    the visible statements.
  - Walk trees off the UI thread, or bound the walk (the plan's 2 ms rule). A tree dropped on
    the UI thread must go through `DropOnPool`.
- **Task 25:** the salsa `parse` reads the service's shared `GreenCache` (`SharedGreen`) with
  `GreenKey::new(ctx, Tolerant, Limits::EDITOR, strict_text)`, so the worker and salsa share
  entries. Probe parses go around it.
- **Task 28:** the `SubqueryOracle` runs in a worker pass on the pool, over `DocSyntax`
  (`StmtSyntax::statement()`).
- **Task 36:**
  - Hand the app's `ParsePool` to `worker::run` in place of `ParsePool::new(1)`.
  - Give readers' results that hold trees a `DropOnPool`.
  - The service's `SharedGreen` becomes the host's.
- **Task 43:** measure a pass on 50,000 statements. The key map and the item vector are O(n) per
  pass, and a pass delays the next analysis only until its next statement boundary. The worker's
  syntax side is not in the B3 bench yet.

## m5-t18-fr1 — review fix round 1 (supersedes the m5-t18 points named below)

(The opus review of `3dbc2bd0` found no parse outside the pool; band truth, big-stack drops and
the cache rules held. One Important finding, I1, plus four requests.)

### I1: no GPUI executor thread waits on a parse

This supersedes `m5-t18`'s "The pool" and "Which pool" points: `ParsePool::run` blocking the
executor thread, and one pool per document.

- **How a pass runs now.** `ParsePool::spawn` queues the pass. Its reply goes into a
  `futures::channel::oneshot`. The worker waits on the next job (`jobs.changed()`) and, in the
  same `select`, on a `PASS_POLL` (2 ms) timer of its executor. At each tick it looks at the
  reply with `try_recv`.
- **A newer job ends the wait at once**, and its analysis starts. The pass asks the jobs channel
  at its start (a pass a newer job has overtaken does nothing) and before each parse.
- **Where a stale result is dropped.** A result nobody takes is dropped on the pool thread when
  the send fails. If the worker has already moved on, it sits in the dropped channel slot as an
  `Arc<DropOnPool<DocSyntax>>`, which also drops on the pool. No executor thread waits on a
  parse, so a held or slow pass never delays any document's analysis.
- **Deviation from "await the oneshot": the reply is polled, never awaited.** An awaited reply
  registers a waker that the pool thread then wakes.
  - GPUI's test scheduler refuses a wake from a thread it does not drive: `assert_correct_thread`
    (`scheduler/src/test_scheduler.rs:570`) records a non-determinism error, and `end_test` panics
    with it, unless the test called `allow_parking`. That is what the first try of this round hit.
  - `hacivat-app`'s tests use this crate without `test-support`, and manifests are frozen. So
    every app test that opens a console would fail.
  - `try_recv` registers no waker. The cost is that a pass's syntax lands up to 2 ms late, and
    that one timer per document runs while its pass is in flight. In tests the timer is fake time:
    syntax lands only when a test moves the clock (`wait_for` in `tests/worker.rs`). App tests
    never read syntax.
- **One pool per `SqlLanguageService`.** It has `min(4, cores / 2)` big-stack threads (at least
  one, `worker::pool_threads`). It starts at the service's first `open` (`OnceCell`) and every
  document's worker shares it, so restoring many tabs runs a bounded number of passes at once.
  Task 36 hands the app's pool over.
- **Test:** `passes_in_flight_never_delay_another_documents_analysis`.
  - Every pass is held at its start (`hold_parse_passes`). Eight 2,000-statement documents (more
    than the pool's threads) and the edited document all wait.
  - Each of five edits to the edited document is analysed, lands, and the over-the-cap band
    answers, while no syntax lands.
  - Released, every document's syntax settles.
  - A worker that waited on its pass would hold the test's thread there.

### The test hooks are `test-support` only

This follows the m4b-demofix-6 m7 precedent and supersedes the `m5-t18` named exception "hidden
test hooks".
- The gated hooks: `inject_parse_panic`, `parse_panics`, `trace_syntax`, `syntax_trace`,
  `syntax_summary`, and the `SyntaxEvent`, `SyntaxSummary`, `SyntaxItemSummary` and
  `TRACE_LIMIT` re-exports.
- New hooks: `syntax_settled(doc)`, true when the syntax landed for the editor's version and
  context generation and its last pass ran to its end (`Syntax.complete`, which is not
  test-only); and `hold_parse_passes(on)`, a gate at the start of every pass that gives up after
  a minute.
- The trace keeps at most `TRACE_LIMIT` (100,000) events.

### Kept trees compare bytes (as the cache, N2)

- `StmtSyntax.source: Option<Arc<str>>` is the text a tree parsed. It is set exactly when
  `green` is.
- A tree is kept for a statement only when the key, the `DialectCtx` and these bytes all match.
  A 128-bit `StmtKey` collision now parses again instead of keeping another statement's tree,
  which Task 28 could otherwise turn into a different Run range.
- **Cost:** one more copy of the parsed statements' text, and one `memcmp` per kept statement
  per pass.
- **Tests:**
  - `a_key_collision_keeps_no_tree` (forced key).
  - The property test now also changes the SQL context, to another PostgreSQL server version or
    to MySQL (a new context keeps no tree). It mixes `Within` passes over random viewports with
    whole passes, and checks every tree against a fresh parse and its `source`.

### Notes for later tasks

- **Task 24:** syntax can land before its version's analysis. The analysis and the syntax are
  landed by two foreground tasks, and their order is not fixed. Check both versions before
  pairing them.
- **Task 24:** `job.viewport` is the range the gutter asked for in the frame before the job, in
  that frame's offsets. It can be one edit behind the version it is applied to, which is enough
  for a scheduling hint.
- **Task 43:** a pass makes two O(n) copies: `DocSyntax::clone` of the published syntax inside
  the job, and the key map plus the new item vector. It also compares each kept statement's
  bytes. Measure them with the 50,000-statement document.

## m5-t20 — the MySQL, MariaDB and SQLite parse differential against the servers

(Task 20, R-M5-20 as amended by Task 1d, R-M5-40, E7, C-P4. Files:
`hacivat-exec/tests/docker_m5_parse_oracle.rs`; its block `## m5-t20-parse-oracle` in
`hacivat-exec/tests/common/mod.rs`; `sql-testkit/corpus/parse/{mysql,mariadb,sqlite}/*.sql`;
named additions in the same directories: the pinned listings `<line>-*.tsv`, SQLite's
`closed-list.tsv` and the MySQL family's `early-answers.tsv`; `ci.yml` `# ## m5-t20` block; fix
round 1's named exception `xtask/src/docker.rs` `test_args` (`## m5-t20-fr1`).)

### What is compared

Every statement of the corpus gets three verdicts: ours (Strict, `validate_strict`, at the
server's own version and `sql_mode` lexing modes, on parse-pool threads), the server's, and
sqlparser's (C-P4, through `sql_safety::second_opinion::opinion` only). Task 19's arithmetic is
reused as written: `sql-testkit/src/accept_rates.rs` is compiled into the test with `#[path]`
(the `docker_mutation_fuzz.rs` precedent; a core crate gets no manifest edge to `sql-testkit`).

- **Scope.** Supported = our statement rule answered a kind (`Parse::stmt_kinds[0] !=
  Unknown`); a statement we accept always counts as supported; `UNKNOWN_STMT` is unsupported.
  The servers name no node, so Task 19's kind column does not exist here (`kinds_agree: None`).
- **Not comparable** reasons map onto Task 19's enum for counting (`statement-count` →
  `StatementCount`, every other → `OracleLimit`); the listings carry the real reason and our
  verdict (`[we accept]` first for review).
- **Corpus** (equal texts compared once, under their first source): the statement goldens and
  probes of Tasks 15–17, Task 20's own statements for the Inferred, gap and over-acceptance lists
  of `m5-t15`, `m5-t15-fr1`, `m5-t16`, `m5-t16-fr1`, `m5-t17`, `m5-t17-fr1` (written per item;
  the expected verdicts are not written: the servers give them), Task 1d (ii)'s 85 statements,
  the M3 read corpus, SAFE-06 (placeholders as run A fills them) and the `known_gaps.toml` rows,
  plus the generated 60,000-deep `COLLATE` chain (`m5-t15-fr1` carry). MySQL family: 2,019
  statements, each on every MySQL and MariaDB line; SQLite: 811 (fix round 1).

### MySQL and MariaDB (method T of Task 1d (iii))

- `PREPARE hv_m5_p FROM '<literal>'` (backslashes and quotes doubled; every run asserts
  `NO_BACKSLASH_ESCAPES` off) on a direct connection as **`hv_ro`** (SELECT/SHOW VIEW on the
  fixture databases only) with the profile **read-only**: the driver never asks for
  `CLIENT_MULTI_STATEMENTS`, so a broken literal could never smuggle a second statement, and
  `SET SESSION TRANSACTION READ ONLY` runs at connect. Default database `hv_test` (MySQL's
  routine-name actions answer 1046 mid-parse without one). Nothing is executed; a successful
  prepare is deallocated at once.
- **`1064` = rejects.** **Deviation (stricter than R-M5-20's "any other answer accepts"):** every
  other server answer is checked with the statement's **broken twin** (`text + "\n= ="`, a syntax
  error after the last token, on its own line so a `--` comment cannot swallow it). Twin `1064`
  ⇒ the server read the whole text before it answered ⇒ accepts (a 1295, a missing table, a
  privilege refusal). Twin anything else ⇒ the server answered before its parse ended (an error
  raised in a grammar action: `LEAVE` of an unknown label, a result set in a function, an
  undeclared condition, …) ⇒ **not comparable** (`early-<code>-twin-<code>`). **Task 1d proved
  the twin for 1295 only** (on 8.4.13). For other codes it is weaker: the parser's reductions on
  the **end-of-input lookahead** differ from those on the twin's `=`, so a check a grammar action
  raises only when it reduces at the end of the input (an `ER_WRONG_USAGE`-style refusal on the
  final reduction) is never reached by the twin, whose own syntax error comes first and answers
  1064 — such a statement would count as accepted although the server's grammar refused it.
  Hence (fix round 1, I2): every statement both sides accept whose answer is an error other than
  `1295` is pinned per line in `<line>-accepted-on-error.tsv` and reviewed, as SQLite's
  `sqlite-accepted-on-name-error.tsv`; and every not-comparable statement **we accept** must be
  on the hand-checked `corpus/parse/mysql/early-answers.tsv` (codes and statement, checked
  against the server's message from the listings artifact), or the security test
  (`the_dangerous_bucket_is_empty_on_every_server`) fails. The list starts empty: the first
  dispatch names the rows.
- **What it measures:** the **prepared-statement grammar** (`PREPARE` reads `?` markers, which a
  plain statement refuses) under each server's **default `sql_mode`** only (no `IGNORE_SPACE`,
  `ANSI_QUOTES`, `PIPES_AS_CONCAT`, `HIGH_NOT_PRECEDENCE` or `ORACLE` pass).
- **1295** counts as accepts where its twin answers 1064 (R-M5-20 amended), otherwise not
  comparable; both are listed per line (`<line>-unsupported-ps.tsv`).
- **Nothing left behind**: after every `PREPARE` (statement and twin) a second `DEALLOCATE
  PREPARE hv_m5_p` must answer 1243; the global `Prepared_stmt_count` is equal before and after.
- **Nothing executed** (side channels before and after the corpus, per line): the session's
  `Com_%` counters move only for `PREPARE`/`DEALLOCATE`/the harness's reads (and
  `Com_prepare_sql` moved at least once per successful prepare, so the counters are this
  session's); the session row (`sql_mode`, `DATABASE()`, autocommit, time zone, character sets,
  `foreign_key_checks`, `unique_checks`, `sql_select_limit`, `max_join_size`); every user
  variable the corpus names (`@name`); object counts of the fixture databases and the rows of
  `hv_probe`/`hv_probe_log`.
- A NUL byte is not comparable (`nul-byte`). Any other client error (`client-<kind>`) fails the
  security test (fix round 1): no statement silently leaves the comparison.

### SQLite (Task 1d (ii)'s discriminator, R-M5-40)

- D-combo on `sqlite3_prepare_v3(body + "\n;)")` with `pzTail`, `sqlite3_error_offset` and the
  authorizer's call count, in the test module `sqlite_oracle` (`#[allow(unsafe_code)]` with its
  reason: R-M5-40's test-only exception; every block has a SAFETY comment).
  `sqlite_discriminator_reproduces_the_spike_table` reproduces the spike's 85-row D-combo column
  exactly.
- **Two fresh in-memory databases per statement**, one empty and one seeded (Task 17's test
  schema plus the `datagrip/13` §3.1 seed): the statement is accepted when either reads it to the
  end. A syntax error is one on every schema; an early check that depends on names ("table
  already exists" on the seeded one, a missing trigger target on the empty one) is not. Fresh
  databases also keep a pragma's prepare-time action off every other statement.
- **Process-wide pragmas are denied** in the authorizer (`temp_store_directory`,
  `data_store_directory`, `soft_heap_limit`, `hard_heap_limit`, `threads`): their prepare would
  act on the test process; the denial is raised after the parse, so they still read as parsed.
- Only trivia, or a second statement after the first: `statement-count` (not comparable, as
  Task 19's).
- **The closed list** (`closed-list.tsv`, hand-checked against the server's messages by a human,
  never by the test): items 1 and 2 read as post-parse though the server refuses them on its
  final reduction, item 3 reads as a syntax error though it is an early semantic check. The 18
  rows (8, plus fix round 1's 10 from the hostile review: item 1 `CREATE TABLE … AS`, `INSERT
  … SELECT`, `CREATE VIEW` compounds; item 2 `WITHOUT rowidx`, `STRICT, FOO`; item 3 `CREATE
  TEMP TABLE main.x`, two `PRIMARY KEY`s, `DEFAULT` on a generated column, `INSTEAD OF` on a
  table, `BEFORE` on a view; `corpus/parse/sqlite/closed_list_fr1.sql`) are not comparable; the
  test fails when a row stops reading as its item says or leaves the corpus. **Only item 3
  explains a statement we accept**: an item 1 or 2 statement is a refusal of the server's own
  grammar, so if we ever accept one it fails the security test (today we reject all five).
  **E7's SQLite wording: "vs the server's prepare (parse-position discriminator; not-comparable
  constructs listed)".**
- `sqlite-accepted-on-name-error.tsv` pins every statement both accept whose prepare failed after
  the parse (a name or semantic error): reviewed; none is an item 1 or 2 construct, so no
  server-side syntax refusal hides among the agree-accepts.

### Results

| line | statements | supported (denominator) | agree | dangerous | we-reject (supported) | not comparable | rate_supported | rate_all |
|---|---|---|---|---|---|---|---|---|
| SQLite 3.54.1 (local, fix round 1) | 811 | 785 (740 in the rate) | 750 (738 in the rate) | **0** | 35 | 19 (1 NUL, 18 closed list) | **997 ‰** (R-M5-73; 955 ‰ with the gaps) | 972 ‰ (933 ‰ with the gaps) |
| mysql80, mysql84, mariadb106, mariadb1011, mariadb114 | 2,019 each | pending the first `docker-full` dispatch (`HV-FACT m5-t20` lines, listings in the `m5-t20-parse-listings` artifact) | | | | | | |

(First run, before fix round 1: SQLite 812 statements, 796 supported, 750 agree, 46 we-reject,
942 ‰ with every gap in the rate.)

- **SQLite's dangerous bucket is empty.** Before the closed list it held 4 rows, all item 3
  (`CREATE TRIGGER … ON missing`, `DEFAULT (b + 1)`, a duplicate column, `INTEGER PRIMARY KEY
  DESC AUTOINCREMENT`); fix round 1's item 3 statements added 5 more, all item 3 (hand-checked)
  and now on the closed list.
- **SQLite's 98 % gate is met under R-M5-73 (997 ‰ over 740; `sqlite_parse_agrees_with_prepare`
  passes).** The we-rejects are `m5-t17`'s known gaps (the corpus holds them on purpose): string
  names and aliases, `x IN table`, `ORDER BY` inside aggregates, schema-qualified index names,
  `DEFAULT name`, `BEGIN|COMMIT TRANSACTION name`, `REFERENCES … ON INSERT`, conflict clauses on
  `NULL` and table `CHECK`, `MATCH other`, `AUTOINCREMENT` in a table `PRIMARY KEY`, keyword bare
  aliases, `WITH` in a trigger's `SELECT`, `FROM a, b ON|USING`, the 3.5x `ALTER TABLE` forms
  (**SQLite 3.54.1 accepts `ADD CONSTRAINT … CHECK`, `ALTER COLUMN … SET|DROP NOT NULL` and `DROP
  CONSTRAINT`**), `COLLATE 'name'`; and SAFE-06 X4 (parentheses past our depth limit; fail
  closed), one of the two we-rejects that stay in the rate.

### R-M5-73 (controller ruling, fix round 1): the rate and the deliberate gaps

The deliberately written gap entries — a probe whose verdict is `gap` (Tasks 15–17's
`probes.txt`/`stmt_probes.txt`) and every entry of a `-- section: gaps` block of a Task 20 corpus
file (the "Gaps"/"Known gaps" sections of `gaps_t15.sql`, `gaps_t16.sql`, `gaps_t17.sql`; any
other `-- section:` line ends the block) — are **left out of the rate's denominator**: the harness
reads the tag (`Entry::gap`), never a hand-kept count. They **stay** in the dangerous bucket and in
the exact-set listings (a gap that closes or moves still fails), and the reports print both rates
(`rate_supported_permille` with `rate_denominator` and `gaps_out_of_rate`, and the
`with_gaps_*` rates). Inferred corpora (`inferred_t1*.sql`, `mariadb.sql`) and the over-acceptance
sections stay in the rate. Gaps written twice were removed from `gaps_t17.sql` (11 statements
`probes.txt` already holds as `gap` probes under other names). The 980 ‰ bar is unchanged.
`corpora_hold_every_input` checks that gap tags come only from gap probes and gap sections.
- **MySQL/MariaDB, expected from our side alone** (our Strict verdicts on the corpus at 8.0.40,
  8.4.3, 10.6.20, 11.4.4; the server facts come from CI): we accept the `m5-t15` over-acceptance
  rows (`COUNT (*)` with a space, `x'4'`/`X'ABC'`, `ROW_NUMBER()`/`RANK()` without `OVER`,
  `SELECT INTERVAL 1 DAY`, `REGEXP … ESCAPE`), several `ADMIN_STMT` forms on MySQL whose
  arguments are opaque (`KILL USER|HARD|SOFT`, `INSTALL|UNINSTALL SONAME`, `FLUSH
  USER_STATISTICS`), `IDENTIFIED BY PASSWORD '<hash>'` on MySQL and `PARTITION BY SYSTEM_TIME` on
  MySQL. Each is a likely dangerous row on some line; the first dispatch names them.

### Listings, CI and the `pr` set

- Pinned per line under `corpus/parse/<engine>/`: `<line>-we-reject.tsv` (every we-reject, the
  scope in brackets), `<line>-not-comparable.tsv`, `<line>-unsupported-ps.tsv` and
  `<line>-accepted-on-error.tsv` (MySQL family), `sqlite-accepted-on-name-error.tsv`, and later
  `<line>-sqlparser-gaps.tsv`. Exact sets: a
  statement moving fails, named. `HACIVAT_DIFFERENTIAL_WRITE=1` rewrites them after a reviewed
  change. **The MySQL-family listings are not pinned yet** (no server here): every run writes its
  listings to `$HACIVAT_DOCKER_ARTIFACTS/m5-t20/`, and `docker-full` uploads them as
  `m5-t20-parse-listings` (`if: always()`); the first dispatch therefore fails on "not pinned",
  and the reviewed files are committed from the artifact.
- Tests: the plan's seven, plus `the_dangerous_bucket_is_empty_on_every_server` and
  `disagreement_listings_are_pinned` (Task 19's split, so the security half and the pins keep
  running if the rate tests are ruled out of the nightly as R-M5-71 did), and unit tests without
  a server (the spike table, the oracle's edges, the bucket arithmetic, the literal, version
  strings, user variables, the corpus inputs).
- **Deviation: the differential is skipped under the `pr` Docker set** (`docker-pr` runs on every
  pull request; an unpinned or failing gate there would turn every PR red). It runs on the full
  set (`docker-full`: schedule and dispatch) and in a run without a set (local; SQLite needs no
  server). The plan's SQLite test is `#[ignore = "docker"]` as written, though it needs no
  server: `cargo test -p hacivat-exec --test docker_m5_parse_oracle -- --ignored sqlite`.
- **Fix round 1, I3:** SQLite's security half and its pins also run in every plain `cargo test`
  (the `build-test` job on all three OSes): `sqlite_dangerous_bucket_is_empty_and_pinned`, not
  ignored, no server.
- **Fix round 1, I1 (named exception in `xtask/src/docker.rs`):** `xtask docker test` passes
  `--no-fail-fast` (R-C0-11), so a failing Docker test binary no longer stops the binaries after
  it (`docker_tests_never_stop_at_the_first_failing_binary`).
- **sqlparser (C-P4):** `second_opinion::opinion` is still Task 1a's fail-closed stub, so
  `sqlparser_gaps_are_listed` asserts the stub denies (parsed = false, every effect) and prints
  `sqlparser_column=pending`; once Task 23's opinion is real, the same test lists the gaps (the
  server accepts, sqlparser does not) per line and pins them. A mix of stub and real opinions
  fails.

### Carries

- **Controller:** the 98 % gate on each MySQL-family line after the first dispatch (under
  R-M5-73; SQLite meets it). The dangerous bucket must reach zero on every line before Task 26:
  each row is a grammar fix (a version gate, a lexer refusal of an odd-length hex string, `OVER`
  required, the `ADMIN_STMT` argument forms) in a fix round with the CI evidence; the
  `early-answers.tsv` and `<line>-accepted-on-error.tsv` rows are hand-checked from the same
  artifact.
- **Before Task 26 (fix round 1, I3):** the MySQL-family dangerous half
  (`the_dangerous_bucket_is_empty_on_every_server`) must run on the `pr` set too (mysql84 on
  every pull request), once its listings are pinned and its bucket is empty: lift the `pr` skip
  for that test.
- **Task 26:** only each server's default `sql_mode` is measured; no `IGNORE_SPACE`,
  `ANSI_QUOTES`, `PIPES_AS_CONCAT`, `HIGH_NOT_PRECEDENCE` (or MariaDB `ORACLE`) pass exists, so a
  classifier verdict under another session mode has no server evidence here.
- **SQLite grammar owner (Task 17):** the we-reject listing is the worklist; the 3.5x `ALTER
  TABLE` forms are real server syntax at 3.54.1.
- **Task 23:** the sqlparser column turns on by itself; pin `<line>-sqlparser-gaps.tsv` from the
  first run.
- **Task 26:** these corpora feed `interim_verdicts.tsv`: `mysql_family_corpus()` and
  `sqlite_corpus()` name every input file.

## m5-t46 — editor statement-boundary refinement (SPLIT-03 steps 4-5, R-M5-30)

`sql_split::refine::refine(snap, version, oracle)` replaces Task 1a's stub (which returned the
items unchanged); `sql_oracle_pg::split_check::PgSplitOracle` (libpg_query) and
`sql_parser::split_check::OwnStrictOracle` (MySQL, MariaDB, SQLite Strict, on the parse pool)
replace the two stub oracles (which answered `Unavailable`). Nothing calls it outside tests: the
worker wiring, the version check and the `MissingSemicolonSuspected` hint are Task 39's.

- **What is judged.** A *run* is the editor statements joined by heuristic cuts: both
  `Heuristic`, the first without a terminator, the second starting at the start word a
  `MissingSemicolonSuspected` diagnostic names. The stability rule's provisional items (after an
  unterminated construct) carry no such diagnostic and are never joined; nor is anything across a
  `;`, a delimiter or an empty item. An item holding a blank line but no cut is never asked
  about: blank lines alone never split (D-05), and refinement only **removes** boundaries or
  confirms them, it never adds one. (`alg/10` step 4's "every item that contains a blank line"
  reads, with D-05, as "every item whose blank line the start-word rule cut".)
- **Verdicts.** Two pieces: the oracle's answer on the whole fragment and its pieces is final:
  `WholeParses` merges, `WholeFailsPiecesParse` keeps and confirms, `Neither` (the whole and a
  piece fail: a statement being typed) and `Unavailable` keep the provisional split unconfirmed.
  The plan's "otherwise merge back" is read as "merge back when the whole parses": merging on
  `Neither` would join a half-typed statement to the one above it on no evidence, and `alg/10`
  step 4 keeps the split when the whole fails (its "or"). **Three to eight pieces**
  (`MAX_RUN_PIECES`): after the whole check, every proper segment is asked whether it parses
  (at most 35 more checks; only for a fragment of at most 64 KiB, `MAX_PARTS_BYTES`, so judging
  one run by its parts parses at most about 36 × 64 KiB), and the run is cut into the fewest
  segments such that every segment of several pieces parses as one statement (the longest first
  segment on a tie): `EXPLAIN`↵`WITH
  x AS (SELECT 1)`↵`SELECT * FROM x`↵`SELECT 2` gives two. A kept boundary is confirmed when both
  sides parse and their union does not. Any `Unavailable` keeps the whole run provisional. Longer
  or larger runs are judged whole only.
- **Never toward execution.** Every refined item keeps its confidence: a merged run stays
  `Heuristic`, so R-M3-8 holds (when a whole statement merges, its strict range and key equal the
  execution statement's, which is `Heuristic` too); `ambiguous` is not part of the answer and the
  execution split is not read. `refine` is a pure function of a `DocSnapshot`; `exec_range::
  resolve`, `caret_statement`, the same-frame copy (`fast.rs`, which lexes and splits only) and
  D-011 never see its items (tests `execution_mode_items_are_unchanged_by_refinement`,
  `refined_items_never_reach_the_preview_or_the_fast_copy`, and the goldens' execution check).
- **Versions.** `Refined` carries the caller's document version; `Refined::if_current` drops it
  once the document moved on. Both oracles take a `refine::DocVersion` (the version asked and the
  document's current-version counter) and answer `Unavailable` without parsing once it is stale,
  before the hop and again on the parse thread.
- **Parameters** (`refine::normalise_params`, applied to the fragment before any oracle, the
  pieces moved with it): PostgreSQL and its wire dialects `$1`, `$2`, … in text order for `:name`,
  psql `:'name'`/`:"name"`/`:{?name}`, a `?` the lexer reads as a parameter, and `$name` (a lone
  `$` to the server, so `select $name` alone is a syntax error and the confirmation is lost
  without it); `?` elsewhere for `:name` (MySQL's lexer reads `:` as an operator, so the `:`
  before an adjacent word is taken) and client variables. A replacement next to an identifier
  byte gets a space. Strings, comments and dollar bodies are left as written.
- **What "parses" means.** PG: `split_with_parser` finds exactly one statement. Its own refusals
  (NUL, over 8 MiB, brackets past `MAX_ORACLE_NESTING`, the thread failing, ranges that do not
  match the scanner; `split::is_own_error`, a named addition) prove nothing: `Unavailable`. Own
  Strict: `validate_strict` accepts the Strict parse (`Limits::STRICT`) as one statement;
  `NotImplemented` (MySQL `EXPLAIN`, `CREATE VIEW`… until Task 16), a limit and
  `ClassifierUnsupported` are `Unavailable`; a piece range outside the fragment too. Any other
  dialect answers `Unavailable` from the own oracle.
- **Coalescing and priority (deviation: the trait's `at`).** The trait gained `at: TextSize` (the
  fragment's start in the document) so a PG job can be coalesced per statement. A PG check is one
  job of Task 29's queue (`split_check::refine_job`): with a `DocVersion`,
  `stack::submit_coalesced(CoalesceKey { document, statement: at }, VersionGate, job)` at
  `Diagnostics` (a newer check of the same statement supersedes a queued one, which answers
  `Unavailable`; a stale one is dropped unrun); without one, `submit` at `Diagnostics`. Inside the
  job `split_with_parser` runs inline. (The task started before `m5-t29` merged and built against a
  seam over the FIFO; `m5` was merged in once it landed and the seam replaced: test
  `a_refinement_job_is_coalesced_and_queues_after_classify`.)
- **The plan's merge goldens.** The splitter's head rules already continue one start word after
  `INSERT`, `WITH`, `CREATE`, `EXPLAIN` (`SplitProfile::head_continuations`), so the plan's
  `WITH x AS (SELECT 1)`↵↵`SELECT * FROM x` and MySQL's `INSERT INTO t`↵↵`SELECT * FROM s` are one
  statement before refinement; their tests keep those values and add the shapes the splitter does
  cut and the oracle merges (two start words: `INSERT INTO t`↵↵`WITH …`↵↵`SELECT …`, `WITH … INSERT
  INTO t`↵`SELECT …`, `EXPLAIN`↵`INSERT INTO t`↵`SELECT 1`, `CREATE VIEW v AS`↵`WITH …`↵`SELECT
  …`, `CREATE SCHEMA s`↵`CREATE TABLE …`↵`CREATE TABLE …`).
- **Tests.** `sql-split/tests/refine.rs` (the SPLIT-03 cases over libpg_query, a dev edge of
  `sql-split`, and the rules with scripted oracles; 9 of its 16 tests fail against the stub);
  `sql-parser/tests/seams.rs` (`own_strict_oracle_judges_fragments`,
  `mysql_insert_then_blank_line_select_merges_with_own_strict`; Task 1a's stub test replaced);
  `sql-oracle-pg/tests/seams_m5.rs` (`pg_split_oracle_judges_fragments`; stub test replaced);
  `sql-testkit/tests/split03_goldens.rs`, 19 rows over all four dialects' real oracles, behind the
  `differential` feature like the PG regression differential (the plain loops never build the
  oracles through `sql-testkit`): `cargo test -p sql-testkit --features differential --test
  split03_goldens`. `sql-split/tests/refine_seam.rs` (Task 1a's stub test) is removed.
- **Controller carry C-M5-2** (the band's string-prefix rule fired before closing quotes too) is
  done in this task: ADR 0007 `## m5-t46`.

## m5-t46-fr1 — review fix round 1 (supersedes the m5-t46 points named below)

(The opus hostile review of `5db8612c`: no correctness hole, Run untouched, 3,500 hostile caret
sequences pass the truth test; one Important, six minors. `m5` merged at `3eaef5fd` first: Task
16's MySQL `EXPLAIN` grammar now answers, so `own_strict_oracle_judges_fragments` expects
`WholeParses` there and proves `Unavailable` with a fragment over `Limits::STRICT`'s 1 MiB.)

- **I1 (C-M5-2) is ADR 0007 `## m5-t46-fr1`:** the band's closing quotes are read from the
  snapshot's lexing, never lexed again on the UI thread. `sql_split::DocSnapshot` gains
  `split_reads_lexed_before(at)` (a named addition: whether the splitter lexed again before
  `at`, O(1)).
- **m3 (supersedes "Parameters").** On PostgreSQL `normalise_params` no longer rewrites `:name`,
  `:'name'` or `:"name"`: `split_with_parser` normalises them itself and only where they cannot
  be an array slice, so `arr[1:n]` stays a slice (it became a syntax error). `$name`, psql
  `:{?name}` and a `?` the lexer reads as a parameter are still rewritten.
- **m5 (adds to "What is judged").** A run whose text holds a client command (a psql `\echo`
  line between its lines) is never refined: no oracle reads it as SQL (`binary search` over the
  split's client segments).
- **m6 (supersedes the budget in "Verdicts").** A check whose single piece is the whole fragment
  parses once (both oracles), and a run of more than eight pieces is only asked whether it
  parses whole (one parse: merged if so, kept unconfirmed otherwise; it was the whole plus one
  parse per piece, unbounded). Parses per run: two pieces 3; three to eight at most 1 + n + 35 =
  44, each of at most 64 KiB when judged by parts; more than eight 1 (`MAX_RUN_PIECES`,
  `MAX_PARTS_BYTES` docs). (The m5-t46 text's "36 checks" was right for checks, but a check is up
  to 1 + n parses: about 79 in the worst case before this round.)
- **m4 (carry for Task 39).** libpg_query reads strings with `standard_conforming_strings` on; on a
  connection where it is off (`'a\'b'` is one string there) `PgSplitOracle`'s verdicts may not be
  the editor's. Task 39 does not ask it then (it answers the run `Unavailable` itself).
- Tests: `a_run_holding_a_client_command_is_never_refined`; `named_params_are_normalised_before_
  libpg_query` (slices kept, `select arr[1:n] from t`↵↵`select 1` confirmed);
  `a_long_run_is_judged_whole_only` (one whole-only check, merged when it parses).

## m5-t21 — scopes, tri-state resolution and `QueryShape`

(Task 21: `crates/sql/sql-resolve/src/{scope,resolve,lookup,shape}.rs`, `lib.rs` exports (named);
tests `sql-resolve/tests/{scope,resolve,dialect_deltas,shape}.rs` with `tests/support/mod.rs`,
`tests/seams.rs` (the resolver stub tests replaced, below). SQL-RES-01, SQL-RES-03, P-1.)

### What is built

- **`build_scopes(stmt, d, look)`** → `ScopeTree`: one level per query block (a `SELECT` core, a
  set operation / `VALUES` / parenthesised query's outputs, a DML or DDL context), its items
  (range variables: catalog relations, CTE and derived-table references, table functions,
  name-only pseudo rows), the **scopes** (the view of a level one clause sees: the items, the next
  outer scope, the clause, the visible CTEs) and the **regions** (text ranges → scope; the
  smallest region holding a position wins). Modelled: WITH [RECURSIVE] (a body sees the earlier
  CTEs; RECURSIVE: itself and all, a later sibling's name is `Unknown`), set operations, `VALUES`,
  `TABLE`, derived tables (`LATERAL`: the items to the left; otherwise the level's parent), table
  functions (implicit lateral, PostgreSQL and SQLite), joins (an `ON` sees only its join's subtree,
  so MySQL's comma binding looser than JOIN follows the tree), `USING`/`NATURAL` merged columns,
  parenthesised joins, correlated subqueries, per-clause select-alias visibility (below); INSERT
  (the source cannot see the target; `ON CONFLICT` with `excluded`; MySQL's row alias and `ON
  DUPLICATE KEY UPDATE`; `INSERT … SET`), `UPDATE … FROM` (SET targets: the target's columns only;
  MySQL: every table before SET), `DELETE … USING`, MySQL's multi-table DELETE forms, MERGE (each
  `WHEN` branch's view: MATCHED both, NOT MATCHED [BY TARGET] the source, NOT MATCHED BY SOURCE
  the target), RETURNING (PostgreSQL 18 `old`/`new` and `RETURNING WITH` names); the statements
  inside `EXPLAIN`, `CREATE VIEW`, `CREATE TABLE … AS`, `COPY (…)`, `PREPARE`, `DECLARE … CURSOR`;
  `CREATE INDEX`, `CREATE POLICY` and `ALTER TABLE … ALTER COLUMN … USING` expressions over the
  table; a row trigger's `NEW`/`OLD` in its `WHEN` and inline body.
- **`resolve_name(path, kind, at, scopes, ctx)`**: columns by RES-03 step 2, relations (visible
  CTEs, then what the lookup answered), functions, with each answer's **`SourceLayer`** (`Local`,
  `Statement`, `Session`, `FileDdl`, `Snapshot`, `Builtin`) for hover.
- **`is_self_contained(level, scopes)`**: `Correlated` when a column reference inside the level
  stops at a level outside it, `NeedsCte` when a relation reference names a CTE defined outside it
  (a sibling CTE, or a recursive CTE's own name), `Unknown` when a reference inside is uncertain;
  "inside" is text containment.
- **`query_shape(stmt, scopes, cat)`** (P-1): one plain `SELECT` core only (no set operation,
  `VALUES`, `TABLE`, `SELECT … INTO`); range variables with `Found(RelRef)` for catalog relations,
  `Missing` when the lookup was certain, `Unknown` for CTEs, derived tables, functions and unknown
  relations; items as `ColumnRef` (only a column of one of the query's own range variables, not
  ambiguous), `Aggregate` (a call without `OVER` whose overloads are all aggregates, through the
  scopes' lookup or `cat`, else a curated name list per dialect, or one with `FILTER`/`WITHIN
  GROUP`), `Star` expanded in ordinal order when certain, `Expression` otherwise (the safe side for
  M6). A tree of another statement gives `Unknown`.
- **`CatalogLookup`** (over a `CatalogView`, or an `OverlayView` for the file layer and its
  built-ins) and **`NoCatalog`** (everything `Unknown`) implement the lookup.

### Decisions and deviations

- **The T1a seams changed shape (deviation, no consumer outside the crate).** `RelationLookup`
  now takes typed paths (`&[Ident]`) and answers columns and functions too, with the layer
  (`RelHit`, `FnHit`) and `misses_unknown`: a keyed `relation(schema, name)` could not answer
  `Unknown(ServerDependent)` for a name whose server rule is not pinned (R-M4-41, the T5 carry: typed
  names go through `probe_relation`). `resolve_name` returns `Lookup<Resolution { target, layer,
  ambiguous }>` (the plan's "ambiguity recorded" and "source layer for hover" need both);
  `Resolved` gains `MergedColumn`, `OutputColumn`, `Row` (PostgreSQL's whole-row reference) and
  `Function { overloads }`. `ScopeTree` gains `level_at`/`level_range`.
- **The tree holds what the lookup answered** (relations, their columns, function overloads), so
  it stays a plain `Eq` value for salsa (T25). `resolve_name` for a relation or function name the
  statement does not hold, and for schemas, databases and types, is `Unknown` (completion and
  hover re-build the scopes over their marker text).
- **Search order (stricter than alg/12's literal "first `Found` wins").** A `Found` in a later
  search-path entry after an earlier entry answered `Unknown` is `Unknown`: the unknown schema may
  hold the name and shadow it. One exemption so an unloaded `pg_catalog` (the seed lists it
  unloaded) does not hide every user table: on PostgreSQL's own rule a relation key not starting
  with `pg_` is never in `pg_catalog` (its tables and views are all `pg_*`). Functions have no
  exemption (an unloaded `pg_catalog` makes unqualified PostgreSQL calls `Unknown`). An empty or
  unknown path is `Unknown`. The path is the statement context's when it is `Found` (Task 22's
  in-file `SET search_path`/`USE`/`ATTACH`), else `CatalogView::search_path()` (R-M5-33; SQLite's
  `temp`, `main`, attached order comes from the view, T49). Three-part PostgreSQL names resolve only
  when the session's current database is that database.
- **Built-ins (T5 carry).** MySQL/MariaDB: an unqualified call is a built-in when the layer has
  it, an unknown layer is `Unknown`, a miss falls to the current database's stored functions; a
  qualified call never reaches a built-in. SQLite: built-ins only, and a miss is `Unknown`
  (applications register functions). PostgreSQL: every overload along the path (skipping
  `relations_only` entries); any `Unknown` entry makes the set `Unknown`.
- **Unqualified columns (stricter than alg/12).** One match at a level where another item's
  columns are unknown is `Unknown`, not `Found` (the unknown item may hold the name too: the server
  would call it ambiguous). Several certain matches: `Found` with the others in `ambiguous`
  (INSP-02).
- **Select-alias visibility** (alg/12 RES-01 matrix, with each server's order): PostgreSQL ORDER BY
  a bare output name first, GROUP BY a bare name after the level's input columns, never in WHERE,
  HAVING or inside an expression; MySQL/MariaDB ORDER BY first, GROUP BY and HAVING after the input
  columns ("For GROUP BY or HAVING clauses, it searches the FROM clause before searching in the
  select_expr values"); SQLite ORDER BY first, WHERE, GROUP BY, HAVING after the input columns.
  Output names are recorded only where certain (an alias, a column reference's column,
  PostgreSQL's function name for a call); any other output, or a `*` whose expansion is not
  certain, makes a miss among the outputs `Unknown`. A set operation's (or `VALUES`') ORDER BY
  resolves its outputs, and a miss there is `Unknown`.
- **System columns** (`ctid`, `xmin`, … ; SQLite `rowid`, `oid`, `_rowid_`) are never `Missing` on
  a catalog relation (the catalog view does not list them).
- **`*` expansion** is `Unknown` with `USING`/`NATURAL` merged columns (the server orders them),
  unknown columns, and on MySQL/MariaDB catalog relations: `ColumnInfo` has no invisible flag, and
  M4's `SnapshotView` lists `INVISIBLE` columns (carry below).
- **Pseudo rows.** `excluded` (PostgreSQL and SQLite `ON CONFLICT … DO UPDATE` only), MySQL's
  row alias (its spelling, its column list), PostgreSQL `old`/`new` on a known 18 or later (and the
  `RETURNING WITH` names); on a known 17 `old.a` is a relation reference (`Missing` when nothing is
  named `old`); on an unknown version a qualifier `old`/`new` is `Unknown` (T14a carry). Keyword
  rows (`excluded`, `old`, `new`, `NEW`, `OLD`) match an unquoted qualifier ASCII-caselessly; a
  quoted one is `Unknown`. A trigger's rows: row-level triggers only (PostgreSQL needs `FOR EACH
  ROW`), `NEW` when every event has it (INSERT, UPDATE), `OLD` likewise (DELETE, UPDATE), uncertain
  when only some do; the trigger table itself is not in scope; `EXECUTE FUNCTION f(args)` words
  are not columns (T14b carry). MySQL's `VALUES(col)` is a call whose argument resolves against
  the target (T15 carry).
- **DML targets are never CTEs** (INSERT, PostgreSQL/SQLite UPDATE, DELETE's plain form, MERGE):
  their names see no CTEs; MySQL's multi-table UPDATE may read a CTE among its tables.
- **MySQL multi-table DELETE targets** (`DELETE x FROM t AS x …`, `DELETE FROM a USING …`, T15
  carries): a relation-kind `resolve_name` at a target name resolves against the statement's
  references (the alias hides the table name; `DELETE t FROM t AS x` is `Missing`), never by
  comparing the written name with a table.
- **T13/T14b carries:** `EXTRACT`'s field (`NAME`), value functions (`LITERAL`), typed literals
  (`TYPE_REF`), option and setting words (`IDENT` tokens) are never column references: the builder
  records only `COLUMN_REF` nodes. `DUAL_TABLE` adds no item.
- **Effects.** `StmtContext::effects_unknown` (Task 22) turns every miss into `Unknown`, columns
  included: the T5 overlay keeps a base relation's columns after an `UnknownScope` marker ("hits
  stay hits"), so a column miss there is not certain either.
- **Stacks (R-M5-25).** Expressions are walked iteratively (`preorder` with `skip_subtree`),
  left-deep join chains are unrolled; nested query blocks recurse, guarded by
  `sql_text::stack::stack_room()` (1 MiB reserve on a big-stack thread; 48 levels elsewhere): past
  the guard a block is an unknown level and the tree is marked truncated (`is_self_contained`
  answers `Unknown`). Tests run on `spawn_big_stack`; a 400-deep scalar-subquery nest and a
  400-join chain build (`deep_trees_build_on_the_big_stack`).
- **Not modelled (no region, so `Unknown`):** `CREATE TABLE` CHECK/DEFAULT/generated expressions,
  `ALTER … SET DEFAULT`, `CREATE DOMAIN … CHECK (VALUE)`, routine parameters and PL variables
  (RES-01 step 4), MySQL compound bodies (Task 16), a function's result columns (always unknown,
  even a scalar PostgreSQL function's one column).
- **Seams.** `tests/seams.rs`'s two resolver stub tests (an empty tree, every lookup `Unknown`) are
  replaced by `empty_scopes_and_unloaded_catalogs_answer_unknown_never_missing`: an empty tree, a
  lookup still loading everything and `NoCatalog` never answer `Found` or `Missing` for a catalog
  name. The effects, touched-objects and subquery-oracle stub tests stand (Tasks 22, 28).

### Tests

`scope.rs` 12 (the plan's 9 RES-01 cases, `dml_targets_are_never_ctes`, the deep-tree test and
`every_parser_golden_and_probe_builds_and_resolves`: every golden and probe statement of the
three dialects, with no catalog and with the seed, resolves every name, answers every level's
self-containment and its shape without a panic, and with no catalog nothing resolves to a catalog
object), `resolve.rs` 6, `dialect_deltas.rs` 11, `shape.rs` 3, `seams.rs` 4. Over the Task 5 seed
catalog and inline `MemCatalog` JSON (search paths, temp relations, record functions, MySQL and
SQLite catalogs).

### Carries

- **Task 22:** `CatalogLookup::new` reads `StmtContext::{session.search_path, session.database,
  effects_unknown}`; set `effects_unknown` whenever an earlier statement's effect was not read
  (the overlay's marker alone leaves base columns found), and the context's search path after an
  in-file `SET search_path`/`USE`/`ATTACH` (or the overlay's `with_search_path`).
- **Task 25:** build scopes with `CatalogLookup::overlay(view, ctx)`; the tree is `Eq`.
- **Task 26/27:** resolve MySQL DELETE targets (`DeleteStmt::deleted_tables()`) with
  `resolve_name(…, NameKind::Relation, at the target, …)`; UPDATE's `target_items()` are the
  level's first items.
- **Task 28:** with `NoCatalog` an unqualified column inside a subquery is `Unknown` (it might be
  outer), so `is_self_contained` answers `Unknown` and the candidate falls back to the statement;
  qualified outer references are `Correlated` without a catalog.
- **Task 33a/33b/35:** schemas, databases and types resolve `Unknown`; a name not in the statement
  is `Unknown` (re-build scopes over the marker text). `SourceLayer` is the hover's layer.
- **Task 34:** curated built-in rows make MySQL/MariaDB/SQLite unqualified calls resolvable.
- **Task 37 (C-R1):** the select-alias matrix above is what the Docker rows check.
- **M4 / Task 41:** `ColumnInfo` needs MySQL/MariaDB's `INVISIBLE` flag before `*` can expand
  there.

## m5-t21-fr1 — review fix round 1 (supersedes the m5-t21 points named below)

(Review of `f51e04ee`; the reviewer verified the server facts below. Tests in
`sql-resolve/tests/dialect_deltas.rs` unless named; `first_on_sees_only_its_join_subtree` now writes
the `xx.x1` it asserts on, so the function lookup C1 needs exists.)

- **C1 (fail closed): PostgreSQL attribute notation.** `rel.f` where `rel` has no column `f` is
  the call `f(rel)` (computed fields). A qualified miss on a matched item is therefore `Unknown`
  on PostgreSQL's own rule, and `Missing` only when the unqualified function lookup of `f` is a
  certain miss (the builder looks `f` up for every qualified column reference). With
  `pg_catalog` unloaded (the seed) it stays `Unknown`; a function of that name makes it
  `Unknown` too. Other dialects have no such notation. Test
  `pg_attribute_notation_keeps_a_qualified_miss_unknown`. **Carry (Tasks 22, 26):** a qualified
  "column" on PostgreSQL may run a function; touched objects and the classifier must treat
  `rel.f` as a possible call when `f` is not a column.
- **I1: SQLite's WITH lists.** Every CTE of a SQLite WITH list is visible in every body (forward
  references; `RECURSIVE` is optional, and a non-compound self-reference is the server's
  "circular reference" error): SQLite is treated as `RECURSIVE`, with forward references found.
  On PostgreSQL/MySQL `RECURSIVE` a forward reference stays `Unknown`. A forward reference is now
  told by position (the reference before the CTE's own text), so `resolve_name` and the builder
  agree (the `started` flag is gone). Test `sqlite_ctes_see_every_sibling`.
- **I2: select-alias visibility, as verified** (supersedes `m5-t21`'s "Select-alias visibility"
  paragraph):
  - PostgreSQL: unchanged (a bare ORDER BY name output first; a bare GROUP BY name input first;
    never in WHERE, HAVING, the select list or inside an expression).
  - (a) MySQL/MariaDB and SQLite ORDER BY: a **bare** name is output first; **inside an
    expression** the input columns come first.
  - (b) SQLite's output names are its explicit aliases only (a plain column in the select list
    is no output name).
  - (c) SQLite's ORDER BY and GROUP BY never read an outer query: a miss there is `Missing`
    (`Unknown` when the walk came from a subquery inside them).
  - (d) MySQL/MariaDB HAVING: output first, unless the name is a bare GROUP BY name (then input
    first); a GROUP BY name the rule cannot compare makes the order unpinned.
  - (e) A MySQL/MariaDB select-list subquery may read the **earlier** aliases of the outer select
    list (the select list itself never reads its own aliases).
  - Where the order is not pinned ((d) uncertain, (e)), a name that is both an alias and an input
    column is `Unknown`.
  - MySQL GROUP BY and SQLite WHERE/GROUP BY/HAVING: input first, unchanged.
  Tests `order_by_expressions_prefer_input_columns`,
  `sqlite_order_and_group_by_read_aliases_and_their_own_level_only`,
  `mysql_having_prefers_the_alias_unless_grouped`,
  `mysql_select_list_subqueries_read_earlier_aliases`.
- **I3: `JOIN … USING (…) AS j`** (PostgreSQL 14+): `j` is a name-only item holding the merged
  columns (`j.id` is the merged column; `j.a` of a side's other column is a miss). Test
  `pg_using_alias_names_the_merged_columns`.
- **Minors.**
  - A merged column is ambiguous with another item of the scope holding the same name (`t1 JOIN
    t2 USING (id), t3`); an item with unknown columns there makes it `Unknown`
    (`merged_column_is_ambiguous_with_a_third_table`).
  - A level whose own text holds an error node (any depth, nested queries aside) is
    `unknown_items`: PostgreSQL's `(a JOIN b) AS j`, which the grammar leaves as a trailing
    `ERROR`, no longer gives a certain miss (`a_level_with_an_error_node_is_uncertain`).
  - PostgreSQL 18 `RETURNING WITH (OLD AS o)` hides `old` (likewise `NEW AS n` hides `new`)
    (`pg_returning_with_hides_the_renamed_row`).
  - MySQL's single-table DELETE whose target is named like a visible CTE: which one the server
    takes is not pinned: the target and every column of it are `Unknown`
    (`mysql_delete_target_named_like_a_cte_is_unknown`).
  - Merged-column visibility is computed once per scope (`Scope::merged`; merged columns are
    item ranges `lo..hi`): 300 USING joins × 300 references now resolve in milliseconds in debug
    (`many_using_joins_resolve`).
  - A CTE comparison the server's rule leaves open (`CteHit::Uncertain(None)`) is recorded, and
    `is_self_contained` answers `Unknown` for a level holding it
    (`an_uncertain_cte_reference_is_not_self_contained`).
  - **Depth (recorded):** expression walks are iterative and joins' left-deep chains unrolled; a
    nested query block costs one builder recursion (`select` → `core`/`body` → `scan`, a few
    hundred bytes in release); past `stack_room() < 1 MiB` (48 levels off a big stack) the block
    is an unknown level. The parser's own limits (`Limits::EDITOR`) cap nesting before that on a
    16 MiB stack: the 400-deep scalar-subquery test resolves without reaching the guard.

### Task 37 C-R1 rows (select-alias visibility; what the resolver answers, for the Docker rows to confirm: the five reviewer-verified facts above, the rest Inferred)

| Statement (table `t(a, b)`) | PostgreSQL | MySQL/MariaDB | SQLite |
|---|---|---|---|
| `SELECT b AS a FROM t ORDER BY a` | output `a` | output `a` | output `a` |
| `SELECT b AS a FROM t ORDER BY a + 0` | input `t.a` | input `t.a` | input `t.a` |
| `SELECT b AS x FROM t ORDER BY x + 0` | error | output `x` | output `x` |
| `SELECT b AS a FROM t GROUP BY a` | input `t.a` | input `t.a` | input `t.a` |
| `SELECT count(*) AS a FROM t GROUP BY b HAVING a > 1` | input `t.a` (error: not grouped) | output `a` | input `t.a` |
| `SELECT b AS a FROM t GROUP BY a HAVING a > 1` | input | input `t.a` | input |
| `SELECT b AS x FROM t WHERE x > 0` | error | error | output `x` |
| `SELECT b FROM t ORDER BY b` (no alias) | output/input (same) | same | input (no output name) |
| `SELECT (SELECT 1 FROM u ORDER BY a) FROM t` (`u` without `a`) | outer `t.a` | outer `t.a` | error |
| `SELECT b AS x, (SELECT x) FROM t` | error | output `x` | error |
| `SELECT (SELECT x), b AS x FROM t` | error | error | error |

### Carries added

- **Task 34:** MySQL/MariaDB loadable UDFs (`CREATE FUNCTION … SONAME`) shadow nothing in the
  built-ins layer but answer unqualified calls: until the catalog lists them, an unqualified
  function miss on MySQL/MariaDB must stay `Unknown` (today it is, because the built-ins layer is
  `Unknown`; keep it so when the curated rows land).
- **Tasks 22 / M6:** a session's temporary tables are not in the snapshot (PostgreSQL `pg_temp`
  of another session, MySQL temporary tables): a relation miss is certain only when the session's
  tracked temporary objects are known (M3-1); feed them to the lookup (or keep misses `Unknown`).
- **SQLite triggers:** a non-TEMP trigger's body resolves unqualified names in the trigger's own
  schema, not the connection's `temp, main, …` order; the builder uses the search order (a carry
  for the trigger-aware lookup).

## m5-t21-fr2 — review fix round 2 (supersedes the m5-t21-fr1 points named below)

(Re-review of `c2fc3c0d`. Tests in `sql-resolve/tests/dialect_deltas.rs`.)

- **N1 (regression): subqueries reading outer aliases.** Fix round 1 applied the clause rule to
  the first scope only, so a subquery reading an alias of an outer level was `Missing` on valid
  SQL. An outer scope now applies its clause's rule **for a name inside an expression** (never
  the bare-name rule): SQLite WHERE, GROUP BY, HAVING and ORDER BY read the input columns first,
  then the aliases; MySQL/MariaDB HAVING, ORDER BY and GROUP BY, and the select list (earlier
  aliases only), are not pinned for a subquery: a name that is both an alias and an input column
  is `Unknown`, an alias alone is the output; MySQL's WHERE never shows aliases; PostgreSQL never
  shows output names to a subquery. Test `subqueries_read_outer_aliases_by_the_outer_clause`
  (SQLite `WHERE EXISTS (… k = q)`, `HAVING (SELECT q)`, MySQL `HAVING (SELECT q)` and `ORDER BY
  (SELECT q)`, the reviewer's MySQL 8.4 cases).
- **Correction of `m5-t21-fr1` I2 (c):** SQLite's ORDER BY and GROUP BY never read an **outer
  query**: a name written directly there that is neither an input column nor an alias of the
  level is `Missing`; reached from a subquery inside them it is `Unknown`. A trigger's
  `NEW`/`OLD` rows are not an outer query: they stay visible there (minor below).
- **N2: MySQL HAVING and qualified GROUP BY columns.** MySQL matches GROUP BY columns by field
  name, so the HAVING order reads the last part of every column-reference grouping element
  (`GROUP BY b.y` groups `y`); any grouping element that is no column reference makes the order
  unpinned (`Unknown` on a double match). Supersedes fr1 I2 (d)'s "a bare GROUP BY name". Test
  `mysql_having_reads_qualified_group_columns`.
- **Minor: trigger rows in SQLite's closed clauses.** `CREATE TRIGGER … BEGIN INSERT INTO u
  SELECT k FROM u ORDER BY NEW.x; END` is valid (NEW/OLD resolve at the first name context): a
  qualified name that misses in a closed ORDER BY/GROUP BY goes on to the trigger's rows (a new
  `Clause::TriggerRows` scope). Test `sqlite_order_by_in_a_trigger_body_sees_the_trigger_rows`.

### Task 37 C-R1 rows added (subqueries reading outer aliases; tables `b(x, y)`, `u(k)`)

| Statement | MySQL/MariaDB | SQLite | PostgreSQL |
|---|---|---|---|
| `SELECT x AS q FROM b WHERE EXISTS (SELECT 1 FROM u WHERE k = q)` | error | output `q` | error |
| `SELECT x AS y FROM b WHERE EXISTS (SELECT 1 FROM u WHERE k = y)` | input `b.y` | input `b.y` | input `b.y` |
| `SELECT x AS q FROM b GROUP BY x HAVING (SELECT q) > 1` | output `q` (verified, 8.4) | output `q` | error |
| `SELECT x AS q FROM b ORDER BY (SELECT q)` | output `q` (verified) | output `q` | error |
| `SELECT x AS y FROM b ORDER BY (SELECT y)` | not pinned (resolver: `Unknown`) | input `b.y` | input `b.y` |
| `SELECT x AS y FROM b GROUP BY b.y HAVING y < 15` | input `b.y` (verified) | input `b.y` | input `b.y` |

## m5-t23 — the classifier's own-tree walk and the own kinds

The classifier-side record is ADR 0005 `## m5-t23` (golden, move, second opinion, combiner, PG
cross-check, C-M5-4). This section records what Task 23 reads of the own parser.

### The walk (`sql-safety/src/backend/own.rs`, R-M5-32)

- `OwnWalk` implements `sql_syntax::visit::VisitExhaustive`: `leave`, `visit_error` (a doubt,
  `ParseError`) and all 350 node-kind methods, generated once into an explicit table (one line
  per kind, `visit_<kind>(<Node>) => <Rule>`) that a macro expands; a node kind the generator adds
  later does not compile until it is placed. Rules: `Statement` (70 kinds: the base effects of the
  kind's `own_kinds.toml` row, exact at the top, every kind sharing the node when nested; temporary
  tables, CTAS queries, account `DROP`s, `ALTER|RENAME USER|ROLE`, `EXPLAIN ANALYZE`, `VACUUM
  INTO`, PRAGMA by name and form, `CALL` as a procedure, `INSTALL|UNINSTALL`, a data change
  nested under a top `SELECT`), `Procedural` (22: stored-program control flow, a doubt outside a
  routine, trigger, event or compound body), `Call` (SAFE-03 on the name; MariaDB's
  `NEXTVAL|SETVAL|LASTVAL` are a sequence advance by name), `Lock`, `IntoTable`, `IntoFile` (2),
  `IntoVars`, `Operators` (`:=` outside a `SET`), `Sequence` (`NEXT|PREVIOUS VALUE FOR`),
  `Password`, `SetScope` (`GLOBAL|PERSIST|PERSIST_ONLY`, `@@global.`/`@@persist.`), `Unknown` (5:
  `UNKNOWN_STMT`, `MISSING_EXPR`, `UNKNOWN_ALTER_ACTION`, the two fragment roots; Strict never
  accepts them, the rule is the walk's own line of defence) and `Structure` (243: no effect of
  its own; its children are read).
- `own_visitor_reaches_every_node_kind_in_the_corpus` (`tests/own_coverage.rs`): over the
  MySQL/MariaDB/SQLite grammar goldens and `ok` probes, the read corpus and the SAFE-06 rows,
  rowan's own preorder counts each accepted tree's node kinds and the walk's record must hold
  every one as many times, each with exactly one rule, none `Unknown` (≥ 1,000 accepted
  statements, ≥ 200 node kinds).
- Optimizer hints (T15 carry): every `/*+ … */` of the tree through `sql_parser::mysql_hints`,
  attached or not: each `SET_VAR` is a `HintSetVar` reason naming the variable (the policy
  decides it, as for the pre-scan's); a `HintError` is a doubt (`EffectsUnknown`).

### `data/<dialect>/own_kinds.toml`

MySQL, MariaDB (MySQL's rows plus `CreateSequence`/`AlterSequence`) and SQLite: each own kind's
`report::StmtKind` is the one sqlparser's statement table gives the same statement (`VALUES` and
`TABLE` are `Select`; `Replace` and `LoadData` are `Insert`; `Describe` is `Show`; `Release` is
`Savepoint`; `CreateUser`/`CreateRole` are `Grant`), so the combiner compares kind to kind.
PostgreSQL's table is the cross-check's: kinds only (effects `UNKNOWN`; libpg_query stays the
authority), each the PG backend's kind for the libpg_query node of `pg_supported_kinds.toml`.

### Grammar gaps the own backend meets (fail closed)

Owners: Task 20 checks acceptance on the servers; the grammar tasks' rules fix them.

- On the read corpus (pinned in `own_backend.rs` `OWN_READ_GAPS`): `JSON_TABLE(… COLUMNS …)`
  (T15's recorded gap), `SHOW COUNT(*) WARNINGS` (T16's recorded gap), MariaDB `SHOW AUTHORS`,
  `SHOW CONTRIBUTORS`, `SHOW LOCALES` (outside `grammar::mysql::utility`'s `SHOW` list; new).
- MariaDB `ANALYZE <dml>` (T16's recorded gap): after the switch it is `Unknown`, where T28's
  ruling reads it as the bare DML on the interim path.
- MariaDB `RETURNING` is classifier-unsupported in T15's grammar (Strict refuses): `Write` →
  `Unknown` after the switch.
- SQLite `x op ALL|ANY (subquery)` is refused, rightly (the server has no quantified comparison);
  the M3 read corpus holds two such entries that sqlparser over-accepts.

## m5-t22 — statement effects, resolve modes, touched objects and the M8 facade

(Task 22: `crates/sql/sql-resolve/src/{effects,context,touched,facade}.rs`, `lib.rs` exports
(named); tests `sql-resolve/tests/{effects,context,touched,facade}.rs` with `tests/t22/mod.rs`,
`tests/seams.rs` (the two T22 stub tests replaced, below), and
`sql-safety/tests/touched_cross_check.rs` (deviation 1). SQL-SEM-02, SQL-RES-04, SQL-RES-05 own
tree, P-4.)

### What is built

- **`stmt_effects(stmt, d)` / `stmt_effects_in(stmt, d, ident)`** read one statement's tree
  (never its `StmtKind`) into `StmtEffects { delta, undo, session, txn, unknown }`:
  - catalog ops per the T5 producer rules: `CREATE TABLE` (columns: stored names, PostgreSQL
    folded; type text; `NOT NULL`/primary key/default/identity/generated), `CREATE TABLE … AS`
    and PostgreSQL `SELECT … INTO` (columns from the query's output names: an alias or a plain
    column reference only, else `None`), views and materialized views (column list, then output
    names), `CREATE SCHEMA` (PostgreSQL schema elements land in it), routines (name only),
    sequences, types/domains, SQLite virtual tables (columns `None`), `ALTER TABLE` (add/drop
    column, column type, rename, `SET SCHEMA`), `ALTER … SET SCHEMA`, MySQL `ALTER VIEW`,
    `RENAME`/`RENAME TABLE`, `DROP` (by the kind words; `CASCADE` adds `UnknownScope { None }`),
    `COMMENT ON` a relation; `EXPLAIN` adds its statement's effects only when it runs it (below);
  - `undo`: what a rollback leaves (every touched name `Drop` + `UnknownScope`, T5's rule), built
    at read time because the fold has no identifier context to key a renamed name;
  - `session`: PostgreSQL `SET [SESSION|LOCAL] search_path` / `SET SCHEMA` (listed schemas, a
    string read with the server's list syntax), `SearchPathUnknown` for `TO DEFAULT`, `RESET
    search_path|role|SESSION AUTHORIZATION`, `SET ROLE`, `SET role = …`, `SET SESSION
    AUTHORIZATION`, `$user`, `FROM CURRENT`, a `set_config` or `pg_reload_conf` call; MySQL
    `USE`; SQLite `ATTACH`/`DETACH`; `TempSchemaUsed` for a PostgreSQL temporary create;
  - `txn`: `BEGIN`, `COMMIT` (`AND CHAIN` begins again), `ROLLBACK`, `SAVEPOINT`, `ROLLBACK TO`,
    `RELEASE`, each with the dialect's rule (`undoes_ddl`: PostgreSQL, SQLite; never
    MySQL/MariaDB, whose DDL commits implicitly; `undoes_settings`: PostgreSQL);
  - **unknown** (`unknown: true` and `UnknownScope { None }`): a tree with an `ERROR`,
    `UNKNOWN_STMT`, `UNKNOWN_ALTER_ACTION`, `MISSING_EXPR` or lexer-error node or a node that
    misses a required child (Strict's second line: Tolerant repairs leave no node), PostgreSQL
    `DO`, `CALL`, `EXECUTE`, `CREATE EXTENSION`, `DROP EXTENSION|SERVER|…`, `CREATE|ALTER EVENT`,
    compound and procedural statements, admin statements, `DISCARD ALL|TEMP`, `RESET ALL`, `SET
    standard_conforming_strings`, MySQL `SET … sql_mode` (they change how later statements lex),
    an unreadable `EXPLAIN` option, and every statement node the reader does not list.
- **`client_command_effects(text, flavor)`**: psql/mysql/sqlite3 commands that only print,
  format, set client variables, change the delimiter or end a statement change nothing; every
  other one (`\c`, `\i`, `\gexec`, `source`, `.open`, `.read`, …) is unknown.
- **`fold_effects(start, before, mode)`**: Playground answers `start`; Script folds deltas (each
  with the search path in force when it ran, `StmtContext::delta_paths`), the search path and
  current database, `effects_unknown`, and transactions (a rollback appends the `undo` of every
  delta since its `BEGIN`/savepoint; settings roll back to the `BEGIN`/savepoint state; `SET
  LOCAL` ends at the transaction's end and does nothing outside one; SQLite `ATTACH` inside a
  transaction makes the path unknown; an attached schema is an `UnknownScope`, never empty).
  PostgreSQL's listed path is built as the server does: the session's temporary schema first
  unless listed, `pg_catalog` next unless listed (`must_exist`), then the listed schemas; an
  unknown current path makes it unknown.
- **`overlay_view(base, ctx)`** builds the `OverlayView` with each delta placed under its own
  path and answers `ctx`'s path when the file set it (`StmtContext::path_from_file`).
- **`touched_objects(stmt, d, pinned, cat)`** (module docs of `touched.rs`): `TouchedObjects {
  objects (access Read/Write/Ddl/Call, kind, name as written, resolved through the pinned
  session, range, certain), columns (qualifier, name or `*`, role), incomplete (why, where),
  reads_other_tables_in_write, explain_only, external }`; `unknown()` is incomplete; there is no
  `Default`.
- **`touched_objects_for_text(text, d, pinned, cat, pool)`**: split (Execution, no client
  flavor), Strict parse per statement on `ParsePool::run_blocking`, one entry per statement.

### Decisions

- **Effects are for resolution, not safety.** DML and queries rename nothing (SEM-02 step 5); a
  user function, trigger, rule or event may do DDL or `SET` anything and is not followed: the
  classifier answers for what a statement may do. The facade is stricter (below).
- **Unknown keeps hits.** The T5 overlay keeps a base relation's hits after a marker; an effect
  that changes a relation in a way the op set cannot say (`ALTER COLUMN … SET DEFAULT|NOT NULL`,
  `MODIFY`, `CHANGE`, `RENAME COLUMN`, an unknown action, `ON COMMIT DROP`, `IF NOT EXISTS` over a
  table the fold cannot see) makes **that** relation unknown with `Drop` + `UnknownScope`
  (column order and nullability feed `QueryShape` and lint, so a guess is worse than `Unknown`).
  Constraints, owners and table options change no name and are not ops (the overlay already
  answers a file-created relation's foreign keys `Unknown`); a dropped extension's or a `CASCADE`
  drop's members may stay `Found` (no op can name them: completion may offer a dropped name; no
  `Missing` is ever wrong).
- **Keys need the connection's `IdentCtx`.** `stmt_effects(stmt, d)` keeps the plan's signature
  and keys with a context that pins nothing server-dependent (MySQL/MariaDB
  `lower_case_table_names` unknown, no PostgreSQL encoding): a MySQL table or database name and a
  non-ASCII PostgreSQL name become `UnknownScope`. `stmt_effects_in` takes the catalog's.
- **A `ROLLBACK` or `COMMIT` with no `BEGIN` in the file** may end a transaction the session
  opened before it: PostgreSQL and SQLite undo every file delta (`Unknown`), and PostgreSQL makes
  the path unknown unless the file set it (a pinned `SET LOCAL` may end there).
- **Touched objects fail closed.** Every node is visited; every `QUALIFIED_NAME` is classified by
  its parent, and an unclassified one is a read that makes the list incomplete. Opaque clauses
  (admin statements, partition bounds, exclusion constraints, SQLite module arguments, identity
  options, `ALTER COLUMN` option runs, `SUPPORT f`), dynamic SQL (`DO`, `EXECUTE`, `PREPARE …
  FROM`), cursors (`FETCH`, `MOVE`, `OPEN`), unparsed or repaired nodes, unreadable names
  (`U&"…"`), names of four parts or more, MySQL/MariaDB executable comments, and statements that
  touch unnamed objects (`CREATE EXTENSION`, `DROP … CASCADE`, `DROP EXTENSION|SERVER|…`,
  `TRUNCATE … CASCADE`, `VACUUM`/`ANALYZE`/`REINDEX` without targets, SQLite `PRAGMA`) make it
  incomplete. Write targets include every table before `SET` (MySQL multi-table), every table
  after `DELETE … FROM` (a MySQL target that is an alias names the table already written),
  `LOCK`, and every table of a query with a locking clause (`FOR UPDATE|SHARE` need the UPDATE
  privilege). DDL targets written as plain names are DDL objects too (`CREATE SCHEMA s`, the
  schema of `… SET SCHEMA s`, the new name of `RENAME TO n`, an index's name, MySQL `ALTER
  DATABASE d`); objects are listed in text order. Routine, trigger and event bodies are walked (a
  superset). CTE names are scoped
  lexically and conservatively: a write target is never a CTE, a body sees only earlier siblings
  (and itself under `RECURSIVE`), PostgreSQL folds both names and other dialects need identical
  text; a doubtful name is a table.
- **PostgreSQL attribute notation (T21 C1).** `q.f` is a call of `f` unless the catalog proves
  `f` a column of the one table `q` names at the nearest query level (`certain: false` without
  that proof; `certain: true` when the relation is known and has no such column); `(x).f` and
  three-part references are uncertain calls. The grammar's own `pg_catalog` calls (`TRIM` →
  `btrim|ltrim|rtrim`, `EXTRACT`, `POSITION`, `SUBSTRING … FROM`, `OVERLAY … PLACING`, `AT TIME
  ZONE` → `timezone`, `LIKE … ESCAPE` → `like_escape`, `SIMILAR TO` → `similar_to_escape`, `IS
  NORMALIZED`) are calls; `OPERATOR(s.op)` and a `TABLESAMPLE` method are calls.
- **Resolution** (no Task 21): the pinned session's path, else (MySQL/MariaDB) its database,
  else the view's; the first `Found` wins only when no earlier entry answered `Unknown`, with
  T21's PostgreSQL exemption (a name not starting with `pg_` is never in `pg_catalog`); qualified
  names through `probe_relation`; a PostgreSQL three-part name only in the pinned database.
  Functions: a qualified call by lookup; an unqualified PostgreSQL call is `Found` only when
  exactly one schema of the path has candidates and none answered `Unknown` (overloads compete
  across the path); elsewhere `Unknown`.
- **The facade never lets the text steer resolution.** After a statement that may change the
  session or the catalog (its effects are not `leaves_context_unchanged`, it calls anything, or
  it was not read), every later statement resolves nothing and is incomplete
  (`ContextChanged`). A text past `Limits::STRICT.max_bytes` is `Err(TooComplex)`; an executable
  comment outside every statement makes every entry unknown. `TouchedError` is now
  `{TooComplex, PoolFailed}` (`NotImplemented` and `ParseError` went with the stub: a statement
  that does not parse is an unknown entry, never an error of the whole text).
- **`explain_only`** marks an `EXPLAIN` that does not run its statement (ANALYZE absent or
  `false|off|0|no`); a quoted option name (`("ANALYZE")`) is compared ASCII-caselessly (T14b
  carry), and an unreadable value counts as running it.

### Deviations

1. **The cross-check test lives in `sql-safety`** (`tests/touched_cross_check.rs`, the plan's
   name `own_tree_touched_is_a_superset_of_the_pg_path`): `sql-resolve` cannot reach libpg_query
   or `sql-safety`, dev edges included (`ResolveBelowSafety`). On the SAFE-06 PostgreSQL rows and
   the PostgreSQL read corpus: 435 statements compared, 414 read in full by the own tree, no
   PG-path object missing (`HV-FACT T22 touched_cross_check compared=435 complete=414`). Its
   first run found the grammar's `pg_catalog` calls (`btrim`, `extract`, `position`,
   `substring`, `like_escape`), now recorded.
2. **`StmtContext` gained `delta_paths` and `path_from_file`** (context.rs, two fields):
   placing unqualified ops under the path in force needs them; Task 21's lookups read
   `session.search_path` unchanged.
3. **`StmtEffects` gained `undo`, `session`, `txn`, and `TouchedObjects` was reshaped** (no
   consumer outside the crate): T1a's `objects`/`complete` became RES-05's shape, with
   `incomplete` reasons.
4. **The plan's "→ Found" for COMPL-49** is checked through the overlay (`touched_objects` over
   `overlay_view`, then `probe_column`): `resolve_name` is Task 21's, not on `m5` yet.

### Carries

- **Task 25:** call `stmt_effects_in` with the snapshot's `IdentCtx`; build the overlay with
  `overlay_view(base, &ctx)`; fold client commands with `client_command_effects`. A
  catalog-aware fold could keep `CREATE TABLE IF NOT EXISTS` over a missing table as a create
  (today `Unknown`).
- **Task 26/27 (classifier):** `touched_objects` lists what is written in the statement; stored
  code (triggers, defaults, checks, index expressions, view bodies, rules, `ON DELETE CASCADE`)
  is not listed, and user operators and casts are not calls here (SAFE-03, catalog-resolved).
- **M8:** deny (or treat as touching anything) on `!is_complete()`, on an unresolved object under
  an object-scoped rule, on any call it has not vetted (`certain: false` included), and on
  `external`; call the facade only with the session's real lexing modes. Columns carry roles and
  written qualifiers; their relation comes from Task 21's resolver (`QueryShape` for `*`).
- **Task 41:** the result tab's single read relation is `reads()` of the statement.

## m5-t22-fr1 — review fix round 1 (supersedes the m5-t22 points named below)

(Hostile review of `e1c3ca3a`: REQUEST CHANGES. Tests: `sql-resolve/tests/review_fr1.rs`; each
critical test failed before its fix.)

- **C1: an unreadable setting name is unknown.** `SET U&"search_p\0061th" = …`, `SET
  U&"r\006fle" = …`, `RESET U&"…"`: the name may be `search_path`, `role` or `client_encoding`,
  so the effects are unknown (the facade unpins every later statement) and the statement is
  incomplete. `touched.rs` no longer skips an unreadable name in any position (it was silent
  where the position was not an object: `SET`/`RESET` targets, types, `*` qualifiers).
- **C2: a client-encoding change is a context change.** MySQL/MariaDB `SET NAMES`, `SET
  CHARACTER SET|CHARSET`, `character_set_client` in any form (`@@`, `@@session.`), PostgreSQL
  `client_encoding` (`SET`, `RESET`, `SET NAMES`) and any `set_config` call make the effects
  unknown: after it the server re-lexes the rest of the text in the new encoding (a gbk/SJIS
  0x5C trailing byte ends a string early, `SET NAMES gbk; SELECT '丁\'; DROP TABLE orders; -- '`),
  so every later statement of the facade is unresolved and incomplete. **Carry C-M5-6 (Task 26,
  the execution splitter and Run):** after a client-encoding change in the same text, Hacivat's
  lexing of the later statements is not the server's; the classifier must treat the remainder
  as unknown and high risk, and Run must not split or send it on Hacivat's reading.
- **C3: MySQL multi-table DELETE targets resolve through their references.** `DELETE FROM a
  USING orders AS a, …` writes `orders` (the target names a `USING` reference by alias or table
  name, exact text); `DELETE x FROM t AS x …` names a reference after `FROM` (by alias or by the
  table's name), all of them written already. A target that names no reference is incomplete
  (`UnresolvedTarget`). PostgreSQL's `DELETE FROM a USING b` is unchanged (`a` is the table).
  `every_parser_golden_walks` now checks that each DML target (INSERT, UPDATE before `SET`,
  DELETE through MySQL's aliases, MERGE, TRUNCATE), read independently of the walker, is
  written; a mutation (DELETE targets read as reads) fails it.
- **C4:** a field access, a `TABLESAMPLE` method, a column list, a `*` qualifier or an
  operator's schema that cannot be read makes the list incomplete.
- **C5:** MySQL privilege levels: `db.*` is a DDL target (the schema `db`); `*.*` and `*` are
  incomplete (`ImplicitObjects`).
- **I1: locking clauses** cover every table of their query level, derived tables and `LATERAL`
  subqueries included, and every operand of a set operation (MySQL `… UNION … FOR UPDATE`);
  `OF x` covers only the item `x` (a table, or the derived table holding the table). A scalar
  subquery is not covered. (Supersedes m5-t22's "the query's own FROM items".)
- **I2: ruling R-M5-74.** In the facade, a statement that may run stored code (a write, whose
  triggers and rules run; a read of a view, a foreign table or a relation whose kind is not
  known; a call; a type used; anything incomplete) may have moved the search path from inside a
  body: every later statement's **unqualified** names are unresolved and the list incomplete
  (`ContextChanged`); qualified names stay resolved. A change of the session or the catalog
  (non-trivial effects) still unpins everything. This replaces m5-t22's "any call unpins
  everything". `TouchedObject::relation_kind` carries the catalog's kind of a resolved relation.
  Facade only: the editor's resolution is unaffected.
- **I3: types are objects** (PostgreSQL): every `TYPE_REF` name (casts, column and parameter
  types, a domain's base, typed literals) is a `Use` of a `Type`, resolved through the catalog
  (qualified in its schema, else the first schema of the search path that has it, no earlier
  entry unknown); one that does not resolve makes the list incomplete (`UnresolvedType`). A
  closed list of `pg_catalog` built-ins (`is_pg_builtin_type`, unqualified or `pg_catalog.`) is
  exempt. MySQL/MariaDB and SQLite type names are the server's own and are not objects.
- **I4: sequence functions.** PostgreSQL `nextval('s')`/`setval('s', …)` write and
  `currval('s')` reads the sequence named by a literal (`'s'` or `'s'::regclass`, read with the
  server's name syntax); MariaDB `NEXTVAL(s)`/`SETVAL(s, …)` write, `LASTVAL(s)` and `PREVIOUS
  VALUE FOR s` read. A non-literal sequence and PostgreSQL `lastval()` are incomplete
  (`UnknownSequence`).
- **I5: principals.** Role grants (`GRANT|REVOKE` without `ON`), `CREATE USER|ROLE`, `ALTER USER`
  (and a grantee with `IDENTIFIED …`), `DROP USER|ROLE|GROUP`, `RENAME USER`, `SET PASSWORD` are
  incomplete (`Principal`); **M8 gates them by statement kind**, never by the object list.
- **Minors.** PostgreSQL Script fold: `SET LOCAL` with no `BEGIN` in the file, and a `ROLLBACK
  TO` a savepoint the file opened without `BEGIN`, make the search path unknown (the session may
  or may not have a transaction open), as `COMMIT`/`ROLLBACK` without `BEGIN` did (supersedes
  m5-t22's "`SET LOCAL` outside a transaction does nothing"). `GRANT … ON t` (no kind word) is a
  table (the kind words are read up to the first object). `NOTIFY`/`LISTEN`/`UNLISTEN` are
  incomplete (`SideEffect`). The cross-check excuses a PG-path read only for a name the own tree
  reads as a CTE reference in scope (`cte_references`, doc-hidden); 435 compared, 408 complete
  (the new type, sequence and side-effect rules make 6 more incomplete). Tests pin
  `TouchedError::PoolFailed` (a catalog that panics inside the job) and a per-statement limit
  (`TooComplex`, the statements around it still read).
- **PostgreSQL `SELECT … INTO t`** is `classifier_unsupported` in Strict (Task 13's grammar), so
  the facade answers it unknown; the editor's tolerant tree reads it (effects and touched
  objects as m5-t22 says). m5-t22's list of what the facade reads is corrected accordingly; no
  grammar change.

## m5-t22-fr2 — review fix round 2 (supersedes the m5-t22-fr1 points named below)

(Re-review of `0f1a0d1e`: two critical findings left through the facade rule. Tests:
`sql-resolve/tests/review_fr2.rs`; R1, R2 and I-a failed before their fixes.)

- **R-M5-74, amended (controller).** In the facade, after any statement that is **incomplete**
  or **may run stored code** (a write, whose triggers and rules run; a read of a view, a foreign
  table or a relation whose kind is not known; any call; a type used that is not exempt), every
  later statement is unresolved and incomplete (`ContextChanged`), **qualified names
  included**: stored code can change `client_encoding` (the rest of the text then lexes
  differently, C-M5-6), not only `search_path`. This supersedes fr1's "later unqualified names
  only"; the `UnqualifiedUnknown` pinning is gone. A plain table read (a table, a partitioned
  table, a materialized view) still leaves the next statement pinned.
- **R1.** A call whose name cannot be read (`U&"set_c\006fnfig"(…)`) may be `set_config`: its
  effects are unknown, and an incomplete statement ends the pinning (above). `FETCH`/`MOVE` run
  a cursor's query nobody can see here: unknown effects (they were "no effect").
- **R2.** A write to `pg_settings` (any qualification) sets a setting, `client_encoding` and
  `search_path` included: unknown effects. Calls end the pinning (R-M5-74 above), so `SELECT
  public.fmt(null); <attack>` and MySQL `SELECT app.f(); <attack>` leave the attack text
  incomplete.
- **I-a: the type exemption** (supersedes fr1's closed list of built-ins). Exempt are only the
  grammar's keyword types, unquoted (`int`, `integer`, `smallint`, `bigint`, `real`, `float`,
  `decimal`, `dec`, `numeric`, `boolean`, `bit`, `char`, `character`, `varchar`, `nchar`,
  `time`, `timestamp`; PostgreSQL maps them to `pg_catalog` itself, and the multi-word forms
  `double precision`, `character varying`, `interval` hold no name), and names qualified with
  `pg_catalog`. A plain name (`text`, `json`, `bool`, `date`, `regclass`, a quoted `"int"`)
  resolves through the pinned path like any type (an earlier schema or `pg_temp` can shadow
  it: with the path `public, pg_catalog` and a domain `public.text`, `'x'::text` is
  `public.text`); unresolved, it makes the list incomplete. Over the seed's unloaded
  `pg_catalog` plain built-in names are therefore unknown: the cross-check now reads 435
  statements, 399 complete.
- **Minor.** PostgreSQL `SET NAMES` and MySQL `SET CHARACTER SET DEFAULT` are refused by Strict
  today (so the facade already answers unknown, and the editor's tolerant tree reads them as
  unknown effects); `encoding_forms_strict_refuses_stay_context_changes` pins that they stay
  context changes whatever the grammar later reads.
- `lib.rs`'s crate doc no longer describes Task 22 as a stub (stale after the T21 merge).

## m5-t22-review-carry (controller, from the Task 22 hostile review)

- **Row-level security (carry C-M5-8 → Task 25, M8, catalog introspection):** R-M5-74 keeps a plain table read pinned, which assumes the read runs no session-changing stored code. In PostgreSQL a read of a table with row-level security enabled (reader not the owner, no BYPASSRLS) runs the policy's USING expression, which may call a function that runs `set_config('client_encoding' | 'search_path', …, false)`. `RelInfo` does not record `relrowsecurity`/`relforcerowsecurity` today, so an RLS table can't be told from a plain one. Required: record both flags in `RelInfo`; treat a read of a table with RLS enabled, or with RLS status unknown, as stored code (R-M5-74's `Pinning::Nothing` for later statements). Until then the facade assumes no session-changing policy functions on plain reads.
- **Operator shadowing (with SAFE-03):** if the pinned path puts a user schema before `pg_catalog`, a user operator (`=`, `~`, …) can run on a plain read; the same rule applies once operators are resolved.
- User base types' output functions run when a column of that type is read (C only in practice); foreign-table partitions or inheritance children run FDW code (postgres_fdw restores the GUCs it changes). Both are noted, not acted on in M5.

## m5-t20-fr2 — first CI evidence: oracle fixes and the dangerous rows' grammar fixes

(Task 20 fix round 2, from CI run 46853892527: `docker-full` on `7cc73850`, MySQL 8.0.46 and
8.4.13, MariaDB 10.6.28, 10.11.19 and 11.4.13. Named exceptions: `sql-parser/src/parser.rs`
(two flags), `sql-parser/src/expr.rs` (the `INTERVAL` place, `REGEXP … ESCAPE`),
`src/grammar/mysql/{expr,select,dml,ddl,utility,compound,mod}.rs`, the T15/T16 probe files
(`# ## m5-t20-fr2` blocks and the flipped rows below), the `mysql8.0` probe dialect in
`sql-parser/tests/{mysql_query.rs,support/mysql_stmt.rs}` and `sql-safety/tests/own_coverage.rs`,
the `-- version: 8.0.40` header of `golden/mysql/utility/lock_tables.txt`.)

### The two oracle-safety findings

- **`Com_admin_commands` moved on every line** (5,160–5,708). It counts protocol commands
  (`COM_PING` among them), never an SQL statement (each statement kind counts in its own
  `Com_<statement>`). The MySQL driver sends exactly one `COM_PING` after every server error
  (`hacivat-driver-mysql/src/exec.rs` `settle`, to read the transaction status again), and the
  run's errors are its failed `PREPARE`s, twins and check `DEALLOCATE`s. Fix: the oracle counts
  the server errors it received (`common::t20::Oracle::server_errors`), and
  `prepare_is_never_executed` requires `Com_admin_commands` to move by **exactly** that number
  (one more would be a command the harness did not send); every other counter keeps its
  allowlist. No execution: no `Com_<statement>` counter moved on any line.
- **`PREPARE` answered OK but kept no statement** (MySQL 8.0 and 8.4, 16 statements each: every
  one a `SET GLOBAL|PERSIST|PERSIST_ONLY …` or `SET @@global|@@persist.…`, as `hv_ro`, which
  holds no SYSTEM_VARIABLES_ADMIN; MariaDB answers those with an error). The first `DEALLOCATE`
  found nothing (1243), so nothing was left — the opposite of a leak — and `Com_set_option` did
  not move, so nothing ran. The cause inside the server is not determined (clean room: no server
  source); the facts are observed. Fix: such a `PREPARE` answers `OK-not-kept`, which is no `OK`:
  the broken twin decides (1064 ⇒ accepts, listed in `<line>-accepted-on-error.tsv`; anything
  else ⇒ not comparable), and it is not a leftover.

### The dangerous rows: grammar fixes (each with probe rows per product or version)

Every row of the five dangerous buckets (28 on 8.0, 34 on 8.4, 50 on each MariaDB) is fixed in
the grammar from the server's answer (1064 on the lines named), never by a listing:

- **Every line:** `SELECT INTERVAL 1 DAY` (an `INTERVAL expr unit` stands only as `+`/`-`'s right
  operand, `DATE_ADD|DATE_SUB|ADDDATE|SUBDATE`'s interval argument, before `+`, or in a window
  frame bound: `Parser::allow_interval`, `check_interval_place`); `COUNT (*)` (without
  IGNORE_SPACE a built-in aggregate's name with a space before `(` is a plain function name: no
  `*`, no `DISTINCT`); `ROW_NUMBER()`/`RANK()` and every window function without `OVER`;
  `REGEXP|RLIKE … ESCAPE` (only `LIKE` has one); `X'…'` with an odd number of digits (a lexer
  error; `0xABC` stays a number); `a COLLATE binary` (the reserved word; a quoted `binary`
  reads).
- **MySQL 8.0 and 8.4:** `JSON_ARRAYAGG(DISTINCT …)`; `DEFAULT (SELECT 1)` (on MariaDB too, where
  it answered early); `PAGE_CHECKSUM`, `TRANSACTIONAL` and `PARTITION BY SYSTEM_TIME` (MariaDB's);
  `IDENTIFIED BY PASSWORD '<hash>'` and the `PASSWORD()` function (removed in MySQL 8; MariaDB's);
  `KILL HARD|SOFT|USER|QUERY ID`, `FLUSH USER_STATISTICS` (and the other `*_STATISTICS`),
  `INSTALL|UNINSTALL SONAME`, `RESET QUERY CACHE` (MariaDB's).
- **MySQL by version:** `SHOW BINARY LOG STATUS` is 8.2+ (`mysql_since`); MySQL 8.4 removed `SHOW
  MASTER STATUS`, `SHOW SLAVE STATUS`, `RESET MASTER`, `PURGE MASTER LOGS` and `LOCK … LOW_PRIORITY
  WRITE` (`mysql_before(8, 4, 0)`: MariaDB keeps them; an unknown MySQL version is
  classifier-unsupported, fail closed, as every gate).
- **MariaDB 10.6, 10.11 and 11.4:** `ALTER TABLE … DROP CHECK`; `REPLACE 'old'` and `RETAIN CURRENT
  PASSWORD` (ALTER USER, SET PASSWORD); functional key parts `((a + 1))`; several roles in `CREATE
  ROLE` and in a role `GRANT`; the account options `DEFAULT ROLE`, `FAILED_LOGIN_ATTEMPTS`,
  `PASSWORD_LOCK_TIME`, `COMMENT`, `ATTRIBUTE`, `IDENTIFIED BY RANDOM PASSWORD`, `IDENTIFIED WITH
  plugin BY`; `INSTALL|UNINSTALL COMPONENT`, `RESET PERSIST`, `SHOW EXTENDED …`, `SHOW REPLICAS`
  (MySQL 8.0.22+), `XA RECOVER CONVERT XID`; a derived table without an alias or with a column
  list; the cast types `DOUBLE PRECISION`, `JSON`, `REAL`, `YEAR`, `FLOAT(n)`; `LAG|LEAD` with a
  default (three arguments); `VALUES(col)` outside `ON DUPLICATE KEY UPDATE` (`Parser::odku`);
  `DEFAULT 1 + 1` (MariaDB's `DEFAULT` takes one primary too).
- **Stored programs:** `HANDLER` in any body (a procedure holding one answered
  ER_SP_BADSTATEMENT, 1314, early on every line; it was refused in functions and triggers only).

Probe rows changed with this evidence (they were Inferred): `CREATE USER u DEFAULT ROLE r COMMENT
'x'`, `CREATE ROLE r, 'w'@'%'`, `GRANT r1, r2 TO u` (now MySQL `ok`, MariaDB `err`); `SHOW MASTER
STATUS`, `SHOW SLAVE STATUS`, `RESET MASTER`, the `LOW_PRIORITY WRITE` `LOCK TABLES` (MariaDB and
`mysql8.0` `ok`, `mysql8.4` `err`; the new `mysql8.0` probe dialect is MySQL 8.0.40); the procedure
holding `HANDLER` (`err`).

### The early answers (`early-answers.tsv`, I2)

The 17 statements we accept whose server answered early on some line are listed with their codes
(1415, 1319, 1308 on every line; MariaDB's 1901, 1128, 4161, 1273, 1791, 1272, 1289), each a check
after the grammar's own rules (a label, a condition, a plugin, a collation, a data type, a format,
a result set from a function). The listings carry codes, not messages: each row was checked
against its code's documented message. `DEFAULT (SELECT 1)` and the `HANDLER` procedure left the
list: the grammar now refuses them.

### Not done here (the next dispatch decides)

- The listings are not pinned yet: this branch changed the grammar and the probes, so the first
  run's sets no longer hold; the next `docker-full` writes them, and they are committed from its
  artifact after review (with `<line>-sqlparser-gaps.tsv`: Task 23's opinion is real now).
- The rate gate: 937/933 ‰ on MySQL and 927 ‰ on MariaDB under R-M5-73 at `7cc73850` (the
  we-reject listings are the worklist: `JSON_TABLE`, ALTER TABLE forms, account and SHOW forms the
  grammar does not read). The fixes above move rows from the dangerous bucket to agree-reject;
  they do not close gaps.

### R-M5-81 (controller ruling): the MySQL-family rate gate

The ≥ 980 ‰ rate gate on every MySQL and MariaDB line stays, unweakened (as R-M5-71 for
PostgreSQL); Task 16c (MySQL/MariaDB grammar completeness) closes the gap after Task 16b merges,
with the we-reject listings as its worklist. Until then `mysql_parse_agrees_with_the_server` and
`mariadb_parse_agrees_with_the_server` are `#[ignore = "M5 gate: re-enabled by T16c (R-M5-81)"]`
and run only with `HACIVAT_M5_GATE=1`: `xtask docker test` runs every ignored test with
`--ignored`, so the ignore alone would not take them out of `docker-full`. **Gate tests** (Task 45
/ the M5 gate): `HACIVAT_M5_GATE=1 cargo xtask docker test --set full -p hacivat-exec --test
docker_m5_parse_oracle`. Their security half stays a hard gate in every Docker run:
`the_dangerous_bucket_is_empty_on_every_server` (the dangerous bucket, every not-comparable
statement we accept that no hand-checked list explains, every client error) and
`disagreement_listings_are_pinned` (the exact sets) assert it on all five lines and SQLite; the
two gate tests add only the rate. SQLite's gate (`sqlite_parse_agrees_with_prepare`, 997 ‰) is not
affected.

## m5-t24 — syntax roles and parser fold candidates in `sql-ide`

(UI-EDIT-11 step 2, UI-EDIT-10 step 1. The editor side, the flicker rule and the repaint are in
ADR 0007 `## m5-t24`.)

- **`syntax_roles(p, ctx, range)`** (signature change: the `DialectCtx` is new, the keyword
  table is the dialect's) and **`syntax_roles_in(root, ctx, range)`** over a tree the caller
  holds (the editor's statement trees). One pre-order walk (`rowan`'s event iterator,
  iterative), the `ERROR` depth counted on the way, a token's role from at most three ancestors:
  O(tokens). Roles: `Error` (any significant token inside an `ERROR` node; wins), `Function` (the
  last `NameRef` of a `CallExpr`'s name), `Type` (names and keywords straight under a `TypeRef`,
  not its modifiers), `Cte`, `Alias` (`Alias`/`RowAlias` names, an alias's column names),
  `Label` (`BlockLabel`, `LEAVE`/`ITERATE`, `END LOOP l1`), then `KeywordAsIdentifier` /
  `Name` for any other unquoted word the tree reads as a name (`IDENT`), by
  `keywords::keyword_lookup_at(ctx.id, ctx.version, …)`. New variants `Cte`, `Label`, `Error`,
  `Name` (the enum is `non_exhaustive`); `Table`, `Column`, `Parameter` stay L3's.
- **`folding_ranges(p)`** and **`folding_ranges_in(root)`**: parenthesised groups among one
  node's own children (`(` to the start of its `)`; `Subquery` when a query follows the `(`,
  `ColumnList` for column, alias and table-element lists, new `Parens` otherwise), `CASE … END`
  (`CaseExpr`), `BEGIN … END` among a node's children and `IF`/`LOOP`/`WHILE`/`REPEAT`
  (`Block`), a `VALUES` list of two rows or more (`ValuesRows`). Structural only: whether a
  candidate spans enough lines is the editor's rule (`MIN_FOLD_LINES`), so `sql-ide` needs no
  editor crate. Walk: `descendants()`, O(nodes).
- **F31:** the Task 1a stub test `stub_roles_and_folds_are_empty` is replaced by
  `roles_and_folds_of_a_bare_statement_are_empty` (`SELECT 1` has no role and no candidate); the
  behaviour is pinned by `tests/syntax_roles.rs` (4) and `tests/folding.rs` (3), which fail
  against the stub bodies.
- Both run on a parser stack (the worker's pass, R-M5-25); `hacivat-sql-editor`'s
  `highlight::syntax_l2` asserts it.

## m5-ci-7 — one parse pool per process; two CI races

CI run 46845177202 (m5 3eaef5fd) failed in three jobs. Fixed on `m5-ci-7`.

- **Shots thread leak (Linux and macOS pseudo-screens).** `shots.rs`' thread check: "50 live
  threads after 527 shots, 16 after the first" (Linux), "37 after 1052, 4 after the first"
  (macOS). The growth was the pool size times the console shots: 2 a shot on the 4-core Linux
  runner (17 console shots, +34), 1 on the 3-core macOS runner (32 shots, +33), 4 locally
  (14 cores: 8 → 43 threads after 10 console shots). Cause: Task 18 fix round 1 gave each
  `SqlLanguageService` its own `ParsePool` (`min(4, cores / 2)` `hacivat-parse-N` threads), on
  the reading that the service is one per app. The app makes one per console view and one per
  DDL view, so N consoles started N pools. Each shot's app also left its pool's threads
  running: some holder of the pool outlives the shot in the harness. This fix does not find
  which one. With one shared pool, such a holder keeps the single pool alive and no new
  threads start.
  - **Fix.** `service::shared_pool()`: one pool per process, held through a `static
    Mutex<Weak<ParsePool>>`. Every service takes it at its first `open`; its threads end when the
    last holder drops it, and the next `open` starts a new one. There is never more than one
    pool at a time, and it is still `min(4, cores / 2)` threads. Task 36 still hands the app's
    pool over and replaces this.
  - `THREAD_SLACK` is unchanged.
  - Tests: `every_service_parses_on_one_shared_pool` (`tests/worker.rs`, through the
    `test-support` hook `SqlLanguageService::parse_pool`) and the unit test
    `the_shared_pool_is_one_and_ends_with_its_last_holder`.
  - Local runs (macOS, 14 cores): the 128 console shots went from 8 to 9 threads. Each full
    shard (`--shard 1/2` and `2/2`, 3,022 shots each) went from 4 threads after the first shot
    to 9 after the last.
- **SQLite attach tests on Windows (Task 49).** This is ADR 0008 `## m5-ci-7`.
- **Turkish-locale job: `a_dragged_console_tab_keeps_its_editor_and_session`, "no reconnect"
  (left 2, right 1).** Verdict: **a test race, not a regression.** The test read the driver's
  connect count right after the second console appeared. The just-passed `the same session`
  assertion shows the dragged console kept its session. Locally the count is already 2 at that
  point: the first console's session plus the second console's. On the loaded CI runner it read
  1, because the second console's own connect had not started yet; the fake counts a connect
  when it starts. That connect then landed after the drag and was counted as a reconnect. The
  locale plays no part. The job's `setlocale` warnings show `tr_TR.UTF-8` was not even
  installed for the first steps. The test now waits until the second console's session is
  `Idle` before it reads the count. The console suite passed 41/41 four times, once under
  `LANG=LC_ALL=tr_TR.UTF-8`.

## m5-t30 — the PostgreSQL and MySQL/MariaDB builders, presets and alignment

Task 30 (SQL-FMT-01 steps 1-5; R-M5-19, R-M5-29, R-M5-55, R-M5-69, R-M5-70). `format_range`
is no longer Task 1a's stub: it formats PostgreSQL (and PG-wire), MySQL and MariaDB statements;
every other dialect gets the keyword-case normaliser (SQLite in v1, SQL-FMT-03).

### The pipeline (`build/mod.rs`; binding: `## m5-t29` carry)

Per statement that the range touches, fail closed, any error leaving it verbatim with its
`SkipReason` (the enumerated list R-M5-29 counts: `ParseError`, `VerifyFailed`, `Unsupported`,
`OracleUnavailable`, new `FormatOff` and `CommentUnplaceable`; `NotImplemented` stays in the
append-only enum but is no longer returned):

1. A `-- hacivat-format: off` … `on` region overlapping it → `FormatOff` (the marker is a line
   comment, `--` or `#`, body `hacivat-format: off|on`, ASCII case and blanks ignored; an `off`
   without `on` runs to the end).
2. The parse must be of the statement's text (`SyntaxNode::text() == text[range]`), else
   `Unsupported`; then **Strict**: `validate_strict` Ok (no `ERROR`/`UNKNOWN_STMT`, no parse or
   lexer error, no classifier-unsupported construct), else `ParseError` (`Unsupported` for a
   grammar not written yet).
3. Build (below); a comment before the statement node's first code token or after its last, or
   an emitted-comment count that differs from the statement's comments → `CommentUnplaceable`.
4. Print with the file's dominant EOL.
5. `verify::idempotent` with a reparse (Tolerant parse + Strict validation + build + print) per
   pass; a pass that fails to parse or build → `VerifyFailed` (never applied).
6. `verified_edits(original, stable, KeywordCaseOnly)`: tokens, comments, MySQL call and dot
   spacing, client-command lines, PostgreSQL's fingerprint of the text **as Run sends it**
   (R-M5-69: placeholders rewritten by `scan_params`; "both rejected" passes only for
   keyword-case-and-trailing-blank changes, so a statement libpg_query rejects is never laid
   out), continuations. Any error → `skip_reason()`.

**Between statements** (step 7): only a gap between two *adjacent, both formatted* statements
that lexes as blanks around at most one `;` is rewritten, to `;` + EOL × (blank lines + 1)
(`semicolon_newline`: EOL `;` …); a gap holding a comment, a custom delimiter or a client command,
and any gap next to a verbatim statement, is left alone; a `;` is never added. These edits are
checked once more over the whole text (same tokens, same comments) and dropped if that fails.
`final_newline` (off in every preset) adds one EOL after the last statement's terminator when
the text ends right there.

**Edits never touch** (found here): `minimal_edits` (Task 29) can return an insertion at offset
X next to a re-casing at X..Y; an applier that sorts by start descending (the corpus runner, a
naive editor) applies them in the wrong order and garbles the keyword. `format_range` merges
touching edits into one (`coalesced`), so any application order gives the same text. **Carry
(Tasks 31, 40):** `verified_edits` itself still returns touching edits; a lint fix applier must
merge them the same way or apply strictly in reverse order of `(start, end)` with insertions
after the replacement that starts at the same offset.

**Threading.** Parsing and PostgreSQL's fingerprints block: `format_range` runs on the parse
pool (R-M5-25), never on the UI thread; each fingerprint is a `Format` job (R-M5-28), one per
text, so a classification overtakes a long reformat between statements. Task 40 calls it from a
pool job (carry, with N11: the pool job waits on the oracle queue).

### The builders (`build/core.rs`, `pg.rs`, `mysql.rs`, `align.rs`, `comments.rs`)

- **Elements and gaps.** A node is laid out as its elements (child nodes and code tokens). Every
  comment lies in the gap between two code tokens and is emitted by the shallowest node in which
  it separates two elements: a comment before a node's first code token (or after its last)
  belongs to the parent's gap (alg/13's "deepest enclosing node whose boundaries are adjacent"
  becomes "the node whose two elements it separates": the same placement in the output, and
  each comment is emitted exactly once). Trailing (same line as the element before, up to the
  first own-line comment): a line comment is a `LineSuffix` + `BreakParent` and forces the next
  separator to a line break (unless the next element is `,` `)` `]`, which follow it before the
  break); a block comment stays inline. Leading (from the first own-line comment): each on its
  own line before the element, one blank line before it kept. Optimizer hints are always inline
  after the element before them (they stay next to their keyword). Dangling (`f(/* c */)`) is a
  gap between brackets.
- **Token emission** (step 4): a `WORD` token (the parser's keyword; a word read as a name is an
  `IDENT`) is re-cased only where `verify::check` allows its case to change, computed from the
  same lexer reading (PostgreSQL: any lexer keyword; MySQL/MariaDB/Generic: reserved in every
  server line the context may mean, not next to a `.`). So **non-reserved MySQL keywords stay
  as typed** (`SHOW status`, `ON duplicate KEY UPDATE`, `begin … end IF`): the binding T29 carry,
  no declared-keyword allowance added. Spacing between two tokens on one line is `Sep::Auto`:
  glued before `,` `)` `]` `;`, after `(` `[`, around `.` and `::`, `[` after its operand, a
  prefix operator to its operand, a call's or type modifier's `(` to its name; a space before
  the `(` of `IN`, `EXISTS`, `ANY`, `VALUES`, a column list, a subquery; otherwise as written
  for an unknown `(`; else one space. **MySQL keeps as written** (whatever the layout asks): a
  word and its `(`, a `.` and its neighbours, an executable comment's edges, a label's `:`.
  `needs_space`/`needs_newline` (Task 29) still guard every pair at print time.
- **Verbatim.** Opaque clauses (`PARTITION_OPTIONS`, `ADMIN_STMT`, `PARTITION_BOUND`,
  `MODULE_ARG_LIST`) and, in any node, a run of direct tokens starting at an `IDENT` that is no
  name (the T16 carry: partition clauses, admin arguments, `SHOW STATUS`, `ISOLATION LEVEL read
  committed`) are their source text; so is a variable reference (`VAR_EXPR`: the printer's
  `needs_space` reads `@@session` + `.` as one variable, so it cannot reprint
  `@@session.sql_mode` glued and verification would refuse the statement). Dollar bodies,
  strings, executable comments are single tokens, printed verbatim.
- **Layouts** (step 3). A statement is a group of clause lines; a statement clause is
  `Group(keywords Indent(Line body))`; the select list (and an `UPDATE … SET` list) with two or
  more items has its line breaks in the **statement's** group (each item on its own line when
  the statement breaks; alg/13's width-20 case `a,`/`b`); an `AND`/`OR` chain that is a clause's
  whole body breaks with the clause (alg/13: "`AND` on its own line"), elsewhere it is its own
  group, operators before (or after) the line break, continuation lines at the chain's
  indentation; `( … )` spans are `Group("(" Indent(SoftLine …) SoftLine ")")`; each `JOIN`
  starts a line at clause level with its `ON`/`USING` on the next line, indented (both in the
  statement's group); `CASE` is one line if it fits, else `WHEN`/`ELSE` indented below `CASE`
  and `END` under it; `IN (…)` lists are a `Fill` (a trailing comma counts in its item's width);
  set operators on their own lines, each operand its own group; `WITH`'s first CTE on the
  keyword's line, the others on lines of their own; `CREATE TABLE`'s element list one per line
  when broken; MySQL stored-program blocks (`BEGIN`, `IF`, `CASE`, `LOOP`, `WHILE`, `REPEAT`):
  each `stmt;` on its own line indented, branches and closing words at the block's level, the
  block's `;` glued to its statement (T16 carry). Any other node: its tokens on one line, a list
  of it breaking at its commas with continuation lines indented.
- **Dialect split.** PostgreSQL's and MySQL's trees share the core node kinds, so the layouts
  are one (`core.rs`); `pg.rs` holds `::` and `[`, `mysql.rs` the kept spacing and the blocks.
  **Deviation:** `build/core.rs` is a file beyond the Files line (`build/{mod,pg,mysql}`): the
  shared builder would otherwise live in `mod.rs` beside the pipeline.

### Options and presets (`options.rs`, `presets.rs`; R-M5-19, R-M5-55)

`FormatOptions` has one field per `hacivat-settings` `[format]` option (Task 1c's 16; no
settings option was added: the append-only list needed nothing) plus `preset`, `clause_break`
(the presets' layout rule, no setting) and `max_align_width` (40). Numbers are clamped where they
are read (`line_width()` 20..=1000, `indent_style()` 1..=8 spaces, `blank_lines()` 1..=2), so no
value can upset the printer. `literal_case: None` follows `keyword_case` (FMT-07 lower-cases
`null`). Presets: **Default** (R-M5-19: UPPER, 4 spaces, width 100, trailing commas, `AND`/`OR`
before, one blank line, VALUES matrix on, type and function names as written, final newline
off); **Compact** (tab indent, `ClauseBreak::Always`: every statement broken and each statement
clause keyword on its own line with its body one tab below, alg/13's DBeaver scenario byte for
byte; a clause inside an expression or a DDL statement only when it does not fit); **Aligned**
(Default + aliases, column definitions and `SET` assignments aligned).

**R-M5-70** is documented where users and the app read it: `sql_fmt::options` (module docs),
`build/mod.rs`, and `hacivat-settings`' `FormatSettings` doc comment (doc-only edit, named).
**Carry (Task 42):** the formatter settings' help text says it (MySQL/MariaDB/SQLite result
column names of unaliased expressions follow their text; alias them).

### Alignment (`align.rs`; step 5)

The printer measures (Task 29); this task decides. **"Rows that don't fit" (this task's
rule):** alignment applies only where its rows are on lines of their own: the VALUES matrix
forces one row per line; aliases, `SET` assignments and column definitions use their aligned
form only when the list is broken (`IfBreak` on the list's group), so a list that fits on one
line is never padded; a padded row that then passes the width overflows (alg/13: overflow
allowed), a cell over 40 columns leaves its row out (Task 29's rule). Column definitions force
the list to break when two or more columns are aligned (alg/13's `CREATE TABLE t (id int primary
key, name text not null)` test is short and still aligned). The VALUES matrix: 2..=1,000 rows,
each row `(` cells `)` with a cell = value + comma; above 1,000 rows (FMT-13) or with one row a
plain list (one row per line when broken, unpadded, linear); MySQL `VALUES(` glued as written
gets no matrix. With leading commas the first aligned row is indented by two columns so its
cells line up with the `, ` rows.

### Open layout choices the goldens settle (R-M5-55; T10-fr1 list)

- Where a clause body breaks: on the keyword's line when the whole clause fits, else the
  keyword alone and the body indented below (Compact: always the latter).
- `JOIN … ON`: the join on its own line at clause level, `ON` on the next line indented, when
  the statement breaks (alg/13 "with ON indented"); a short statement stays on one line.
- `name (` vs `name(`: a space before the column list of `INSERT INTO t (…)` and
  `CREATE TABLE t (…)`, `UNIQUE (…)`, `IN (…)`, `VALUES (…)`; glued for calls and type
  modifiers (`count(*)`, `varchar(100)`); MySQL keeps every word-`(` pair as written.
- Compact: tab indent; every statement clause keyword alone on its line.
- Aligned: alias column, column definitions (name, type, rest), `SET` `=` column.
- VALUES matrix: `VALUES` alone on its line, rows indented one unit, cells left-aligned
  (numbers are not right-aligned).
- Type-name case: as written (`type_case` Preserve; most type names are names to the grammar);
  function names as written (`function_case` Preserve); `NULL`/`TRUE`/`FALSE` follow the
  keyword case.
- The select list: one item per line when the statement breaks (two or more items); one item
  stays on the keyword's line when it fits.

### The corpus (Task 10 flip list; R-M5-55)

FMT-01..07, -09, -11..-14 flipped to `active` (the 12 rows T30 owns; FMT-08/-10 were T29's). The
runner (`sql-fmt/tests/corpus.rs`) maps `format.preset`, `keyword_case`, `comma`,
`logical_operator` and `indent` onto `FormatOptions`. The eight text-dump goldens
(`corpus/datagrip/fmt/FMT-0{1..7}.sql`, `FMT-14.sql`) were written with `HACIVAT_BLESS=1` and
checked line by line against SQL-FMT-01 step 3 and R-M5-19 (the T10 carry): keywords upper
(FMT-07 lower, `null` included), identifiers and literals as written, 4 spaces (FMT-06: 2, FMT-02:
tabs), width ≤ 100, trailing commas (FMT-04 leading, the matrix's first row lifted by two),
`AND`/`OR` before (FMT-05: no chain of FX-FMT-01 breaks at width 100, so its golden equals
FMT-01's; the after-style is pinned by `presets.rs`), one blank line between statements, the
VALUES matrix padded (`1,  12.5`), the dollar body of FMT-14 byte for byte; every spec-fixed
property of the rows is still asserted by the runner.

### Tests and facts

`sql-fmt/tests/{pg,mysql,presets,regress_idempotent}.rs` (plan names: `short_select_stays_on_one_line`,
`narrow_width_breaks_per_clause`, `trailing_line_comment_stays_on_its_line`,
`aligned_column_defs`, `error_statement_is_left_verbatim`, `turkish_identifier_untouched`,
`values_matrix_off_above_1000_rows`, `compact_preset_matches_dbeaver_like_goldens`,
`pg_regress_formats_idempotently`, `mysql_corpus_formats_idempotently`; Global Constraint 4:
`minus_minus_never_becomes_a_comment` (PG and MySQL), `continuation_newline_is_kept`; review
probes: comments between every token, a line comment before `;`, MySQL `1--1`, a hint on the
next line; plus the oracle-unavailable fail-closed path, a parse of another text, format-off
regions, CRLF, ranges). `tests/seams.rs`: the stub test is replaced by the seam contract.

- **R-M5-29 / E4** (REL_17_2, release, `--ignored`): **38,190 Strict-accepted statements, 38,190
  formatted (100.0 %), 0 skipped, 0 verification failures**; 21,877 of them changed by the
  Default preset. The same corpus with Compact and Aligned at width 60 (far more breaking and
  aligning): 0 skipped, 0 failures (31,557 and 24,862 changed). The test formats each statement
  alone, re-checks it with `verify::check` (fingerprint included) and formats the output again
  (no edit). About 50 s in release for the three runs.
- **MySQL corpora** (read corpora, the DDL-effects corpus under MySQL and MariaDB, the five
  FX-SPLIT-MY fixtures; all three presets): 757 of 781 statements formatted with Default
  (read/mysql 322/324, read/mariadb 328/334, DDL 49/52 under each), every skip a parse error,
  each output verified against its input and idempotent. The fixtures' low counts (8/19) are
  the test harness's split, which has no mysql-client reading of `DELIMITER` (the editor's
  split has it); the misread statements are refused by Strict, as they must be. The T20 parse corpus
  (`corpus/parse/`) is not in `m5` yet: **carry (Task 20 or the controller)** to add it to
  `mysql_corpus_formats_idempotently`.

**Deviation:** `pg_regress_formats_idempotently` is `#[ignore]`d rather than
`#[cfg(feature = "differential")]`: `sql-fmt` has no such feature and Task 30 makes no manifest
edit (a `cfg` on an undeclared feature is also an `unexpected_cfgs` warning). It needs the
fetched corpus (`cargo xtask fetch-pg-regress`), checks its FNV digest, and runs in the gate's
`--ignored` line (release) and belongs in the nightly `sql-differential` job (**carry,
controller:** add `cargo test --release -p sql-fmt --test regress_idempotent -- --ignored` there).

## m5-t30-fr1 — review fix round 1 (supersedes the m5-t30 points named below)

Hostile review of `c7c553f4` (the PG regress figures reproduced; literals, operators, DELIMITER,
`\g`, BEGIN ATOMIC, the edit merging, the fingerprint, the stack and the sizes held). Two
critical findings, one important, minors. Tests: `sql-fmt/tests/review_t30_fr1.rs`.

- **C1 (controller ruling) — the split is kept.** A gap rewrite turned `copy t from stdin;
  select 1;` into COPY data (`SELECT 1;` moved to the data line). `format_range` now splits the
  edited text again with the dialect's client (`verify::client_for`: psql, the mysql client) in
  both `SplitMode::Execution` and `Editor` and compares, per statement, its code (white space
  dropped, ASCII lower case), its terminator, its confidence (Exact/Heuristic) and its `COPY`
  data, and the client commands. A difference refuses the formatted statements overlapping
  the first differing statement and the one before it (new `SkipReason::SplitChanged`) and
  checks again, at most 8 rounds; then no edit at all. The gap after a statement with `COPY`
  data (`COPY … FROM STDIN`) is never edited. Supersedes "Between statements" in `## m5-t30`
  where it implied the gap check alone was enough.
- **Important — `WITH … INSERT … SELECT`, `CREATE VIEW v AS WITH … SELECT`.** The editor
  split's line-start `SELECT` heuristic cuts the formatted statement in two; the C1 check
  refuses it (`SplitChanged`, verbatim). On REL_17_2 that is 5 statements of 38,190 with
  Default (15 Compact-60, 12 Aligned-60); in the MySQL read corpus Compact's `REPLACE(` at a
  line start is one. **Carry C-M5-7 (sql-split owner):** the Editor heuristic should not start
  a statement at a line-start `SELECT`/`REPLACE` inside an open `WITH … INSERT`/`CREATE VIEW …
  AS` or a select list; sql-split is not changed here.
- **C2 (controller ruling) — hints stay read or ignored.** A hint after a comment
  (`select -- c\n/*+ SET_VAR(…) */ …`, ignored by the server) was printed in front of the
  comment (read). Now comments and hints never change order within a gap: only a hint first
  in its gap (read) is pulled inline after its keyword; a hint after a comment keeps its place
  after it, on its own line when it started one (supersedes "Optimizer hints are always inline"
  in `## m5-t30`). And `verify::check` (named edit, T29's file) refuses any change in whether a
  hint is read: a hint is read when nothing but white space lies between it and the code token
  before it (new `VerifyError::HintMoved { at }`). Tested for SELECT, UPDATE, INSERT, DELETE,
  REPLACE with `--`, `#` and `/* */` comments, MySQL and MariaDB.
- **Minors.**
  - The normaliser-only dialects (SQLite) honour `-- hacivat-format: off/on` (`FormatOff`).
  - `ParsedStmt.range` is documented as the editor split's **strict** range, the parse of
    exactly that text; statements out of order or overlapping are refused (`Unsupported`), and
    `coalesced` asserts (debug) that it merges only touching edits.
  - `semicolon_newline` after a gap holding a comment: the gap is left as written (the `;` stays
    after the comment's line), tested.
  - One blank line between own-line comments is kept: a `NEWLINE` token can hold several line
    breaks; `comments::between` counts the breaks, not the tokens.
  - `f(/* none */)`: a block comment right after `(` is glued to it; a block comment is never
    glued to the token after it (`f(/* c */ a)`). PostgreSQL slices: `:` glued, and a slice
    written glued (`e[1:2]`) is one text (the printer's `needs_space` would space `:2` as a psql
    sigil).
  - **Size guard (my call):** the VALUES matrix is also off above `MAX_MATRIX_CELLS` (100,000
    values); such a statement is formatted as a plain list. The cost of formatting is linear
    elsewhere (FMT-13's timing test); the matrix is the only place where one statement's cells
    each become an alignment cell, and a matrix that wide is not readable anyway. No skip
    reason: the statement is still formatted. Cancellation stays with the caller (Task 40 runs
    one `format_range` per range on the parse pool and can drop a stale result).
  - **Carry (Task 40):** psql variables (`:v`, `:'v'`, `:"v"`) are fingerprinted as Run sends
    them (R-M5-69), but no Strict-accepted statement with one is formatted end to end yet (the
    PG grammar rejects them in these positions); exercise that path once the editor passes such
    statements.
- **Test harness and corpus split (Minor 2).** `sql_testkit::golden::ide::statements` (named
  edit, T10's file) and the `sql-fmt` test harness split with the dialect's client, as the
  editor does.
- **Facts.** REL_17_2 (release, `--ignored`): 38,185 of 38,190 Strict-accepted statements
  formatted (99.99 %), 5 `SplitChanged`, 0 verification failures (Compact-60: 38,175, 15;
  Aligned-60: 38,178, 12). The reviewer's whole-file probe over the 222 regression scripts
  (Default and Compact with `semicolon_newline`, `final_newline`, two blank lines, width 40):
  0 files whose Execution or Editor split changed.

## m5-t30-fu — re-review minors (supersedes the m5-t30-fr1 points named below)

Re-review of the fix round (APPROVE, merged as `70026d01`); its minors refused too much, all
fail-safe. Tests: the follow-up section of `sql-fmt/tests/review_t30_fr1.rs`.

- **The split check compares code tokens** (supersedes "its code (white space dropped, ASCII
  lower case)" in `## m5-t30-fr1` C1). Each statement's code is its lexed code tokens (hints and
  executable comments included, comments and white space not), ASCII lower case; client
  commands likewise. A layout that prints a trailing line comment after the `,`, `)` or `]`
  that followed it (`select 1 -- c␤, 2`, `create table t (a int -- c␤, b int)`) is no split
  change any more; comments stay `verify`'s (multiset, line-comment breaks, hints).
- **Every differing statement is blamed in one round** (supersedes "the first differing
  statement … at most 8 rounds" there). Each original statement's range is mapped through the
  unmerged edits into the edited text; a statement whose image is not a statement of the new
  split with the same facts is refused, with the one before it (whose gap edit may be the
  cause); a client command that differs, or a statement that appears between two that kept
  their images, refuses everything. Twelve `WITH … INSERT … SELECT` statements and a
  `select 1` now refuse the twelve and format the `select` (`twelve_refused_statements_…`). The
  8-round bound stays for refusals that uncover further differences.
- **Cost (carry, Task 43).** Each round splits the whole edited text in both modes and lexes
  every statement (both texts); one round is the norm. Measure it with the 2 MB file (P13).
- **Cosmetics.** A PostgreSQL slice keeps its spacing on both sides: glued as one text
  (`e[1:2]`, `e[:2]`, `e[1:]`), spaced on both sides when written spaced (`e[1 : 2]`; before,
  the printer's `needs_space` gave `1: 2`). A comment that breaks an inline gap
  (`UPDATE -- c␤/*+ … */ t`, `INSERT /*+ X */ -- c␤INTO …`) indents the break and what follows
  one unit (`UPDATE -- c␤    /*+ … */ t`). A node that is one `( … )` span (an argument list,
  a column list) is no longer wrapped in a second indented group: a broken argument list
  indents its arguments once (`argument_lists_indent_once`; before, eight columns).
- **Noted, not changed.** A trailing line comment is a line suffix, so a block comment or hint
  in the next gap on the same line prints before it (`a -- c␤, /*+ X */ b` → `a, /*+ X */ --
  c`): the comments are in two gaps, `verify` sees the same comments and the same hint
  attachment (a hint after `,` is in no hint position anyway).

## m5-t14c — PostgreSQL grammar completeness (R-M5-71: the ≥ 980 ‰ gate)

(Task 14c, a controller-ruled task (R-M5-71) after Task 19: `src/grammar/pg/{ddl,utility,names,
expr,select,dml,special,mod}.rs`, `grammar/pg_stmt.ungram` (DDL nodes) and a new
`grammar/pg_expr.ungram` (SQL/JSON, XML and query nodes), shared `core.ungram` rules (named
below), regenerated `sql-syntax/src/generated/**`; tests `sql-parser/tests/pg_completeness.rs`
(new), `pg_ddl.rs`, `pg_dml.rs`, `pg_query.rs`, `stack_depth.rs`, `seams.rs`, goldens
`tests/golden/pg/ddl/t14c_*.txt` (15), `tests/golden/pg/probes.txt` (1,830 rows: 1,068 accept,
647 reject, 115 known-reject; was 1,477), `sql-safety/tests/pg_query_oracle.rs`
(`t14c_ddl_combinations_agree_with_libpg_query`), the Task 19 listings rewritten and the two gate
tests re-enabled. The expression/query side was built on a parallel branch (`m5-t14c-expr`) and
merged here.)

### Result: the gate is met (`pg_accept_reject_matches_libpg_query`, `pg18_corpus_too` run again)

| corpus | statements | supported | agree | dangerous | we-reject (supported) | rate_supported | rate_all | kind agreement |
|---|---|---|---|---|---|---|---|---|
| REL_17_2 | 44,560 | 41,950 | 41,846 | 0 | 104 (was 3,780) | **997 ‰** (was 909) | 940 ‰ | 41,671 / 41,671 |
| REL_18_6 | 49,745 | 46,915 | 46,789 | 0 | 126 (was 4,458) | **997 ‰** (was 904) | 941 ‰ | 46,591 / 46,591 |
| SAFE-06 (PG) | 147 | 141 | 136 | 0 | 5 (R-M5-72, unchanged) | 964 ‰ | 945 ‰ | 134 / 134 |

The supported denominator grew by 14 on each tag (statements libpg_query rejects whose node our
rules now name). `the_dangerous_bucket_is_empty_on_both_tags`, `kinds_agree_on_every_agree_accept_
statement` and `disagreement_listings_are_pinned` hold; the listings only lost rows (3,678 / 4,334
removed, none added). The `#[ignore = "M5 gate: re-enabled by T14c (R-M5-71)"]` attributes are
removed: the nightly `sql-differential` job runs the gate again.

**What stays rejected (supported; counts on REL_18_6 unless two are given, REL_18_6 / REL_17_2):** `PREPARE TRANSACTION`, `COMMIT|ROLLBACK
PREPARED` (30; no `StmtKind`, never agree, `m5-t19`); `SELECT … INTO` and `COPY (SELECT … INTO …)`
(~12; classifier-unsupported, R-M5-72); `CREATE FUNCTION … BEGIN ATOMIC … END` (14 / 13; a body of
statement nodes the tree has no rule for yet); `UESCAPE` (6; fail closed since `m5-t19`); `SHOW
a.b` (7); `CREATE CONSTRAINT TRIGGER … INITIALLY DEFERRED` without `DEFERRABLE` (4; the core
`Deferrable` node needs `DEFERRABLE`); `ALTER SEQUENCE … SET LOGGED|OWNER TO` (4; the server's
`AlterTableStmt` behind the `ALTER SEQUENCE` row); domain constraints the server's analysis
refuses (7); `VACUUM|ANALYZE ONLY` (PG 18, 5); old-style `COPY … FORCE QUOTE` (3); `%TYPE`
parameter types, `TRANSFORM FOR`; special forms as `FROM` items (`coalesce(…) AS c`, 5); a column
`OPTIONS (…)` in a column definition (2); `DROP INDEX CONCURRENTLY a, b` (1; kept: the server
refuses it in `RemoveRelations`, libpg_query's raw parse does not); `LEFT(…)` as an index
expression (1); `t.* AS x`, `INSERT (a.*)`, `DEFAULT` in a multi-column SET row (harmless
we-rejects).

### DDL side (`ddl.rs`, `utility.rs`, `pg_stmt.ungram`)

Read as libpg_query's PG 18 grammar reads them (rules reconstructed from the vendored
`src_backend_parser_gram.c` bison tables; every grammar-action `ereport` replicated as an error):

- **Partitions and typed tables.** `CREATE TABLE p PARTITION OF parent [(column options,
  constraints)] FOR VALUES IN (…) | FROM (…) TO (…) | WITH (MODULUS n, REMAINDER r) | DEFAULT
  [PARTITION BY …] [USING am] [WITH (…)] [ON COMMIT …] [TABLESPACE t]` (`PARTITION_OF {
  QUALIFIED_NAME TABLE_ELEMENT_LIST? PARTITION_BOUND }`) and `CREATE TABLE t OF type [(…)]`
  (`OF_TYPE`); a typed element is a constraint or `col [WITH OPTIONS] constraints`, never a type,
  the list never empty. **Every bound value is an expression node** (the server evaluates them at
  creation: a subquery or a call is visible); a range datum's bare `MINVALUE`/`MAXVALUE` is its
  keyword. A hash bound names `MODULUS` and `REMAINDER` once each (normalised names: a quoted
  `"MODULUS"` is not one) with an `int4` integer (the grammar's "unrecognized hash partition bound
  specification", "… provided more than once", "… must be specified"). `ALTER TABLE … ATTACH
  PARTITION p bound | DETACH PARTITION p [CONCURRENTLY | FINALIZE]` (alone: no other subcommand
  with it), `ALTER INDEX i ATTACH PARTITION j` (no `IF EXISTS`).
- **Every `alter_table_cmd`** as `ALTER_TABLE_CMD` (new) or `ALTER_COLUMN_CMD` (new) nodes, for
  `ALTER TABLE|INDEX|VIEW|MATERIALIZED VIEW|FOREIGN TABLE` (`AlterTableStmt`, `StmtKind::
  AlterTable`) and `ALTER TYPE … ADD|DROP|ALTER ATTRIBUTE` (`alter_type_cmd`): row-level security,
  `ENABLE|DISABLE [ALWAYS|REPLICA] TRIGGER|RULE`, `REPLICA IDENTITY`, `SET LOGGED|UNLOGGED|WITHOUT
  OIDS|WITHOUT CLUSTER|ACCESS METHOD|TABLESPACE`, `SET|RESET (reloptions)` (`REL_OPTIONS`), `CLUSTER
  ON`, `[NO] INHERIT`, `[NOT] OF`, `VALIDATE CONSTRAINT`, `ALTER CONSTRAINT name attributes |
  INHERIT`, `OPTIONS (…)` (`GENERIC_OPTIONS`); columns: `SET EXPRESSION AS (e)` (an expression
  node), `DROP EXPRESSION`, `SET STATISTICS` (an index column by number 1..=32767 too), `SET|RESET
  (…)`, `SET STORAGE|COMPRESSION`, `ADD GENERATED … AS IDENTITY (seq options)`, the identity option
  list (`SET AS|RESTART|OWNED BY` refused: "sequence option … not supported here"), `DROP
  IDENTITY`, `OPTIONS`. An unknown subcommand is still `UNKNOWN_ALTER_ACTION` (Strict rejects).
- **Constraint attributes** (`CONSTRAINT_ATTRIBUTE`, new): a table constraint's
  `ConstraintAttributeSpec` in any order with the grammar's checks — conflicts ("conflicting
  constraint properties", "constraint declared INITIALLY DEFERRED must be DEFERRABLE") and
  `processCASbits` by type (CHECK: no DEFERRABLE/INITIALLY DEFERRED; NOT NULL: no deferrable or
  enforceability; UNIQUE/PRIMARY KEY/EXCLUDE: no NOT VALID/NO INHERIT/[NOT] ENFORCED; FOREIGN KEY:
  no NO INHERIT; `ALTER CONSTRAINT`: no NOT VALID); a column's `ConstraintAttr` items are
  `COLUMN_CONSTRAINT { CONSTRAINT_ATTRIBUTE }` of their own, as the server lists them (`UNIQUE
  DEFERRABLE`, `REFERENCES t INITIALLY DEFERRED`; `NO INHERIT` only right after `NOT NULL`).
  **Tree change:** a column foreign key's `DEFERRABLE` was a `DEFERRABLE` node inside its
  `FOREIGN_KEY_CLAUSE`, a table CHECK's `NOT VALID` two tokens of `ADD_CONSTRAINT`; both are
  `CONSTRAINT_ATTRIBUTE`s now (goldens `column_constraints.txt`, `alter_table_constraints.txt`
  re-blessed). Also PG 18's `NOT NULL col` table constraint (`TABLE_NOT_NULL`), `UNIQUE|PRIMARY
  KEY USING INDEX i`, `EXCLUDE [USING am] (index_elem WITH op | WITH OPERATOR(…), …) [INCLUDE …]
  [WITH …] [USING INDEX TABLESPACE …] [WHERE (e)]` (`EXCLUDE_ELEM`; read, was opaque), `WITHOUT
  OVERLAPS`, a foreign key's `PERIOD col`, column `STORAGE`/`COMPRESSION`, column `PRIMARY
  KEY|UNIQUE` index parameters, identity sequence options (read, were opaque), qualified storage
  parameters and word values (`toast.fillfactor`, `= off`), `WITHOUT OIDS`, `USING am` (tables and
  materialized views), `CREATE TABLE … AS EXECUTE p (…)` (an `EXECUTE_STMT` child: the prepared
  statement it runs), `CREATE INDEX … NULLS [NOT] DISTINCT`, operator class options (`opc (k =
  v)`), `LANGUAGE 'sql'`.
- **`DROP`, `COMMENT ON`, `ALTER … RENAME` of every kind** of the server's `DropStmt` (with
  `DropOpClassStmt`, `DropCastStmt`, `DropTransformStmt`, `RemoveAggrStmt`, `RemoveOperStmt`),
  `CommentStmt` and `RenameStmt`: `OBJECT_SIGNATURE` (new) for operators (`op (type | NONE, type |
  NONE)`, not both `NONE`, not one type), casts, aggregates (`(*)`, `(args ORDER BY args)`; no
  output arguments; after a VARIADIC direct argument exactly one VARIADIC aggregated argument of
  the same type — compared by spelling: fail closed), operator classes and families (`USING am`),
  transforms; `LARGE OBJECT n`; `CONSTRAINT c ON DOMAIN d`; roles (`RoleId`: not `public`,
  `none`, `CURRENT_*`); `ALTER TYPE … RENAME ATTRIBUTE`, `ALTER DOMAIN … RENAME CONSTRAINT`.
  `ALTER EXTENSION|ACCESS METHOD … RENAME` (no such form) stay `UNKNOWN_STMT`.
- **GRANT/REVOKE:** routines with argument types, `LARGE OBJECT n, …`, `FOREIGN DATA WRAPPER`,
  `FOREIGN SERVER`, `GRANTED BY role`, PG 16's role-grant options (`WITH ADMIN TRUE, INHERIT
  FALSE`; `WITH GRANT OPTION` on a role grant is `ColLabel OPTION`, which libpg_query accepts — the
  `m5-t14b-fr1` probe already recorded that), `REVOKE INHERIT|SET OPTION FOR roles`.
- **Version gates** (a known older PostgreSQL server: `UnsupportedFeature`; an unknown version
  reads them): PG 18's `NOT NULL col`, `NOT NULL NO INHERIT`, `WITHOUT OVERLAPS`, `PERIOD`, `[NOT]
  ENFORCED`, `ALTER CONSTRAINT … [NO] INHERIT`; PG 16's role-grant options.

### Expression and query side (`expr.rs`, `select.rs`, `dml.rs`, new `special.rs`, `pg_expr.ungram`)

- **SQL/JSON and XML** (`PG_FUNC_CALL` with `JSON_FORMAT`, `JSON_RETURNING`, `JSON_KEY_VALUE`,
  `JSON_BEHAVIOR`, `JSON_ARGUMENT`, `XML_ATTRIBUTE_LIST`, `XML_ATTRIBUTE`): `JSON_QUERY`,
  `JSON_VALUE`, `JSON_EXISTS`, `JSON_OBJECT`, `JSON_ARRAY` (with a query: a `SELECT_STMT` one query
  level deep, 2 units), `JSON`, `JSON_SCALAR`, `JSON_SERIALIZE`, `JSON_OBJECTAGG`/`JSON_ARRAYAGG`
  (+ `FILTER`/`OVER`), `IS [NOT] JSON [VALUE|ARRAY|OBJECT|SCALAR] [WITH|WITHOUT UNIQUE [KEYS]]`,
  `FORMAT JSON [ENCODING …]`, `XMLELEMENT`/`XMLATTRIBUTES`/`XMLFOREST`/`XMLCONCAT`/`XMLPARSE`/
  `XMLPI`/`XMLROOT`/`XMLSERIALIZE`/`XMLEXISTS`, `IS [NOT] DOCUMENT`, `NORMALIZE(x, form)`, `IS
  [NOT] [form] NORMALIZED`, `COLLATION FOR (x)`, `TREAT(x AS t)`; `JSON_TABLE` and `XMLTABLE` in
  `FROM` (`JSON_TABLE`, `JSON_TABLE_COLUMNS`, `JSON_TABLE_COLUMN`, `XML_TABLE`, `XML_NAMESPACES`,
  `XML_NAMESPACE`, `XML_TABLE_COLUMN`; `LATERAL`, aliases, `NESTED`). Every value, `PASSING`
  argument and `DEFAULT e ON …` is an expression node. Grammar checks replicated: an unknown JSON
  `ENCODING`; a non-constant `JSON_TABLE` path (national strings refused); `XMLTABLE`'s duplicate
  `PATH`/`DEFAULT`, conflicting `NULL`/`NOT NULL`, an option name other than `path`; `c_expr` and
  `b_expr` positions; `ON EMPTY` before `ON ERROR`, `ON ERROR` only for `JSON_EXISTS`/`JSON_TABLE`;
  no array bounds or `SETOF` in `XMLSERIALIZE`'s type. Version gates: the constructors, the
  aggregates and `IS JSON` are PG 16; `JSON()`, `JSON_SCALAR`, `JSON_SERIALIZE`, the query functions
  and `JSON_TABLE` PG 17.
- **Subscripted and field targets** (`COLUMN_TARGET`): `INSERT INTO t (a[1:5], f3.if1)`, `UPDATE
  … SET a[1] = …, f1[5].q2 = …`, `ON CONFLICT DO UPDATE SET a[1] = …`, MERGE `UPDATE SET`.
- **Other query forms:** `t.*` as an expression (`t.*::type`, `i.* != excluded.*`; `COLUMN_REF {
  QUALIFIED_NAME '.' '*' }`), `(a, b) OVERLAPS (c, d)` (`OVERLAPS_EXPR`, two values a row), `ROWS
  FROM (…) [WITH ORDINALITY]` (`ROWS_FROM`, `ROWS_FROM_ITEM`), column definition lists (`AS x(a
  int)`, `AS (a int)`), `interval '…' second(p)`/`… to second(p)` (an `Iconst`), `a[1].f`
  indirection, parenthesised joins with aliases and nested `a JOIN b JOIN c ON … ON …` joins.

### Shared-rule changes (controller-serialised named exceptions; `cargo xtask gen-syntax`)

`core.ungram`, each marked `## m5-t14c (shared-rule change)`:
1. `CreateTableStmt`: `(PartitionOf | OfType)?`, `('USING' Name)?` after the partition key.
2. `PartitionOf`: `TableElementList?` then a required `PartitionBound`.
3. `PartitionBound`: read (was `('FOR' 'VALUES' | 'DEFAULT') 'op'*`, opaque).
4. `TableOption`: a storage parameter `Name ('.' Name)?` with an `Expr | 'ident'` value; `'WITHOUT'
   'OIDS'`.
5. `ColumnDef`: `('WITH' 'OPTIONS')?`, `STORAGE`/`COMPRESSION`.
6. `ColumnConstraint`: `| ConstraintAttribute`.
7. `PrimaryKeyConstraint`, `UniqueConstraint`: `IndexParameters?`.
8. `IdentityOptions`: `'(' SequenceOption* ')'` (was opaque).
9. `TableConstraint`: `ConstraintAttribute*`; `TableConstraintKind`: `TableNotNull`.
10. `TablePrimaryKey`, `TableUnique`: `'USING' 'INDEX' NameRef` instead of the column list.
11. `TableExclude`: read (`ExcludeElem`s, `IndexParameters?`; was opaque).
12. `IndexColumnList`: `('WITHOUT' 'OVERLAPS')?`; `IndexColumn`: `(NameRef RelOptions?)?`;
    `IndexParameters`: `NULLS [NOT] DISTINCT`.
13. `ColumnList`: `'PERIOD'?` before the last item; items `NameRef | ColumnTarget`.
14. `CreateTableAs`: `(SelectStmt | ExecuteStmt)`; `CreateViewStmt`: `('USING' Name)?`.
15. `AlterTableStmt`: `'ALTER' ('TABLE' | 'INDEX' | 'VIEW' | 'MATERIALIZED' 'VIEW' | 'FOREIGN'
    'TABLE' | 'TYPE')`; `AlterAction`: `| AlterTableCmd`; `AlterColumn`: `(NameRef | 'number')
    (AlterColumnAction | AlterColumnCmd)`.
16. `DropTarget`: `| ObjectSignature`.
17. `GrantStmt`, `RevokeStmt`: `QualifiedName ParamList? | PrivLevel | SignedNumber` targets, role
    options, `GRANTED BY`, `REVOKE ident OPTION FOR`.
18. `RoutineOption`: `'LANGUAGE' (Name | 'string')`.
19. `Expr`: `PgFuncCall`, `OverlapsExpr`; `FromItem`: `JsonTable`, `XmlTable`; `IsExpr`: `JSON
    …`, `DOCUMENT`, `[form] NORMALIZED`; `SetTarget`: `ColumnTarget`; `ParenFromItem`: `Alias?`;
    `FunctionRef`: `'LATERAL'? (CallExpr | RowsFrom) ('WITH' 'ORDINALITY')? (Alias | 'AS')?
    TableElementList?`; `ColumnRef`: `QualifiedName ('.' 'op')?`; `IntervalExpr`:
    `TypeModifiers?`; `FieldExpr`'s base `(ParenExpr | IndexExpr)`; `ConflictTarget` items `Expr
    NameRef?`.

`pg_stmt.ungram` (Task 14b's fragment): `RenameStmt` and `CommentStmt` widened (signatures,
`ON table`, `ATTRIBUTE`, `ON DOMAIN`, large objects); new `OfType`, `ConstraintAttribute`,
`TableNotNull`, `ExcludeElem`, `AlterTableCmd`, `AlterColumnCmd`, `IdentityAlterOption`,
`GenericOptions`, `RelOptions`, `ObjectSignature`. New fragment `pg_expr.ungram` (19 node kinds).
Both `FRAGMENT_RULES_NAMED_BY_CORE` lists (`xtask/src/gen_syntax.rs`, `sql-parser/tests/seams.rs`)
name the fragment rules core references; `seams.rs` reads `pg_expr.ungram`.

### Other named exceptions

- `sql-oracle-pg/src/summary.rs` and `sql-safety/tests/pg_query_oracle.rs`: `ReplicaIdentityStmt`
  is left out of the any-depth statement multiset (it is `ALTER TABLE … REPLICA IDENTITY`'s
  subcommand payload, no statement; it made 102 statements a kind mismatch at first).
- `src/grammar/pg/utility.rs` (`execute_children`, shared with `CREATE TABLE … AS EXECUTE`),
  `names.rs` (`folded_name`, the server's identifier normalisation), `src/expr.rs` (an `is_expr`
  hook, `field_base`).
- T14b's tests: the "not read" lists in `pg_ddl.rs` lost the forms read now (commented); 45
  earlier probes moved from `known-reject` to `accept` (libpg_query's verdict unchanged).
- `fuzz/dictionaries/parse_pg.dict`: the new keywords.

### The libpg_query checks

Probes: 353 new rows (the `# ## m5-t14c` blocks), every one checked by `pg_query_oracle.rs`
(Strict accepts ⇒ libpg_query accepts with the same kinds, CTE bodies, inner statements and
statement nodes). `t14c_ddl_combinations_agree_with_libpg_query` builds 5,014 DDL statements
from parts (partition heads × element lists × bounds × tails, every subcommand alone and in
pairs over each `ALTER` target, constraints × attribute runs, `DROP`/`COMMENT`/`RENAME` of 37
kinds × 16 name forms, `GRANT`/`REVOKE` forms): `HV-FACT m5-t14c ddl_combinations=5014
strict_accepted=1720 kinds=12`, no disagreement (it found one: an empty typed element list, fixed).
A throwaway token-mutation fuzz of the new DDL forms against libpg_query (360,000 mutations, ~9,250
Strict accepts, not committed) found one dangerous input — `DROP AGGREGATE a(… ORDER BY INOUT
text)`: the grammar's "aggregates cannot have output arguments" and `makeOrderedSetArgs` — fixed
and kept as probes; every accepted statement's kind pair was a row of the frozen TOML.
`pg_supported_kinds.toml` is unchanged (E5).

### Stack (R-M5-25, R-M5-64, R-M5-65)

The new code is behind `#[inline(never)]` functions reached only on their keywords (the shared
`pratt`/`operand` frames did not grow; a frame trim on the expression side lowered Task 13's
named-argument ladder from 8,784 to 8,640 bytes a unit in debug). New shapes: `pg_ddl.rs`
(partition bounds, `ATTACH PARTITION`, `SET EXPRESSION`, `EXCLUDE` elements and predicate) and
`stack_depth.rs` (SQL/JSON, XML, `OVERLAPS`, right-nested joins), each also 10,000 units deep
(`TooDeep` from the depth guard, never the stack guard, Strict rejects). Measured on this branch
(macOS arm64; units a unit, bytes a unit, bytes at max depth from the parse's entry):

| shape | units | debug | debug at max | release | release at max |
|---|---|---|---|---|---|
| `json-value-default-ladder-pg` (the binding shape) | 1 | 8,768 | 6,737,872 | 4,096 | 3,147,361 |
| `xmlelement-ladder-pg` | 1 | 8,688 | 6,676,384 | 3,936 | 3,024,481 |
| `overlaps-rows-pg` | 1 | 8,592 | 6,602,656 | 3,920 | 3,012,193 |
| `json-array-query-pg` | 2 | 9,296 | 3,573,712 | 4,352 | 1,672,801 |
| `json-table-in-subqueries-pg` | 3 | 9,888 | 2,535,376 | 4,656 | 1,193,569 |
| `right-nested-join-pg` | 3 | 9,600 | 2,461,648 | 4,544 | 1,164,897 |
| `partition-bound-named-arg-ladder` | 1 | 8,640 | 6,630,672 | 3,872 | 2,971,409 |
| `partition-bound-subqueries` | 2 | 8,960 | 3,435,472 | 4,048 | 1,551,969 |
| `attach-partition-bound` | 2 | 9,376 | 3,594,768 | 4,432 | 1,698,993 |
| `set-expression-named-arg-ladder` | 1 | 8,640 | 6,631,536 | 3,872 | 2,971,505 |
| `exclude-where-paren-ladder` | 1 | 8,320 | 6,385,888 | 3,744 | 2,873,377 |
| `exclude-element-named-arg-ladder` | 1 | 8,640 | 6,622,016 | 3,872 | 2,967,313 |
| `explain-named-arg-ladder` (Task 14b's worst, for reference) | 1 | 8,640 | 6,639,792 | 3,872 | 2,975,537 |

The smallest margin is `json-value-default-ladder-pg`'s, 602,160 bytes under the 7 MiB guard in
debug (≥ 512 KiB, R-M5-65; Task 14b's worst had 589,632); `Limits::EDITOR.max_depth` stays 768;
query levels cost 2 units (R-M5-65).

### Carries

- **Task 23 (own strict backend), every `VisitExhaustive` implementer:** 29 new node kinds
  (`OF_TYPE`, `CONSTRAINT_ATTRIBUTE`, `TABLE_NOT_NULL`, `EXCLUDE_ELEM`, `ALTER_TABLE_CMD`,
  `ALTER_COLUMN_CMD`, `IDENTITY_ALTER_OPTION`, `GENERIC_OPTIONS`, `REL_OPTIONS`,
  `OBJECT_SIGNATURE` and the 19 of `pg_expr.ungram`) need their arms.
- **Task 26 (classifier), effects the tree now exposes:** partition bounds evaluate expressions at
  `CREATE TABLE … PARTITION OF`/`ATTACH PARTITION`; `SET EXPRESSION AS (e)` and `ADD GENERATED`
  rewrite a table; `ATTACH|DETACH PARTITION`, `SET LOGGED|UNLOGGED|ACCESS METHOD|TABLESPACE`,
  `ALTER … TYPE` rewrite or move data; `ENABLE|DISABLE TRIGGER|RULE|ROW LEVEL SECURITY`, `FORCE
  ROW LEVEL SECURITY`, `REPLICA IDENTITY`, `OWNER TO`, `GRANT … GRANTED BY` change security
  state; `CREATE TABLE … AS EXECUTE p` runs a prepared statement (an `EXECUTE_STMT` child); the
  SQL/JSON and XML functions evaluate their `PASSING` and `DEFAULT … ON …` expressions and
  `JSON_ARRAY(query)` runs a query; `DROP` of every kind (casts, operators, aggregates,
  publications, servers, …) is `StmtKind::Drop`.
- **Task 21 (resolver):** `MINVALUE`/`MAXVALUE` in a range bound are keywords, not columns; a
  quoted `"minvalue"` is a `COLUMN_REF` (the server reads it the same way); storage-parameter and
  identity-option words are `IDENT` tokens; `OBJECT_SIGNATURE` names operators, casts, aggregates.
- **Controller:** the remaining supported we-rejects (above); `BEGIN ATOMIC` routine bodies are
  the largest family left (14 / 13).

## m5-t14c-fr1 — review fix round 1 (supersedes the m5-t14c points named below)

(The opus hostile review of `711a2397`: the headline reproduced; about 1.2 million mutations found
no kind mismatch and no multi-statement accept, every evaluated expression is a node, the other
dialects unaffected, the `ReplicaIdentityStmt` exception sound, the version gates hold; 5
Critical, 3 Important, 3 Minor. `m5` (Task 23's own backend, Task 21's resolver) merged first.
Every reproducer of the review is a probe now (`# ## m5-t14c-fr1` block, 298 rows, each with
libpg_query's verdict; `probes.txt` has 2,128 rows: 1,135 accept, 868 reject, 125 known-reject).)

- **C1: a storage parameter's value is the server's `def_arg`** (every `WITH (…)`, `SET|RESET
  (…)`, operator class option and constraint `definition`): one token — a constant (`Sconst`, a
  dollar string, a signed number, `TRUE`/`FALSE`; never a national `N'…'` or a bit/hex string), a
  reserved keyword, a `type_function_name` (an identifier, an unreserved or a type/function-name
  keyword), a quoted name, `NONE`, a column-name keyword only when it is a whole type name by itself
  (`int`, `boolean`, `interval`, …: `coalesce`, `values`, `row`, `between`, `inout`, `setof`,
  `xmlnamespaces` are not), or an operator (`qual_all_Op`'s `Op`). Type names of several tokens and
  `OPERATOR(…)` are not read (harmless we-rejects).
- **C2, I2: the lexer's look-ahead tokens** (`parser.c` `base_yylex`: `FORMAT` before `JSON`,
  `NOT` before `BETWEEN|IN|LIKE|ILIKE|SIMILAR`, `NULLS` before `FIRST|LAST`, `WITH` before
  `TIME|ORDINALITY`, `WITHOUT` before `TIME`) are no name in any position (`names::
  nth_lookahead_token`, read by `nth_name_ok` and `non_reserved_word`): `SELECT format json`,
  `CREATE FUNCTION f(nulls first)`, `update without time set …` are errors; a role grant's `WITH
  ordinality|time …` is `WITH_LA`, no option list. A WITH clause takes `WITH_LA` (`with_clause: …
  | WITH_LA cte_list`): `WITH ordinality AS (…) SELECT …` stays accepted (a probe found it; the
  review's suggestion to refuse it would have been a new we-reject).
- **C3: `none` is no role** (`RoleSpec`: "role name \"none\" is reserved", quoted or not; a
  Unicode-quoted name is not decoded: refused) in `TO`/`FROM`, `GRANTED BY`, `OWNER TO`.
- **C4: after `IS [NOT] JSON …` without a uniqueness clause a `WITH`/`WITHOUT` is an error**
  (the server's grammar shifts it into `json_key_uniqueness_constraint_opt`): `CREATE TABLE … AS
  SELECT x IS JSON WITH NO DATA`, `CREATE VIEW … AS SELECT x IS JSON WITH CHECK OPTION`.
- **C5: type names** (all positions): a qualified type name starts with a `type_function_name`
  (`int.b`, `integer.b` are no `GenericType`; `"int".b`, `left.b`, `s.t` are); an `Iconst` type
  modifier and every array bound must fit an `int4` (`int[2147483648]`, `varchar(2147483648)` are
  syntax errors); a typed literal's type has no array bounds (`timestamp ARRAY[1] '…'`, found by
  the probes after the review's reproducer inside `OVERLAPS`).
- **I1: the aggregate argument scan** stopped only at `,`/`)`: a `]` at the parameter's level
  underflowed its `u32` depth (a panic in debug builds: the review's 73 `P` reproducers). It stops
  at a `]` too and never goes below zero; every look-ahead depth counter of Task 14c (`balanced_len`,
  `paren_join_after_group`, `row_of_two_at`, `normalize_has_form`) saturates. Test
  `aggregate_argument_scan_never_underflows` (18 of them) and the probes.
- **I2 (older dangerous inputs in this area):** `t.*`'s name in a call argument is a `ColId` (the
  argument path used the core grammar's unchecked name: `count(ARRAY.*)`, `count(FROM.*)`,
  `f(select.*)`, `t(FALSE.*)`), and `ALL [PRIVILEGES]` stands alone in a privilege list (`GRANT
  c, ALL ON …`).
- **I3: stack.** The review's "`ORDER BY` inside a call or a window" shapes are in
  `stack_depth.rs` (`json-arrayagg-over-order-pg`, `json-objectagg-over-partition-order-pg`,
  `json-arrayagg-order-pg`, `json-object-value-pg`, `call-over-order-pg`, `xmlagg-order-pg`). They
  were the binding shapes (6,799,264 bytes at max depth in debug here, 540,768 under the guard; the
  review measured 540,144 with a frame clause); `order_by` now reads its sort items itself (two
  frames fewer a level, the ordering after the expression in an `#[inline(never)]` tail), which
  brought them to 6,688,672. **Correction of the `m5-t14c` stack table:** its worst shape was not
  the worst; measured now (macOS arm64, bytes at max depth from the parse's entry):

  | shape | units | debug | debug at max | release | release at max |
  |---|---|---|---|---|---|
  | `json-object-value-pg` (the binding shape) | 1 | 8,784 | 6,750,160 | 4,272 | 3,282,577 |
  | `json-value-default-ladder-pg` | 1 | 8,768 | 6,737,872 | 4,272 | 3,282,577 |
  | `json-arrayagg-over-order-pg` / `json-objectagg-over-partition-order-pg` | 1 | 8,704 | 6,688,672 | 4,224 | 3,245,713 |
  | `call-over-order-pg` / `xmlagg-order-pg` | 1 | 8,688 | 6,676,384 | 4,144 / 4,128 | 3,184,273 / 3,171,985 |
  | `json-arrayagg-order-pg` | 1 | 8,672 | 6,664,096 | 4,240 | 3,258,001 |
  | `xmlelement-ladder-pg` | 1 | 8,688 | 6,676,384 | 4,112 | 3,159,697 |
  | `explain-named-arg-ladder` (Task 14b's) | 1 | 8,640 | 6,639,792 | 3,872 | — |

  The smallest margin is `json-object-value-pg`'s, 589,872 bytes under the 7 MiB guard in debug
  (≥ 512 KiB + 16 KiB); the release numbers are this merge's (they include `m5`'s changes since
  `711a2397`).

- **M1:** `ALTER CONSTRAINT … INHERIT` is gated to PG 18 like `NO INHERIT`. **M2 (ruling: document,
  not gate):** syntax new in PostgreSQL 14-17 that this task reads (`DETACH PARTITION …
  CONCURRENTLY|FINALIZE` (14), `SET ACCESS METHOD` (15), `NULLS [NOT] DISTINCT` (15), `SET
  EXPRESSION AS` (17), `SET STATISTICS DEFAULT` (17), the role-grant `SET` option (16) …) is accepted
  ungated on a known older server: the server refuses it with a syntax error, so no statement runs
  with another effect than its tree shows; only the 16/18 gates above (role-grant options, the PG 18
  constraint forms) and Task 14a's/13's gates are enforced. **M3: harmless we-rejects** (we refuse,
  libpg_query accepts; never a safety gap): multi-token `def_arg` values (`= double precision`,
  `= numeric(10)`, `= OPERATOR(+)`), `t.* AS x` and `INSERT (a.*)`, `DEFAULT` in a multi-column SET
  row, `SELECT nulls FROM t` (Task 4b's recovery treats `NULLS` as a clause word), `DROP
  AGGREGATE a(x VARIADIC int ORDER BY VARIADIC int)` (types compared by spelling with the names),
  `DROP INDEX CONCURRENTLY a, b`, and the families listed in `m5-t14c`.

### Task 23 and Task 21 (merged from `m5`)

- **Own backend (`sql-safety/src/backend/own.rs`):** the 29 new node kinds have their
  `VisitExhaustive` arms: every DDL node (`OF_TYPE`, `CONSTRAINT_ATTRIBUTE`, `TABLE_NOT_NULL`,
  `EXCLUDE_ELEM`, `ALTER_TABLE_CMD`, `ALTER_COLUMN_CMD`, `IDENTITY_ALTER_OPTION`, `GENERIC_OPTIONS`,
  `REL_OPTIONS`, `OBJECT_SIGNATURE`) and every SQL/JSON, XML and query part (`JSON_*`, `XML_*`,
  `OVERLAPS_EXPR`, `COLUMN_TARGET`, `ROWS_FROM`, `ROWS_FROM_ITEM`) is `Structure` (its statement's
  kind carries the effect; its expressions and queries are children the walk reads); `PG_FUNC_CALL`
  is `Call` (no qualified name the deny lists could judge: a `FnUnknown` doubt, fail closed until
  Task 26 reads these functions). The PG cross-check reads kinds only (ADR 0005 `m5-t23`), so no
  verdict changes.
- **Resolver (`sql-resolve`):** `JSON_TABLE`/`XMLTABLE` are table-function items (their
  expressions see the items to their left, implicit LATERAL; their columns unknown; named by their
  alias only); a subscripted or field `SET`/`INSERT` target resolves its first part as the column
  and reads its subscripts as expressions. The Task 21 carries hold by construction and are now
  tested (`scope.rs` `t14c_ddl_words_are_not_column_references`): a range bound's
  `MINVALUE`/`MAXVALUE` are keyword tokens, storage-parameter and option words `IDENT` tokens, an
  `OBJECT_SIGNATURE`'s names type names — none under a `COLUMN_REF`, and a column lookup at them is
  `Unknown`.

### Result

Unchanged: **997 ‰ on REL_17_2 and on REL_18_6**, the dangerous bucket 0 on both tags and
SAFE-06, kind agreement 41,671/41,671 and 46,591/46,591 (SAFE-06 134/134); the listings did not
move (`disagreement_listings_are_pinned` passes with them as `711a2397` wrote them): no corpus
statement used a form this round refuses.

## m5-t14c-fr2 — review fix round 2 (supersedes the m5-t14c-fr1 points named below)

(The re-review of `4ba2b546`: 1.6 million mutations, no kind mismatch, no multi-statement
accept, no panic, no hidden executed part; every round-1 reproducer fixed; the stack and the
own-backend arms verified. Three small dangerous families remained; `m5` (Tasks 24, 12b, 22, 30,
ci-7, 30-fu) merged first. Every reproducer and the review's other probes are probes now (`#
## m5-t14c-fr2` block, 264 rows with libpg_query's verdicts; `probes.txt` 2,392 rows: 1,251
accept, 1,010 reject, 131 known-reject).)

- **R1: a field selection's label** after `(expr).` or `a[i].` (the shared `expr.rs` `field`,
  which read any word) refuses a lexer look-ahead word (`(t).format json`, `(t.*).format json`,
  `(t).nulls first`, `(t).without time`, `a[1].with ordinality`): the `m5-t14c-fr1` C2 rule now
  covers every name position (a PG hook, `pg::expr::field_label_checks`, its own frame).
- **R2: `*` ends an indirection** (the server's `check_indirection`, "improper use of *"): after
  a field selection's `*` or a whole-row reference's `.*`, a subscript or another field is an
  error (`(a).*[1]`, `a[1].*[2].c`, `a[1].b.*[2]`, `excluded.*[1]` in an `ON CONFLICT … SET`
  value), as the target list already refused it.
- **R3: array bounds** are `opt_array_bounds` or `ARRAY '[' Iconst ']'`, never both (`int[]
  ARRAY[1]` in `CAST`, `::`, `TREAT`, a column type).
- **Note (harmless we-rejects):** `SELECT ty(1) '1'` (a typed literal whose type has a
  modifier list: `func_name '(' func_arg_list ')' Sconst`, not read), the multi-token `def_arg`
  values of `m5-t14c-fr1` M3 (`varchar(10)`, `int[]`, `setof int`, `x.y`, `OPERATOR(+)`), a
  partition bound's `DEFAULT` value, `t.* AS x`, and a data-modifying CTE in a nested query
  (Task 14a's rule: refused at any depth but the top, the server's analysis refuses it too).

- **Task 22 (merged from `m5`): the touched-objects walker** (`sql-resolve/src/touched.rs`,
  named exception) names this task's new parents: `OF_TYPE` and `ALTER TABLE … [NOT] OF` are type
  uses, the other `ALTER_TABLE_CMD` names relations under DDL (`ATTACH|DETACH PARTITION p`, `[NO]
  INHERIT p`), an `OBJECT_SIGNATURE`'s name the kind its statement's words give (`AGGREGATE` a
  function, `OPERATOR CLASS` another object). They were `UnmodelledName` (T22's
  `every_parser_golden_walks` listed 19 goldens and probes).

Result unchanged: 997 ‰ on REL_17_2 and REL_18_6, the dangerous bucket 0 on both and on SAFE-06,
kind agreement 100 %, the listings unchanged. The stack shapes are as `m5-t14c-fr1` measured
(the new checks run in their own frames off the expression recursion; re-measured below).

Measured on this branch (macOS arm64): the binding shape is still `json-object-value-pg`, 6,750,160
bytes at max depth in debug (589,872 under the 7 MiB guard), 3,282,577 in release; unchanged.

## m5-t28 — the subquery candidate and the syntax-only `SubqueryOracle`

(SQL-SPLIT-04 P2; R-M5-4, R-M5-27, R-M5-34, R-M5-43. `sql-resolve/src/subquery.rs`,
`sql-split/src/exec_range/candidates.rs`, `hacivat-sql-editor/src/{preview,worker}.rs` and
`service.rs` (named lines); named exceptions listed below.)

### What a candidate is (`sql_resolve::subquery`)

- **Syntax only.** The statement's own tree (Tolerant, `Limits::EDITOR`, the worker's parse) and
  scopes built over `NoCatalog`. No catalog, no salsa: the answer depends only on the statement's
  text and the SQL context, so the worker's map and Run's own parse give the same answer.
- **Candidates** (`runnable_subqueries`): a `SELECT`, `VALUES` or `TABLE` node directly between a
  `(` and a `)` among its siblings (derived table, scalar/`IN`/`EXISTS`/`ANY`/`ARRAY` subquery,
  CTE body, parenthesised set-operation operand), that the scope builder modelled
  (`ScopeTree::modelled`: references in text the builder never read are not recorded, so MySQL
  compound bodies and other unmodelled text never offer one), and:
  - self-contained by `scope::contained_in` (below): `Yes` only; `Correlated`, `NeedsCte` and
    `Unknown` fall back to the statement;
  - not the body of a `WITH RECURSIVE` CTE (SPLIT-04: never);
  - holding no `INTO` clause, no statement node other than a query (a data-modifying CTE), no
    `ERROR`/`UNKNOWN_STMT` node and no token `COPY` (run alone it must do no more than the
    statement; `COPY` is the F1-a rule for a range without a splitter head).
  A parse with an error, a limit hit, or more than one statement node has none.
- **Unit and hold.** The unit is the node's first to last significant token (no parentheses):
  one contiguous range of the document (the seam `innermost_runnable_subquery(…) -> Option<TextRange>`
  is unchanged). The hold is the parentheses' interior, ends included: the carets the candidate
  answers at. The innermost runnable subquery at a caret is the candidate with the smallest hold
  holding it (SPLIT-04 "walk up to the first … independently executable"): a correlated inner
  subquery gives way to a runnable outer one.
- **Checked against the document's lexing.** Every candidate's hold is one of
  `exec_range::query_holds` (a `(` whose next significant token is `SELECT`/`WITH`/`VALUES`/`TABLE`,
  matched by the lexer's own parenthesis tokens; strings, comments, dollar bodies and executable
  comments are single tokens), and its unit starts with that word. So the lexical holds are a
  superset of the candidates' holds: a caret in none of them has no candidate, without a parse.
- **R-M5-27.** A CTE body that reads a sibling CTE (or any CTE defined outside the candidate) is
  `NeedsCte`: the caret falls through. SPLIT-04's "include the needed `WITH` items" is a
  `divergences.toml` row (`CARET-03`). A CTE defined inside the candidate is part of it.

### Self-containment over a range (`scope::contained_in`; deviation from the T21 carry)

T21's carry said that with `NoCatalog` an unqualified column inside a subquery is `Unknown` and
the candidate falls back. The plan's fixed goldens contradict it: CARET-05 (a CTE body over
`orders`), CARET-26 (`(SELECT max(sku) FROM order_items)` in an `INSERT … VALUES` row) and CARET-27
(a derived table over `orders`) expect the subquery with no catalog. `contained_in` therefore:
- works over the candidate's **text range**, not a level (a set operation's level does not hold
  its query's `ORDER BY`/`LIMIT`); `is_self_contained` is unchanged;
- refines a reference left uncertain at a level **inside** the range: it is `Unknown` only when
  the name could also bind outside it, i.e. when some scope its resolution walks on to past the
  range (the `parent` chain from the reference's own scope, `RefRecord::scope`) sees items or
  merged columns, has an unknown level or error items, is `Opaque`/`TriggerRows`, or shows
  outer output names to a subquery in that clause (`resolve::outer_outputs_visible`). Where
  nothing outside can take the name, the server binds it inside or nowhere, exactly as in the
  statement. `IN (SELECT id FROM u)` under `FROM t` stays `Unknown` (`id` may be `t.id`).
- Everything else is T21's: a stop at an outer level is `Correlated`, a CTE outside is `NeedsCte`,
  an uncertain CTE comparison or a truncated tree is `Unknown`.

### Where it runs (R-M5-25, R-M5-34)

- **The worker** (`worker::subquery_map`, named lines): each parse pass, on the pool and inside the
  pass's contained step, reads the runnable subqueries of every parsed statement with a lexical
  hold (or too long to scan, `QUERY_HOLD_SCAN` = 8,192 tokens) from its tree, keyed by `StmtKey`,
  its text (compared byte for byte) and the `DialectCtx`; an unchanged statement keeps its entry
  from the previous map (no walk). The map (`SubqueryMap`, no trees) is published with the syntax.
  Each analysis also lists every statement's lexical holds (`Analysis::holds`, off the UI
  thread), so the preview never scans a long statement.
- **The preview** (`preview_with_oracle`, `MapOracle::new(map, false)`): a caret outside every
  lexical hold of its statement needs no map (no candidate is possible); inside one, the newest map
  answers when it has the statement's exact text under the same context; otherwise the oracle
  records a miss and `exec_preview` answers `None` for that ask (R-M5-34, both from the worker's
  analysis and from the same-frame copy). Nothing on the UI thread parses: the map is a lookup,
  the same-frame copy scans at most 8,192 tokens of a ≤ 6 KiB document.
- **The map's landing** tells the editor only when a preview went unanswered for want of it
  (`DocShared::wants_subqueries`), so Task 18's "a landed syntax repaints nothing" still holds
  otherwise. The band then asks again (`Refresh::AnalysisLanded`).
- **Run** (`orchestrator::resolve_for_run_subquery`, `hacivat_exec::resolve_units_with_subquery`):
  `MapOracle::new(map, true)`: the same map, and for a statement it lacks, the statement's own
  parse on a scoped big-stack thread (Run resolves off the UI thread, once per press). Run's gate
  preview asks with the same oracle object, so `agrees` compares like with like. Run's answer is
  the band's wherever the band answered: the map and the parse read the same text under the same
  context (`map_answers_equal_tree_answers`, property `random_texts_answer_alike`).
- **Deviation: an unknown SQL context asks without the oracle**, Run and band alike (the
  readings' documents have no map; Run's per-reading parse could disagree with a band that cannot
  check every reading). Fail-closed direction: such a console offers no subquery candidate.
- **Deviation: Explain keeps resolving without the oracle** (`resolve_for_run_with` unchanged):
  Explain needs exactly one unit, and a chooser at a caret inside a subquery would refuse it.
- **Deviation: no named lines in `fast.rs`.** The R-M5-34 "do not answer" check lives where the
  question is answered (`service.rs` `exec_preview`, through the oracle's miss), for the worker's
  analysis and the same-frame copy alike; `FastState` is untouched.
- **`TreeSubqueryOracle`** stays a unit struct (Run's own, parse every time) and checks the lexical
  holds first.

### `hacivat_exec` (named exception, `units.rs`)

`resolve_units_in` delegates to `resolve_units_with_subquery(…, None)`. A `Subquery` unit whose
range holds the word `COPY` is refused like a `COPY` stream (the m3a-f1-followups M2 rule; the
oracle never names one). `Subquery` units are never suspendable cursors (unchanged).

### Tests

- `sql-resolve/tests/subquery.rs`: `caret_goldens_with_cst` (the 9 CARET cases run with the tree
  oracle and their `expect`; "ran without a CST" 0; every other CARET/SEL/CHOOSE case still holds
  with the oracle on: 28), `correlated_subquery_is_never_a_candidate` (CHOOSE-01's chooser stays
  [statement, whole script]), `subquery_needing_a_cte_falls_back_to_the_statement`,
  `independent_cte_body_is_a_candidate`, `parse_errors_fall_back_to_the_statement`,
  `hostile_subqueries_are_never_candidates` (`INTO`, a data-modifying CTE, strings, comments, a
  dollar body, the word `COPY`, a MySQL procedure body), `map_answers_equal_tree_answers`,
  `innermost_takes_the_smallest_hold`, property `random_texts_answer_alike`. `seams.rs`: the stub
  test is replaced by `subquery_oracle_names_the_derived_table`.
- `sql-split/tests/exec_range.rs`: `query_holds_follow_the_document_s_tokens`,
  `a_subquery_answer_is_one_subquery_unit_inside_the_statement`.
- `hacivat-sql-editor/tests/worker.rs`: `oracle_never_runs_on_the_ui_thread`.
- `hacivat-sql-editor/tests/preview_truth.rs` (block `## m5-t28`):
  `preview_truth_with_the_subquery_oracle` (the real service after the map landed, every caret,
  every remembered kind; then the M3 property with the oracle on),
  `fast_preview_never_claims_a_statement_the_oracle_would_narrow` (both oracle policies),
  `fast_path_never_parses`, `an_oracle_answer_is_drawn_at_another_caret_only_where_run_answers_the_same`,
  `a_carried_oracle_answer_is_drawn_after_edits_only_where_run_answers_the_same`,
  `typing_a_subquery_keeps_the_band_true_in_every_frame`. The M4b band tests run through the real
  service, whose oracle is now on.
- **The parse counter** of `fast_path_never_parses` and `oracle_never_runs_on_the_ui_thread` is the
  parser's thread-local record of the last parse (`sql_parser::limits::last_parse_stack`): it stays
  empty on the test thread, which is GPUI's UI thread and background executor (no manifest or
  parser change).

### Named exceptions (files outside Task 28's list)

- `sql-resolve/src/scope.rs`: `ScopeTree::modelled`, `RefRecord::scope`, `contained_in`,
  `escapes`; `sql-resolve/src/resolve.rs`: `outer_outputs_visible`.
- `sql-testkit/src/golden/{runner,mod}.rs`: `run_with` (a case resolved with an oracle; a `cst` case
  then holds its `expect`). Plan's test placement deviates: `caret_goldens_with_cst` lives in
  `sql-resolve` (`sql-split` has no edge to the parser or the resolver, manifests frozen);
  `sql-split`'s `d011_goldens` keeps counting the fallback runs.
- `hacivat-exec/src/{units,lib}.rs`: `resolve_units_with_subquery`, the `COPY` refusal.
- `hacivat-app/src/exec_ui/orchestrator.rs`: `resolve_for_run_subquery`, the map handed to Run.
- `hacivat-ui-editor/src/{service,preview,lib}.rs`: `CaretReach::zone`, `ReachZone` (ADR 0007
  `## m5-t28`).
- `hacivat-sql-editor/src/lib.rs`: the `preview_with_oracle` re-export.

### Carries

- **Task 36:** the app's pool replaces Run's scoped big-stack thread for the oracle's parse
  (`sql_resolve::subquery` hops with `scoped_big_stack` today).
- **Task 43:** measure `subquery_map` on the 50,000-statement document (a `query_holds` scan of
  every parsed statement per pass, `build_scopes` for the changed ones with a hold).
- **PO question 15 (R-M5-27)** stands: one CTE body that uses another runs the whole statement.

## m5-t28-fr1 — review fix round 1 (supersedes the m5-t28 points named below)

(Hostile review of `379919c8`. `m5` at `70026d01` merged first: T24's L2 and T28's subquery map
travel in the same pass and the same `Syntax`; the ADR appends of both sides are kept.)

- **C1: a drawn subquery never outlives a change of what Run sends.** Under the m5-t28 carry, a
  band drawing a subquery (the remembered subquery kind) was carried through words typed into
  it; a word that made it correlated (`delete … where id in (select u.id from u where u.x = 1)`,
  then ` AND t.y = 2`) left the band on the subquery while Run sent the whole `DELETE`. Now
  `ReachZone::narrowed` marks an answer that draws a part of its statement, and any text but
  blanks typed in the statement drops it (ADR 0007 `## m5-t28-fr1`). The band then waits for the
  map of the new text, whose landing asks again at once (I1 a).
  Test `a_subquery_band_never_hides_the_statement_run_sends`: a really runnable subquery
  (qualified names) in a `DELETE`, typed key by key, the caret moved in, the correlating paste
  and more typing; in every frame the band is nothing or exactly Run's answer (range, state,
  chooser count), the whole `DELETE` once the subquery is correlated.
  **Run against the drawn band:** the frame tests compare the band the editor draws
  (`preview::current` and the answer's state) with Run's resolution through the same oracle
  (`preview_with_oracle` with a parsing `MapOracle`, the function Run's gate asks); the gate
  itself (`orchestrator::agrees`) stays Run against its own preview.
- **C2: MySQL/MariaDB CTE names.** The oracle's scopes are built with `lower_case_table_names`
  unknown (`NoCatalog::with_ctx(unpinned_ident_ctx)`, named exception in `lookup.rs`): a
  reference that matches a CTE only under another case rule is `CteHit::Uncertain(None)`, so the
  candidate is `Unknown` (`WITH u AS (…) SELECT * FROM (SELECT * FROM U) s` is not offered). So
  that every MySQL table reference does not become uncertain, `find_cte` keeps "no match" for
  two ASCII names that differ beyond ASCII case (no rule makes them equal). Test
  `a_cte_named_in_another_case_is_uncertain_on_mysql`.
- **C3: qualified stars are references.** `t.*` (a target, `count(t.*)`, `IN (SELECT t.*)`)
  records a reference to its qualifier's row (column `*`, never found): the walk stops at the
  level holding `t`, so an outer `t` makes the subquery correlated. Test
  `a_qualified_star_of_an_outer_table_is_correlated`.
- **R-M5-78 (ruling): only statements that run their query offer a subquery.** Candidates come
  only from a query (`SELECT`, `VALUES`, `TABLE`), DML and `MERGE`, `COPY (query) TO`,
  `CREATE TABLE … AS` and `CREATE MATERIALIZED VIEW` with data, and `EXPLAIN` with `ANALYZE` (a
  flag, or an option not turned off). Never under `EXPLAIN` without `ANALYZE`, `PREPARE`,
  `DECLARE … CURSOR`, `CREATE VIEW`, `… WITH NO DATA`, `CREATE POLICY`, `CREATE INDEX … WHERE`,
  SQLite `CREATE TRIGGER`/`CREATE VIEW` bodies, or any other kind (`executes_its_query`). Test
  `only_statements_that_run_their_query_offer_a_subquery`.
- **R-M5-79 (interim ruling, pending the PO): no chooser just because the caret is in a
  subquery.** This supersedes `m5-t28`'s D-011 reading (the subquery as a chooser row
  everywhere). Under `Ask`, the subquery joins the candidates only:
  - when the console remembers the subquery kind (then it is preselected), or
  - when the chooser opens anyway (first, not preselected; deduplicated as every candidate is).

  A single statement at a caret inside a runnable subquery runs the statement directly (`Units`)
  unless the subquery is remembered. So the band never flips between `Units` and
  `AskPreselected` when the caret crosses a parenthesis. In a console with several statements the
  chooser's count may differ by one inside a subquery. Test
  `the_subquery_never_turns_a_direct_run_into_a_chooser` (`sql-split`). Only the remembered kind
  or the chooser of a multi-statement console reaches the subquery; a command to run it directly
  is left to the PO's answer.
- **I1 (the band's blanks).**
  - (a) The editor re-asks when an analysis or the subquery map lands, even while the 50 ms
    timer is pending (an answer then replaces the timer).
  - (b) In the uncertain branch (Run refuses), the neutral ranges are drawn without the oracle;
    a miss never withholds them.
  - (c) When the map lacks the caret's statement and the subquery is not remembered, the preview
    answers without it. R-M5-79 makes the ranges and the state those of the oracle's answer; the
    chooser's count is left out (`choices = 0`, no hint) until the map lands. Only a remembered
    subquery waits for the map (`None`).
  - **Measured** on the frame tests (66 steps, the keystroke frame / after the analysis / after
    the 50 ms ask):
    - nothing remembered: blank frames 0 / 0 / 0, on the typed `DELETE` and the paste;
    - subquery remembered: 1 / 1 / 0, the correlating paste, until its map landed.
  - `typing_a_subquery_keeps_the_band_true_in_every_frame` now requires no blank frame at all
    with nothing remembered. The property `fast_preview_never_claims_…` allows a neutral count
    (0) and nothing else.
- **Minor: one decision for the band and Run.** `hacivat_sql_editor::subquery_oracle_on(other
  readings)`: the service passes its unknown context's readings, Run the same distinct readings
  of `context::variants`.
- **Minors noted, not changed:**
  - Run's parse hops to a scoped big-stack thread, not ci-7's `shared_pool()` (private to the
    service; Task 36 carry stands).
  - Explain still resolves without the oracle.

Named exceptions added: `sql-resolve/src/lookup.rs` (`NoCatalog::with_ctx`); `scope.rs`
(`find_cte`'s ASCII rule, the qualified-star reference); `sql-split/src/exec_range/mod.rs`
(`ask`/`ask_with`); `hacivat-ui-editor/src/{service,preview}.rs` (`ReachZone::narrowed`, the
landing re-ask).

## m5-t28-fr2 — re-review follow-ups

- **The chooser count fills in.** `exec_preview` marks the document as waiting for the subquery
  map on every oracle miss, also when it answered with the count left out (`m5-t28-fr1` I1 c),
  so the map's landing asks again and the "N choices" hint becomes Run's count. Test
  `the_choices_hint_fills_in_when_the_map_lands` (two statements, parse passes held until the
  caret is in the subquery: no count, then Run's 3 once the map lands, with no caret move or
  timer).
- **A quoted `ANALYZE` value.** `explain_analyzes` strips `'` and `"` before comparing the value:
  `EXPLAIN (ANALYZE 'off')`, `('false')`, `("false")`, `('0')` run nothing and offer no subquery;
  `('on')` does. Test `a_quoted_analyze_off_is_off`.

## m5-t31 — the lint engine, suppressions, verified fixes and correctness rules 1-10

(Task 31: `crates/sql/sql-lint/src/{engine,config,suppress,fix,lib}.rs`,
`rules/correctness.rs`, the registry block `## m5-t31-registry` in `rules/mod.rs`; tests
`sql-lint/tests/{engine,suppress,fix_loop,rules_correctness}.rs` with `tests/support/mod.rs`,
`tests/corpus.rs` (wired, below), `tests/seams.rs` (the fix stub test replaced, below).
Named exceptions: `crates/sql/sql-lint/Cargo.toml` + `Cargo.lock` (R-M5-76), the block
`## m5-t31-fix-verify` appended to Task 29's `crates/sql/sql-fmt/src/verify.rs`, and the eight
INSP rows of `sql-testkit/corpus/datagrip/insp.toml` flipped to `active`: INSP-01, -02, -03,
-05, -06, -07, -12, -13. SQL-LINT-01; SQL-LINT-02 rows 1-10.)

### Controller rulings taken here

- **R-M5-76 (named exception).** `sql-lint` gains the normal dependency `sql-fmt` (and the
  `Cargo.lock` line): lint fixes are verified with the formatter's checks (plan T31
  Interfaces, `alg/13` SQL-LINT-01 step 5) and T1a's manifest table had left the edge out. No
  cycle (`sql-fmt` does not reach `sql-lint`); `sql-lint` reaches libpg_query only through
  `sql-fmt` (`BackendOutsideOwner` unchanged: `pg_query` stays in `sql-oracle-pg`); both crates
  stay salsa-, tokio- and l10n-free. `cargo xtask check-deps` passes without a rule change.
- **R-M5-77 (fix verification).** Each Safe fix is one of its rule's closed token
  substitutions; the engine builds a reference text and proves the fixed text against it
  (`check_at(reference, fixed, ctx, WhitespaceOnly, FixVerify)`, `comments_equal(original,
  fixed)`, a re-split with the dialect's client (boundaries unchanged), a re-parse (a new parse
  error reverts) and `verified_edits` with touching edits merged). Any refusal leaves the text
  unchanged with a reason. A fix is offered only when the rule's resolution facts are certain.

### What is built

- **Engine** (`lint_statement(stmt, cx, cfg)`, `lint_statement_with(rules, …)`; R-M5-3:
  salsa-free). The rules are a static registry (`rules::registry()`, SQL-LINT-02 order; Task 32
  appends). A rule runs when its level is not `Off`, `Rule::applies_to(dialect)` holds and its
  analysis level is available: `Syntax` and `Semantic` always (an empty `ScopeTree` answers
  `Unknown`, so a semantic rule stays silent), `Catalog` only with `LintCtx::catalog`. An
  `UNKNOWN_STMT` is skipped; a statement with parse errors (`Parse::errors` or an `ERROR` node)
  runs only the rules with `accepts_error_nodes` (none of 1-10). Dispatch is one iterative
  preorder walk; each node goes to the rules subscribed to its kind (`Rule::subscribe`).
  Messages are `(code, args)`: `lint.<rule id>`, arguments SQL text verbatim or integers.
  Ranges are the statement parse's own offsets; `shifted(diag, by)` moves a diagnostic and its
  fixes' edits to file offsets.
- **Budget.** `LintConfig::budget` (default `RULE_BUDGET` = 5 ms) per rule per statement: once a
  rule is over it, it is shown no further node, its findings for that statement are dropped (a
  partial answer could be wrong) and one Info `lint.meta.rule-budget` (argument: the rule id)
  covers the statement.
- **Config** (`config.rs`). A `LintConfig` layer maps a rule id, a group (`correctness`) or `all`
  to a `RuleLevel` (`Off`/`Info`/`Warning`/`Error`; `RuleLevel::parse` reads the setting
  spelling ASCII-caselessly); within a layer the most specific key wins.
  `LintConfig::layered(lower, higher)` drops every key of `lower` a key of `higher` covers, then
  adds `higher`'s: defaults < user settings < `.hacivat/sql.toml`, and a project's
  `correctness = off` silences a rule the user raised. Also `budget`, and
  `only_full_group_by: Option<bool>`: MySQL/MariaDB's `sql_mode` fact, which neither
  `DialectCtx` (lexer modes only) nor `CatalogView` (setting names, no values) carries.
- **Suppressions** (`apply_suppressions(text, ctx, cfg, has_catalog, statements, diags)`, file
  level, after the per-statement runs). The lexer's line comments (client-aware), so a string
  that looks like one is text:
  - `-- hacivat-ignore <name>[, …] [: reason]` on a line of its own: the next statement
    (**extension:** inside a statement, the rest of that statement); trailing after code: its
    line.
  - `-start`/`-end` ranges, paired by a shared name (or an `-end` without names); an unclosed
    start runs to the end of the text.
  - `-ignore-all` before the first statement: the whole file (the top of the active rule set);
    anywhere else it does nothing and is reported unused.
  - Names are a rule id, a group or `all`; each records `used`. An unknown name:
    `meta.unknown-rule` (Warning; no unused note). A known name that silenced nothing:
    `meta.unused-suppression` (Warning), only when a rule it names could run there (on, level
    available with `has_catalog`, dialect): suppressing a Catalog rule without a snapshot is not
    "unused". `meta.*` notes are never silenced by comments (their levels are settings).
- **Fixes** (`apply_fixes(text, diags, pick, ctx)`, `fix_loop(text, ctx, max_rounds, lint)`;
  R-M5-77). The closed forms (`fix.rs` module docs), read back from the text the fix is applied
  to, whatever produced the diagnostic:
  - `null-comparison.is-null|is-not-null`: the operator token of `x = NULL` (`==`) / `x <> NULL`
    / `x != NULL` whose right operand in the same `BinExpr` chain is the bare `NULL` literal,
    replaced by `IS` / `IS NOT`;
  - `ambiguous-column.qualify`: `q.` inserted at the start of a one-part `ColumnRef`, `q` the
    alias (or a table's last name part), as written, of a FROM item of the column's query block;
  - `derived-table-alias.add-alias`: `AS <alias>` inserted at the end of the `)` of an
    unaliased `SubqueryRef`, the alias plain lower-case ASCII, unreserved, spelled by no token
    of the statement (quoted or not, any ASCII case).

  One blank of padding each side is allowed; the fix code must belong to the diagnostic's rule;
  anything else is `UnknownFix` / `NotAllowed`. Verification, in order: the reference (each
  span replaced by ` <canonical> `); `sql_fmt::verify::check_fix(reference, fixed,
  WhitespaceOnly)` (= `check_at` at `OraclePriority::FixVerify`); `comments_equal(original,
  fixed)`; `split_kept(original, fixed, ctx, false)` and `split_kept(reference, fixed, ctx,
  true)` (execution and editor splits with the dialect's client: statements, terminators,
  confidence, `COPY` data, client commands; and the reference's code statement by statement);
  a whole-text parse of all three texts (statement count and kinds equal, no new parse error);
  finally `verified_edits(reference, fixed)` merged where edits touch (the `## m5-t30`
  `coalesced` carry), applied to the reference, must give `fixed` exactly. Errors map to
  `VerifyFailed`, and the oracle missing or over its guards to `OracleUnavailable`.
  - `FixPick::One(i)`: the user's pick (any safety). `FixPick::All`: only diagnostics with
    exactly one fix whose rule's fixes are `Safe`. An ambiguous column offers one fix per
    candidate, and only when every candidate has a qualifier T21 resolves certainly and alone
    to it, so "All" never chooses for the user.
  - Overlapping (or touching) fixes: the earlier rule in the registry wins; the other waits for
    the next round. `apply_fixes` is all-or-nothing.
  - `fix_loop`: at most `min(max_rounds, MAX_ROUNDS = 10)` lint passes; a round applies all
    single safe fixes together, else tries them one at a time; a round that applies nothing ends
    it. `rounds` counts lint passes (three independent fixes converge in 2: apply, then nothing
    left).
- **Rules 1-10** (`rules/correctness.rs`; every rule silent on `Unknown`):
  1. `unknown-relation` (Catalog, Error): a `TableRef` or an `INSERT` target whose
     `resolve_name(…, Relation)` is `Missing`; range and argument the written name.
  2. `unknown-column` (Catalog, Error): a `ColumnRef` that is `Missing`. On PostgreSQL a
     qualified `c.nope` is silent: T21 answers `Unknown` (attribute notation `nope(c)`).
  3. `ambiguous-column` (Semantic, Error): `Found` with a non-empty `ambiguous` list; arguments
     the name and the candidate count; fix: qualify (above).
  4. `null-comparison` (Syntax, Warning): `=`, `==`, `<>`, `!=` with a bare `NULL` operand (not
     `<=>`, `IS [NOT] DISTINCT FROM`, `'NULL'`, a `SET` assignment); range from the chain's
     first operand to the `NULL`; a `NULL` on the left reports without a fix.
  5. `insert-values-count` (Catalog, Error): with a column list, each `VALUES` row (or a plain
     `SELECT`'s width, known when no `*`) must match the list. Without a list (R-M5-57):
     PostgreSQL only more values than columns (the first N columns are the targets);
     MySQL/MariaDB likewise (invisible columns are not in the view); SQLite any difference when
     the table has no generated column, else only more. Range: the row (or the `SELECT`);
     arguments expected, found.
  6. `null-into-not-null` (Catalog, Warning): a bare `NULL` in `VALUES` for a NOT NULL column,
     the column mapping certain (listed names matched by the server's column rule, as
     `sql-resolve` probes, `Maybe` = no mapping; positional on PostgreSQL, and on SQLite without
     generated columns). Exempt because the server turns the NULL into a value: MySQL/MariaDB
     `AUTO_INCREMENT` and `TIMESTAMP*` columns (`explicit_defaults_for_timestamp` off), SQLite
     rowid aliases and every SQLite primary-key column (a rowid table's non-integer key takes
     NULL unless declared NOT NULL, which the view may not tell apart). A PostgreSQL `BEFORE
     INSERT` trigger could replace the NULL: the rule is a Warning.
  7. `insert-into-generated` (Catalog, Warning; PostgreSQL, MySQL, MariaDB, SQLite): a listed
     column that is generated (stored or virtual) or `GENERATED ALWAYS AS IDENTITY` without
     `OVERRIDING …`, unless every `VALUES` row gives it `DEFAULT`; range the listed name. Only
     with an explicit column list.
  8. `missing-group-by` (Semantic, Warning): a `SELECT` core without `GROUP BY` whose
     `query_shape` has an `Aggregate` item and `ColumnRef` items; each such item is reported (an
     aggregate nested in an expression does not count: the safe side). MySQL/MariaDB only when
     `only_full_group_by == Some(true)`. SQLite fires (SQL-LINT-02 says "all"), although SQLite
     defines bare columns with aggregates; **PO note:** one line of `applies_to` if unwanted.
  9. `derived-table-alias` (Syntax, Error): an unaliased `SubqueryRef` (`LATERAL` and `VALUES`
     bodies included) on MySQL, MariaDB, and PostgreSQL with a known major below 16 (an unknown
     PostgreSQL version and the PG-wire forks: silent). Fix: add the first free `tN`.
  10. `set-op-column-count` (Semantic, Error): the operands of a `SET_OPERATION` chain whose
      widths are all known from the text (select lists without `*`, agreeing `VALUES` rows,
      parenthesised queries, nested chains that agree) and differ from the first; each differing
      operand is reported.
- **Corpus wiring** (`tests/corpus.rs`): the seed catalog through `MemCatalog::from_json`, per
  statement scopes from `build_scopes(…, CatalogLookup::new(view, Playground context))`,
  `lint_statement`, `shifted`, then `apply_suppressions`. Script-mode rows and settings are
  refused until a task wires them. The tally asserts at least the eight T31 rows ran. The
  statement node is the parse root's first child (the `## m5-t04a` root change; T10's wiring
  cast the root).

### Deviations

1. **The client-aware re-split and the `FixVerify` priority live in `sql-fmt`** (named exception
   in T29's `verify.rs`). R-M5-77 needs both, but `sql-lint` reaches neither `sql-split` nor
   `sql-oracle-pg`, and R-M5-76 allows one manifest edge (adding a `sql-split` edge as well was
   refused by the permission check as an unapproved manifest edit). The block
   `## m5-t31-fix-verify` adds `verify::check_fix` (`check_at` at `FixVerify`) and
   `verify::split_kept(original, edited, ctx, same_code) -> bool` (the `## m5-t30-fr1` C1
   reading: both split modes with `client_for`). It returns a `bool`, not a new `VerifyError`
   variant, so it does not collide with T30's `HintMoved` on merge. When T30 merges, its
   private `Shape` in `build/mod.rs` and `split_kept` read the same facts; folding one into the
   other is a cleanup, not a behaviour change.
2. **Public API added to the T1a seam:** `Rule`, `RuleMeta`, `RuleGroup`, `AnalysisLevel`,
   `FixSafety`, `Sink`, `lint_statement_with`, `rule_meta`, `rule_ids`, `shifted`,
   `apply_suppressions`, `fix_loop`, `FixLoop`, `MAX_ROUNDS`, `RULE_BUDGET`, `LintConfig::{set,
   layered, level_of}`, `RuleLevel::{parse, of, severity}`. `LintCtx` is unchanged (T25 builds
   it). `FixError::NotImplemented` is gone (nothing fails that way now); `NoFix`, `UnknownFix`,
   `NotAllowed`, `NewParseErrors`, `BoundaryChanged` are new.
3. **`seams.rs`**: `stub_never_applies_a_fix` became
   `a_fix_outside_the_closed_forms_is_never_applied` (`One` → `UnknownFix`, `All` → `NoFix`).
   `stub_lint_reports_nothing` (`DELETE FROM t`) still holds for rules 1-10; Task 32's
   `delete-without-where` changes it.
4. **The test support pins a roomy budget** (10 s) for the rule goldens and the corpus; the 5 ms
   budget is tested deterministically in `engine.rs` (a rule sleeping 15 ms per node is stopped
   after its first node). A heavily loaded test machine must not cut a real rule in a golden.
5. "Weak warning" (SQL-LINT-02 row 19) is Task 32's; `RuleLevel` has no such level yet.

### Carries

- **Task 25 (`sql-sema::lint`)**: call `lint_statement` per statement with the scopes and context
  it builds, `shifted` to file offsets, then `apply_suppressions` once over the file (statement
  ranges in order, `has_catalog`).
- **Task 32**: append the new rules to the `## m5-t31-registry` block. A new fix form
  (`unused-cte` "remove", Unsafe) is a named exception in `fix.rs::read_form` with its own
  reference substitution; anything not listed is refused (`UnknownFix`). Update
  `seams.rs::stub_lint_reports_nothing`.
- **Task 40 (`lint_config.rs`, one-click fixes)**: read `.hacivat/sql.toml` and the settings into
  layers (`RuleLevel::parse`, `LintConfig::layered`); fill `only_full_group_by` from the
  session's `sql_mode`; run `apply_fixes`/`fix_loop` on the parse pool (they parse and run
  libpg_query; R-M5-25, R-M5-28); `OracleUnavailable` is the "waits for the oracle or refuses"
  case of `fix_waits_for_the_oracle_or_refuses`.

## m5-t31-fu — one split-shape check for the formatter and the lint fixes (R-M5-80; supersedes `## m5-t31` deviation 1's `split_kept`)

- **R-M5-80 (controller).** The fix-verification helpers live in `sql-fmt::verify` as a named
  exception (`## m5-t31` deviation 1 accepted); the reshaped `sql-lint` seam (deviation 2) is
  accepted.
- **One shared check.** After merging `m5` (T30, T30-fu), T30's private `Shape` moved from
  `sql-fmt/src/build/mod.rs` into `verify.rs` as the public `verify::SplitShape` (with
  `mapped` and the code-token reader). The formatter (`format_range`) and the lint fixes use
  the same type; `split_kept` is gone; `check_fix` stays. The semantics are the stricter
  `## m5-t30-fu` ones: per mode (execution and editor, the dialect's client), each statement
  mapped through the edits onto a statement with the same code tokens, terminator, confidence
  and `COPY` data, and the same client commands.
  - `SplitShape::of(text, ctx)` and `differences(&after, raw)`: the formatter's check
    (unchanged behaviour). A lint fix runs it from the reference text to the fixed text, with
    `raw` the `verified_edits` between them (whitespace only), so it must come out empty.
  - `SplitShape::same_boundaries(&after)` (new): the same facts with the code aside, for an
    edit that changes code by design. A lint fix runs it from the original to the fixed text.
- **Rule 8 on SQLite** (PO question, ruling: follow the spec for now). It fires by default, and
  one switch turns it off: `LintConfig::missing_group_by_on_sqlite` (default `true`; layered
  like `budget`). Tested in `rule_8_missing_group_by`. **Carry (Task 40/42):** expose the
  switch as a setting if the PO turns it off.

## m5-t31-fr1 — review fix round 1 (supersedes the m5-t31 points named below)

Hostile review of `e718a08b`. It verified the NULL fix's structure and precedence, the qualify
fix, the alias choice, the budget and the shared `SplitShape`. Over 44,702 REL_17_2 statements
the fix loop made 14 fixes, one of them defective. Tests: the `## m5-t31-fr1` parts of
`sql-lint/tests/{fix_loop,rules_correctness,suppress}.rs`.

- **C1 — `==` is equality only in SQLite.** Supersedes "`=`, `==`, `<>`, `!=`" in rule 4 and in
  the null-comparison fix form. In PostgreSQL `==` is a user operator (or an error), and
  MySQL/MariaDB have none, so `comparison(op, dialect)` accepts `==` on SQLite only. On
  PostgreSQL, MySQL and MariaDB the rule is silent and a forged `==` fix is `NotAllowed`.
- **I1 — one alias per statement per round.** Each add-alias fix picks the first `tN` free in
  the text as it was, so two fixes in one statement picked the same name (`(SELECT 1) AS t1 JOIN
  (SELECT 2) AS t1`; three such statements in REL_17_2). `apply_fixes` now keeps one add-alias
  fix per statement in a batch, and the loop's next round picks the next free name. Tested on
  the review's case and the three REL_17_2 statements: every alias distinct, and nothing left
  to fix.
- **I2 — mode-dependent `||` (MySQL/MariaDB).** `||` is `OR` by default but concatenation
  (binding tighter than `=`) under `PIPES_AS_CONCAT`, `ANSI` or MariaDB `ORACLE`. The tree read
  with the default modes may then not be the server's, and `a IS NULL || 'x'` would mean
  something else.
  - When the token before the comparison's first operand, or after the `NULL`, is `||`, the rule
    still reports but offers no fix, unless `LintConfig::sql_mode_known`.
  - `read_form` refuses such a fix (`FixError::Unproven`) unless `FixEnv::sql_mode_known`.
  - PostgreSQL and SQLite are unaffected (`||` is always concatenation there).
- **I3 — rule 6 stays silent where the server takes the row.**
  - MySQL/MariaDB `INSERT IGNORE`.
  - MySQL/MariaDB multi-row inserts unless `LintConfig::strict_mode == Some(true)`; outside
    strict mode the implicit default is stored.
  - SQLite `INSERT OR IGNORE`.
  - SQLite `INSERT OR REPLACE` / `REPLACE INTO`, for a column with a default.
- **I4 — rule 2 on SQLite.** A missing `"…"` name is silent: SQLite's DQS fallback reads it as a
  string.
- **M1 — suppression names.**
  - Names are separated by white space and commas, and a `:` starts the reason.
  - A names-less `-ignore-all` (also `-- hacivat-ignore-all: reason`) means `all`.
  - Any other names-less form warns `meta.unknown-rule` at the comment (an empty name).
- **M2 — `-start`/`-end` pairing.** Kept and documented: a start pairs with the first later end
  that shares one of its names exactly (not by group), or the first later end without names.
- **M3 — `FixPick::Fix { diag, fix }`** picks one candidate of a diagnostic that offers several
  (an ambiguous column's qualifiers).
- **M4 — the qualifier is proven again in `read_form`.** It used to come only from the producer.
  `apply_fixes_in` and `fix_loop_in` take a `FixEnv { catalog, context, sql_mode_known }`.
  `read_form` rebuilds the statement's scopes over the catalog and requires that the bare
  column is ambiguous and that `qualifier.column` resolves certainly and alone to one of its
  candidates (`rules::correctness::qualifier_resolves`). Without a catalog
  (`apply_fixes`/`fix_loop`, the default env) a qualifier fix is `Unproven`. New
  `FixError::Unproven`.
- **M5.** The NULL rule no longer copies the statement text per `BIN_EXPR`. The padding reads
  the characters next to the operator token (`padded_replace(around, …)`).
- **M7.** A trailing suppression covers only diagnostics that start on its line (supersedes
  "that line" meaning any intersection).
- **M8 — note for T25.** `sql-sema` builds `LintCtx` per statement (scopes over the same
  catalog view and the statement's `StmtContext`, Script or Playground), calls `lint_statement`,
  `shifted` to file offsets, then `apply_suppressions(text, ctx, cfg, has_catalog, statement
  ranges, diags)` once per file. The app (T40) passes the same catalog, context and the
  session's `sql_mode` facts (`LintConfig::{only_full_group_by, sql_mode_known, strict_mode}`,
  `FixEnv`) to the fixes.

## m5-t25 — the salsa query graph

(Task 25: `crates/sql/sql-sema/**` (`src/{lib,db,queries,shape}.rs`; tests
`{graph,backdating,cancel,memory}.rs` with `tests/support/mod.rs`, `tests/seams.rs` extended).
Named exception: `sql-resolve/src/effects.rs` + one `lib.rs` export line, `ScriptFold` (below).
SQL-SEM-01, R-M5-3, R-M5-5, R-M5-16, R-M5-25.)

### What is built

- **Writer (`SqlDb`, the analysis host's).** `new()` / `with_green_cache(Arc<DropOnPool<GreenCache>>)`
  (the service's `SharedGreen`, so the worker and salsa share entries, `## m5-t18` carry);
  `set_catalog(ConnId, Arc<dyn CatalogView>)`, `set_session(ConnId, PinnedSession)`;
  `open(FileId, text, DialectCtx, ClientFlavor, &FileConfig)`, `set_text`, `set_dialect`,
  `set_config`, `close`; `sweep()`; `analysis()`; `revision()` (input writes). `FileConfig {
  connection, mode: ResolveMode, lint: Arc<LintConfig>, reduced_tier }`, `Default` = no
  connection, Playground.
- **Inputs and durability** (alg/11 :259-266): `SourceFile { id, text (LOW), dialect, flavor,
  settings (MEDIUM) }`; `CatalogSnapshot { view }` (HIGH); `SessionState { session:
  PinnedSession }` (MEDIUM); `FileSettings { connection, mode, lint, reduced_tier }` (MEDIUM).
  Interned: `StmtText { ctx: DialectCtx, text }` (the whole `DialectCtx`: dialect, server version,
  lex modes, as `GreenKey`), `StmtSlot { file, idx }` (one interned key for every per-place query).
- **Queries.** Context-free, keyed by `StmtText`: `parse` (LRU 512; the shared green cache first
  with the worker's key `GreenKey::new(ctx, Tolerant, Limits::EDITOR, strict text)`, then a
  parse that is inserted), `stmt_effects(s, Option<IdentCtx>)` (`stmt_effects_in` with the
  catalog's `IdentCtx`, `## m5-t22` carry), `safety` (advisory: `classify` with no catalog,
  `ClientFlavor::None`, unknown lexing modes; never wired into Run). Per file: `split` (the
  worker's editor-mode split through `SqlDocument`, statements and client `Command` segments),
  `split_shape` (ranges stripped), `is_large`, `script_effects`, `start_context`, `contexts`.
  Per place (`StmtSlot`): `stmt_at`, `ast_shape` (LRU 512), `effects_unknown_at`, `scopes`
  (LRU 512), `resolve` (LRU 512), `diagnostics`, `lint`. No `types`/`child_docs` (v1.x).
- **Readers (`Analysis`).** `Send`, not `Sync`, not `Clone` (the T1a seam tests hold).
  `revision`, `cancel_handle() -> CancelHandle` (salsa's `CancellationToken`, wrapped: `Err(Local)`),
  `text`, `is_large`, `statement_count`, `statement_ranges`, `statement_at`, `parse(file, idx) ->
  StmtParse { range, parse: Arc<Parse> }`, `context_before` (full, deltas included),
  `view_before` (the `OverlayView`), `scopes` (current-tree ranges), `names(file, idx) ->
  Vec<NameAt { range, kind, resolution }>` (document offsets), `diagnostics(file, range)`,
  `lint(file, range)` (statements touching the range; document offsets), `safety(file, idx)`.
  Every call maps salsa's `Cancelled::{PendingWrite, Local, PropagatedPanic}` to
  `Err(sql_sema::Cancelled)`; any other panic is re-raised (the pool job catches it,
  `PoolError::JobPanicked`), and the readers that waited on it get `PropagatedPanic`. No salsa type
  is public (`seams.rs` now also checks that `db.rs`, `queries.rs`, `shape.rs` declare no `pub`
  item).
- **Diagnostic codes** (machine ids, rendered by Fluent in the app, Task 35): `parse.<id>` for
  every `ParseErrorCode` (`parse.expected-expression`, `parse.not-implemented`, …, `parse.unknown`
  for a code added later), `Severity::Error`, `DiagSource::Parse`; `resolve.missing-relation|
  -column|-function|-schema|-database|-type` for a certain `Missing` only (`Unknown` never makes a
  diagnostic), `Severity::Error`, `DiagSource::Resolve`, one `DiagArg::Sql` (the name as written,
  trivia left out). `diagnostics` is statement-relative; `Analysis` shifts it.

### Decisions

- **Explicit contexts, no context keyed by text** (the review probe). Context-dependent queries
  are keyed by the statement's place (`StmtSlot`) and read the context through `contexts`. alg/11
  keys `scopes`/`resolve` by `(StmtText, Arc<StmtContext>)`; that key changes with a comment (a
  new `StmtText`), so `comment_edit_does_not_rerun_resolve` could not hold, and interning a
  context per statement costs a hash of its deltas. Sharing across files stays where it is
  context-free: `parse`, `stmt_effects`, `safety`. Test `same_text_two_dialects_never_share_context`
  (two dialects, two parses; the same PostgreSQL text against two connections, two answers).
- **The canonical tree (`ast_shape`).** Every trivia token's text replaced by one canonical text
  per kind (whitespace `" "`, line break `"\n"`, `--`, `/**/`); `HINT_COMMENT` kept (Task 26 reads
  `SET_VAR`); nodes, tokens and trivia positions kept (the readers' `compact_text` gaps, PG string
  continuation). Subtrees already canonical are the parse's own nodes. **salsa stores the new value
  of a backdated query** (only `changed_at` is backdated, `function/backdate.rs`), so a value
  compared "equal" must be interchangeable: equal canonical trees are identical (text and ranges),
  and scopes built over the old one are valid for the new one. A first version compared trees
  "without trivia" and kept the parse's tree; it would have paired old-tree scope ranges with
  new-tree name positions after an LRU eviction of `resolve` (found before commit, not shipped).
  Equality is an iterative walk (R-M5-54), after a pointer check.
- **`resolve` has no ranges.** One entry per name position (a `COLUMN_REF`, `TABLE_REF` or
  `CALL_EXPR` with a `QUALIFIED_NAME`, Task 21's enumeration) in preorder; readers pair them with
  their own tree's positions (`names`, `diagnostics`). It reads `ast_shape`, `scopes` and
  `effects_unknown_at` only: `resolve_name` reads `StmtContext::effects_unknown` and nothing else
  (the lookups are in the scopes). Test `resolve_reads_only_its_projection` builds scopes from the
  full context and `overlay_view` and compares every name over a script that moves the context in
  every way the fold reads.
- **`scopes` is over the canonical tree**, whose ranges are the current tree's unless trivia was
  canonicalised; `Analysis::scopes` and `lint` then build the current tree's (not memoized: a
  second scopes memo per statement cost more memory than the rebuild).
- **Contexts in one pass (`contexts`, `ScriptFold`).** A tracked `context_before(file, idx)` that
  folds the whole prefix with `fold_effects` is `O(n·k)` in time and memory (`StmtContext` copies
  its delta list): the dense 2 MB script held **37 GB** and took 200 s. `contexts` folds the
  effects that change anything once (`ScriptFold`, below), records each distinct context without
  its deltas (`light`) plus how many of the file's deltas it holds, and builds the overlay views
  incrementally (`OverlayView::apply` shares structure), exactly as `overlay_view` places each
  delta. `CatalogLookup::overlay(view, light)` reads the context's path, database and
  `effects_unknown` only. `script_effects` leaves out units whose effects are empty (no delta,
  session op, transaction op or unknown: folding them changes nothing, `Fold::apply` checked).
  `contexts` is `no_eq`; `scopes` backdates. Test `contexts_equal_the_whole_prefix_fold`
  compares every statement's context with `fold_effects` of its prefix.
- **Named exception, `sql_resolve::ScriptFold`** (Task 22's file, appended block `## m5-t25`):
  `new(start)`, `apply(&StmtEffects)`, `context_light()`, `deltas_len()`, `deltas()`,
  `delta_paths()`. The fold only appends to its delta list (`push_delta`, `roll_back_ddl`), so a
  prefix's deltas are a prefix of the list; `context_light` is `Fold::finish` without the copy.
- **`CREATE TABLE IF NOT EXISTS` with the catalog** (`## m5-t22` carry). For a non-temporary
  table without `ON COMMIT` whose catalog-free reading is the table's `Drop` + `UnknownScope`,
  `script_effects` keeps the table as written and the effects of the same tree without the
  `IF_NOT_EXISTS` child (green edit). `contexts` asks the overlay in force: certainly `Missing` →
  the create; `Found` and schema-qualified → no effect; anything else (an unqualified `Found` may
  stand in a later schema of the path; `Unknown`, e.g. after a rollback's `UnknownScope`) → the
  unknown reading stands. Test `create_table_if_not_exists_is_read_with_the_catalog`.
- **Large files (R-M5-16)**: `is_large` = `viewport_only(bytes, statements, reduced_tier)`.
  Script contexts then read no earlier statement: statement 0 sees the start, every later one the
  start with one `StmtEffects::unknown()` folded (every lookup that could depend on an earlier
  statement is `Unknown`, never `Missing`). Readers ask for the viewport's and the caret's
  statements (Task 35/36); the API is range-based. Test `large_files_read_no_earlier_statement`.
- **Catalog revisions.** `set_catalog` with the current view's generation and `IdentCtx` (or the
  same `Arc`) writes nothing: no revision, no cancellation. A new generation is a HIGH write; what
  it does not change backdates at `scopes`. A connection's session set before its catalog is kept
  until the catalog arrives; a file configured with an unknown connection resolves against no
  catalog until then (test `a_file_waits_for_its_connections_catalog`).
- **Close** empties the file's inputs (text `""`, no connection) and forgets the id. salsa cannot
  delete an input; the statements' memos go with their interned keys (salsa's interned-value
  collection) or the LRU.
- **Cancellation.** Every statement of a reader pass is a query boundary; `script_effects`,
  `contexts` and `resolve` check every 256 units, names or effects. One statement's parse is not
  interruptible (no hook in the parser); `Limits::EDITOR` bounds it.
- **Stacks.** `parse`, `stmt_effects`, `scopes`, `resolve`, `diagnostics` and `lint` assert a big
  stack in debug builds; every test runs on `spawn_big_stack` or a `ParsePool`.
- **Test hooks without `test-support`** (manifests are frozen): `trace_queries`,
  `take_query_trace -> Vec<QueryEvent>` (salsa's `WillExecute`/`DidValidateMemoizedValue`/
  `DidSetCancellationFlag` by query name, and the bodies that ran with their key, at most 200,000
  events), `parse_counts`; `#[doc(hidden)]`, no effect unless turned on.
- **C-M5-8 (RLS) and R-M5-74** are the facade's (`touched_objects_for_text`, M8): the editor's
  resolution does not pin sessions, so nothing in this task changes; the carry stays with M8 and
  catalog introspection.

### Memory (alg/25 §2.1: ≤ 64 MB for a 2 MB file)

Counting allocator in `tests/memory.rs` (a test-only `unsafe impl GlobalAlloc` forwarding to
`System`, as R-M5-51 accepted for Task 5); release build, Script mode, the seed catalog, every
statement's diagnostics and lint, then `sweep()`:

| Document | Lines | Statements | Held | Peak (before the LRU applies) | Analysis |
|---|---|---|---|---|---|
| alg/25's reference (50k lines, 2 MB, formatted statements; asserted) | 49,511 | 9,521 | 37.2 MB | 103.8 MB | 0.43 s |
| dense (one-line statements; recorded, not bounded) | 44,334 | 29,556 | 73.1 MB | 229.9 MB | 0.8–1.1 s |

The held memory is salsa's per-statement bookkeeping (about 2.4 KB a statement: a memo and an
edge list for every query, evicted memos included, and the interned keys), the split's texts and
the 2,048-entry green cache; trees beyond 512 statements go at the next revision. **Deviation /
for the controller:** the plan's test asserts the reference document (alg/25 defines the budget
for "a 50k-line, ~2 MB" file); the dense 2 MB file is over the budget (73 MB) and is recorded as
`HV-FACT T25 memory_2mb_dense`. The peak of a first whole-file pass holds every tree until the
next revision: Task 36 should `sweep()` after a whole-file pass (or ask only the viewport, as
R-M5-16 does above 4 MB).

### Tests

`graph.rs` 9 (`same_text_two_dialects_never_share_context`, `parse_reuses_the_workers_green_node`,
`contexts_equal_the_whole_prefix_fold`, `resolve_reads_only_its_projection`,
`script_and_playground_fold_as_d055_says`, `create_table_if_not_exists_is_read_with_the_catalog`,
`large_files_read_no_earlier_statement`, `closing_a_file_drops_its_inputs`,
`a_file_waits_for_its_connections_catalog`), `backdating.rs` 4 (the plan's), `cancel.rs` 3
(`catalog_write_cancels_readers` — no diagnostics body starts after the cancellation flag in the
trace; `analysis_snapshot_moves_to_another_thread` — with a local cancel;
`query_panic_does_not_poison_other_readers` — a catalog that panics inside a lookup), `memory.rs`
1 (`#[ignore = "perf"]`), `seams.rs` 2, `salsa_pin.rs` 1. Mutations checked: no canonical tree,
stale scopes reused after a comment edit, `resolve` reading the full context — each fails a test.

### Carries

- **Task 33a/33b/34/35:** `Analysis` is the entry: `parse`, `scopes` (current ranges),
  `context_before`, `view_before`, `names`, `diagnostics`. Completion rebuilds scopes over its
  marker text with `view_before` and the context. Task 35 renders `parse.*`/`resolve.missing-*`
  (no FTL is added here) and decides whether `parse.not-implemented` is shown.
- **Task 31:** `LintCtx::context` is the context **without its deltas** (`deltas` empty); the
  file's deltas are in `LintCtx::catalog` (the overlay).
- **Task 36:** own one `SqlDb` on the 16 MiB host thread with the service's green cache; open
  files with their connection; call `sweep()` after a whole-file pass; run readers on the parse
  pool, each with its own `Analysis`, dropped at the end of the job; never hold one on the host
  thread while writing; give reader results that hold trees (`StmtParse`) a `DropOnPool`; map
  `Err(PropagatedPanic)` to an empty result logged once.
- **Task 43:** measure a keystroke in a 50,000-statement Script file (`split` and
  `script_effects` run per keystroke and are `O(n)`; the documented fallback is to hand the
  worker's split to salsa as inputs), and the dense memory case above.

## m5-t25-fr1 — review fix round 1 (supersedes the m5-t25 points named below)

(Review of `19c6216a`: no stale answer under a 200-seed × 40-step edit differential, eviction
pressure and cancellation; the one-pass fold is equivalent; trivia backdating and `IF NOT EXISTS`
fail closed. The reviewer's probes are kept as `sql-sema/tests/review_fr1.rs`, 7 tests.)

- **I1: memory after close (supersedes m5-t25's "Close" point and the `StmtSlot` line of "Inputs
  and durability").** `StmtSlot`, interned from `Analysis` (outside any query), had durability
  `MAX`: salsa never reuses such a key, so every place's memos lived forever (the dense file held
  72.9 MB after close, +42 MB per open/close cycle). Now:
  - `StmtSlot` is a **tracked struct** created only by the per-file query `slots(file)` (which
    reads the projection `stmt_count`): a place past the end of the file (an edit that removes
    statements, a close) is deleted when `slots` runs again, and salsa drops every memo keyed by
    it (`delete_entity` clears the memo table). Places that stay keep their identity and memos.
  - `close` empties the inputs and runs `slots`, `script_effects` and `contexts` over the empty
    text on the host thread, so the file-level memos hold nothing of it; the inputs go to a free
    list that the next `open` reuses (salsa cannot delete an input).
  - **What stays after close** is keyed by statement text: the interned `StmtText` (with its
    text), its evicted `parse` memo and its `stmt_effects` memo, about 0.6 KB a statement, until
    salsa reuses those keys (after three revisions without a read, one key per new key interned;
    salsa has no API to reclaim stale interned keys eagerly), plus the service's green cache
    (bounded, 2,048 parses). Measured (release, the dense file, 29,556 statements): 45.3 MB open
    → **21.6 MB after close** (17.3 MB of it without the green cache); cycles 21.6 → 23.3 → 23.3 MB
    (no growth after the first reopen). Test `closing_a_file_frees_its_memory`
    (`#[ignore = "perf"]`). **Not "a few MB"**: reaching that needs a content-keyed `parse` outside
    salsa (the plan lists it as a tracked query) or an eager interned-key reclaim salsa does not
    have; left for the controller.
- **I2: a large file's statement 0 after a client command** (supersedes m5-t25's "Large files"
  point). In the viewport-only tier a statement sees the start context only when **no unit**
  precedes it (`split_shape.stmts[idx] == 0`); after any statement or client command (psql `\c`,
  mysql `source`, sqlite3 `.open`, …) it sees the unknown fold. Test
  `large_file_statement_zero_after_client_command` (three flavors, both tiers, with and without
  the command).
- **Ruling R-M5-82 (memory bound).** Sema works in the viewport-only tier above **16,000
  statements** (`queries::SEMA_LARGE_STATEMENTS`) or above 4 MiB (or the editor's reduced tier),
  whichever comes first. The held-memory estimate `6.8 MB + 1.79 KB × statements + 6.4 × bytes`
  is 62.3 MB at the tier corner (16,000 statements, 4 MiB). `memory_for_a_2mb_file_is_under_64mb`
  now asserts the corner estimate, the reference document (37.5 MB held, estimate 37.3 MB, within
  10 %) and the dense document (now viewport-only: **45.5 MB held**, peak 193 MB when every
  statement is asked for in one revision) under 64 MB. This supersedes m5-t25's memory table row
  "dense … recorded, not bounded".
- **Minors.** `sweep()` cancels every reader in flight (`Err(PendingWrite)`), documented.
  `revision()` counts input writes, one per changed input field (`close` counts each of its
  writes; creating an input is not a write), documented.

### Carries (added)

- **Task 36:** run a whole-file pass in chunks of at most 2,000 statements with `sweep()` between
  chunks (peak ≈ held + 11 MB) and re-issue a read that got `PendingWrite` from a sweep; in the
  viewport-only tier (above 16,000 statements or 4 MiB) ask for the viewport's and the caret's
  statements only.
- **Task 43:** besides `split` (`O(n)` per keystroke), measure `script_effects` (re-run on every
  edit that changes a statement's text: one memo hit per statement, a parse per changed one) and
  `contexts` (re-run on every edit that changes an effect: `O(n + k)` fold and overlay builds,
  then every statement's `scopes` re-runs and backdates) on a 16,000-statement Script file.

## m5-t36 — the analysis host and the versioned, cancellable language service

(Task 36: `hacivat-sql-editor/src/{host,catalog_bridge,service}.rs` (service named items),
`usage.rs` (the seam stays; `hacivat-exec` `history/usage.rs` gets its bodies); tests
`hacivat-sql-editor/tests/{host,bridge,service_m5}.rs` with `tests/support/lang.rs`. UI-EDIT-15;
R-M5-5, R-M5-15, R-M5-16, R-M5-25, R-M5-35, R-M5-47, R-M5-82.)

### One host per process (supersedes `## m5-ci-7`'s `shared_pool()`)

- `AnalysisHost` owns the salsa `SqlDb` on its own thread (`hacivat-analysis-host`, started
  with `spawn_big_stack`), the `ParsePool` (`min(4, cores / 2)` threads) and the green cache
  (`DropOnPool::without_pool`), so the worker's `DocSyntax` and salsa's `parse` share entries
  (the `## m5-t18` and `## m5-t25` carries).
- `AnalysisHost::shared()` is the process's host, held through a `static Mutex<Weak<_>>` (the
  ci-7 pattern): never two at a time. The app takes it once into a GPUI global
  (`console::view::language_host`) and hands it to every service
  (`SqlLanguageService::with_host`: consoles, script tabs, DDL views). A service made with
  `new()` takes the shared one at its first `open`.
  - **Deviation from "one service per app":** the app makes a service per console and per DDL
    view (ci-7), so "one per app" holds for the host, not the service.
- **Lifecycle:** jobs hold the host's channel weakly. With the last holder gone the host thread
  sees its channel closed, abandons its queued reads, and drops the database on its own big
  stack; the pool's threads end with it. `THREAD_SLACK` is unchanged.
  `the_shared_pool_is_one_and_ends_with_its_last_holder` now proves the host's pool goes too.
- **The worker's pool and cache** are the host's (`Passes.pool`, `Passes.green`). `SharedGreen`
  and `shared_pool()` are gone. Two worker tests now count parses plus cache hits, because the
  cache is shared by every test of the binary (`worker_parses_only_on_a_big_stack`,
  `worker_never_parses_on_the_ui_thread`; named exception, the property is unchanged).

### What the host is told

- **Commands** on a std channel: `Open`, `Text`, `Dialect`, `Config`, `Close`, `Bind`, `Unbind`,
  `Session`, `Poll`, `Read`, `Finished`. The host drains everything pending, then applies it in
  order. A `Text` that a later `Text` of the same file supersedes (with no `Open`/`Close`
  between) is skipped.
- **Texts come from `change`, not from the worker (deviation).** `change` sends the same O(1)
  rope clone the worker gets, and the host makes the string on its own thread. Waiting for the
  worker's analysis would delay every read by an analysis. The UI thread still only records the
  edit.
- **Configuration** (`FileConfig`): the connection of the document's binding; the resolve mode
  (the status-bar choice, else the origin's default from `editor.resolve_mode`: a console
  Playground, a library file Script, D-055; `DocOrigin` comes from the app after `open`); the
  reduced tier from `DocContext.tier`; lint at its defaults until Task 40.

### Reads

- **A read is a job on the parse pool.** It owns its own `Analysis` (taken by the host when it
  dispatches) and drops it before it reports. No reader runs on the host thread, the UI thread
  or a GPUI executor thread, and the host never holds a snapshot while it writes (rule 2).
- **Lanes (UI-EDIT-15 step 3).**
  - `Immediate`: completion and hover, dispatched at once.
  - `Background`: diagnostics passes, at most `threads - 1` at a time. A pass waiting on
    libpg_query (Task 35's first error) therefore never holds every pool thread an immediate
    read needs (`## m5-t29` carry N11; the classifier has its own pool).
- **One in flight per kind per document.** A newer request replaces the older: its ticket is
  cancelled (a flag the host and the job read, plus the snapshot's `CancelHandle`, so salsa
  stops it with `Local`) and its poller is dropped, so its reply is never called.
  `LanguageService::cancel` does the same by id.
- **Cancellation by writes.** A read that gets `PendingWrite` is issued again (at most 5 times).
  `Local` ends silently. `PropagatedPanic` and any panic (`catch_unwind` at the bridge) give an
  empty result, counted and logged once.
- **Point reads** (completion, hover) read exactly the request's version. If the host's text
  moved on before the job ran, the outcome is `Stale` and is dropped (the editor asks again).
- **Diagnostics passes (R-M5-82, `## m5-t25-fr1` carries).**
  - The whole file is read in chunks of at most 2,000 statements, with `sweep()` between chunks
    and after a pass over more than 512 statements (the LRU size). A smaller pass does not
    sweep: a sweep cancels every reader in flight.
  - In sema's viewport-only tier (above 16,000 statements or 4 MiB, or the editor's reduced
    tier) only the editor's viewport is read. The caret's statement is not known to the
    service; completion and hover read at their own offsets.
  - A chunk read under a newer text starts the pass over.
  - Two stages: `Parse` (the own parser's errors) is asked at once after each edit; `Semantic`
    (everything else) 150 ms after the last edit. A context change (SQL context, connection,
    resolve mode, tier, `refresh`) asks both at once.
- **No parse is added to the UI thread.** `exec_preview`, `fast.rs` and `preview_now` are
  untouched (R-DF-11).

### Replies (no GPUI wake from a foreign thread)

- **Outcomes are polled.** A job puts its outcome into a `Slot`. A foreground task looks every
  2 ms (`READ_POLL`, fake time in tests) and stops at the timeout: completion 2 s (an empty
  answer with `timed_out`, "No suggestions (timed out)"), everything else 5 s (dropped
  silently). This is the `## m5-t18-fr1` I1 reason: a pool thread waking a GPUI task fails the
  test scheduler, and `hacivat-app` tests use this crate without `test-support`.
- **Acceptance by version.**
  - **Completion:** the answer is applied at its version. It is mapped to the editor's version
    when every edit since was one insertion of identifier characters at the end of its replace
    range (UI-EDIT-16 step 6). Otherwise it is dropped.
  - **Hover:** mapped (`RangeKind::Content`) or dropped.
  - **Diagnostics** are stored per stage with their version. `analysis_diagnostics(doc,
    version, range)` maps them through the change log with `RangeKind::Content`: an item whose
    text was edited inside is dropped (UI-EDIT-15 case 2), the others shift (case 1). A mapped
    item carries **no fixes** until it is computed again (the C-M5-9 hazard: a stale fix must
    never be applied).
  - `DocShared`'s change log now keeps the changes since the oldest of the analysis, the syntax
    and the stored diagnostics (`DocShared::floor`).
- **API (in `sql-ide` types; the editor's trait methods stay declined until Tasks 38/39 render
  them with Fluent).**
  - Requests: `complete`, `hover_info`, `analysis_diagnostics`, `on_diagnostics` (a listener for
    Task 39; **the editor's `on_update` notifier is never called for diagnostics**, so they never
    ask the band again).
  - Context: `set_connection(ConnectionBinding)`, `set_session`, `refresh`,
    `set_resolve_mode`, `set_resolve_defaults`, `resolve_mode`, `set_completion_config`.
  - Usage: `set_usage_sink`, `set_usage_recording`, `record_accepted`, `usage_top`.
  - The trait's `status()` is implemented: the mode as a Fluent id (`hv-status-resolve-playground`
    / `-script`, FTL block `## m5-t36-status`); `Reduced` in the editor's reduced tier,
    `ReducedAnalysis` when sema found the file large; catalog freshness `None` without a
    binding, `Loading` before the first non-empty generation, else `Read { age_secs }`. The
    trait's `cancel` is implemented.
- **Folding (300 ms) is not a host read:** the worker's passes already deliver parser folds
  (Task 24).
- **`DropOnPool` for reader results:** none of them holds a tree (completion and hover answers
  are messages, diagnostics are `Diag`s), so none needs it. Every tree stays on the pool or the
  host (`## m5-t04a` carry M-f: nothing parses on a GPUI thread; the readers assert a big
  stack).

### The catalog bridge (M4-1, A-10, A-22)

- **Binding.** `ConnectionBinding { profile, source, session }`.
  - `CatalogSource::Live { catalog, hooks, search_path }` (M4's `Catalog`, the engine's
    `lookup_hooks()`, the session's `SearchPath`) or `Fixed(view)` (offline, tests).
  - Each binding gets its own `ConnId` (reused after `Unbind`). Two consoles on different
    connections never share a context, even with the same statement text.
- **On the host thread.** The bridge subscribes before it reads `current()` and writes
  `SnapshotView::new(current)` (with the hooks and the path) as the connection's
  `CatalogSnapshot` (HIGH).
  - It drains its receiver on every loop turn, and every 100 ms while a connection is bound:
    `Published` and `NamespaceReplaced` write `current()`, `PendingConfirmation` writes nothing,
    `Lagged` re-reads `current()`.
  - It never blocks on I/O, and no thread is added.
  - `Unbind` writes an empty view, so the snapshot is released.
- **Loads come from the base view's hooks** (`## m5-t05` note). An unloaded namespace is
  `Unknown`, and `LookupHooks` enqueues one load per namespace per generation.

### Usage (R-M5-15, R-M5-47)

- **Deviation (where the D-061 rule lives).** `UsageEntry` carries only a profile, so the app's
  sink cannot tell a private console from another. The service keeps the per-document rule:
  - `set_usage_recording(doc, on)` is **off until the app says so** (fail closed);
  - nothing is recorded without a bound connection.
  - The app's sink also refuses when history is off: the store is not opened, and `record`
    drops a private `HistoryMeta`.
- **`hacivat-exec` `history::usage` bodies:**
  - one row per (profile, kind, name), names byte-exact;
  - `score` is the decayed count as of `last_used_ts`, with a 14-day half-life computed in Rust;
    out-of-order uses give the same result;
  - writes go through the store's single writer in one `BEGIN IMMEDIATE`;
  - a private console or a do-not-record profile records nothing;
  - `clear` checkpoints the log.
  - `HistoryStore::clear` deletes the profile's usage rows **in the same transaction** as its
    history rows. It still answers the count of history entries.
  - Named exception: `history/writer.rs` (the writer's `Cmd` and `Db::clear`).
  - The stub test `usage_stub_records_nothing` is replaced by behaviour tests (F31; 14 tests in
    `tests/{usage_stub,usage}.rs`).

### Run's oracle on the app's pool (`## m5-t28` carry)

`MapOracle::with_pool` (named exception, `sql-resolve/src/subquery.rs`) parses a statement the
map lacks as an owned job on the pool (the document snapshot is an O(1) clone), not on a scoped
big-stack thread per question. `orchestrator::resolve_for_run_subquery` hands it the process's
host's pool. Test: `run_oracle_parses_on_the_pool_with_the_same_answers`.

### Tests

- `host.rs` (5):
  - `readers_run_on_the_parse_pool`
  - `no_analysis_work_on_the_ui_thread`
  - `deep_nesting_through_a_reader_does_not_overflow` (the real request path; `(` × 10,000 and
    `(SELECT f(CASE WHEN` × 10,000)
  - `host_panic_keeps_the_editor_usable`
  - `a_whole_file_pass_runs_in_chunks_with_sweeps` (4,500 statements)
- `bridge.rs` (5):
  - `catalog_publish_cancels_and_recomputes`
  - `pending_confirmation_writes_nothing`
  - `lagged_subscription_rereads_the_current_snapshot`
  - `unloaded_schema_is_unknown_and_enqueues_one_load`
  - `connection_switch_refreshes_within_200ms`
- `service_m5.rs` (7):
  - `semantic_result_is_mapped_through_later_edits`
  - `token_edited_inside_drops_that_item_only`
  - `older_completion_is_dropped_after_a_non_prefix_edit` (and the prefix-typing map)
  - `requests_are_cancelled_and_time_out`
  - `console_defaults_to_playground_file_to_script`
  - `private_console_records_no_usage`
  - `m3_preview_truth_and_d011_unchanged`
- **Same-wave stubs.** `sql_ide::{completions, hover, diagnostics}` are Task 1a's stubs until
  Tasks 33a-35 merge. The tests swap the readers (`set_readers`, `test-support`) for fakes over
  `sql-sema`'s real `Analysis` (`names`, `diagnostics`, `parse`, `scopes`). The defaults are
  `sql-ide`'s; proven end to end in Tasks 38/39.
- **Mutations checked:** a `Container` mapping instead of `Content` fails
  `token_edited_inside_drops_that_item_only`; no re-issue after `PendingWrite` fails
  `catalog_publish_cancels_and_recomputes`.

### Carries

- **Task 38:**
  - Wire the trait's `request_completion` to `complete`: map `CompletionList` to `PopupItem`s
    with Fluent, and a `timed_out` answer to "No suggestions (timed out)".
  - Call `record_accepted` on accept.
  - In the app, bind each console's connection:
    - `set_connection` from the profile's `ProfileCatalog` (`live::handle(..).lookup_hooks()`,
      the session's `SearchPath`);
    - `refresh` when the explorer's `CatalogHost` reports a publish;
    - `set_usage_recording` from `settings.history.enabled` and the console's private flag;
    - `set_usage_sink` over the history store (`top` must not block: cache it).
  - Not wired here because nothing reads names before completion. Until then every catalog name
    is `Unknown`, as before.
- **Task 39:**
  - Render `analysis_diagnostics` into `EditorDiagnostic`s, register `on_diagnostics`, and
    keep the band unasked.
  - Wire the trait's `hover` to `hover_info`.
  - Replace the stub readers' `Stage` split if Task 35 tags sources differently (the parse
    stage keeps `DiagSource::Parse`).
- **Task 40:** `FileConfig.lint` from the settings and `.hacivat/sql.toml`. Fixes come only
  from a fresh (unmapped) diagnostic.
- **Task 41:** `status()` is ready (mode id, reduction, freshness); the toggle calls
  `set_resolve_mode`.
- **Task 42:** call `usage::clear(store, Some(profile))` from profile deletion (R-M5-47).
- **Task 43:**
  - measure a keystroke with the host writing the text, the 2,000-statement chunking, and the
    rope-to-string copy per edit (O(n) on the host thread, coalesced);
  - consider handing the worker's split to salsa (the `## m5-t25` carry).

## m5-t16b — MySQL/MariaDB grammar gaps before Task 26 (R-M5-75)

(Task 16b: the grammar gaps that would be false denials of reads once our parser is the
classifier's backend: `JSON_TABLE … COLUMNS` (Task 15's gap), `SHOW COUNT(*) WARNINGS | ERRORS`
(Task 16's), MariaDB `SHOW AUTHORS | CONTRIBUTORS | LOCALES`. Code `src/grammar/mysql/{select,
utility,readers}.rs`; fragments `grammar/{mysql_query,mysql_stmt}.ungram`; tests
`sql-parser/tests/mysql_t16b.rs`, probes `tests/golden/mysql/t16b_probes.txt` (97 rows: 38 `ok`,
53 `err`, 6 `gap`; 602 server checks, each with its documented verdict per version and the kind
Strict must answer), goldens `tests/golden/mysql/query/json_table*.txt` (4) and
`utility/show_{count_warnings,count_errors,authors_mariadb,contributors_mariadb,
locales_mariadb}.txt` (5); `probes.txt` and `stmt_probes.txt` gained rows and their two `gap`
rows for these constructs are `ok`.)

### Sources and what is Inferred

MySQL 8.0/8.4 Reference Manual ("JSON Table Functions", "SHOW WARNINGS", "SHOW ERRORS") and the
MariaDB Knowledge Base ("JSON_TABLE", "SHOW AUTHORS", "SHOW CONTRIBUTORS", "SHOW LOCALES"); vendor
documentation, data. No server ran locally (no Docker): every verdict is Inferred until Task 20.

### Shapes

- **`JSON_TABLE_REF { 'JSON_TABLE' '(' doc:Expr ',' path:Expr JSON_TABLE_COLUMNS ')' ALIAS }`**,
  a `FromItem` wherever a table factor stands (FROM, joins, derived tables, CTE bodies,
  subqueries, `INSERT … SELECT`, multi-table UPDATE/DELETE sources); `JSON_TABLE_COLUMNS {
  'COLUMNS' '(' JSON_TABLE_COLUMN (',' JSON_TABLE_COLUMN)* ')' }`; `JSON_TABLE_COLUMN { NAME 'FOR'
  'ORDINALITY' | NAME TYPE_REF 'EXISTS'? 'PATH' Expr JSON_TABLE_RESPONSE* | 'NESTED' 'PATH'? Expr
  JSON_TABLE_COLUMNS }`; `JSON_TABLE_RESPONSE { ('NULL' | 'ERROR' | 'DEFAULT' Expr) 'ON' ('EMPTY'
  | 'ERROR') }`.
  - The **document** is any expression (`expr_or_missing`): a column, a call, `?`, `@v := …`, a
    subquery (`SUBQUERY_EXPR` with its `SELECT_STMT`): every query and call in it is a node.
  - The **path** and a **`DEFAULT` value** are read as an expression at `bit_expr` level, so
    whatever stands there is its node (a subquery stays a `SUBQUERY_EXPR`, a call a
    `CALL_EXPR`), and anything but one plain `'…'`/`"…"` string (`LITERAL { STRING }`, one
    token) is `UnsupportedFeature`: placeholders, variables, expressions, `COLLATE`, introducer
    and `N'…'` strings, adjacent strings. With `ANSI_QUOTES` a `"…"` is an identifier (the
    lexer's), an error as on the server.
  - **Columns**: `name FOR ORDINALITY`; `name type [EXISTS] PATH 'p'` with Task 16's data-type
    rule (`ddl::data_type`), minus `ENUM`, `SET`, the spatial types and MariaDB's
    `INET4|INET6|UUID|VECTOR` (`UnsupportedFeature`); responses `ON EMPTY` before `ON ERROR`,
    each once; none after `EXISTS PATH` (an error, still read so a `DEFAULT (subquery)` stays a
    node); `NESTED [PATH] 'p' COLUMNS (…)`: `PATH` optional on MySQL (the manual: "or simply
    `NESTED`"), required on MariaDB (the KB's only form). `NESTED` always starts a nested column.
    The list is never empty.
  - The **alias** is required (MySQL "The alias is required"; MariaDB
    `ER_JSON_TABLE_ALIAS_REQUIRED`) and takes no column list; no partition list, index hint or
    `LATERAL` goes with a table function.
  - **Versions**: MySQL 8.0.4+, MariaDB 10.6+. A known older server is `UnsupportedFeature` at
    the word (the word is no keyword there: a syntax error); an unknown version reads it, with no
    classifier flag (a read either way: Task 15's ungated rule).
  - **Depth**: the call's parentheses are one `Parser::nest` level, each `COLUMNS (…)` another,
    so `NESTED … COLUMNS (NESTED …` chains are bounded by the depth guard; a subquery in the
    document is Task 15's `nest_query` (2 units).
- **`SHOW_STMT { 'SHOW' SHOW_COUNT { 'COUNT' '(' '*' ')' } IDENT }`** for `SHOW COUNT(*)
  WARNINGS | ERRORS` (both servers; the manual's syntax block has no `LIMIT` and no filter).
  `COUNT` must touch its `(` (`Parser::is_joint`): the server reads `COUNT` as the function word
  only then (`COUNT (*)`, `COUNT/**/(*)` are syntax errors with `IGNORE_SPACE` off; with it on the
  space is accepted, and `IGNORE_SPACE` is not modelled: a gap, fail closed). Its own node keeps
  `(`, `)` and an operator out of every other `SHOW` form's token set (`children_allowed`).
- **MariaDB `SHOW AUTHORS | CONTRIBUTORS | LOCALES`**: three bare forms in `SHOW_FORMS` (no
  filter, no object), `UnsupportedFeature` on MySQL (`MARIADB_ONLY_SHOW_FORMS`; MySQL removed the
  first two in 5.6.8 and never had the third). `SHOW LOCALES` needs MariaDB's LOCALES plugin (the
  KB); without it the server answers a syntax error, which has no effect, so reading it is the
  verdict of a server with the plugin. `SHOW LOCALES LIKE …|WHERE …` (MariaDB's plugin `SHOW`
  path may take a filter) is a gap.
- **`show_kind`** answers `WarningCount`, `ErrorCount`, `Authors`, `Contributors`, `Locales`
  (`ShowKind` is `#[non_exhaustive]`: new variants only).
- MariaDB `sql_mode=ORACLE`: these forms stay `UNKNOWN_STMT` (`UnsupportedFeature`), as every
  T15/T16 row.

### Shared-rule changes (controller-serialised named exceptions, marked `## m5-t16b`)

`core.ungram` (regenerated with `cargo xtask gen-syntax`): `FromItem` gains `JsonTableRef`;
`ShowStmt` gains `| 'SHOW' ShowCount 'ident'`. `JsonTableRef` and `ShowCount` joined both
`FRAGMENT_RULES_NAMED_BY_CORE` lists (`xtask/src/gen_syntax.rs`, `sql-parser/tests/seams.rs`).
No file outside the MySQL grammar changed besides those two lists and the regenerated
`sql-syntax/src/generated/*`. Existing tests changed: `mysql_query.rs` (the JSON_TABLE rejection
row is now the alias-less form; `read_corpus_queries_are_accepted` now requires every MySQL and
MariaDB query of the read corpus: 271/271 and 278/278), `mysql_utility.rs` (`SHOW COUNT(*)
WARNINGS` left the fail-closed list). `fuzz/dictionaries/parse_mysql.dict`: 14 tokens.

### Tests

`mysql_t16b.rs`: `t16b_probes_keep_their_verdicts` (every row, on every server named — MySQL
5.7.44, 8.0.3, 8.0.40, 8.4.0, unknown; MariaDB 10.5.0, 10.6.0, 10.11.0, 11.4.0, unknown — keeps
its verdict, and on every row whatever Strict accepts is the row's kind);
`r_m5_75_read_corpus_rows_are_accepted` (the eight R-M5-75 rows are read-corpus statements and
Strict accepts each as `Select`/`Show`); `json_table_is_a_table_factor_with_its_parts` (tree
shape, `FromItem::JsonTableRef`, the typed accessors); `json_table_document_is_an_expression_node`;
`json_table_path_and_default_are_string_literals_and_stay_visible`;
`json_table_double_quoted_path_follows_ansi_quotes`; `json_table_version_gate`;
`json_table_alias_is_required`; `fuzzed_json_tables_keep_strict_honest` (a model check: every
piece is tagged with its documented verdict, and Strict accepts a text exactly when every piece
is valid; whatever it accepts is one `Select` with no executable comment, every `SELECT` word in
a `SELECT_CORE`, every `JSON_TABLE` word in a `JSON_TABLE_REF`; `T16B_SEED`/`T16B_ITERS`);
`new_show_forms_have_kinds`; `new_show_forms_under_oracle_mode_are_unsupported`; the stack tests
below.

### Stack (R-M5-25, R-M5-64, R-M5-65)

`json_table_shapes_fit_half_the_parser_stack` (pool job, `max_depth` 768 units, at most half the
parser stack, at least 512 KiB under the guard, two units more `TooDeep` from the depth guard)
and `deep_json_table_shapes_are_too_deep_not_a_crash` (10,000 units). Measured (macOS arm64;
bytes a unit, bytes at max depth):

| shape | units | debug | debug at 768 | release | release at 768 |
|---|---|---|---|---|---|
| `NESTED PATH … COLUMNS (` chain | 1 | 255 | 201,008 | 271 | 210,337 |
| JSON_TABLE in a subquery in its document | 3 | 2,528 | 652,176 | 1,311 | 337,713 |
| Task 15's ladder (without `LIKE`) in that document | 3 | 7,887 | 2,129,712 | 3,323 | 897,169 |

No hook in `pratt`/`expr.rs`; Task 13's named-argument ladder stays the binding shape. (Task
15's ladder shape has `LIKE h | i`, a syntax error in MySQL, whose `LIKE` takes a
`simple_expr`; its tests do not require a clean parse, ours do, so the ladder here leaves `LIKE`
out.)

### Facts

`HV-FACT m5-t16b fuzzed_json_tables=3000 strict_accepted=795` (debug, default seed).

### Gaps (the server accepts, Strict rejects; fail closed): the `gap` probes and kin

MySQL's `ON ERROR … ON EMPTY` order (deprecated since 8.0.20, still accepted); MySQL `DEFAULT
<number>` (the manual says `json_string`; its grammar may take a signed literal); adjacent
strings, `N'…'` and introducer strings as a path or a default; `ENUM`/`SET` columns;
`COLLATE`/`BINARY` after a column type; a column named `nested` on MySQL (unreserved there);
MariaDB 13.1.1+'s `FORMAT JSON PATH`; `SHOW COUNT (*) …` under `IGNORE_SPACE`; `SHOW LOCALES
LIKE|WHERE …`.

### For Task 20: constructs whose acceptance is Inferred

All goldens and `t16b_probes.txt`; most worth the server check: `NESTED` without `PATH` (MySQL
only); responses after `EXISTS PATH` rejected; the type exclusions; `"…"` paths without
`ANSI_QUOTES`; `JSON_TABLE (` with a space (a plain keyword on both servers); `SHOW COUNT( * )`
with spaces inside; `SHOW AUTHORS|CONTRIBUTORS` on MariaDB 10.6–11.4 and rejected on MySQL 8;
`SHOW LOCALES` with and without the plugin. **The T20 corpus** (`crates/sql/sql-testkit/corpus/
parse/mysql/*`) is not on `m5` (1fe849f1): no rows were added there; Task 20 should take
`t16b_probes.txt`'s rows.

### Carries

- **Controller (after T23 and this branch merge):** remove from `sql-safety/tests/
  own_backend.rs` `OWN_READ_GAPS` the eight rows this closes: mysql `SELECT * FROM
  JSON_TABLE('[1, 2, 3]', '$[*]' COLUMNS (v INT PATH '$')) AS jt`; mysql `SHOW COUNT(*)
  WARNINGS`; mariadb the same JSON_TABLE row; mariadb `SELECT jt.v FROM JSON_TABLE('[{"v": 1}]',
  '$[*]' COLUMNS (v INT PATH '$.v')) AS jt`; mariadb `SHOW COUNT(*) WARNINGS`; mariadb `SHOW
  AUTHORS`, `SHOW CONTRIBUTORS`, `SHOW LOCALES`. `sql-safety/data/mysql/known_gaps.toml` has no
  row for any of them on `m5` (the interim `sqlparser` path reads them): nothing changed there.
- **Task 26:** a `JSON_TABLE_REF` reads no table of its own; its document expression is what it
  reads (walk it: subqueries, calls — `JSON_TABLE(GET_LOCK('a', 1), …)` is not a pure read —,
  `@v := …`); a path or `DEFAULT` value is one string literal whenever Strict accepts. `SHOW
  COUNT(*) …` reads two session variables; `SHOW AUTHORS|CONTRIBUTORS|LOCALES` read static
  server data. `UpdateStmt::target_items()` may hold a `JSON_TABLE_REF` (`UPDATE t, JSON_TABLE(…)
  jt SET t.a = jt.v`): it names no writable table (the server refuses to update it).
- **Task 21:** a `JSON_TABLE_REF` is a relation named by its alias whose columns are every
  `JSON_TABLE_COLUMN`'s `NAME`, nested ones included; its document may name the tables before it
  in the same `FROM` (an implicit lateral reference).

## m5-t16b-fu — the follow-up after merging m5 00c73266 (Tasks 21, 22, 23)

(The controller's follow-up round. The three carries above are applied here, and Task 23's
pinned rows are removed. `gen-syntax --check` was fresh after the merge.)

- **Own backend** (`sql-safety/src/backend/own.rs`, named lines `## m5-t16b`): the
  `VisitExhaustive` walk places every new kind. `JSON_TABLE_REF`, `JSON_TABLE_COLUMNS`,
  `JSON_TABLE_COLUMN`, `JSON_TABLE_RESPONSE` and `SHOW_COUNT` are all `Structure`, and the walk
  enters their children. So the document's calls, subqueries and `:=` carry their own rules (a
  `GET_LOCK` there is `Call`'s: `ADVISORY_LOCK`, denied read-only). `SHOW COUNT(*) …` and MariaDB
  `SHOW AUTHORS|CONTRIBUTORS|LOCALES` are the `Show` row's `READ` (no `own_kinds.toml` change).
  `sql-safety/tests/own_backend.rs`: `OWN_READ_GAPS` keeps only the two SQLite errata, and
  `read_corpus_has_no_false_denial_own` passes. New `json_table_documents_and_new_show_forms_own`
  (reads stay reads; `GET_LOCK` and `@d :=` in the document are not reads; a query in a `DEFAULT`
  is a Strict refusal; MySQL `SHOW AUTHORS` is not a read).
- **Task 21** (`sql-resolve/src/scope.rs`, `single_item`): `FromItem::JsonTableRef` is a relation
  named by its alias (`Source::Function`, `SourceLayer::Local`). Its columns are its column
  list's names, nested ones too, depth first. Each is known by name only (`ColTarget::Local`
  with no level, the CTE-column sentinel, which `col_target` answers `None`). So a reference to
  one resolves `Unknown`, a name it lacks is `Missing`, and another item's column is not made
  doubtful by it. Its scope holds the items to its left (the implicit lateral reference), like a
  table function. Test `dialect_deltas.rs` `mysql_json_table_is_a_relation_named_by_its_alias`
  (also: its alias hides an outer relation of that name). **Still open (Task 27 or later):** the
  columns have no typed target (no `Resolved` variant for a table function's column).
- **Task 22** (`sql-resolve/src/touched.rs`, `range_items`): `JSON_TABLE_REF` is a range item
  (named by its alias, so it shadows an outer relation of that name). It holds no
  `QUALIFIED_NAME` of its own, so it is never a read, written or locked table. A JSON_TABLE in an
  UPDATE's or DELETE's table list names no writable table. Test `touched.rs`
  `json_table_names_no_table` (reads only what the document reads, a call there is a call, the
  UPDATE writes only `t`, `DELETE jt FROM …` writes no `jt`).
- **Controller:** nothing left to remove after the merge. Task 26 still owns the
  `own_parser_gap`/plan switch.

## m5-t16b-fr1 — review fix round 1 (supersedes the m5-t16b points named below)

(The opus hostile review of `7b61867f`. Its model fuzz (2,112 cases) and mutation fuzz were clean
apart from C1. The own backend was never safer than the truth; the touched objects, the removed
`OWN_READ_GAPS` and the depth bounds held. Merged m5 32cc3d1b first; ADR appends kept both.)

- **C1: `COLUMNS` and `ON` are never a value.** Supersedes `m5-t16b`'s path/`DEFAULT` rule in
  one point. `json_string` counted `COLUMNS`/`ON` as "the value is missing" when deciding whether
  to report, then still let the expression parser read them, and the expression grammar takes
  the unreserved words as names. So `JSON_TABLE('[1]', COLUMNS COLUMNS (…))`, `PATH COLUMNS`,
  `PATH COLUMNS(GET_LOCK('a', 1))`, `DEFAULT COLUMNS ON EMPTY` and `NESTED PATH COLUMNS COLUMNS
  (…)` passed Strict with no error. Now at `COLUMNS`, `ON`, `)`, `,`, `;` or the end the value is
  a `MISSING_EXPR` and nothing is read, so `COLUMNS (` stays the column list. Any other token
  that is not one plain string is `UnsupportedFeature` before it is read. Probes: six `err all`
  rows (context path, `PATH`, `PATH COLUMNS(…)`, `DEFAULT COLUMNS`, `DEFAULT ON`, `NESTED PATH`);
  the fuzz's path and response pieces gained `COLUMNS`, `ON`, `COLUMNS(GET_LOCK(…))`, `DEFAULT
  COLUMNS ON EMPTY`, `DEFAULT ON ON ERROR`, all tagged invalid. `HV-FACT m5-t16b
  fuzzed_json_tables=3000 strict_accepted=779`.
- **A lone JSON_TABLE in brackets is refused.** `SELECT * FROM (JSON_TABLE(…) AS jt)` is now
  `UnsupportedFeature`. MySQL's bracketed table factors are one table, a join or a comma list,
  never a table function alone (Inferred; MariaDB's verdict is Task 20's). A bracketed join that
  holds one is read: `(JSON_TABLE(…) AS jt JOIN t ON TRUE)` is an `ok` probe, and the bare form
  an `err all` probe.
- **Touched objects** (`sql-resolve/src/touched.rs`):
  - An UPDATE or DELETE whose written list holds a JSON_TABLE and no table is `Incomplete`
    (`UnresolvedTarget`; `visit_json_table_ref`).
  - A MySQL `DELETE x FROM …` target that names a JSON_TABLE is `Incomplete`.
  - A JSON_TABLE beside a written table is a source, and the list stays complete.
  - Test `json_table_names_no_table`.
- **Probe:** `gap maria` for `NULL ON ERROR NULL ON EMPTY` (the reversed order; MariaDB's grammar
  may take either order, Inferred).
- **Carry for Task 26 (L0 in front of the own backend).** `classify_own` (the harness) has no L0
  limits, and the sqlparser second opinion recurses on `NESTED … COLUMNS (` without its recursion
  counter: about 10,000 levels abort the harness. `classify`'s L0 nesting check refuses that text
  before any parser runs. Task 26 must keep L0 in front of the own backend when it places it in
  `plan_for`. Regression test `own_backend.rs` `deep_json_table_nesting_is_refused_before_any_
  parser` (1,000 and 10,000 levels, MySQL and MariaDB: `classify` answers `Unknown` with
  `TooComplex`, denied read-only).

## m5-t16b-merge — one `JSON_TABLE` node with Task 14c (supersedes the m5-t16b node names)

(Merging m5 822051d8. Task 14c's PostgreSQL grammar added `JsonTable`, `JsonTableColumns`,
`JsonTableColumn`, `JsonBehavior` and `XmlTable` in `pg_expr.ungram`, and `FromItem` gained
`JsonTable | XmlTable`. The names of the first three collided with this task's MySQL rules, and
the shapes overlap: MySQL's `JSON_TABLE` is a subset of PostgreSQL's, with no `PASSING`, no
table-level behaviour, no wrappers or quotes, and no `AS name` on a nested path.)

- **One node set.** MySQL/MariaDB now read Task 14c's nodes. `mysql_query.ungram` no longer
  defines `JsonTableRef`, `JsonTableColumns`, `JsonTableColumn` or `JsonTableResponse`, and
  `FromItem` loses `JsonTableRef`; the core line carries an `## m5-t16b` note.
  `FRAGMENT_RULES_NAMED_BY_CORE` keeps `ShowCount` only. The generated `sql-syntax` files were
  regenerated (`cargo xtask gen-syntax`), not hand-merged. The tree shapes:
  - `JSON_TABLE { 'JSON_TABLE' '(' Expr ',' Expr 'COLUMNS' JSON_TABLE_COLUMNS ')' ALIAS }`;
    `COLUMNS` is now `JSON_TABLE`'s token, and `JSON_TABLE_COLUMNS` is `'(' … ')'`.
  - A column's and a nested list's path is the rule's `'string'` token, not a `LITERAL`.
    `json_column_path` takes the token only when it is one plain string followed by what may
    follow a path. Anything else goes through `json_string` (an error, the value still a node),
    so the m5-t16b-fr1 rules hold unchanged.
  - Responses are `JSON_BEHAVIOR`; MySQL's `NULL | ERROR | DEFAULT 'x'` is a subset of it.
  - The context path stays an `Expr` (`LITERAL`), as Task 14c's rule has it.
  - The four JSON_TABLE goldens were re-blessed (node names and the token moves only).
- **Own walk** (`own.rs`): Task 14c's `JsonTable`/`JsonTableColumns`/`JsonTableColumn`/
  `JsonBehavior` rules (`Structure`) serve both dialects; this task's four duplicate rules are
  gone, and the `## m5-t16b` note moved onto `visit_json_table`.
- **Scopes** (`sql-resolve/src/scope.rs`): one arm per kind. `FromItem::JsonTable` goes through
  Task 14c's `table_function_item` (implicit lateral scope, alias-named item), which now takes the
  row type. On MySQL/MariaDB that is `json_table_cols` (the column names, known by name only, as
  in m5-t16b-fu); on PostgreSQL it stays unknown (Task 14c's rule; a column alias list over
  unknown columns stays unknown through `apply_alias`). `XmlTable` stays unknown.
- **Touched objects** (`touched.rs`): `range_items` takes `JSON_TABLE` and `XML_TABLE`. Both are
  alias-named range items that name no table, so they shadow outer names on PostgreSQL too. The
  m5-t16b-fr1 incomplete-target rules read `JSON_TABLE` (`visit_json_table`).

## m5-t20-fr3 — the listings pinned from the second CI run

(CI run 46892724060, `docker-full` on `ea800423`: dangerous 0 and unexplained 0 on all five
MySQL-family lines and SQLite; `prepare_is_never_executed` and
`no_prepared_statement_is_left_in_the_session` passed. Rates under R-M5-73: MySQL 8.0 954 ‰, 8.4
954 ‰, MariaDB 10.6/10.11 956 ‰, 11.4 957 ‰ (R-M5-81: the M5 gate's).)

- **Pinned, reviewed:** every line's `we-reject`, `not-comparable`, `unsupported-ps`,
  `accepted-on-error` and `sqlparser-gaps` listing under `corpus/parse/{mysql,mariadb}/`, as the
  run wrote them. The SQLite listings it wrote equal the committed ones. No new early answer:
  every not-comparable statement we accept was already on `early-answers.tsv`.
- **The `accepted-on-error` review** (the twin is proved for 1295 only): the codes are names,
  privileges, variables, sequences, handlers, locking-clause tables, stack depth, a missing
  derived-table alias (MySQL 1248) and a result set from a trigger (1415): checks after the
  grammar's rules. Two are not: MariaDB's ER_WRONG_USAGE (1221) for `WITH ROLLUP` with the
  query's `ORDER BY` and for `SQL_CACHE` with `SQL_NO_CACHE`, refusals the twin cannot see.
  Both are now grammar refusals on MariaDB (`select.rs`, `## m5-t20-fr3`, with probe rows), so
  the next run lists them as we-reject (the server's answer is 1221 after a 1064 twin).
- **`array`** as a column name parses on MySQL 8.0.46 and 8.4.13 and on MariaDB (1146 after
  the twin's 1064; Task 16b's note that it may be reserved since 8.0.17 does not hold in a
  select list): probe rows for `mysql8.0`, `mysql8.4` and `mariadb`.
- **Task 16b's probes** (`t16b_probes.txt`, four columns) join the MySQL-family corpus; its
  `gap` rows are deliberate gaps (R-M5-73).
- **Expected movement in the confirming run** (exact sets, so `disagreement_listings_are_pinned`
  and `unsupported_ps_kinds_…` name each row): the statements Task 16b's grammar now reads
  (`JSON_TABLE`, `SHOW COUNT(*)`, MariaDB's `SHOW AUTHORS|CONTRIBUTORS|LOCALES`) leave the
  we-reject listings; Task 16b's goldens and probes and the new probe rows above enter the
  corpus with server answers no run has seen yet; the two 1221 rows move to we-reject. That
  delta is pinned from the confirming run's artifact after review; the dangerous and
  unexplained checks are hard gates either way.
- **Named exceptions after the m5 merge:** `sql-fmt/tests/mysql.rs` (`count (*)` became a Strict
  syntax error in fix round 2; the spacing case now uses `count (a)`), `sql-parser/tests/
  mysql_query.rs` (the both-products `WITH ROLLUP … ORDER BY` row is split by product). The
  `sql-sema` failures of `backdating`, `graph` and `review_fr1` are `m5`'s own (they fail the same
  on `332de35e`; no MySQL grammar involved).

## m5-t33a — completion context detection and providers

(Task 33a: `crates/sql/sql-ide/src/completion/{mod,context,keywords,providers}.rs`; tests
`sql-ide/tests/completion_context.rs` and the corpus runner `sql-ide/tests/corpus.rs`. Named
exceptions below. SQL-COMPL-01, SQL-COMPL-03, R-M5-24, R-M5-25, R-M5-82; corpus rows COMPL-01..04,
-08, -09, -11..16, -18..21, -23, -24, -26, -29..31, -33..38, -40..42, -46, -49, -50 flipped.)

### What is built

- **`completion::detect(a, file, at, trigger) -> Option<CompletionContext>`** (alg/12 SQL-COMPL-01
  steps 1-9). The statement holding the caret (touching counts), or the one whose trailing trivia
  the caret stands in on the same line (no `;` between), else a new statement. The window is lexed
  with the dialect's profile: inside a comment (a line comment's end included), a dollar body or a
  number nothing (`None`); inside a string only enum labels (`col = '…'`, `<>`, `!=`, `IN ('…')`,
  the column resolved through `Analysis::names`, labels from the catalog's enum type or MySQL's
  `enum(…)`/`set(…)` column type), else nothing. The identifier part by `ident_continue` (ASCII
  alphanumerics, `_`, non-ASCII, `$` where the profile continues identifiers with it); an opened
  quote (`"`, `` ` ``, `[`) starts the replace range, and inside a closed quoted name the whole
  name is replaced. The qualifier path walks left over dots (spaces around them, quoted parts with
  doubled quotes). No completion right after `*` or in a part starting with a digit.
- **The marker reparse.** `MARKER = "hacivat_c0mpl3t10n_mark"` replaces the part; the statement
  is parsed in `Probe { marker: part_start }` and its scopes built over the marker tree, both in
  one big-stack closure (`ParsePool::run_blocking`'s rule: in place on a big stack). The roles
  come from the marker token's ancestors (`CompletionContext::roles`, primary first):
  - `TABLE_REF` in FROM or a JOIN operand → Relation, Schema, Function (set-returning), Keyword;
    DML targets, `ALTER TABLE`, `TRUNCATE`, `CREATE INDEX … ON`, `LOCK`, `MERGE INTO`, `COPY` →
    Relation (+ Schema, Keyword unqualified); `DROP <kind>` by its object kind (relations, schemas,
    types; other kinds nothing);
  - `COLUMN_REF` → Column, Function, Keyword (qualified: Column); `TYPE_REF` → Type, Schema,
    Keyword; `CALL_EXPR` name → Function, Column, Keyword;
  - `INSERT INTO t (` → t's columns minus the listed ones, the `GENERATED ALWAYS` identity and
    generated columns; `UPDATE t SET` → t's settable columns; `JOIN … USING (` → the joined
    relation's columns that a left-operand relation also has, minus the listed ones; `ALTER TABLE
    t DROP|ALTER|RENAME COLUMN`, MySQL `MODIFY|CHANGE [COLUMN]` → t's columns;
  - a FROM item's alias (`TABLE_REF`/`SUBQUERY_REF`/`FUNCTION_REF` `ALIAS`) → Alias (A8: alias
    names, keywords once a prefix is typed); a select item's implicit alias (`SELECT f() ┃`) →
    Keyword (COMPL-26: `OVER`, `FROM`, …); other names (`AS x`, `CREATE TABLE x`, column
    definitions) → NewName (nothing; keywords once a prefix is typed);
  - PostgreSQL `SET`/`RESET`/`SHOW` names → Setting (+ Keyword; `SHOW ALL`); `SET search_path TO`
    → Schema; MySQL `@@` → Setting (system variables); SQLite `PRAGMA` → Pragma; `USE` →
    Database; `ALTER TABLE t ┃` → the action keywords.
  - Step 8's fallback (no marker token, or no role): the previous keyword (`FROM|JOIN|INTO|UPDATE|
    TABLE|TRUNCATE|DESCRIBE|COPY` relations, `SELECT|WHERE|AND|OR|ON|HAVING|BY|SET|WHEN|THEN|
    ELSE` and `, ( =` columns, `::`/`TYPE` types, `AS` nothing, `USE|DATABASE` databases, `SCHEMA`
    schemas, else keywords).
- **Keywords (`keywords.rs`).** The probe's expected set kept to the dialect's keywords. At an
  optional alias position a second probe parses the text **without the part** at the same offset
  and adds what may follow (the marker consumed the alias, so the first probe saw only `AS`,
  `OVER`, …). Added where the grammar reads words without a recorded test: an expression's start
  words (`CASE CAST EXISTS NOT NULL TRUE FALSE INTERVAL ARRAY ROW CURRENT_*`, `DISTINCT` in a
  select list; each kept only where it is a keyword of the dialect), `ALTER TABLE`'s actions per
  dialect, PostgreSQL's `SHOW ALL`, and statement heads where the probe recorded none. Noisy words
  (`AND OR AS LIKE IN IS NOT`) need a typed prefix; an opened quote or a qualifier offers none.
- **Scope (step 9).** The marker tree's scopes, or `Analysis::scopes` (the original tree) when the
  original statement has fewer parse errors; `sql_resolve::visible::visible_at` (below) projects
  what the caret sees.
- **Providers (`providers.rs`).** Relations of the search-path schemas (or the written schema;
  PostgreSQL `db.schema.` only for the current database), the visible CTEs (+40), set-returning
  functions in FROM, schemas, databases, columns of every level (current +60, outer +30, the
  detail code `compl.detail.outer-column`), the level's explicit select aliases where the clause
  sees them as bare names (an alias equal to an input column is offered once, as the column),
  functions (not procedures), types, settings and MySQL system variables, SQLite `PRAGMA` names
  (SQLite documentation, 56 names), enum labels, alias names, keywords. Scores per SQL-COMPL-05
  step 3 as the corpus header (A1) reads it: primary role +100, keyword −20 without a prefix,
  first search-path schema +15 / later +10 − index, `public` +2, system schema −40, relation
  mentioned +20 (JOIN operand: not mentioned +10), NOT NULL in WHERE +5, a column not yet written
  in a select list +5.
- **Base ranking (`mod.rs`, `base_rank`).** Exact and Prefix tiers on ASCII-folded labels (an
  empty prefix is Prefix for everything; nothing else matches yet), `tier base + bonus`, sort by
  `(score desc, label bytes, folded label, label, kind order)`, preselect the first item when
  Exact/Prefix and it leads by ≥ 50 or is alone, at most `max_items` (the rest makes the list
  incomplete).
- **Plain insertion (providers).** Exact catalog spelling, `sql_ident::quote_at` per position (an
  opened quote keeps the name quoted and closes it); a column qualified by its item's name when
  another visible item of any level has a same-named column (OnCollisions); a relation qualified
  by its schema unless `CatalogLookup` resolves the unqualified name to it; the relation's alias
  appended in FROM items, JOIN operands and the PostgreSQL `UPDATE`/`DELETE` targets (R-M5-24
  Plain; SQLite's `UPDATE`/`DELETE` targets take `AS alias`, `## m5-t33a-fr2`) by `plain_alias` (SQL-COMPL-03 steps 2-6: words by `_ - space .`, camel case and
  digit runs, `tbl_`/`t_` dropped, ASCII-lowered initials, `t` when not a plain identifier, equal
  to the name → none (checked before the suffix, COMPL-14), keyword or collision with the
  statement's aliases, relations and CTEs → `2..=499`); keywords AsTyped (an all-lower-case
  typed prefix inserts lower case); functions `name()` with the caret inside unless the signature
  takes no argument.
- **Detail codes** (machine ids for Task 38's Fluent rendering, args `Sql`): `compl.detail.column`
  [item], `compl.detail.outer-column` [item], `compl.detail.output-column`,
  `compl.detail.relation` [schema], `compl.detail.cte`, `compl.detail.file-ddl`,
  `compl.detail.schema`, `compl.detail.database`, `compl.detail.function` [schema],
  `compl.detail.type` [schema], `compl.detail.setting`, `compl.detail.pragma`,
  `compl.detail.enum-label` [type], `compl.detail.alias` [relation]; `<code>-unverified` (below).
- **`ItemKind`** gains `Setting` and `Value` (enum labels); the corpus runner names them.

### Decisions

- **Never certain without cause.** A listing, a column list, a function catalog or a settings list
  the catalog answers `Unknown` adds nothing and sets `is_incomplete` (the editor asks again; Task
  38 shows "Loading…"); `valid_for` is then `Nothing`, else `IdentifierPrefix`. No connection:
  keywords, the visible CTEs (their columns too) and, in Script mode, the relations the file's own
  DDL created before the statement (`StmtContext::deltas`), always incomplete. A qualifier the
  server's rule cannot compare (`QualMatch::Maybe`) offers the item's columns and marks the list
  incomplete. A certain `Missing` (a schema that does not exist, a target relation that does not
  exist) is an empty, complete answer.
- **R-M5-82 (the viewport-only tier) and unread effects** (corrected in fix round 1). A
  statement whose context carries `effects_unknown` has an overlay that lists nothing for certain:
  in the viewport-only tier (above 16,000 statements or 4 MiB, or the editor's reduced tier) that
  is every statement with any unit before it, a statement or a client command (`## m5-t25-fr1`
  I2), and in any tier a statement after one nobody could read. Its lists (relations, schemas,
  databases, routines, types, settings, enum labels) are read from the connection's catalog
  (`OverlayView::base`, the base view's search path), the items' detail codes get the suffix
  `-unverified`, the list is incomplete, and an inserted relation is qualified (its re-resolution
  through the overlay is `Unknown`). Scope columns get no such fallback: the scopes are built over
  the overlay, whose relation lookups there are `Unknown`, so a column position offers no catalog
  column and says it is incomplete. Tests `large_file_answers_from_what_is_available`
  (`FileConfig::reduced_tier`), `enum_labels_after_an_unread_effect_are_unverified_or_incomplete`.
- **Threads (R-M5-25) and cancellation.** A request is a parse-pool job with its own `Analysis`
  (Task 36); `detect` asserts a big stack in debug builds once a file is found (an unknown file
  parses nothing and answers the empty, complete list the T1a seam test checks). The marker parse
  and its scope build run through one helper that runs in place on a big stack and, in release
  builds only, hops to a scoped big-stack thread (a safety net: `sql-sema` itself runs on big
  stacks only). Every read goes through the request's `Analysis`, with a cancellation point
  between providers: a write or the host's cancel answers `Err(Cancelled)`
  (`a_cancelled_request_answers_cancelled`). Test hook (no manifest edit, as Task 25's):
  `#[doc(hidden)] trace_probe_threads` / `take_probe_threads` record each probe's thread and
  whether it has a big stack (`probe_reparse_runs_on_the_pool`).
- **Output aliases.** Only explicit select aliases are offered as bare names (COMPL-12's `n`);
  PostgreSQL's implicit output names (a call's function name) are not, so GROUP BY ranks the input
  columns alone (COMPL-13's reading: no select-list bonus in GROUP BY).
- **Matching is ASCII-only for now**: Task 34's `rank` adds the Unicode simple lowercase, the
  WordPrefix/Substring/Fuzzy tiers and the Turkish-tolerant Folded tier. `MatchTier::Exact` and
  `Prefix` are the only tiers produced.

### Named exceptions

- **`sql-resolve/src/visible.rs`** (a new module of Task 21's crate, one `lib.rs` line):
  `visible_at(scopes, at, qualifier) -> Option<Visible>` — the levels innermost first (`depth`),
  each item's reference name, written path, source (`Relation(RelRef)`, `MissingRelation`,
  `Cte`, `Derived`, `Function`, `Pseudo`, `Unknown`), columns (`None` when unknown; a column
  whose name the tree does not know is left out and the item marked `columns_partial`), how the
  written qualifier compares (`QualMatch::{Yes, No, Maybe}`, through `resolve::item_matches`), its
  layer; the level's explicit aliases the clause sees as bare names (own level only;
  `aliases_visible` follows SQL-RES-01's matrix: PostgreSQL bare ORDER BY/GROUP BY, MySQL/MariaDB
  ORDER BY/GROUP BY/HAVING, SQLite those and WHERE); `uncertain` for a level with an unreadable
  item, an extra-unknown scope or unread effects; the visible CTEs (a plain WITH list's later
  sibling not before its text, a body not seeing itself unless the list is recursive). The scope
  tree's internals stay crate-private; nothing here decides a name.
- **`sql-sema` `Analysis::dialect(file) -> Option<(DialectCtx, ClientFlavor)>`** (Task 25's
  `lib.rs`): the marker text is parsed in the file's SQL context.
- **`sql-ide/tests/corpus.rs`** (Task 10's runner, as its module doc asks the flipping task): the
  row's text, its catalog fixture (`MemCatalog::from_json`) and its resolve mode through
  `SqlDb`; the `outer` flag reads `compl.detail.outer-column`; `Setting`/`Value` kind names.
  `sql-ide/tests/seams.rs`: a comment (the stub test still holds for a file the database does not
  hold).
- **Corpus:** the 34 rows' `status` flipped to `active` (nothing else in `compl.toml` changed);
  **new file `sql-testkit/corpus/catalog/seed-mysql.json`** (R-M5-55 routed it to Task 34, but
  COMPL-41/-42 are Task 33a's rows): FX-SEED-PG's MySQL form as datagrip/13 §3.1.2 describes it
  (database `hv`, the eight tables with `ENUM`, `JSON`, `BINARY(16)`, `BLOB`, `AUTO_INCREMENT`, the
  STORED generated column, the FKs), `lower_case_table_names = 0`, `search_path ["hv"]`, the system
  schemas unloaded, and 16 system variable names of the MySQL 8.4 Reference Manual ("Server System
  Variables"). COMPL-41's top three (`orders`, `visits`, `numbers`) follow from those eight names.

### Deviations

1. **The ranking and insertion stand-ins live in Task 33a's files** (`mod.rs::base_rank`,
   `providers.rs` insertion and `plain_alias`), so `rank.rs`, `alias.rs` and `insert.rs` stay
   Tasks 34's and 33b's untouched. The corpus rows Task 33a flips need a first item, an inserted
   alias (`orders o`) and collision qualification (COMPL-15) now; Tasks 33b/34 replace the call
   sites (`base_rank`, `relation_insert`, `alias_for_insert`, the column insert in
   `scope_columns`) with their functions.
2. **Role names** (`SET ROLE`, `GRANT … TO`): `CatalogView` has no role list, so those positions
   offer keywords only (carry: the M4 catalog seam and Task 38).
3. **Dollar bodies and MySQL executable comments** answer nothing (step 1 completes inside them
   as SQL: the child document is SQL-PARSE-05's, v1.x; the executable comment's nested tokens are
   a carry for Task 38's MySQL rows).
4. **MySQL `SHOW ┃`** parses as an unknown statement: the fallback offers keywords only.
5. **Trailing trivia** belongs to the statement only on the same line (SQL-COMPL-01 step 1 as
   written): on a new line after an unterminated statement with nothing typed the caret starts a
   new statement (statement keywords); typing one character puts it back into the statement.

### Tests

`completion_context.rs` 13: the plan's 9 (`select_list_offers_columns_of_from_first`,
`qualified_star_column_only_from_that_alias`, `insert_column_list_excludes_listed_and_generated`,
`opened_quote_keeps_the_quote_in_the_replace_range`,
`merge_not_matched_insert_values_sees_only_source`, `outer_column_is_marked_outer`,
`no_completion_inside_a_plain_string_or_comment`,
`no_connection_offers_keywords_ctes_and_file_ddl`, `probe_reparse_runs_on_the_pool`) and
`unloaded_namespace_is_incomplete_not_empty`, `relations_insert_with_their_alias`,
`large_file_answers_from_what_is_available`, `a_cancelled_request_answers_cancelled`; the unit
test `plain_alias_follows_compl_03_steps_2_to_6`; the corpus runner over the 34 flipped rows.
Every new test fails against the fail-closed stub (checked by an early-return mutation); the
corpus rows fail it by `sql-testkit`'s `fail_closed_answers_fail_every_runnable_row`.

### Found on `m5` (not this task's)

- `sql-sema/tests/backdating.rs` (`adding_a_column_in_script_mode_reruns_dependents_only`,
  `comment_edit_does_not_rerun_resolve`, `unchanged_catalog_refresh_backdates_resolve`) and
  `tests/graph.rs` (`large_files_read_no_earlier_statement`, `closing_a_file_drops_its_inputs`,
  `create_table_if_not_exists_is_read_with_the_catalog`,
  `a_file_waits_for_its_connections_catalog`) fail at `1d15774f` (also in the controller's
  merge verification of that tip): Task 31's `lint.correctness.unknown-column` now reports beside
  `resolve.missing-column`, and the tests count both (10 statements give 20 diagnostics). This
  task touches neither crate's behaviour.

### Carries

- **Task 33b:** replace the plain insertion with `render_insertion` (re-resolution on a scratch
  copy, escalation, the qualification settings, `pg_server_encoding` from `ServerFacts`) and
  `plain_alias` with `generate_alias` (custom aliases, Unicode simple lowercase for non-ASCII
  capitals, which `plain_alias` leaves as `t`); `CompletionContext` holds what it reads
  (`qualifier`, `replace_range`, `quote`, `takes_alias`, `alias_for`, `stmt`).
- **Task 34:** replace `base_rank` with `rank` (keep A1-A3 for the flipped rows); `count(` `*`;
  JOIN items in `join_operand` positions; the curated function rows (PostgreSQL built-ins stay
  `Unknown` while `pg_catalog` is not loaded, so those positions stay incomplete);
  `seed-mysql.json` exists now (extend it, don't recreate it).
- **Task 36:** run `completions` as a pool job with a fresh `Analysis`; cancel it on the next
  keystroke (`Analysis::cancel_handle`); an `Err(PropagatedPanic)` is an empty result.
- **Task 38:** render the detail codes above (and their `-unverified` forms) through Fluent; show
  "Loading…" while `is_incomplete` comes from an unloaded namespace; keyword case from settings
  (`AsTyped` is the default here).

## m5-t33a-fr1 — review fix round 1 (supersedes the m5-t33a points named below)

(Review of `d3e26e56`; the reviewer's hostile probes are kept as
`sql-ide/tests/completion_fr1.rs`, 14 tests, one `#[ignore = "perf"]`.)

- **I1: cost and cancellation.** Relations are de-duplicated with a `HashSet` (a `Vec` scan made
  40,000 relations quadratic). A relation's insertion (its re-resolution, qualification and
  alias) is no longer rendered for every candidate: the candidate carries its `RelRef`
  (`Candidate::defer`) and `base_rank` renders the insertion of the items it keeps only
  (`providers::render_deferred`). Every provider adds candidates through `P::push`, which reads
  the request's snapshot every 1,024 candidates (a cancellation point inside the loops; a
  cancelled read stops the provider and the request answers `Err(Cancelled)`). Measured, release:
  **20,000 relations after `FROM` in 3.4 ms** (`HV-FACT T33a completion_20k_relations_ms`); test
  `twenty_thousand_relations_complete_under_twenty_ms` asserts < 20 ms in release.
- **I2: the statement at the caret comes from the split and the lexer** (supersedes m5-t33a's
  "statement holding the caret" and deviation 5's mechanism; the same-line rule stands). Named
  exception in Task 25's crate: `Analysis::segments(file) -> Vec<Segment { range, kind:
  Terminator | CopyData | Client }>`, the editor-mode split's terminators (and lone `;`),
  `COPY … FROM STDIN` data through its `\.` line, and client commands (`SplitOut::segments`,
  computed with `split`). `region_at`: inside `COPY` data or a client command nothing; inside a
  statement's strict range that statement; else the gap after the last statement or segment
  before the caret is lexed (`lex_with_client`, the file's flavor): a caret in a comment (a line
  comment's end included) is nowhere, and the previous statement owns the caret only when no
  segment ended it and no line break outside comments lies between; otherwise a new statement
  starts at the gap (so `\set x 1\nSEL┃` offers `SELECT`). No raw `;` or `\n` scan is left; the
  window under the caret is lexed with the client flavor too.
- **I3: a definition's new name** (`CREATE TABLE|VIEW|MATERIALIZED VIEW|FUNCTION|PROCEDURE|
  SEQUENCE|TYPE|DOMAIN|TRIGGER|POLICY|EVENT|VIRTUAL TABLE|EXTENSION|SCHEMA|USER|ROLE ┃`, the
  statement's first `QUALIFIED_NAME`) is `NewName`: nothing offered, keywords only once a prefix
  is typed. `CREATE TRIGGER … ON ┃` and `CREATE POLICY … ON ┃` stay relation positions, `REFERENCES
  ┃` is one; `NAME` positions (`CREATE INDEX ┃`, `CREATE SCHEMA ┃`, `ALTER … RENAME TO ┃`, column
  definitions) were already `NewName`.
- **I4: never an empty, complete answer where something is unknown.**
  - Enum labels: an unresolved or `Unknown` column, a column the catalog does not list, a type the
    lists cannot place are incomplete; a certain miss or a certainly non-enum type (a catalog type
    of another kind, or one of the built-in names `providers::BUILTIN_TYPES`) is empty and
    complete. The types are read through `listing` (`-unverified` after an unread effect); the
    statement's catalog is now in the enum context (it was `None`). Assignments are enum
    positions too: `UPDATE t SET c = '┃'`, `INSERT INTO t (…, c) VALUES (…, '┃')` and, without a
    column list, by position (`CompletionContext::enum_target`, `EnumTarget::{Name, Ordinal}`).
    The string's own quote (`'`, MySQL's `"`) starts the replace range and is doubled in a label.
  - Schema-qualified routines: a qualified `COLUMN_REF` is `Column, Function` and a qualified FROM
    item `Relation, Function`; `functions` lists the written schema's routines (`public.my┃`,
    `FROM public.ge┃`, set-returning only in FROM, `CompletionContext::set_returning`).
  - New roles `RoleName` (`SET ROLE ┃`, `SET SESSION AUTHORIZATION ┃`, `GRANT … TO ┃`) and
    `ObjectName` (`DROP INDEX|SEQUENCE|FUNCTION|… ┃`, a psql `:var`, a MySQL `@var`, a
    parameter): the catalog view has no such list, so the answer is empty and incomplete, with no
    keyword (supersedes m5-t33a deviation 2's "keywords only").
  - `JOIN … USING (`: each operand's catalog relations are read through nested joins and
    parentheses only; a derived table, a function or any other item makes the answer incomplete
    (`ColumnSource::Using::unknown`); a subquery's inner relations are never taken for its columns.
  - A marker in an unknown statement (the grammar does not read it yet; MySQL `SHOW ┃`) makes the
    answer incomplete (`CompletionContext::unmodelled`).
- **Minors.** `X'…'`/`B'…'` strings and psql `:'var'` complete nothing. The qualifier walk crosses
  line breaks (`\n`, `\r\n`). After a complete operand of a condition (`WHERE`, `HAVING`, `ON`,
  `CASE WHEN`; the previous token ends an expression node that does not hold the marker) the
  operators `AND OR IS IN NOT LIKE ILIKE BETWEEN COLLATE` are expected (the noisy ones need a
  prefix). MySQL `@@session.┃`/`@@global.┃` offers the system variables. The relation after
  `UPDATE` takes an alias on MySQL/MariaDB too, and after MySQL's `DELETE FROM` from 8.0.16 (an
  unknown version and MariaDB take none). Executable comments before the caret are read as the
  server reads them for the marker parse: a running one (or one whose gate is unknown) keeps its
  body without its opener and `*/`, one that does not run becomes spaces (offsets kept). `FROM t,
  LATERAL ge┃` (the parser's `ERROR`) falls back to the set-returning functions.
- **m5-t33a's R-M5-82 bullet is corrected in place** (that section is unmerged): the viewport
  tier's unknown fold applies after any unit, client commands included, and scope columns there
  are `Unknown` (incomplete), not "as the scopes found them".

### Carries (added)

- **Task 43:** one keystroke reparses the whole statement twice at most (the marker parse and, at
  an alias position, the probe without the part) and rebuilds its scopes: a 50,000-item select
  list (1.2 MB, one statement) takes about 4.8 s in a debug build. Measure it in release and, if
  it is over budget, reparse only the node around the marker (alg/12 SQL-COMPL-01's "node-level
  reparse" for huge statements).
- **Task 38:** `RoleName`/`ObjectName` positions and unknown statements answer an empty,
  incomplete list: show "No suggestions available here" rather than "Loading…" for them.

## m5-t33a-fr2 — re-review follow-ups (supersedes the m5-t33a-fr1 points named below)

- **SQLite `UPDATE`/`DELETE` targets** (Important): SQLite's `qualified-table-name` reads an
  alias only after `AS` (`UPDATE orders o SET …` is a syntax error), so the inserted relation is
  `orders AS o` there (`CompletionContext::alias_as`); FROM items keep the plain form, PostgreSQL
  and MySQL/MariaDB targets keep `orders o`. Test `sqlite_dml_target_alias_takes_as`.
- **COPY data and client commands** answer nothing from their first byte on (`start <= caret`):
  a caret at column 0 of a data line or of a client command is inside it. Test
  `copy_data_at_a_line_start_completes_nothing`.
- **Enum labels and backslashes.** MySQL's `COLUMN_TYPE` labels are unescaped when read (`\x`
  → `x`, a doubled quote → one). The string under the caret says whether a backslash escapes
  there (`CompletionContext::string_backslash`): PostgreSQL `E'…'` (or `standard_conforming_strings`
  off) yes, a plain PostgreSQL or SQLite string no, MySQL/MariaDB unknown (the session's
  `NO_BACKSLASH_ESCAPES` is not known here; `QuoteCtx` never trusts it). The typed prefix is
  unescaped accordingly (a doubled quote, and a backslash escape where one may apply, so MySQL's
  `'it\'┃` matches `it's`); the closing quote is found past escaped and doubled quotes. A label
  is inserted with its quote doubled and, where a backslash escapes, its backslashes doubled;
  where that is unknown a label holding a backslash is not offered (no spelling is right under
  both modes) and the list is incomplete. Test `enum_labels_are_escaped_for_their_string`.
- **An executable comment after the caret** (`SELECT ┃ /*!40101 SQL_NO_CACHE */ FROM t`, or a
  caret inside one) is not opened for the marker parse (fix round 1 opens those before the
  part only): the parse keeps it as a token, may leave the rest in an `ERROR`, and the answer is
  whatever the roles there allow, or the previous-keyword fallback; a caret inside one answers
  nothing. It fails closed (fewer items, never a wrong insertion); opening the whole statement's
  executable comments is a carry for Task 38's MySQL rows.

## m5-t32 — lint rules 11-20 and the rule documentation

(Task 32: `crates/sql/sql-lint/src/rules/{correctness_more,destructive,suspicious,style}.rs`, the
registry block `## m5-t32-registry` in `rules/mod.rs`, `locales/{en,tr}/docs/lints/*.md`, the
FTL block `## m5-t32-lint` in `locales/{en,tr}/hacivat-core.ftl`; tests
`sql-lint/tests/rules_rest.rs`. Named exceptions are listed below. SQL-LINT-02 rows 11-20.)

### Controller rulings taken here

- **R-M5-84 (named exception).** `sql-lint` gains the normal dependency `sql-safety`
  (`Cargo.toml` plus the `Cargo.lock` line). Rules 13-16 must carry SAFE-07's codes and never
  be weaker than the classifier, and rule 17 must use the classifier; `sql-lint` reached
  neither (T27's own-tree reasons are not merged).
  - **check-deps:** passes without a rule change.
    - No cycle: `sql-safety` does not reach `sql-lint`.
    - `BackendOutsideOwner` is unchanged: `sqlparser` stays a direct dependency of
      `sql-safety` only, and `pg_query` of `sql-oracle-pg` only.
    - `ResolveBelowSafety` is unaffected: `sql-resolve` does not reach `sql-lint`.
    - `sql-lint` stays salsa-, tokio- and l10n-free.
  - **How the rules read it:**
    - The engine classifies a statement once, and only when one of rules 13-17 runs on it
      (`Rule::uses_safety`, `Rule::check_safety`).
    - The context is T25's `safety` query's: `ClassifyCtx::new(dialect, ClientFlavor::None,
      Expect::SingleStatement)`, syntax only.
    - `LintCtx` is unchanged.
    - The classification's own time is not charged to a rule's 5 ms budget; each rule's
      `check_safety` is.
  - **Carry → T36:** pass `sql-sema`'s cached `safety` report to the lint instead of
    classifying again.
- **"Weak warning" → `Info`** (SQL-LINT-02 row 19; `## m5-t31` deviation 5): `Severity` has no
  weaker level. Accepted.

### What is built

- **11 `correctness.alias-in-where`** (Semantic, Error).
  - Dialects: PostgreSQL, MySQL, MariaDB, SQL Server and Oracle. SQLite reads select aliases
    in WHERE (T21 resolves them there), and the PG-wire forks are not verified.
  - Fires on a one-part column directly in a `SELECT` core's `WHERE` (not in a nested query)
    that spells one of the core's select-list aliases (`ident_eq`) and resolves `Missing`.
  - Silent when an input column of that name exists, or when the columns are not known.
- **12 `correctness.identifier-too-long`** (Syntax, Warning, PostgreSQL).
  - Fires on a `NAME`/`NAME_REF` token whose identifier (quotes removed, doubled quotes
    undone) is over `PG_MAX_IDENT_BYTES` (63) bytes.
  - Arguments: the name as written, and the truncated form (`sql_ident::fold`).
- **13-16 `destructive.*`** (Syntax, Warning) are the classifier's `StmtReport::destructive`
  reasons:
  - `NoWhere` on a `DELETE` → 13, on an `UPDATE` → 14. The DML is the `DELETE_STMT` or
    `UPDATE_STMT` of our tree that holds the reason's target, else the report's kind.
  - `AlwaysTrue` → 15; `JoinWithoutOn` → 16.
  - Range: that UPDATE or DELETE (a data-modifying CTE's own DELETE; else the statement).
    Argument: the target as written.
  - A statement with parse errors is not run, as for every rule without `accepts_error_nodes`.
  - `delete_without_where_matches_safe07_code` checks 22 statements over four dialects (the
    UNSAFE rows of `alg/13` SAFE-07 and more): the `destructive.*` findings are exactly the
    classifier's reasons, mapped by code.
- **17 `suspicious.read-only-side-effect`** (Syntax, Error).
  - `LintConfig::connection_profile: Option<sql_safety::Profile>` is a session fact the app
    sets (T40), like `sql_mode`, and is layered like the other facts.
  - With a read-only profile (`ReadOnly`, `ReadOnlyPlusExplain`), the rule fires when
    `decide(report, profile, Actor::Human)` does not allow the statement. `None` or another
    profile: silent.
  - So it says what Run refuses, including a `SELECT nextval(…)` the parser calls a select,
    and not the harmless `SET` the policy relaxes.
  - Argument: the decision's class (`session`, `write`, `ddl`, `admin`, `unknown`; the message
    selects on it).
- **18 `suspicious.unused-cte`** (Semantic, Warning; fix `unused-cte.remove`, Unsafe).
  - Silent on an empty scope tree.
  - A CTE is unused when no name token of the statement outside it loosely spells its name
    (unquoted, ASCII lower case). Exceptions:
    - another CTE's own name (a shadowing inner `WITH`);
    - a one-part table reference that resolves `Found` elsewhere or `Missing`.
  - Every other spelling, or an `Unknown` resolution, counts as a use (R-M5-57).
  - A self-reference in a recursive body does not count. A data-modifying CTE is never
    reported (it runs anyway).
- **19 `suspicious.implicit-cross-join`** (Semantic, Info).
  - Looks at a `SELECT` core with two or more comma FROM items. Items are joined by the
    top-level `AND` conjuncts of `WHERE`:
    - a qualified column joins the items its qualifier may name (loose);
    - an unqualified column joins the one item whose table it resolves to.
  - A column that cannot be placed silences the core. A `LATERAL` subquery, table function,
    `JSON_TABLE` or `XMLTABLE` item silences it too.
  - Each component after the first is reported at its first item.
  - Silent on an empty scope tree.
- **20 `style.identifier-needs-quoting`** (Syntax, Warning, `accepts_error_nodes`; fix
  `identifier-needs-quoting.quote`, Safe).
  - Fires on a bare word where the parser recorded `ReservedWordAsIdentifier`, or SQLite's
    `ExpectedIdentifier` at a reserved word (`sql_parser::is_reserved_word`) alone in an error
    node.
  - The fix spells the name the server would have stored: PostgreSQL folds it first, through
    `sql_ident::quote_at` at the token's position.
- **Fix forms** (named exception in `fix.rs::read_form`, the `## m5-t31` carry; `read_form`
  now also takes the whole text's parse errors):
  - `unused-cte.remove`: deletes exactly `suspicious::remove_span`, with nothing inserted.
    - Spans: the whole `WITH` clause (plus following blanks) for a single CTE; the CTE plus its
      following comma (plus blanks); or, for the last CTE, the preceding comma plus the CTE.
    - Not offered when a comment would go.
    - Re-proven in `read_form`: scopes are rebuilt over `FixEnv::catalog` (or no catalog), and
      `cte_unused` must hold, else `Unproven`.
    - The reference text holds two blanks in the span, and the usual chain verifies it.
    - Unsafe: only `FixPick::One` or `FixPick::Fix` apply it; `All` and `fix_loop` never do.
  - `identifier-needs-quoting.quote`: replaces exactly the reported token with
    `style::quoted_word`; the token must still carry the parse error.
- **Registry and messages.**
  - `rules::registry()` concatenates the five modules' rule lists in SQL-LINT-02's order (20
    rules) once.
  - `rules::message_args(id)` names each message's arguments by position, for the 20 rules
    and the 3 `meta.*` notes; the app (T39) passes argument `i` as that variable.
  - `rules::FIX_CODES` lists the 6 fix codes.
- **Fluent and docs.**
  - `lint-<rule id with . as ->` (value plus `.title`) for the 20 rules and the 3 `meta.*`
    notes, and `lint-fix-<fix code with . as ->` for the 6 fix labels.
  - EN and TR; TR is marked "Review: PO"; SQL text stays verbatim.
  - `locales/{en,tr}/docs/lints/<rule id>.md`: id, group, default severity, analysis level,
    dialects, fix (with its codes), what it reports, a reported and a not-reported SQL example
    (never translated), notes, and how to suppress it.
  - `every_rule_has_en_and_tr_docs_and_fluent_ids` checks every message's variables against
    `message_args`, every fix label, and every doc's facts, and that no doc names a missing
    rule.
- **Corpus** (`tests/corpus.rs`):
  - Script mode as `sql-sema` reads a script: `fold_effects` over the earlier statements'
    `stmt_effects`, and `overlay_view` with `CatalogLookup::overlay`.
  - `connection.read_only` maps to `connection_profile` (`ReadOnly` / `ReadWriteDml`).
  - INSP-04, -08, -14 and -26 are flipped to `active`: all 12 INSP rows of the v1 rules run,
    and the ignored gate test `no_pending_insp_rows_at_the_gate` passes.
  - The UNSAFE-02 and -04 parity rows are goldens in `rules_13_to_16_destructive`; there is no
    UNSAFE lint family in the corpus.

### Named exceptions

- `sql-lint/Cargo.toml` and `Cargo.lock` (R-M5-84).
- `sql-lint/src/engine.rs`: `Rule::{uses_safety, check_safety}` (default methods) and the
  once-per-statement classification.
- `sql-lint/src/config.rs`: `LintConfig::connection_profile`.
- `sql-lint/src/fix.rs`: the two forms, plus `read_form`'s `errors` argument.
- The `lint-` Fluent prefix:
  - `hacivat-l10n-schema::is_valid_id`;
  - `xtask/src/l10n/rules.rs::domain_prefixes` (`hacivat-core`);
  - `xtask/src/l10n/code_scan.rs::ID_MODULES`;
  - `locales/_schema/dynamic-ids.toml` (family `lint-*`: the ids are built at runtime).
- T31's tests:
  - `rules_correctness.rs::unknown_lookup_never_reports` now filters to `correctness.*`.
    `SELECT id FROM customers, orders` is a certain implicit cross join whatever the catalog
    says. `unknown_lookup_never_reports_for_rules_11_to_20` covers the new rules.
  - `seams.rs::stub_lint_reports_nothing` became `delete_from_t_is_delete_without_where`
    (exactly rule 13 over `DELETE FROM t`; the `## m5-t31` deviation 3 carry).

### Deviations

1. **"Weak warning" is `Info`** (R-M5-84 accepted it).
2. **Rule 20 covers reserved words only.** It reports what the parser marks: a reserved word in
   a name position, which the server refuses. The other "misread" case of SQL-RES-02 is left to
   `correctness.unknown-relation`: PostgreSQL folding `Users` to `users` while only `"Users"`
   exists. A `-` inside a name is a different statement, not one name.
3. **Rule 11 and rule 2 may both report** the same `WHERE` alias (rule 2's `Missing`, with a
   catalog). The codes differ, so T35's dedup by `(range, code)` keeps both. Rule 11's message
   says why.
4. **Rule 17's level is `Syntax`.** The classifier runs without a catalog (T25's reading);
   SQL-LINT-02's "(+Catalog)" (function volatility) arrives when T36 passes sema's report.

### Carries

- **T36:** pass the cached `safety` report instead of classifying again (R-M5-84). The lint
  then uses the report the badge shows.
- **T40:** fill `LintConfig::connection_profile` from the connection's profile (and keep it
  `None` when unknown). Offer `unused-cte.remove` only as an explicit pick (it is Unsafe; "fix
  all" already skips it). Show the `.title` and the docs.
- **T39:** render `lint-<id>` with the variables of `sql_lint::rules::message_args(id)` in
  argument order. Fix labels are `lint-fix-<code>`.
- **T42:** the rule table can list `rules::registry()` with each `lint-<id>.title`.


## m5-t32-fu — one source per unknown name in sema (R-M5-85); the sema tests' lint budget

After merging m5 332de35e (T25), seven `sql-sema` tests failed on plain m5 too (T25 meets T31):
`analyse` reported each unknown name twice, as `resolve.missing-*` and as lint rule 2's
`correctness.unknown-column`.

- **R-M5-85 (controller; named exception in T25's `sql-sema/src/queries.rs`).**
  - `resolve.missing-*` (the certain misses of `diagnostics`) is the one source of truth for
    an unknown name.
  - Sema's `lint` query drops `lint.correctness.unknown-relation` / `.unknown-column` when a
    `resolve.missing-*` diagnostic of the same statement has the same range and the same name
    (white space ignored).
  - It reads `diagnostics` only when such a lint finding exists.
  - The rules stay in `sql-lint` for direct callers (the INSP corpus, Karagöz later).
  - The seven tests pass as written; `tests/lint_dedupe.rs` pins the rule, and other lint
    findings are kept.
  - **Carry → T35** (hover and diagnostics aggregation): keep this one-source rule when
    aggregating.
- **The sema tests' lint budget.**
  - `review_fr1::incremental_equals_fresh_under_random_edits` flaked: under machine load a
    wall-clock `meta.rule-budget` note (5 ms) appeared in one run and not in the other.
  - `tests/support::base()` now gives every sema test file configuration a 10 s budget, as
    `sql-lint`'s tests do; `engine.rs` tests the budget itself deterministically.
  - **Carry → T43:** measure the per-rule budget in thread CPU time, not wall clock.

## m5-t32-fr1 — review fix round 1 (supersedes the m5-t32 points named below)

Hostile review of `fe5c1906`. Rules 13-16 matched the classifier in 80+ probes, rule 17 behaves
as specified, the quote fix spells the right name on PostgreSQL and MySQL, and the R-M5-85
dedupe is safe. Tests: the `## m5-t32-fr1` parts of `sql-lint/tests/rules_rest.rs`.

- **C1 → R-M5-86 (controller): the SQLite quote fix needs the catalog.** Supersedes rule 20's
  fix as described in `## m5-t32`.
  - SQLite reads a `"…"` that names no column as a string (the DQS fallback). So
    `DELETE FROM t WHERE all <> 1` fixed to `WHERE "all" <> 1` would compare two strings and
    delete every row when `t` has no column `all`.
  - On SQLite the fix is offered only when `style::sqlite_quote_proven` holds. It puts the
    quoted name in place of the word, re-parses the statement and builds its scopes over the
    catalog. The quoted name must then resolve `Found` and not ambiguous: a column in a column
    position, or a relation in a `TABLE_REF`.
  - `read_form` proves it again with `FixEnv::{catalog, context}`. Without a catalog the result
    is `Unproven`.
  - Without the proof, the diagnostic stays and has no fix. PostgreSQL, MySQL and MariaDB are
    unchanged: their quotes always name an identifier.
  - Tested by `sqlite_quote_fix_needs_the_catalog`, using the review's DELETE:
    - no catalog: no fix;
    - a catalog without the column: no fix;
    - the column present: fixed, and `Unproven` without that catalog;
    - a `FROM select` with and without the table.
  - **Carry C-M5-10 → T27 (SAFE-07 semantic):** on SQLite, a `"x"` that resolves to no column
    is a string under DQS. So `WHERE "x" <> 1` is in effect always true, and the classifier
    must flag it. An unknown resolution must be treated as possibly constant.
- **I1 — non-ASCII names may fold alike.** Supersedes the "loose" comparison of rules 18 and
  19.
  - `suspicious::may_equal` replaces the ASCII-only equality. Two loose keys may name the same
    object when they are equal. They also may when they have the same length and every
    differing character pair holds a non-ASCII character.
    - This covers MySQL with an unknown `lower_case_table_names` (`İl` and `il`, `ÇTE` and
      `çte`) and PostgreSQL on a single-byte or unknown encoding.
  - `cte_unused` treats such a token as a possible use, asking `resolve_name` for one-part
    table references, as for equal keys.
  - Rule 19 matches a qualifier to every item it may name.
  - Tested by `non_ascii_names_that_may_fold_alike_count_as_the_same`: MySQL, MariaDB and PG
    without a catalog, `FROM Şehir, b WHERE şehir.id = b.id`, and the certain cases that still
    report.
- **Minors.**
  - **Rule 19, correlated subqueries.** A qualified column whose qualifier names no item is an
    outer value. Each distinct outer `qualifier.column` is a node of the union-find, so items
    tied to the same outer value are connected:
    `EXISTS (SELECT 1 FROM a, b WHERE a.x = o.id AND b.y = o.id)` is silent. Items tied to
    different outer columns, or to none, still report.
  - **Rule 12 counts bytes in the server encoding** (`CatalogView::ident_ctx().encoding`).
    - ASCII names: their length.
    - UTF-8: UTF-8 bytes.
    - Single-byte (`PgEncodingClass::SingleByte`): one byte per character, for quoted names
      only (an unquoted name's high-bit letters fold by the server's locale).
    - Any other or unknown encoding (no catalog): a non-ASCII name is silent.
    - The truncated argument follows the same count.
  - **Rule 11 on MySQL/MariaDB** is silent when the name may be `_rowid` (ASCII caseless).
    MySQL reads `_rowid` as the integer primary key, which the catalog view does not list.
  - **Where rules 13-16 are silent (by design).** They report what the classifier says about
    a statement our tree reads, so they are silent where the engine runs no rule. The gate
    still classifies and confirms these at Run.
    - A statement with parse errors (`Parse::errors` or an `ERROR` node; rules 13-17 do not
      declare `accepts_error_nodes`).
    - An `UNKNOWN_STMT` (a statement head the grammar does not model).
    - MySQL/MariaDB executable comments (`/*! DELETE FROM t */`, `/*M! … */`): a comment token
      to our tree, so no statement node.
    - Client commands (psql `\…`, mysql `DELIMITER`, sqlite3 `.…`), which are not statements.
    - Statements inside routine bodies (`CREATE FUNCTION … $$ DELETE … $$`, PostgreSQL `DO`):
      the classifier itself gives them no SAFE-07 reason (UNSAFE-10).
  - **Orphan ids and titles.** The l10n check exempts the `lint-*` family from L025, so
    `every_rule_has_en_and_tr_docs_and_fluent_ids` now fails on:
    - any `lint-*` message (EN or TR) that names no rule, `meta.*` note or fix code;
    - any rule or note message without a `.title`.
  - **Docs.** Rule 20's fix row states the SQLite condition. Rule 12's note states the
    encoding rule. Rule 11's note mentions `_rowid`.

## m5-t34 — JOIN and ON inference, ranking, the curated function core

(Task 34: `crates/sql/sql-ide/src/completion/{joins,rank,functions}.rs`,
`crates/sql/sql-catalog/data/functions/{pg,mysql,mariadb,sqlite}.toml`; tests
`sql-ide/tests/{joins,rank,functions}.rs`. SQL-COMPL-02, SQL-COMPL-05, SQL-COMPL-06's data;
R-05, R-06, R-07, R-M5-11, R-M5-15, R-M5-56, R-M5-58, R-M5-59; corpus rows COMPL-05, -06, -27, -28,
-32, -47 and JOIN-01..09, -14 flipped (COMPL-27 routed here by the controller; its `flip` field
still names T33b, which renders `name() OVER (┃)`). Named exceptions below.)

### What is built

- **`rank` (`rank.rs`) replaces Task 33a's `base_rank`** and keeps its readings A1-A3. Match
  tiers on folded labels (`fold_label`: ASCII lowercase and Unicode's simple lowercase for other
  letters, `İ` → `i` by its UnicodeData mapping, `ı` stays `ı`; never a locale rule): Exact >
  Prefix > WordPrefix (the typed text spelled by prefixes of the label's words, the first word
  first, later words skippable; words split at `_ - . $` and spaces, lower-to-upper, letters to
  digits) > Substring > Fuzzy (a subsequence; 100 − 10 per extra run) > Folded (the fixed
  Turkish-tolerant, accent-insensitive key `tolerant_key`: `ı ş ğ ç ö ü` and the common Latin
  accents to ASCII, combining marks dropped; prefix, word prefix or substring of that key).
  `MatchTier` is now `Exact, Prefix, WordPrefix, Substring, Fuzzy, Folded` (Task 1a's
  placeholder variants `CaseInsensitivePrefix`/`WordBoundary` are gone; no caller outside the
  crate used them: the popup has its own `MatchTier`). Scores: the tier base (1000, 800, 600,
  400, 200 + fuzzy/4, 150) + the candidates' step 3 terms + usage. Sort `(score desc, label
  bytes, folded label, label, kind order, insertion)`: a total order, so a list is the same for
  the same input (`huge_catalog_prefilters` checks five runs equal). Preselection and the
  `max_items` cut as before; only the kept items are fully sorted (`select_nth_unstable_by`).
  Cancellation: the request's snapshot is read every 1,024 candidates.
- **Usage (`rank::UsageStats`, R-M5-15).** Per (kind, label) a decayed use count (14-day
  half-life) kept in millionths so `CompletionConfig` stays `Eq + Hash`; `record(kind, name,
  age_days)` and `add_decayed(kind, name, n)` (the store's `UsageSink::top` score); the term is
  `min(30, ⌊10·log2(1 + n)⌋)`. Empty by default (A1: a fresh profile).
- **JOIN items (`joins::join_candidates`).** At a JOIN operand (unqualified, unquoted): `L` =
  the catalog `TABLE_REF`s before the operand in its FROM clause (through joins and
  parentheses, never a subquery's), nearest first, each resolved through the statement's
  `CatalogLookup`. Tier 1 `foreign_keys` (both ends, A-13; composite keys `AND`-joined in the
  key's column order; a self key gives both directions), tier 2 `virtual_fks`, tier 3 the rules,
  tier 4 the name heuristics (`<x>_id`, `<x>Id`, `id_<x>` ↔ `x`/`xs`/`xes`/`x→ies` with a
  one-column key `id` or `<x>_id`, both directions; equal names where one side's one-column key
  is that column), deduplicated per (item, relation, pairs) keeping the best tier. Text `o
  [alias] ON l.c = o.c [AND …]` (`OperandOrder::NewFirst`: `o.c = l.c`); the alias from
  `plain_alias` when aliases are on, always when `o` is already in the statement (`t2…` when the
  generated alias would equal the name). Bonus: +100 (the relation position's role), the
  relation's search-path terms, +10 not yet mentioned (A5), the tier (+150/+120/+100/+90),
  −10 × the distance rank (A9, R-M5-59). Kind `Join`, detail `compl.detail.join` [schema].
- **ON items (`joins::on_candidates`).** After `ON`, `AND` or `(` in an ON condition: `r` = the
  JOIN's right operand (a `TABLE_REF`), `L` = its left operand's items, nearest first (a later
  join's items are not seen). Tiers 1-3 as above; with the heuristics tier 4 (equal names of
  compatible types: equal declared names, or both integer types; the key patterns) and tier 5
  (+30, the two one-column keys of compatible types). Written `a.x = b.y` comparisons are not
  offered again; a qualifier (`ON u.`) keeps `u`'s conditions, `u`'s side first, without
  repeating `u.`. NATURAL, CROSS and LATERAL joins: none. Bonus +100 + tier − 10 × distance;
  detail `compl.detail.join-condition` [left relation, right relation]. `USING (` stays Task
  33a's column provider (the shared names).
- **Rule-based virtual FKs (`joins::VfkRule`, R-M5-11).** The pattern syntax is this task's
  (`completion_data.rs` left it open): the whole column name; `(.*)`/`(.+)` capture, `.*`,
  `.+`, `.` do not, `\` escapes, other characters are literal (ASCII letters caseless), at most
  four wildcards, a leading `^`/trailing `$` allowed; `target` is `table.column` or
  `schema.table.column` with `$1`…`$9`. Anything else skips the rule. No `regex` crate (no
  manifest edit): a backtracking matcher over at most 256 characters and four wildcards.
- **The curated function core** (`sql-catalog/data/functions/*.toml`, R-07): Hacivat's own rows
  written from the vendor manuals, each citing its page (`doc`): MySQL 8.4 (113 rows: strings,
  numbers, dates, aggregates, window functions, flow control, information, JSON, UUID, hashes),
  MariaDB (111, the same set without `UUID_TO_BIN`/`BIN_TO_UUID`, citing the Knowledge Base),
  SQLite (65: core, aggregate, date and time, window, JSON), PostgreSQL (42 rows, signatures
  only for the argument-less window functions: the window-only functions, the common
  aggregates, the special forms without or with optional parentheses, a few others).
  Fields: `name`, `aliases`, `kind`
  (`scalar|aggregate|window|setof|procedure`), `parens` (`required|optional|prohibited`),
  `window_only`, `doc`, `sigs` (`args = "name: TYPE, [opt: TYPE], rest: TYPE..."`, `returns`, an
  overload's own `kind`). The TOML files are the source (a one-off script only formatted the
  rows); a row is edited by hand.
- **Completion of functions** (`functions.rs`, the function provider in `providers.rs`). An
  unqualified name lists the built-ins layer (`OverlayView::builtins().all_functions()`: MySQL,
  MariaDB, SQLite; PostgreSQL's are `pg_catalog`'s) and then the search path's routines. While
  PostgreSQL's `pg_catalog` routine list is `Unknown`, its curated rows are offered as
  `pg_catalog` signatures (`functions::pg_curated_sigs`: the documented call forms of the
  argument-less window functions, otherwise arguments not known) and the list stays incomplete
  (the controller's routing of COMPL-27 to this task: `row_number` must be known as
  window-only with no catalog; A4's "offer nothing" now reads "offer only the curated core,
  incomplete"). On MySQL/MariaDB a stored routine
  named like a built-in is not offered bare (the built-in wins an unqualified call; M4's
  snapshots list the built-in names in every schema). Overloads are one item per (schema,
  name). Built-ins insert their own spelling, never quoted (`ROW_NUMBER` is reserved on MySQL
  and a quoted name is a stored routine's; behind an opened quote no built-in is offered).
  `function_insert`: `name()` (caret inside unless no argument), `name() OVER ()` for a
  window-only function (a `Window` signature or the curated flag; caret in the window when it
  takes no argument, else in the call), the bare spelling where the curated row prohibits the
  parentheses, or makes them optional and nothing is passed (`current_date`, MySQL
  `CURRENT_TIMESTAMP`). Detail `compl.detail.builtin-function` for a built-in.
- **`count(` `*`** (`functions::star_candidate`): in `count(`'s first argument (unqualified,
  unquoted) `*` is offered with +100 (role) +60 (the current level) +50 (step 3's special term),
  so it leads every column; detail `compl.detail.all-columns`.

### Decisions

- **No score terms beyond A1 (the Task 33a reviewer's condition).** Step 3's noise term (−15
  for `migration`, `_old`, `backup`, partition children), "PK/FK column in ON +20" and type
  compatibility (SEM-03, v1.x) are not added; the terms used are A1's, A5's and A9's (JOIN
  tiers and distance), usage (empty for a fresh profile, A1) and the `count(` `*` term the plan's
  test names. Tuning them in is Task 43's (with the completion scenario suite).
- **Keywords match in the Exact and Prefix tiers only**: a keyword is never offered for a
  fragment inside it (Task 33a's `W┃` → `WHERE`, `WINDOW` stays exact).
- **Large candidate sets** (more than `rank::LARGE` = 10,000, a typed prefix): only the
  prefix-like tiers (Exact, Prefix, WordPrefix, the Folded prefix), after a first-character
  check that allocates nothing (alg/12 step 5's "prefilter by first character"); Substring and
  Fuzzy are left out there. The providers keep reading their lists whole (they are the
  catalog's `Arc` lists; Task 33a measured 20,000 relations in 3.4 ms).
- **The reverse heuristics are bounded**: tiers 3 and 4 read from `o`'s side scan the
  search path's relations, at most `SCAN_RELATIONS` = 5,000 relations and `SCAN_COLUMNS` =
  100,000 columns; past that the list is incomplete. Forward heuristics are name lookups.
- **After an unread effect** (`effects_unknown`) no JOIN/ON item is offered and the list is
  incomplete (the overlay's keys are not known there).
- **The JOIN settings** are `CompletionConfig::joins: JoinSettings { operand_order,
  name_heuristics, use_aliases, vfk_rules }` (sql-ide cannot name `hacivat-settings`; the app
  maps `completion.join_operand_order`, `completion.name_heuristics`, `completion.aliases != off`
  and the profile's `[completion]` rules). `CompletionConfig::usage` holds the usage counts.
- **MySQL/MariaDB loadable functions** (the `## m5-t21` carry): with the curated rows loaded an
  unqualified built-in miss falls through to the stored functions, and a miss there is
  `Unknown(NotLoaded)`, never `Missing` (`sql-resolve` `lookup.rs`; tested in
  `mysql_builtin_signature_fills_a_name_only_fnsig`). The built-ins layer itself answers
  `Missing` for a name it does not hold (its own fact).

### Named exceptions

- **`sql-catalog/src/builtin.rs`** (Task 5's file, written for this task): `for_dialect` builds
  the MySQL/MariaDB/SQLite layer from the curated rows once per process (`OnceLock`); new
  `Parens`, `CuratedFn`, `curated(dialect)`, `curated_fn(dialect, name)`; a file that does not
  parse leaves the layer `Unknown(NotLoaded)`. Unit tests `every_curated_file_parses`,
  `arguments_parse_with_their_markers`, `aliases_are_rows_of_the_layer`.
- **`sql-catalog/tests/seams_m5.rs`** (`stub_builtins_and_fixture_refuse`: SQLite's `abs` is
  now `Found`; `Generic` still answers `Unknown(NotLoaded)`) and **`tests/overlay.rs`**
  (`builtins_fill_name_only_signatures_and_never_override`: the default MySQL layer now answers
  `Missing` for a name it does not hold, and finds `DATE_FORMAT`): the stub expectations the
  plan said Task 34 replaces (F31: the stub is replaced by the data, not weakened).
- **`sql-resolve/src/lookup.rs`**: the MySQL/MariaDB unqualified-function arm (above).
- **`sql-resolve/src/shape.rs`** (`is_aggregate`): the overloads the call's argument count fits
  decide whether a call is an aggregate (SQLite's curated `max`/`min` hold the scalar
  `max(X, Y, …)` and the aggregate `max(X)` under one name; `sql-lint`'s
  `rule_8_missing_group_by` caught it). A signature with unknown arguments fits any count; when
  none fits, all decide (as before).
- **Task 33a's files**: `mod.rs` (`MatchTier`, `CompletionConfig::{joins, usage}`, the
  `rank`/`joins`/`functions` calls, `base_rank` and its helpers removed, `kind_order` kept);
  `context.rs` (`Detected::marker`, the marker token; `path_of`/`token_part` `pub(crate)`);
  `providers.rs` (the function provider: built-ins, shadowing, overloads grouped,
  `function_insert`).
- **`sql-ide/tests/corpus.rs`**: `config` maps `completion.name_heuristics`,
  `completion.join_operand_order` and `completion.aliases` (the JOIN items; the relation items'
  alias mode is Task 33b's).
- **Corpus**: the 15 rows' `status` flipped; **`corpus/catalog/seed-mysql.json` extended** (not
  recreated): `hv`'s routines as M4's snapshots read them (`NOW`, `DATE_FORMAT`, `CONCAT`,
  `COUNT`, `GROUP_CONCAT`, `ROW_NUMBER` by name only, filled by the curated rows; the stored
  `order_total(p_order_id bigint)`).

### Deviations

1. **Synonyms** (step 2's `alias.label`, `relation.label`) are not matched: no candidate carries
   one yet (the popup's detail shows the owner). Carry: Task 38 if the popup needs them.
2. **Cardinality and the postfix `.join` template** (SQL-COMPL-02 steps 4-5) are v1.x and not
   built (JOIN-15/16 are divergent rows).
3. **CTEs and derived tables** in `L` get no join items (no keys; heuristics on output names
   are an edge case alg/12 lists, left for later).
4. **`self_join_alias_m_or_e2`** gets `e2` (SQL-COMPL-03's collision suffix), the second form
   the test allows; an alias from the key column (`m`) is not generated.

### Tests

`joins.rs` 7 (the plan's 7), `rank.rs` 7 (the plan's 7), `functions.rs` 5 (the plan's 3 and
`mysql_seed_offers_each_builtin_once`, `builtins_complete_with_their_call_shape`); unit tests
`rank::tests` 3, `joins::tests` 2, `builtin::tests` 3 (sql-catalog). The corpus runner over the
15 flipped rows; a mutation that drops the JOIN/ON inference fails COMPL-05, -06, -47 and
JOIN-01..05, -07, -09, -14 (JOIN-06, -08 and COMPL-28/-32 pin the alias, the heuristic switch
and the tiers). `huge_catalog_prefilters`: 16,000 relations of 10 columns (160,000 columns),
`FROM ` with no prefix: 200 items, incomplete, five equal answers; release time asserted
< 5 ms: measured **2.79 ms** in release, warm (`HV-FACT T34 completion_160k_columns_ms=2.79`;
Task 33a's 20,000 relations: 3.10 ms on the same run).

### Carries

- **Task 33b:** the JOIN items render the joined relation with `relation_text` and
  `plain_alias` (`joins.rs`); switch them to `render_insertion`/`generate_alias` with the rest.
  The `completion.aliases` setting reaches `JoinSettings::use_aliases` only; the relation items'
  alias mode is yours.
- **Task 35:** the MySQL/MariaDB/SQLite signatures are the filled `FnSig`s
  (`OverlayView::functions`, the built-ins layer); the curated rows themselves
  (`sql_catalog::builtin::{curated, curated_fn}`) carry `doc`, `parens` and the window flag.
- **Task 36/38:** map the settings into `JoinSettings` (the profile's `VfkRule`s from
  `completion_data`) and `UsageSink::top` into `UsageStats::add_decayed` (empty when
  `completion.usage_ranking` is off, history is off or the console is private); render the new
  detail codes `compl.detail.join` [schema], `compl.detail.join-condition` [left, right],
  `compl.detail.builtin-function`, `compl.detail.all-columns`.
- **Task 43:** the noise, PK/FK-in-ON and type terms (above) with the scenario suite; the
  reverse-heuristic scan bounds.

## m5-t34-fr1 — review fix round 1 (supersedes the m5-t34 points named below)

(Review of `f8d2b2c2`. Tests added: `joins.rs`
`join_items_come_from_the_join_left_operand_only`, `a_cte_shadowing_a_table_has_no_key_joins`,
`conditions_start_only_where_a_boolean_starts`, `written_conditions_compare_like_the_server`;
`rank.rs` `large_prefilter_keeps_word_prefix_after_a_leading_separator`, `count(DISTINCT`/`ALL`
cases, JOIN timings in `huge_catalog_prefilters`; `functions.rs`
`pg_curated_rows_shape_the_call_while_pg_catalog_is_unloaded`,
`curated_rows_never_shape_a_user_routine`, `schema_less_snapshot_rows_are_builtins`,
`builtins_follow_the_server_version`; unit test `ascii_matcher_agrees_with_the_unicode_one`.)

- **I1: a JOIN's `L` is its left operand** (supersedes "the `TABLE_REF`s before the operand in
  its FROM clause"): the `JOIN_EXPR` whose right operand is the marker's `TABLE_REF`; its left
  operand's items, nearest first. A comma or parentheses bound it (`FROM users u, employees e
  JOIN ┃` and `FROM users u JOIN (employees e JOIN ┃` offer nothing on `u`), as the ON side
  already did.
- **I2: a one-part name a visible CTE takes is the CTE** (CTEs resolve first): never a catalog
  item, so no key or heuristic join comes from a shadowed table, after JOIN or ON.
- **I3: where a condition starts:** the ON clause's own `ON`; an `AND` that is a boolean
  operator (`BIN_OP`) of the condition; a `(` that opens a `PAREN_EXPR` reaching the condition
  through parentheses and `AND`/`OR` only. Never a call's arguments, an `IN` list, a row, a
  subquery, a comparison's right side or `BETWEEN … AND`.
- **I4: written conditions** keep their parts as written and compare with `ident_eq` (the
  dialect's quoting and case: `"U".id` is the quoted alias's, `U.id` is not on PostgreSQL); a
  bare column side matches either item's column of that name.
- **I5:** no `*` after `count(DISTINCT ` or `count(ALL `.
- **I6:** an optional-parentheses curated built-in whose known overloads take no required
  argument, or whose arguments are not known, inserts bare (`current_timestamp`, `localtime`,
  `localtimestamp`, `current_time` while `pg_catalog` is not loaded).
- **I7: MySQL/MariaDB schema-less snapshot routines are built-ins** (the names the curated core
  lacks, `CHAR`, `INSERT`, `UTC_DATE`, `CONVERT`, `GROUPING`): their own spelling, unquoted,
  `compl.detail.builtin-function`, once (with the curated names).
- **I8: cost at a JOIN position.** Each item keeps its columns by comparison key (built once)
  and its one-column key; the column rule is computed once per request; no `Arc` or fold-rule
  rebuild per column; `names_stem` allocates nothing. The reverse scan is tightened to
  `SCAN_RELATIONS` = 2,000 relations and `SCAN_COLUMNS` = 40,000 columns (supersedes 5,000 and
  100,000). At most `MAX_JOIN_ITEMS` = 200 JOIN items are rendered, the best by (tier, a key
  pattern before an equal-name pairing, distance, relation); a cut makes the list incomplete
  (every table having `id` made a tier-4 pairing with each). The matcher has an
  allocation-free ASCII path (`ascii_matcher`, the same tiers; the Folded tier adds nothing on
  ASCII text), checked against the general one. Release, warm, 16,000 relations of 10 columns
  with `id` keys and `t<n>_id` columns: `FROM ` **2.40 ms**, the slowest of `JOIN `, `JOIN t1`,
  `JOIN t1x` **4.58 ms** (`HV-FACT T34 completion_160k_join_ms=4.58`; bound ≤ 20 ms).
- **Minors.** A qualifier is not repeated by building the text from its parts (a quoted alias
  may hold a dot); PostgreSQL's `rank`, `dense_rank`, `percent_rank`, `cume_dist` are not
  window-only (they are also `WITHIN GROUP` aggregates) and carry no signature; MySQL/MariaDB
  `ADDDATE`/`SUBDATE` are rows of their own with the `(expr, days)` form; curated rows gain
  `since` (SQLite `concat`, `concat_ws`, `string_agg` 3.44, `timediff` 3.43, `unixepoch`,
  `format`, the JSON functions 3.38, `sign` 3.35, `iif` 3.32, the window functions 3.25;
  `printf` is its own row), and a built-in newer than a known server version is not offered
  (an unknown version offers it); `function_insert` reads the curated row only for a built-in
  (the built-ins layer, `pg_catalog`, a schema-less snapshot row), never for a user routine of
  the same name (whose window flag is "every overload a window function"); the sort's last key
  is the deferred relation (schema, name), which tells same-named relations of two schemas
  apart before their insertion is rendered (the doc's "total order" claim is now true); the
  large-set prefilter skips leading `_ - . $` and spaces (WordPrefix of `_tmp_report`);
  `UsageStats` is keyed per kind then name, so a lookup builds no key.

## m5-t34-fr2 — re-review follow-ups (supersedes the m5-t34-fr1 points named below)

- **The large-set prefilter** (supersedes fr1's "skips leading separators"): a label passes
  when **either** its first character **or** its first character after the word separators can
  start the typed prefix, so a typed leading `_` keeps `_prisma_migrations` (`_pr`, Prefix) and
  `__diesel_schema` (`__d`), and `pr` still finds `_prisma_migrations` (WordPrefix). Test
  `large_prefilter_keeps_a_typed_leading_separator` (12,000 relations).
- **Qualified calls:** after a qualifier (`hv.`) a MySQL/MariaDB schema-less built-in row is not
  offered (a qualified call names a stored routine and fails for a built-in).
- **`seed-mysql.json`** lists its built-ins schema-less, as M4's `SnapshotView` does: the
  fixture's routines take `"builtin": true` (`MemCatalog::from_json`, named exception in
  `fixture.rs`: `FnSig::schema` empty).
- **Version-gated built-ins** (fr1's `since`): when the session's server version is not known,
  every gated function is offered (never "not there" without a version); only a known older
  version hides one.

## m5-t33b — aliases, qualification and verified insertion

(Task 33b: `crates/sql/sql-ide/src/completion/{alias,insert}.rs`; tests
`sql-ide/tests/{alias,insertion}.rs`. Named exceptions below. SQL-COMPL-03, SQL-COMPL-04,
R-M5-24, R-M5-52, R-M5-56, R-M5-86; corpus rows COMPL-25, -39, ALIAS-01..07, QUAL-01..05 flipped
(14 of the plan's 15: COMPL-27 under Deviations). Replaces Task 33a's stand-ins
(`relation_insert`, `alias_for_insert`, the column insertion in `scope_columns`, `plain_alias`)
as `## m5-t33a` deviation 1 and its carries ask.)

### What is built

- **`alias::generate_alias(&AliasRequest) -> Option<String>`** (SQL-COMPL-03 as written): the
  custom alias table first (`CustomAliases`, `schema.name` before `name`, byte keys); else the
  initials of the name's words (`_ - space .`, camel case, digit runs; a leading `tbl`/`t` word
  dropped when more follow) lowered with **`alias::simple_lowercase`**, the Unicode simple
  lowercase (`İ` → `i`, `I` → `i`, `ı` stays; never Turkish tailoring, never the full mapping);
  valid as a bare word of the dialect (its lexer reads one `Word`; on PostgreSQL a non-ASCII
  letter only on a known multibyte `server_encoding`, R-M5-52, and no upper case), else `t`;
  equal to the name → none (before and after the suffix, COMPL-14); a keyword of the dialect,
  a word PostgreSQL quotes at an alias position (`set`) or a collision → `2..=499`, then none.
  Tests: `şube_kayıtları` → `şk`, `İşlem` → `i`, `MÜŞTERİ` → `m`, `ılık_su` → `ıs`, the spec's
  table.
- **Collisions follow the server's rule** (`alias::collides`): `match_key(…, NameClass::Table)`
  of both names where both keys are pinned (PostgreSQL's fold, SQLite ASCII-caseless,
  MySQL/MariaDB by `lower_case_table_names`); where either is `ServerDependent` (an unknown
  `lower_case_table_names`, a non-ASCII cased letter under a caseless rule, a PostgreSQL
  encoding not known to be UTF-8) a loose key decides: the simple lowercase with `ı` taken as
  `i`, so `I`/`ı`/`İ`/`i` collide. An alias never meets a name it might equal on the server.
- **`insert::render_insertion(det, Target) -> Rendered {Proven, Unproven, Refused}`**
  (SQL-COMPL-04): targets `Relation`, `Cte`, `FileRelation`, `Column`, `Name` (target column
  lists, `USING` names, output aliases, schemas, databases, types), `Function`, `Keyword`.
  - **Qualification.** Columns: the table policy (`Always` → `ref.col`, `Never` → `col`,
    `OnCollisions` → `ref.col` when another visible item of any level has a column of the same
    key). Relations: the schema policy (`OnCollisions` qualifies a name held by more than one
    schema of the suggestion scope, QUAL-01); the database policy `Always` adds PostgreSQL's
    `db.` (the session's database); a system schema (`pg_catalog`, …) is never qualified by
    policy. Routines: `Always` → `schema.name`; `OnCollisions`/`Never` qualify when the function
    lookup finds the name's overloads elsewhere (or misses it).
  - **Quoting.** `sql_ident::quote::quote_at` per position, the catalog's exact spelling, with
    **`QuoteCtx::pg_server_encoding` wired** from the catalog's identifier context
    (`IdentCtx::encoding`, which `hacivat-meta` fills from `ServerFacts`; `insert::quote_ctx`).
    An opened quote keeps the name quoted and closes it. A part whose key is
    `ServerDependent` (MySQL/MariaDB) is quoted as the catalog spells it and the relation is
    inserted fully qualified (`` hv.`İşlem` i `` under `lower_case_table_names = 1`).
  - **Verification (step 4).** The inserted text is lexed with the dialect's lexer (the
    scratch copy of what lands in the buffer): it must be words and quoted identifiers joined
    by dots that **spell the intended parts** (PostgreSQL: the part's fold is the stored name;
    the others: the stored bytes), so no quoting ever changes identity. Then it is re-resolved
    at the caret: a column through `resolve_column_at` (below) over the same scopes and range
    `visible_at` read; a relation through the visible CTEs (one of the same name shadows a
    one-part name) and `CatalogLookup` (SQL-RES-03's layers). The anchor of a column is the
    resolution of `ref.col`, which must be `Found`, unambiguous and the item's own column (its
    catalog column, or its derived table's). A text that resolves elsewhere, is ambiguous or
    missing escalates one level (bare → `ref.col`; bare → `schema.name` → `db.schema.name`, at
    most three). **Proven**: inserted as is. **Unproven** (no anchor: an uncertain level; a
    relation lookup that is `Unknown`): offered as the policy writes it (a relation
    schema-qualified), the detail code suffixed `-unverified`. **Refused** (no level resolves to
    the item, or a spelling no rule can write): not offered.
  - **SQLite DQS (R-M5-86).** An unproven text with `"` on SQLite is refused (a `"x"` that
    names nothing is a string there). Names of the `Name` target exist where offered, so they
    keep their quotes.
  - **Aliases.** Where the position takes one (`CompletionContext::takes_alias`, incl. MySQL
    `DELETE` from 8.0.16, Task 33a): ` a` (Plain), ` AS a` (`WithAs`, and always on SQLite's
    `UPDATE`/`DELETE` targets, `alias_as`); `Off` gives none unless the statement already names
    the relation (a self-join, R-M5-24).
  - **Keywords**: `AsTyped` (lower case when the typed prefix is all lower case, else upper),
    `Upper`, `Lower`, ASCII only. A keyword inside another item's text (`AS`, `OVER`) is upper
    case unless `Lower` (the typed prefix is the name's).
  - **Functions**: `name(┃)`; no argument `name()┃`; window-only `name() OVER (┃)`, or
    `name(┃) OVER ()` when it takes arguments; aggregates `name(┃)`.
- **Settings**: `CompletionConfig::insertion: InsertConfig { qualify: {database, schema, table}:
  QualifyPolicy, aliases: AliasMode, keyword_case: KeywordCase, suggest_scope: SuggestScope,
  custom_aliases: CustomAliases }`, the defaults of Task 1c's keys (`on_collisions`, `plain`,
  `as_typed`; `SuggestScope::SearchPath`, no custom aliases). `AllSchemas` lists every schema's
  relations in an unqualified relation position (`providers::scope_schemas`).

### Decisions

- **Rendered after ranking.** A column's re-resolution reads every column the position sees, so
  rendering 4,000 visible columns took 78 ms (release). Relations (Task 33a, I1) and now scope
  columns carry `Candidate::defer: Option<insert::Deferred>` and are rendered for the kept items
  only (`insert::render_deferred`), which may mark the detail `-unverified` or drop the item.
  Measured, release: **4,000 visible columns, 200 items, 9.4 ms**
  (`HV-FACT T33b completion_4k_verified_columns_ms`, test
  `four_thousand_visible_columns_complete_under_twenty_ms`); 20,000 relations 3.8 ms
  (`HV-FACT T33a completion_20k_relations_ms`, unchanged budget).
- **A relation is re-resolved through the catalog lookup, not `resolve_name`.** `relation_in`
  answers only the paths the tree itself holds (`ScopeTree::rels`), so a new path is `Unknown`
  there; the CTE check plus `CatalogLookup::relation` is the same layered resolution for the
  inserted text.
- **The `+5` "not yet in the select list"** (SQL-COMPL-05 step 3) counts names written in a
  select list (`TARGET_LIST`) only: QUAL-04's `id`s are both 965 although `ON` mentions them
  (`Detected::mentioned_columns`, Task 33a's file).
- **One alias suggestion** at an alias position (A8's "up to 3": the generated one; no other
  spec-fixed suggestions exist).
- **`simple_lowercase` uses `char::to_lowercase`** under `#[expect(clippy::disallowed_methods)]`
  (INV-3 exception, reviewed here): Rust's character mapping is locale-free and equals
  UnicodeData's simple mapping for every character whose full mapping is one code point; U+0130
  (the only unconditional multi-code-point lowercase) is mapped to `i` first, and any other
  multi-code-point result keeps the character. Task 34's Unicode simple lowercase for matching
  can reuse it.

### Named exceptions

- **`sql-resolve/src/visible.rs`** (Task 33a's module of Task 21's crate): `resolve_column_at
  (scopes, at: TextRange, path, ctx) -> Lookup<Resolution>`, `resolve_name`'s column answer at a
  range (the marker's, or the caret's in the original tree), so the insertion is re-resolved
  exactly where `visible_at` looked.
- **`sql-ide/src/completion/mod.rs`**: `CompletionConfig::insertion`; `completions` copies it
  into `Detected`; `Candidate::defer: Option<insert::Deferred>`; **`base_rank`'s `render` is
  `FnMut(&mut Candidate) -> bool`**, called on the kept items after truncation (a `false` drops
  the item; the preselection stays with the original first item).
- **`context.rs`**: `Detected::{scopes, scope_at, insertion, name_schemas}`;
  `mentioned_columns` from select lists only.
- **`providers.rs`**: every insertion through `render_insertion`/`render_deferred`;
  `scope_schemas`, `is_system_schema` `pub(crate)`; `plain_alias`, `relation_insert`,
  `alias_for_insert`, `render_forced` and their unit test removed (its cases are in
  `tests/alias.rs`).
- **`sql-ide/tests/corpus.rs`**: the rows' settings `completion.qualify.{database,schema,table}`,
  `completion.aliases`, `completion.suggest_scope`, `completion.custom_aliases` mapped into
  `InsertConfig`.
- **Corpus**: the 14 rows' `status` flipped to `active` (nothing else changed).

### Deviations

1. **COMPL-27 stays `pending`.** It needs `row_number` known as window-only, and the seed does
   not load `pg_catalog` (A4); R-M5-55 routed the curated window-only data to Task 34. The
   rendering is here: `row_number_gets_over` (a catalog `window` function gives
   `row_number() OVER (┃)`). **Controller: Task 34 flips COMPL-27** once its curated rows are in.
2. **The `-unverified` detail suffix** is also set on a column or relation whose insertion
   could not be re-proven (Task 33a set it on lists read after an unread effect only); codes
   `compl.detail.{column,outer-column,relation}-unverified`.

### Tests

`alias.rs` 7 (`in_stock_alias_is_is2`, `self_join_alias_is_c2` (ALIAS-03 → `c2`, COMPL-39 →
`c`), `spec_test_cases`, `custom_alias_comes_first`,
`non_ascii_capital_initials_use_the_simple_lowercase`,
`pg_non_ascii_alias_needs_a_known_multibyte_encoding`,
`collisions_follow_the_server_rule_and_unknown_is_colliding`); `insertion.rs` 8 + 1 perf
(`insertion_reresolves_to_the_target`, `turkish_identifiers_insert_byte_exact`,
`row_number_gets_over`, `mixed_case_table_is_quoted`,
`server_dependent_mysql_name_is_inserted_qualified_and_exact`,
`mysql_delete_target_alias_follows_the_version`,
`sqlite_quoted_column_needs_a_proven_resolution`, `keywords_follow_the_keyword_case_setting`;
`four_thousand_visible_columns_complete_under_twenty_ms`, `#[ignore = "perf"]`); the corpus
runner over the 14 flipped rows. Red first against the stand-ins (the plan's
`self_join_alias_is_c2` and `mixed_case_table_is_quoted` already held there: Task 33a's
stand-in produced those values); mutations checked: dropping the column re-resolution fails
`insertion_reresolves_to_the_target` and `sqlite_quoted_column_needs_a_proven_resolution`,
dropping the relation re-resolution fails `insertion_reresolves_to_the_target`.

### Carries

- **Task 34:** `rank` keeps `base_rank`'s render contract (`render(&mut Candidate) -> bool` on
  the kept items; `false` drops) and `Candidate::defer: Option<insert::Deferred>`; flip
  COMPL-27; `alias::simple_lowercase` is the Unicode simple lowercase for the matcher; a JOIN
  item's alias comes from `generate_alias` (through `insert::alias_suggestion` or the same
  request).
- **Task 38:** map `completion.{aliases,qualify.*,keyword_case}` into
  `CompletionConfig::insertion`; render the `-unverified` detail codes above.
- **Task 42:** `completion.custom_aliases` and `completion.suggest_scope` have no Settings key
  yet (R-M5-55); `InsertConfig` takes them.

## m5-t33b-fr1 — review fix round 1 (supersedes the m5-t33b points named below)

(Review of `b27c781e`.)

- **I1: a column must bind to its own item.** `sql_resolve::visible::resolve_column_at` now
  answers `ColumnAt { resolution, level }`, the level whose item the name bound to (Task 21's
  `Stop::At`), and `VisibleItem::cte_body` is a CTE reference's body level (named exception, the
  same module). A binding proves the item's column only when it is unambiguous, at the item's
  own level, and to its own column: `Column` of its catalog relation, `LocalColumn` of its derived
  table's body or of its CTE's body. Any other source (a function, a pseudo row such as
  `excluded`, an unknown or missing relation, a CTE whose body is not read) cannot be proven: a
  binding at its level is unknown (offered `-unverified`), one elsewhere is not its column.
  Supersedes m5-t33b's `intended` (`_ => true`): `WITH c AS (…) SELECT * FROM c x WHERE EXISTS
  (SELECT 1 FROM users x WHERE ┃)` no longer offers the outer `x`'s `id` as `x.id`, and the
  same relation at two levels is told apart by the level.
- **I2: only an unknown binding is unverified.** A text that certainly binds elsewhere (another
  item or level, an ambiguity, a miss) escalates and, at the last level, is **not offered**
  (supersedes m5-t33b's "Unproven … offered as the policy writes it" for that case). Columns also
  try the levels below the policy's: in `… users x … (SELECT 1 FROM posts x WHERE ┃)` the outer
  `name` is inserted bare (posts has none) although `x.name` would miss, and the outer `id` has
  no text at all. Relations likewise: a typed qualifier whose path finds another relation or none
  is refused; levels that all find another relation (or a shadowing CTE) are refused; an unknown
  lookup gives the schema-qualified text, marked.
- **I3: an alias never rebinds a written name.** An alias is **required** only when another item
  of the caret's own FROM level answers to the relation's name (its refname, compared by
  `alias::collides`; supersedes m5-t33b's "the statement names the relation anywhere"). Without
  that, when the statement or query block that owns the new item (nested subqueries included)
  writes the name as a qualifier (`Detected::owner_qualifiers`: every part but the last of a
  name path outside a FROM item), **no alias** is added: `SELECT users.name FROM use┃` and
  `… EXISTS (SELECT 1 FROM use┃ WHERE users.name = 'x')` insert `users`.
- **I4:** a FROM item that already has an alias (`FROM use┃ u`, `JOIN use┃ u ON …`) takes none
  (`takes_alias` is false when the `TABLE_REF` has an `ALIAS` child).
- **Minors.**
  - An item whose detail is `-unverified` is never preselected; a dropped item's slot is refilled
    from the items after it (`base_rank`).
  - `generate_alias`: a numbered alias equal to the name tries the next number;
    `AliasRequest::required` (a self-join) numbers even a name equal to its initials (`t` →
    `t2`); a MySQL/MariaDB alias starting with `$` is not valid (deprecated from 8.0.32; a
    custom `$o` falls back to the generated alias).
  - `AsTyped` for a keyword inside an inserted text (`AS`, `OVER`) follows the case of the
    keywords the statement already writes (the last one before the caret, `Detected::
    keywords_lower`; upper case when there is none). The typed prefix is the name's, so it
    cannot decide; this keeps the plan's COMPL-27 value (`SELECT row_num┃` →
    `row_number() OVER (┃)`) and gives `select row_num┃` → `row_number() over ()`. Supersedes
    m5-t33b's "upper case unless `Lower`".
  - **Deviation (recorded): one column policy.** SQL-COMPL-04 step 1 names an alias policy for an
    aliased item and a table policy otherwise; Task 1c's settings have one key,
    `completion.qualify.table` ("a column qualified by its table or alias", the spec's
    `table_or_alias` input), so both use it.
  - **Carry → Task 34:** `row_number() OVER ()` is offered in `WHERE` too (window functions are
    refused there and in `GROUP BY`/`HAVING`/`ON`); the function provider's ranking or filter
    should drop or demote window-only functions outside a select list and `ORDER BY`.
- **Tests** (`insertion.rs`, new): `a_column_hidden_by_an_inner_item_of_the_same_name_is_not_offered`
  (the CTE case, the same relation at two levels, a JSON_TABLE column and an `excluded` column
  unverified), `a_column_that_binds_elsewhere_is_refused` (incl. PostgreSQL 16's unaliased
  derived table under an inner `users`), `a_dropped_item_is_replaced_by_the_next`,
  `an_unverified_item_is_not_preselected`, `an_alias_never_rebinds_written_names`,
  `an_aliased_from_item_takes_no_new_alias`; `row_number_gets_over` gains the statement-case
  rows. `alias.rs`: `a_numbered_alias_equal_to_the_name_takes_the_next_number`,
  `mysql_custom_alias_starting_with_a_dollar_is_refused`. Each fix was reverted in turn (level
  check, unprovable sources, refusal, downward levels, owner qualifiers, same-level self-join,
  `ALIAS` child, refill, preselection, statement keyword case): every mutation fails a test.

## m5-t33b-merge — Task 33b over Task 34 (supersedes the m5-t33b, -fr1 and m5-t34 points named below)

(Merge of `m5` at `e691d908`, Task 34, into `m5-t33b`.)

- **`rank` takes Task 33b's render contract** (supersedes m5-t34's `render(&Candidate) ->
  InsertText` and m5-t33b's `base_rank`): `render(&mut Candidate) -> bool` on the kept items;
  `false` drops the item and the next best takes its slot (the remaining candidates are taken
  in sorted batches, `select_nth_unstable_by` as before, so the 160,000-column bound holds);
  the preselection is decided on the items kept (lead ≥ 50 over the second kept item), never
  on an `-unverified` one. The sort's last key reads `insert::Deferred`: a relation's (schema,
  name), a scope column's (level, item, column).
- **One Unicode simple lowercase:** `rank`'s fold calls `alias::simple_lowercase` (the two
  implementations were the same; one `#[expect(clippy::disallowed_methods)]` is left).
- **JOIN items** (supersedes m5-t34's `relation_text`/`plain_alias`): the joined relation is
  written by `insert::join_operand`: the relation rule of `render_insertion` (verified, the
  schema policy, quoting with the server encoding; no text → no JOIN item) and the alias from
  `generate_alias`, written when `JoinSettings::use_aliases` or when the same FROM level already
  holds the relation or an item answering to its name (R-M5-24; `AliasRequest::required`, so a
  name equal to its initials gets `t2`), never when the owning block writes the name as a
  qualifier (fr1 I3); ` AS a` under `AliasMode::WithAs`. Task 34's join column texts read the
  server encoding too (`insert::quote_ctx`).
- **Self-joins** (supersedes fr1 I3's "another item answers to the name" alone): the same
  relation in the same FROM level also requires an alias (R-M5-24: `FROM employees e JOIN ┃`
  aliases `employees` even with aliases off).
- **Functions:** Task 34's provider (built-ins, shadowing, overload groups, the
  schema-less MySQL/MariaDB snapshot rows, built-ins hidden after a qualifier) hands each group
  to `render_insertion` (`Target::Function { group, builtin }`): a built-in keeps its own
  spelling (never quoted or qualified); a user routine is spelled, quoted and qualified by
  m5-t33b's rule; the call's shape is Task 34's `functions::function_insert` (curated
  parentheses, the bare form of an optional-parentheses call with no argument, the window
  flag); `OVER` takes the configured keyword case.
- **Test changed (Task 34's):** `rank_us_puts_users_first_and_pg_user_last` expects
  `public.users u` for the first `users`: the search path holds `public` and `auth`, both with
  a `users`, so OnCollisions qualifies both (SQL-COMPL-04 step 2, as QUAL-01). The order it
  pins is unchanged.
- **Corpus runner:** one `config` maps both tasks' keys (`completion.aliases` sets the relation
  items' mode and `JoinSettings::use_aliases`; `completion.name_heuristics` reads a boolean).
## m5-t35 — hover and diagnostics aggregation

(Task 35: `crates/sql/sql-ide/src/{hover,diagnostics}.rs`; tests `sql-ide/tests/{hover,diagnostics}.rs`.
Named exceptions below. alg/25 UI-EDIT-18 steps 1, 3, 5, 7; PARSE-01 step 4; R-M5-4, R-M5-6,
R-M5-12, R-M5-13, R-M5-28, R-M5-85.)

### What is built

- **`diagnostics(a, file, range)`** (the T1a signature, no libpg_query) and
  **`diagnostics_with(a, file, range, Option<&dyn PgFirstError>) -> DocDiagnostics`**: the
  statements touching `range`; per statement sema's `diagnostics` (parse errors, certain
  misses) and `lint` (one pass of each over the span, bucketed by statement), libpg_query's
  verdict, then `aggregate`: grouped by statement (`StmtDiagnostics { index, range, items }`,
  for the editor's per-statement pushes) plus `omitted`. `aggregate(Vec<StmtFindings>)` is the
  pure merge (public, unit-tested).
- **libpg_query through a seam** (`PgFirstError::first_error(&PgStatement { index, range, text })
  -> PgVerdict::{Accepts, Rejects { message, at }, Unavailable, Stale}`). `sql-ide` has no edge to
  `sql-oracle-pg` and no manifest may change; Task 1a gave `hacivat-sql-editor` that edge "for
  PG first-error diagnostics, `OraclePriority::Diagnostics`", so the job lives there (carry
  below), as `sql_split::refine::FragmentOracle` does for Task 46.
- **What the verdict does** (R-M5-6: libpg_query is PostgreSQL's authority):
  - `Rejects` → one `parse.pg-oracle` diagnostic (`DiagSource::PgOracle`, `Error`, the message as
    the only argument, `detail`, verbatim) on the significant token starting at the cursor (an
    empty range at a cursor elsewhere, clamped to the statement's end; the whole statement
    without a cursor). Our syntax errors there go (the parser's limit notes stay), the
    statement's `resolve.missing-*` go (a miss over a statement the server cannot parse is not a
    fact about one that will run), and lint findings go unless their rule runs on statements
    with errors (`RuleMeta::accepts_error_nodes`, e.g. rule 20).
  - `Accepts` → our syntax errors there are our grammar's gaps and are not shown (limit notes
    stay).
  - `Unavailable` → ours stand. `Stale` → `Err(Cancelled::PendingWrite)`: the read is stale, never
    a mix of verdicts.
  - Asked only when `asks_pg_oracle`: `DialectId::Postgres` with `standard_conforming_strings`
    on (the forks and a session with it off keep ours, the `## m5-t46-fr1` carry); and never
    for a statement holding a client substitution (`CLIENT_VAR`, `QUESTION_PARAM`,
    `NAMED_PARAM`: psql `:name` and friends are rewritten before the server parses, so
    libpg_query would refuse text the server never sees).
- **Aggregation rules.**
  - `parse.not-implemented` is never shown (the decision the `## m5-t25` carry asked for): it
    marks a statement head whose grammar Hacivat has not written (R-M5-10's other kinds: PG
    `CREATE ROLE`, `REINDEX`, …), our gap and not the user's error. On PostgreSQL the oracle
    gives those statements the server's verdict. The code keeps an FTL message for any caller.
  - The parser's limits (`parse.too-deep`, `-too-many-tokens`, `-too-large`, `-parser-stuck`)
    become `Severity::Info`: the analysis stopped, the SQL is not known to be wrong (Hue Is
    Meaning: no red squiggle for our limit).
  - R-M5-85 kept: a `lint.correctness.unknown-relation|-column` at the range of a
    `resolve.missing-*` with the same name (white space ignored) is dropped (sema already does;
    the aggregation repeats it for every caller).
  - One item per (range, code): the most severe (with its fixes).
  - Order: start, end, severity (most severe first), source, code, arguments (a total order:
    the same input gives the same items).
  - Cap: `MAX_PER_DOCUMENT` = 1,000 items per call (the editor draws as many, UI-EDIT-18
    step 7); the most severe survive, then the earliest; `omitted` counts the rest (the panel's
    "N more"). alg/25's case 5 is a test: 5,000 lint warnings → 1,000 kept, 4,000 omitted.
- **R-M5-13 is untouched.** Our syntax errors keep `DiagSource::Parse` and the oracle's
  `DiagSource::PgOracle`; `is_syntax` is both. Nothing is delayed, merged into another source or
  re-sourced here, and an unchanged statement yields identical items, so the editor's hold
  (Tasks 8/24: syntax items in the caret's statement wait; an exact repeat of a shown one stays
  drawn) sees exactly what it saw before.
- **`hover(a, file, at) -> Option<HoverInfo>`**. `HoverInfo { range, kind: HoverKind, title: Msg,
  rows: Vec<HoverRow { label, value: HoverValue::{Sql, Int, Msg} }>, source_layer:
  Option<SourceLayer>, signatures (≤ MAX_SIGNATURES = 5, SQL text), signature_count, comment
  (verbatim, ≤ MAX_COMMENT_LINES = 3 lines), problems: Vec<Diag>, fixes: Vec<Fix> }`;
  `source()` → `hover.layer.<layer>`, `signatures_msg()` → `hover.signatures` [shown, total]
  when there is more than one.
  - Names (`Analysis::names`): a relation (`Table`, `View`, `MaterializedView`, `ForeignTable`,
    `PartitionedTable`, `Relation` when the catalog gives no kind; rows column count, row
    estimate; comment), a catalog column (`type`, `null` as SQL `NULL`/`NOT NULL`, `default`,
    `key` `PRIMARY KEY`, `collation`, `table`; comment), CTE/derived/merged/output columns, a
    CTE reference, PostgreSQL's whole row, a function (kind from its overloads: function,
    aggregate, window function, procedure; signatures), schema/database/type; an ambiguous
    resolution adds `ambiguous` (how many tables have the column).
  - A column's qualifier part shows its range variable (the relation when the qualifier is its
    own name, else `Alias` with its table; a CTE or derived table for a local column). A `FROM`
    alias and a CTE's own name (not name positions) get the same cards.
  - **Unknown is never an object**: `hover.unknown.<kind>` [the name as written] with
    `reason` → `hover.reason.<UnknownReason::code()>`; `Missing` → `hover.missing.<kind>`.
    PostgreSQL attribute notation (T21 C1): an unresolved qualified column adds
    `possible-call` = `f(rel)` as written.
  - **Built-in signatures**: from the resolved overloads (M4's name-only rows filled by Task 34's
    built-ins layer through the overlay); name-only built-in overloads fall back to
    `sql_catalog::builtin::curated_fn`; an **unqualified, unquoted, unresolved** call on
    MySQL/MariaDB/SQLite whose curated row exists (and whose `since` the known server version
    meets) is shown as that built-in with layer `Builtin` without any catalog: a built-in wins an
    unqualified call there (T21/T34), so this is a fact offline. A qualified call never is.
  - Signature text: `name(arg TYPE, [optional TYPE], rest TYPE...) RETURNS TYPE`; PostgreSQL
    writes `VARIADIC rest type`, `OUT`/`INOUT` and `RETURNS SETOF`; procedures have no `RETURNS`;
    name-only signatures are not listed (nor counted).
  - `problems`: the aggregated diagnostics whose range holds `at` (no oracle), most severe first,
    with only `Safe` fixes (R-M5-12; the editor offers Apply fix for the first fix, `## m5-t08`
    fr1); `fixes` = those Safe fixes. With no name at `at` the card is the first problem
    (`HoverKind::Problem`, its code and arguments as the title).
- **Fluent** (`## m5-t35-language` in `locales/{en,tr}/hacivat-core.ftl`, TR marked "Review: PO"):
  `fluent_id(code)` = `lint-<rule>` for lint codes (Task 32's), else `sql-<code with . as ->`
  (alg/25 UI-EDIT-18's i18n note names `sql-parse-expected-expression`). `diagnostics::CODES`
  (27) and `hover::CODES` (56) list every code; `diagnostics::message_args` /
  `hover::message_args` name each message's variables in argument order (`parse.expected-keyword`
  [keyword], `parse.reserved-word-as-identifier` [name], `parse.lex-error` [problem, a selector
  over the lexer's codes], `parse.pg-oracle` [detail], `resolve.missing-*` [name], titles [name],
  `hover.signatures` [shown, total]; the rest none). TR uses "ifade" for statement (R-M5-22's
  current term).

### Named exceptions

- The `sql-` Fluent prefix, as Task 32 added `lint-`: `hacivat-l10n-schema::is_valid_id`,
  `xtask/src/l10n/rules.rs::domain_prefixes` (`hacivat-core`), `xtask/src/l10n/code_scan.rs::ID_MODULES`,
  `locales/_schema/dynamic-ids.toml` (family `sql-*`: ids built at runtime).
- `sql-ide/src/lib.rs`: the module doc's fail-closed line (docs only).
- `sql-ide/tests/seams.rs`: `stub_hover_and_diagnostics_answer_nothing` is now
  `unknown_file_hover_and_diagnostics_answer_nothing` (the same assertions: a file the database
  does not hold answers nothing), as Task 33a did for completion (F31: the stub is replaced by
  the implementation, not weakened).

### Deviations

1. **`HoverInfo`'s shape.** The plan's `rows: Vec<(MsgId, Arg)>` is `HoverRow { label, value }`
   with `HoverValue::Msg` beside `Sql`/`Int`: the unknown reason is a translated value, not SQL
   text. `problems` is added (the card's diagnostic part, which the editor lets the service
   replace). T1a's `lines: Vec<Msg>` is gone (no consumer).
2. **libpg_query is a seam, not a call** (no manifest edge; above). The plan's job properties
   (diagnostics lane, coalesced per statement, dropped when stale, off the Run path) are the
   implementation's, in `hacivat-sql-editor` (carry).
3. **An unknown statement head has no error of ours** (found while testing): `SELEC 1` is an
   `UNKNOWN_STMT` with no error by Task 4a's dispatch (`parser.rs` `dispatch_in`: "the PG oracle
   has the server's verdict"). On PostgreSQL the oracle reports it; on MySQL/MariaDB/SQLite
   nothing does today. Not changed here (the parser is not this task's); for the controller.

### Tests

`diagnostics.rs` 8: `pg_first_error_supersedes_ours_in_that_statement` (Rejects/Accepts/
Unavailable per statement, the exact statements asked, Stale → `PendingWrite`),
`pg_oracle_is_asked_only_where_its_grammar_is_the_servers`,
`server_text_is_a_verbatim_detail_never_a_message` (a Turkish server message verbatim, no
cursor, a cursor past the end), `unknown_is_silent_missing_reports` (seed: missing relation and
column; unloaded schema, no catalog, attribute notation, an unloaded `pg_catalog` call silent;
R-M5-85), `not_implemented_is_never_shown_and_limits_are_notes`,
`diagnostics_are_deduplicated_ordered_and_capped` (alg/25 case 5, errors survive a cap, stable
order, unique (range, code)), `merge_keeps_one_item_per_range_and_code`,
`diagnostics_are_codes_and_args_only` (every code a machine id with an EN and TR message whose
variables match `message_args`; SQL arguments come from the text or are selector words).
`hover.rs` 7: `hover_on_column_shows_type_nullability_and_source_table`,
`hover_shows_the_source_layer` (COMPL-49's `tmp_x` from file DDL in Script mode; COMPL-50's
Playground miss), `unknown_is_never_shown_as_an_object`, `mysql_builtin_hover_has_a_signature_offline`
(the 8.4 snapshot's name-only `DATE_FORMAT` and no catalog: `DATE_FORMAT(date DATETIME, format
VARCHAR) RETURNS VARCHAR`; a qualified call stays unknown), `signatures_are_capped_and_counted`,
`hover_offers_safe_fixes_only`, `hover_is_codes_and_args_only`. Both files give the lint a 10 s
budget (the `## m5-t32-fu` reason: the 5 ms budget is wall-clock). 16 mutations of the new code
(each verdict arm, Stale, the scs and client-substitution gates, not-implemented, limit
severity, R-M5-85, dedupe, cap, the curated fallback, possible calls, Unsafe fixes, the comment
and signature caps, the qualifier card) each fail a test.

### Carries

- **Task 36 (the reader):** implement `PgFirstError` in `hacivat-sql-editor` over
  `sql_oracle_pg::stack::submit_coalesced(CoalesceKey { document, statement: index }, VersionGate::new(doc_version, version), move || tree::parse_tree(&text))`
  waited on the pool thread: `Ok` → `Accepts`; `Err(e)` with `is_unavailable`/`refused_by_guard`/
  `over_a_limit` (the oracle's own refusals) → `Unavailable`, else `Rejects { message: e.message,
  at: e.cursor }` (`PgError::cursor` is already a **byte** offset into the text, located by
  `error::locate`; a server `P` would be characters, the `## m5-t37` fact, and is Task 39's
  execution-error mapping, not this); `JobError::{Stale, Superseded}` → `Stale`;
  `Panicked`/`Unavailable` → `Unavailable`. Coalesce on the statement index (or its start, as
  Task 46 does) per document. A `Stale` read is dropped like any `PendingWrite`.
- **Task 39 (rendering):** `DiagSource::{Parse, PgOracle}` → the editor's `Parse` source (the
  R-M5-13 hold), `Resolve` → `Semantic`, `Lint` → `Lint`; messages through `fluent_id` and the
  variables of `diagnostics::message_args` / `hover::message_args` (lint:
  `sql_lint::rules::message_args`); `omitted` → "N more"; `HoverInfo` → `HoverPart`: title,
  rows (label message + value: SQL in the code face, numbers through ICU, `Msg` rendered),
  `source()` as the source line, `signatures` + `signatures_msg()`, `comment` as the verbatim
  text, `fixes[0]` as Apply fix; the problem part from `problems`. Semantic items are cleared on
  a catalog refresh (they are recomputed from the new snapshot).
- **Controller:** the unknown-statement-head gap above (MySQL/MariaDB/SQLite `SELEC 1` shows
  nothing).

## m5-t35-r87 — unknown statement heads (R-M5-87; supersedes `## m5-t35` deviation 3)

(Controller ruling R-M5-87 on deviation 3: `SELEC 1` reported nothing on MySQL, MariaDB and
SQLite. `sql-ide/src/diagnostics.rs` `unread_heads`; test
`diagnostics.rs::unknown_statement_heads_are_warnings_and_unmodelled_ones_notes`, and
`not_implemented_is_never_shown_and_limits_are_notes` updated: PG `CREATE ROLE` is now a note.)

- **What is reported.** For PostgreSQL (and its forks), MySQL, MariaDB and SQLite, every
  top-level `UNKNOWN_STMT` of a statement's tree gets one item on its first significant token,
  with the word as written as its one argument (`word`), source `DiagSource::Parse` (so the
  R-M5-13 hold and the oracle's verdict apply as to any syntax item), never `Error`:
  - `parse.not-checked`, `Info`, when that word is a keyword of the dialect at its server version
    (`sql_dialect::keywords::keyword_lookup_at`, ASCII-caseless): a head Hacivat's grammar does
    not read (PG `CREATE ROLE`, `REINDEX`, `CHECKPOINT`; PG `CLUSTER`, which has no dispatch row).
  - `parse.unknown-statement`, `Warning`, otherwise (`SELEC`, `frob`, a quoted name, a literal).
- **Why the keyword tables decide, not the parser's dispatch rows.** The ruling's "statement
  keyword" has no table of its own: the keyword tables carry no "starts a statement" mark, and
  the parser's dispatch table (`pub(crate)`, the only list of heads) does not list every
  statement the servers take — PG `CLUSTER` has no row and would
  have been warned about, which the "never warn on a real statement" probe caught. So every
  keyword of the dialect counts as a possible statement head (a note), and only a word that is
  no keyword at all is "not a statement this database knows". Consequence, accepted: a
  statement starting with a non-head keyword (`FROM t`) is a note, not a warning. The parser's
  `NotImplemented` error stays hidden (`## m5-t35`); its statement now carries the note instead.
- **Never** for a MySQL/MariaDB `DELIMITER` line read as SQL (ASCII-caseless), a psql or sqlite3
  command line read as SQL (a first token starting with `\` or `.`), or a statement with a
  MySQL/MariaDB executable comment (`EXECUTABLE_COMMENT` token, `/*! … */`, `/*M! … */`) before its
  first word. Client commands proper are segments of the split, never statements.
- **PostgreSQL keeps the oracle's verdict**: `Rejects` replaces both items with libpg_query's
  error, `Accepts` drops them; `Unavailable` (or no oracle) keeps them.
- **Fluent:** `sql-parse-unknown-statement` and `sql-parse-not-checked` (`$word`) in the
  `## m5-t35-language` blocks, EN and TR ("Review: PO"); `diagnostics::CODES` is 29.
- **Tests:** per dialect `SELEC 1` → one `Warning` on `SELEC`; `select 1` silent; `frob the
  table` warned; PG `CLUSTER t` and `FROM t` notes; MySQL/MariaDB `HANDLER t OPEN` at most a
  note; 34 real statements over the four dialects (PG `CREATE ROLE`, `REINDEX`, `CHECKPOINT`,
  `LOAD`, `IMPORT FOREIGN SCHEMA`, `SECURITY LABEL`, …; MySQL `HELP`, `XA`, `CHECKSUM`, `KILL`,
  `SHUTDOWN`, `INSTALL PLUGIN`, `CACHE INDEX`, `SIGNAL`, …; MariaDB `BACKUP STAGE`; SQLite
  `PRAGMA`, `ATTACH`, `SAVEPOINT`, …) never warned; DELIMITER lines and executable comments
  silent; the PG oracle's Rejects/Accepts/no answer. Mutations (the executable-comment and
  DELIMITER guards, the keyword gate, the whole pass) each fail a test.

## m5-t35-fr1 — review fix round 1 (supersedes the m5-t35 and m5-t35-r87 points named below)

(Review of `98dea61b`: no Critical. Tests: the `## m5-t35-fr1` parts of
`sql-ide/tests/{diagnostics,hover}.rs`.)

- **I2 → R-M5-88 (controller): the parser's `UnsupportedFeature` split** (named exception in
  `sql-parser`, minimal; supersedes `## m5-t35`'s "`parse.unsupported-feature`" reading).
  - `ParseErrorCode` gains two variants (the enum is `#[non_exhaustive]`; appended):
    - **`VersionGate`**: a construct a newer server version has, on a known older server. The
      gate helpers report it with two arguments, the product and the first version
      (`grammar::version_gate`: `[Sql("PostgreSQL"), Sql("15")]`, `MySQL 8.0.19`, `SQLite
      3.35`, `MariaDB 10.6`): SQLite's `gate`, PostgreSQL's `since` and `old_new_gate`, and
      MySQL/MariaDB's `Gate`, which gains `Older(product, version)` (the same product, a known
      older version; `No` stays "the other product").
    - **`NotModelled`**: a statement, clause or subcommand the dialect has that this grammar does
      not read. The sites whose own comments say so ("not read (fail closed)", "has no place in
      the tree", "not in the shared node") and the reviewer's MySQL/MariaDB list: MySQL `SET
      ROLE`, `SET DEFAULT ROLE`, `SET RESOURCE GROUP`, MariaDB `SET STATEMENT … FOR`, `START
      REPLICA|SLAVE|GROUP_REPLICATION`, `LOAD XML|INDEX`, `EXECUTE IMMEDIATE`, the unmatched
      `SHOW` forms (MariaDB `SHOW EXPLAIN FOR`), `EXPLAIN EXTENDED|PARTITIONS|FOR CONNECTION`,
      `GRANT|REVOKE PROXY`, `REVOKE IF EXISTS`, `COLLATE DEFAULT`, the `ALTER`/`CREATE`/`DROP`
      objects not read (`ALTER INSTANCE`, `CREATE TABLESPACE`, …), `ALTER TABLE` subcommands not
      read, `MODIFY IF EXISTS`, `DEFAULT ENCRYPTION`, loadable functions (`… SONAME`), `IDENTIFIED
      VIA a OR b`, `ALTER USER USER()`, `DELETE HISTORY`, a multi-table DELETE's `t.*`,
      `_cs'a' 'b'`, MariaDB `FOR` loops and `ANALYZE stmt`, the histogram and `PERSISTENT FOR`
      tails of `ANALYZE TABLE` (one note, then an `ERROR` node without a second error,
      `core::finish_not_modelled`), MariaDB's `sql_mode=ORACLE` statements, the JSON column types
      not read; PostgreSQL `ONLY (t)` (FROM, UPDATE/DELETE, MERGE, LOCK, TRUNCATE, CREATE INDEX),
      `MERGE INTO t *`, `int ARRAY` (now taken with its bounds, so no second error follows),
      `COPY BINARY t`, a materialized view's tablespace, `CREATE TABLE`'s `LOGGED|UNLOGGED|
      SEQUENCE NAME` options, PG 18's `VACUUM ONLY`.
    - Everything else stays `UnsupportedFeature`: a construct the dialect lacks or refuses there
      (MariaDB `TABLE t`, MySQL `PERSIST` on MariaDB, `OR REPLACE` on MySQL, a check option on a
      recursive view, …).
  - **Strict acceptance is unchanged**: Strict refuses any recorded error (`strict.rs`), so both
    new kinds refuse exactly where `UnsupportedFeature` did; the tree shapes are unchanged but at
    two places (`int ARRAY` takes its keyword into the type node; `ANALYZE TABLE … PERSISTENT FOR`
    loses its second `UnexpectedToken`), both still refused. Checked: the `sql-parser` suites
    (six assertions renamed to the new codes, named exceptions in `tests/{mysql_ddl,mysql_query,
    mysql_t16b,pg_dml,sqlite}.rs`), `sql-safety`, `sql-sema`, `sql-lint`, and
    `pg_accept_differential` on REL_17_2 and REL_18_6 with the ignored ≥ 980 ‰ rate tests
    (`--include-ignored`) unchanged.
  - `sql-sema` maps them to `parse.version-gate` and `parse.not-modelled` (named exception in
    `queries.rs::parse_code`).
  - `sql-ide`: `parse.version-gate` is an `Error` (`$product`, `$version`: "This needs PostgreSQL
    15 or later."); `parse.not-modelled` is shown as R-M5-87's `parse.not-checked` (`Info`, the
    token as written as `$word`), so a head the dialect has gives one item per token, never an
    error.
- **I1: version gates survive libpg_query's `Accepts`.** libpg_query reads PostgreSQL 18's
  grammar, so it accepts what an older server in force refuses; a gate is reported only for a
  known older server, so it stays (supersedes "Accepts drops our syntax errors" for gates).
  Tests: PG 14 `MERGE`, PG 15 `JSON_OBJECT(… : …)` and `JSON_TABLE`; nothing on PG 18.
- **I3: `parse.not-fully-checked`.** Under `Accepts`, when our own reading had syntax items
  there (dropped: errors, the R-M5-87 and R-M5-88 notes, a hidden `parse.not-implemented`), one
  `Info` note stays at the first of them: the rules that skip statements with syntax errors (the
  destructive lint among them) did not run. `DELETE FROM customers RETURNING 1::int ARRAY` under
  `Accepts` is that note alone; `DELETE FROM customers` under `Accepts` keeps its lint warning
  and gets no note. (The `## m5-t35-r87` test's PG `CREATE ROLE` under `Accepts` now carries it.)
- **I4: `hover_with(a, file, at, Option<&dyn PgFirstError>)`.** The card's problems come from
  `diagnostics_with` with the same oracle (`hover` = `hover_with(…, None)`), so the card never
  disagrees with the squiggles; tested under `Accepts` and `Rejects` against the diagnostics at
  the caret. Carry → T36/T39: call `hover_with` with the document's oracle.
- **Minors.**
  - A column qualifier names a CTE only when a `WITH` clause whose query holds the qualifier
    defines it (no CTE of another query).
  - A `FROM` alias of a CTE has the row `hover.row.cte` ("CTE"), never `hover.row.table`.
  - Signatures: the forms the call's argument count fits come first (stable; defaults and
    `VARIADIC` counted).
  - Comments: lines end at `\n`, `\r\n`, a lone `\r`, U+2028 and U+2029; a line is cut at
    `MAX_COMMENT_LINE_CHARS` = 200 characters and ends in `…`.
  - MySQL/MariaDB: a compound statement's label (`lbl: BEGIN NOT ATOMIC …`, `lbl: LOOP …`) and an
    `END …` piece the editor's split leaves are no unknown heads (no item).
  - Every `sql-*` message of the EN and TR catalogs is a code's (`every_sql_message_is_a_code`).
  - New FTL: `sql-parse-version-gate`, `sql-parse-not-modelled`, `sql-parse-not-fully-checked`,
    `sql-hover-row-cte` (EN, TR "Review: PO"); `diagnostics::CODES` 32, `hover::CODES` 57.

### Carries (added)

- **T39:** bidi override characters in verbatim SQL, server messages and comments (render them
  so they cannot reorder the card's text).
- **T16c:** MySQL `CREATE SPATIAL REFERENCE SYSTEM …` gets parse errors (the grammar reads
  `CREATE SPATIAL INDEX` there).
- **T38/T39:** INSERT target columns and UPDATE `SET` columns have no hover (the resolver does not
  enumerate them as names).
- **Controller (splitter):** a labelled MariaDB block at top level is cut at its first `;` by the
  editor-mode split (`lbl: LOOP SELECT 1; END LOOP lbl`); diagnostics no longer flag the pieces,
  but completion and folds see two statements.

## m5-t35-fr2 — re-review follow-ups (supersedes the m5-t35-fr1 points named below)

(Re-review of `f8ecdcdb`: Strict acceptance unchanged, I1-I4 fixed. Tests: the `## m5-t35-fr2`
parts of `sql-ide/tests/{diagnostics,hover}.rs`.)

- **I5: two notes for what the grammar does not read** (supersedes fr1's "`parse.not-modelled`
  is shown as `parse.not-checked`").
  - On the statement's **first word**: R-M5-87's `parse.not-checked` ("Hacivat doesn't check
    {$word} statements"), the word as written.
  - **Anywhere else**: `parse.not-modelled` ("Hacivat doesn't check this part of the
    statement."), `Info`, no argument (`diagnostics::NOT_MODELLED_CODE`).
  - Inside an `UNKNOWN_STMT` whose head already has an R-M5-87 item, a not-modelled item adds
    nothing (`unread_heads` answers the covered statements): MySQL/MariaDB `SET ROLE r` is one
    note.
  - Never an empty `word`: an item at the end of the text (MySQL `CREATE FUNCTION f`) is
    `parse.not-modelled`.
  - PostgreSQL `ONLY (t)` (FROM and the UPDATE/DELETE target) now takes its brackets (named
    exception in `sql-parser/src/grammar/pg/{select,dml}.rs`), so it is one note with no
    follow-on `expected-identifier`/`unexpected-token`; Strict still refuses it.
  - Tests: `1::int ARRAY`, PG `ONLY (t)`, MySQL `COLLATE DEFAULT`, `SET ROLE r`, `START REPLICA`,
    MySQL `CREATE FUNCTION f`.
- **Minors.**
  - MySQL/MariaDB `SHOW <word>` whose word is no keyword is `parse.unknown-statement`
    (`Warning`) on that word, as an unknown head is; `SHOW TABLES` stays silent.
  - The label exclusion (fr1) applies only to `name:` followed by `BEGIN`, `LOOP`, `REPEAT`,
    `WHILE` or `FOR`; `SELEC: 1` is warned.
  - CTE or derived table: the query blocks around the qualifier are read innermost first, and a
    `FROM` subquery alias of the same query wins over its `WITH` clause's CTE of that name.
  - Under libpg_query's `Rejects` (where the statement's `resolve.missing-*` are dropped), the
    hover card of a certain miss says only that the name could not be resolved
    (`HoverKind::Unknown`, no reason row), never "missing"; the card's statement diagnostics come
    from the same `diagnostics_with` call as its problems.
- **Note (SQLite versions).** SQLite's Strict parse accepts features newer than SQLite 3.20
  without a version gate where the grammar has none (only `RETURNING` 3.35 and `UPDATE … FROM`
  3.33 are gated). This is safe because Hacivat ships the bundled SQLite 3.54.1 (`rusqlite`
  `bundled`), so the server version is always new enough. **Carry:** if a non-bundled (system)
  SQLite is ever supported, gate the newer constructs by version (SQLite's release history).


## m5-t20-fr4 — the third CI run: two Task 16b forms the servers refuse

(CI run 46928437175, `docker-full` on `94b1422e`: SQLite dangerous 0; MySQL 8.0 and 8.4 3
dangerous rows each, MariaDB 1 on every line, all from Task 16b's forms. Named exceptions in Task
16b's files: `grammar/mysql/{select,utility}.rs`, `t16b_probes.txt`, `probes.txt`,
`stmt_probes.txt`, `mysql_t16b.rs`, and the two goldens below, removed.)

- **`JSON_TABLE … NESTED '…' COLUMNS`** (no `PATH`) answers 1064 on MySQL 8.0.46 and 8.4.13:
  `PATH` is required on both products (Task 16b had read it as optional on MySQL). The golden
  `query/json_table_nested.txt` existed for that form and is removed; its probe rows are `err`.
- **MariaDB `SHOW LOCALES`** answers 1064 on 10.6, 10.11 and 11.4 (the LOCALES plugin is not
  installed by default): Strict refuses it on every server (fail closed), the form still answers
  its `ShowKind`. The golden `utility/show_locales_mariadb.txt` is removed, its probes are `err`
  (`SHOW LOCALES LIKE 'en%'` was a `gap`, now `err`). The read corpus row `SHOW LOCALES` stays
  and joins `sql-safety/tests/own_backend.rs`'s `OWN_READ_GAPS` errata (R-M5-75: a corpus entry
  the server itself rejects; named exception).
- **Listings pinned** from this run's artifact, reviewed: the Task 16b forms now read (`JSON_TABLE`,
  `SHOW COUNT(*)`, `SHOW AUTHORS|CONTRIBUTORS`) left the we-reject listings; Task 16b's probes the
  servers accept but Strict refuses (executable comments in a column list, `ENUM` column types, a
  `JSON_TABLE` without an alias, which the servers refuse after the parse: MySQL 3667, MariaDB
  4177) entered them; MariaDB's two 1221 rows of `m5-t20-fr3` are we-rejects. Neither fix above
  moves a listed row (both statements were dangerous rows only), so the confirming run's listings
  equal these.

## m5-ci-9 — the stale-on-publish race of `plan_refresh` (Windows CI)

- **Symptom.** `a_namespace_loading_when_marked_is_published_stale` (M4 T21 fix round 1, m5)
  failed on Windows CI: the namespace read back `Loaded { stale: false }`. Reproduced on macOS
  with 32 copies of a 500-iteration loop run at once (about 1 failure in 500 per copy).
- **Root cause (test).** `RefreshCoordinator` sends `CoordEvent::Stale` when it hands the
  marks to the engine (`IntroHandle::mark_stale`, a command), not when the engine applies them.
  The engine's loop answers a finished task before a command (`biased` select), so when the
  gate was released before the engine had read the command, the pass published fresh first
  (generation 2) and the mark a step later (generation 3, stale). The end state is stale, so a
  user sees a fresh namespace for one engine step at most; the test read that step. The test
  now waits for the catalog to show the namespace stale (the mark applied) before releasing
  the gate; `…_every_time` runs it 500 times (0 failures in 96 × 500 under the same load).
  `CoordEvent::Stale`'s docs say what it means.
- **Production fix (lasting).** A merge the mass-deletion guard held (read before the DDL) was
  not recorded for stale-on-publish when the namespace was marked while the question was open,
  so "Remove from cache" published it `stale: false`. `mark_stale` now records held merges
  too (`scheduler.rs`, `## m5-ci-9`); test `a_held_merge_confirmed_after_a_mark_is_published_stale`.


## m5-t37 — Docker conformance for M5's inferred facts (R-M5-17)

(Task 37: `crates/core/hacivat-exec/tests/docker_m5_conformance.rs`. Named exceptions for the
C-R1 finding below: `sql-resolve/src/resolve.rs` and a doc line in `src/scope.rs` (blocks
marked `## m5-t37`), `sql-resolve/tests/dialect_deltas.rs`
`sqlite_order_and_group_by_read_aliases_and_outer_queries` (was `…_their_own_level_only`). No
manifest, CI or `common` change: `docker-pr`/`docker-full` already run every `hacivat-exec`
Docker target, and the connection helper (T20's read-only oracle method) is local to the file,
so nothing depends on the unmerged `m5-t20`.)

### Method

- **C-P1 (precedence), one case per table row.** A case is an expression `e`, our table's
  grouping of it in parentheses (`ours`) and, where it is SQL, another grouping (`other`). Our
  side: the canonical tree of `SELECT e` equals that of `SELECT ours` (parentheses dropped,
  flat `BIN_EXPR`/`SET_OPERATION` chains folded left), and differs from `other`'s. The server's
  side: `e` answers exactly as `ours` (rows or error code) and `other` differently, so every
  case tells the groupings apart. A set-operation case compares `expr_prec.rs`'s shape string
  and counts each grouping's rows (`SELECT count(*) FROM (…) AS x`; SQLite cannot parenthesise
  a compound member, so its groupings are spelled with derived tables). `MYSQL_PREC` runs on
  MySQL 8.0/8.4 and MariaDB 10.6/10.11/11.4 (`MEMBER OF` on MySQL only), `PG_PREC` on every
  PostgreSQL line, `SQLITE_PREC` in process on the bundled SQLite (3.54.1). A coverage check
  fails when a table row has neither a case nor a recorded reason.
- **C-R1 (select-alias visibility), one case per entry** of the `m5-t21-fr1` and `m5-t21-fr2`
  tables. The resolver reads the entry's statement over a catalog of `t(a, b)`, `u(k)`,
  `b(x, y)`; the server runs it over derived tables of those names (the fixture databases hold
  no such tables, and `hv_ro` creates nothing). Each reading the server could take is a
  companion statement (the name replaced by the alias's expression, or qualified with its
  table); the server's reading is the companion whose answer equals the statement's (the
  undefined-column error is the "error" reading: PostgreSQL 42703, MySQL 1054 or 1247, SQLite
  "no such column"), and it must be exactly one and be the resolver's. A row the resolver
  leaves `Unknown` (fr2-5 on MySQL/MariaDB) checks only that the server picks one reading; the
  "same column" row (fr1-8) checks only that the server answers as both. Every case also checks
  the resolver against the ADR's matrix, on all four dialects without a server
  (`resolver_readings_are_the_adr_matrix`). Adaptations, each keeping the name and its
  clause: fr1-6 and fr2-6 aggregate their select lists (`max(b)`, `max(x)`; with a bare
  non-grouped column both readings fail alike on PostgreSQL and MySQL), and fr1-9 selects `k`
  instead of `1` (the resolver keeps PostgreSQL's `?column?` output name of a literal
  uncertain, which leaves a bare ORDER BY name `Unknown` there; fail closed, recorded only).
- **C-R2:** on every PostgreSQL line, `hv_test` in one rolled-back transaction shadows the
  fixture table (`CREATE TEMP TABLE hv_probe`), adds `pg_temp.hv_t37_f()` and
  `public.lower(text)`, and for five settings (`public`; `public, pg_temp`; `public,
  pg_catalog`; `pg_temp, public`; `"$user", public`) compares `current_schemas(true)` with M4's
  rule (`hacivat_meta::SearchPath::for_pg`, restated in the test: `hacivat-exec` cannot reach
  `hacivat-meta` without a manifest edit), and `to_regclass('hv_probe')`,
  `to_regprocedure('lower(text)')` and `to_regproc('hv_t37_f')` with `sql-resolve`'s
  `CatalogLookup` over that path (a temporary schema searched for relations only).
- **C-R4:** on every MariaDB line, as `hv_ro`: column names compared through derived tables
  (the server's `find_field_in_table` comparison, as for base tables; Inferred) against
  `sql_ident::key::pinned_column_eq` (ADR 0008 `m4-t17b`, probed on MariaDB 11.4 only, now
  10.6 and 10.11 too), unpinned letters required to be `ServerDependent`; table names
  (`hv_probe`, `HV_PROBE`, `Hv_Probe`) against `match_key` under the server's
  `lower_case_table_names`.
- **C-P2:** `CREATE TABLE`, `ALTER TABLE … ADD COLUMN` and `CREATE INDEX` in a transaction are
  seen by its later statements and gone after `ROLLBACK` (for Task 22's per-dialect rollback
  rule).
- **PostgreSQL `P`:** `SELECT 'çğüşı' AS t37, hv_t37_no_such_column` fails with 42703 and `P`
  is the 1-based character position (not the byte position), on both protocols (for Task 39).
- **C-P3:** M3 pinned no test of it (the M3 ledger and test files hold none). `SET … = $1`,
  `SHOW $1`, `COMMENT … IS $1` (as `hv_ro`), `CREATE TEMP TABLE … DEFAULT $1` and `ALTER TABLE
  … SET DEFAULT $1` (as `hv_test`, rolled back) sent with a protocol-level value never run
  (syntax error, or a statement with no parameter; the created object is absent), and
  Hacivat's own scan refuses the DDL ones (`ParamDiag::ParamInDdl`).

**Accounts and objects.** C-P1, C-R1, C-R4 and `P` run as `hv_ro` on a read-only profile (no
`CLIENT_MULTI_STATEMENTS`, `SET SESSION TRANSACTION READ ONLY`) and send one `SELECT` a round
trip. C-R2, C-P2 and C-P3's DDL rows run as `hv_test` inside a transaction that is always rolled
back; nothing they create outlives the connection. Facts print as `HV-FACT m5-t37 prec|alias|
search_path|mariadb_column|mariadb_table|ddl_rollback|pg_position|utility_param …`.

### Rows not checked (with the reason the coverage check holds)

(Superseded for `my-03n` and `my-04c` by `## m5-t37-rulings`: they now have cases.)

- `my-03n`, `my-04c`: need `sql_mode` `HIGH_NOT_PRECEDENCE`/`PIPES_AS_CONCAT`, a session change
  the read-only oracle never sends (controller rule: nothing beyond `SELECT`). A ruling may allow
  `SET SESSION sql_mode` on `hv_ro` (session only, no object) and add the two cases.
- `my-17` (`:=`): an assignment's value is its right-hand side under either grouping; only a
  second statement reading the variable back would tell.
- `pg-01`, `pg-03`, `pg-05`, `pg-06`, `pg-13`: Task 19's libpg_query differential covers them
  (R-M5-17 names MySQL, MariaDB and SQLite for C-P1; the PostgreSQL cases are extra).

### Finding: SQLite's ORDER BY and GROUP BY read outer queries (supersedes `m5-t21-fr1` I2 (c) and `m5-t21-fr2`'s correction of it)

The bundled SQLite 3.54.1 resolves `SELECT (SELECT k FROM u ORDER BY a) FROM t` and `… GROUP BY
a` to the outer `t.a` (a name neither level holds, `zzz`, is still "no such column"); the
macOS system SQLite 3.51.0 answers "no such column" to both, which is what the T21 review saw.
Hacivat opens SQLite files with the bundled library, so the resolver follows 3.54.1: the
`closed` rule and its trigger-rows detour are removed, and a name an ORDER BY or GROUP BY does
not hold goes on to the outer scope as in every other dialect (a trigger's `NEW`/`OLD` scope is
an outer scope of its body, so `sqlite_order_by_in_a_trigger_body_sees_the_trigger_rows` still
passes). C-R1 row fr1-9's SQLite column is now "outer `t.a`". The plain test
`sqlite_select_alias_visibility_matrix` runs on every `cargo test`, so a rusqlite upgrade that
changes this fails there.

### Results

Local (no Docker): `sqlite_precedence_rows_match_the_bundled_server` (18 cases, all match),
`sqlite_select_alias_visibility_matrix` (17 rows, all match after the finding),
`our_groupings_of_every_server_precedence_case` (the parse side of the MySQL, MariaDB and
PostgreSQL cases) and `resolver_readings_are_the_adr_matrix` pass, both at every server version
of the full set and with no version (the Docker tests use the version the server reports). The server rows run on CI (`docker-full` on
`m5-t37`): `cargo xtask docker test --set full -p hacivat-exec --test docker_m5_conformance`
(targets `precedence_rows_match_servers`, `select_alias_visibility_matrix`,
`pg_search_path_pg_temp_and_catalog`, `mariadb_identifier_comparison`,
`pg_transactional_ddl_rollback`, `pg_error_position_is_in_characters`,
`pg_utility_statements_reject_protocol_parameters`). A failing row changes the case data or
the resolver's matrix, never the test (R-M5-17).

### Carries

- **Task 39:** `P` is read as characters (pending the CI run's `pg_position` facts).
- **Task 22:** PostgreSQL DDL rollback is pinned by `pg_transactional_ddl_rollback`.
- **M4 / ADR 0008:** if a MariaDB 10.6/10.11 column fact differs from 11.4's, the pinned letter
  table becomes per-version (data change in `sql_ident::key`).
- **C-R2:** the test restates M4's `SearchPath::for_pg`; a change to that rule changes both.

## m5-t37-rulings — controller rulings on Task 37 (supersede the m5-t37 points named below)

- **SQLite outer references (accepted):** Hacivat ships the bundled SQLite, so the bundled
  library's behaviour is the truth. The resolver's rule is **pinned to the bundled version**
  (3.54.1 today): SQLite's ORDER BY and GROUP BY read outer queries, and the renamed T21 test
  `sqlite_order_and_group_by_read_aliases_and_outer_queries` stays. A rusqlite upgrade that
  changes this fails the plain test `sqlite_select_alias_visibility_matrix` (it runs on the
  bundled library on every `cargo test`), and the rule is then revisited for that version.
- **`sql_mode` rows (allowed):** `SET SESSION sql_mode = …` on the test's own `hv_ro`
  connection is allowed (session only, nothing created). `my-03n` (`HIGH_NOT_PRECEDENCE`:
  `NOT 1 BETWEEN -5 AND 5` is `(NOT 1) BETWEEN -5 AND 5`) and `my-04c` (`PIPES_AS_CONCAT`:
  `1 || 2 ^ 3` is `(1 || 2) ^ 3`) now have cases: the flag is added to the session's mode
  around the row and the saved mode restored after it; our parser reads the row with the
  matching `LexModes` flag. Supersedes `m5-t37`'s "Rows not checked" for these two rows; only
  `my-17` and the PostgreSQL rows left to Task 19 remain without a case.

## m5-t37-ci1 — the first docker-full run (CI 46878545646, on c2494a6c)

- **Passed (6 of 7):** `select_alias_visibility_matrix` (every row on PostgreSQL 14-18, MySQL
  8.0/8.4, MariaDB 10.6/10.11/11.4 matches the resolver; fr2-5, which the resolver leaves
  `Unknown` on MySQL/MariaDB, is read as the input column `b.y` by all five MySQL-family
  servers: a later task may pin it), `pg_search_path_pg_temp_and_catalog` (M4's rule and the
  resolver match on every line), `mariadb_identifier_comparison` (10.6 and 10.11 answer as
  11.4's pinned table; the unpinned pair `Éa`/`éa` compares **equal** and `MÜŞTERİ`/`Müşteri`
  not, on all three: carry for ADR 0008's table, which keeps accented letters unpinned),
  `pg_transactional_ddl_rollback`, `pg_error_position_is_in_characters` (`P` = 24 characters,
  29 bytes, both protocols, PostgreSQL 14-18: Task 39 reads `P` as characters) and
  `pg_utility_statements_reject_protocol_parameters` (`SET`/`SHOW`/`COMMENT … $1`: 42601; the
  two DDL rows are refused before they run, `kind:Unsupported`: the server describes no
  parameter for them, so the driver never binds one).
- **Failed:** `precedence_rows_match_servers`, at MySQL 8.0's `my-10m` `MEMBER OF` case: `1 = 2
  MEMBER OF ('[0]')` and `(1 = 2) MEMBER OF ('[0]')` both answered 0, because `MEMBER OF` sees
  a comparison's result as a JSON boolean, not the number 0. The case data changes (R-M5-17):
  `0 = 2 MEMBER OF ('[1]')` (ours `0 = (2 MEMBER OF ('[1]'))` = 1; the other grouping is 0
  whether the comparison is a boolean or a number). Every PostgreSQL row and MySQL 8.0's rows
  before it matched (including the `sql_mode` rows `my-03n`, `my-04c`); `my-02c`'s other
  grouping answered 1, not an error, which still tells it apart. The MySQL 8.4 and MariaDB
  precedence rows had not run yet.

## m5-t37-ci2 — the second docker-full run (CI 46923421439, on 14afab16)

All seven Docker tests passed on the full set (PostgreSQL 14-18, MySQL 8.0/8.4, MariaDB
10.6/10.11/11.4): every precedence case (the fixed `my-10m` included), every C-R1 row, C-R2,
C-R4, C-P2, the error position and C-P3.

## m5-t37-fr1 — review fix round 1 (supersedes the m5-t37 points named below)

(Review of `14afab16`: the resolver change is correct and fail-closed for Task 28's subquery
oracle. The reviewer's test `sql-resolve/tests/subquery.rs`
`sqlite_order_and_group_by_outer_names_are_correlated` is adopted: a subquery whose ORDER BY or
GROUP BY names an outer item is correlated and never offered alone.)

- **I1: a set operation's ORDER BY never reads an outer query.** With the closed rule gone, a
  qualified name in a set operation's (or `VALUES`') ORDER BY walked out to the outer query:
  `SELECT (SELECT o.id FROM orders o UNION SELECT 2 ORDER BY c.email) FROM customers c` found
  `customers.email`, while SQLite 3.54.1 refuses it ("1st ORDER BY term does not match any
  column in the result set") and PostgreSQL too (0A000). `resolve.rs` `qualified` now stops
  there: `Missing` on SQLite when the name is written in that clause, `Unknown` elsewhere and
  when the walk came from a subquery inside it (block `## m5-t37-fr1`; unqualified names there
  were already `Unknown`). Tests: `sql-resolve` `dialect_deltas.rs`
  `set_operation_order_by_never_reads_an_outer_query` (SQLite `Missing`, PostgreSQL and MySQL
  `Unknown`, a plain SELECT's ORDER BY still outer), and two SQLite-only C-R1 rows
  (`SQLITE_ONLY_CASES`, run on the bundled library): the set-operation ORDER BY (error; the
  compound's "ORDER BY term does not match" message counts as SQLite's undefined-name error)
  and the GROUP BY twin of fr1-9 (`GROUP BY a` reads the outer `t.a`).
- **I2: C-P3's answers are pinned** (supersedes `m5-t37`'s "never run (syntax error, or a
  statement with no parameter …)"): `SET`/`SHOW`/`COMMENT … $1` answer 42601 at the server's
  Parse; for `CREATE TEMP TABLE … DEFAULT $1` and `ALTER TABLE … SET DEFAULT $1` the server's
  Parse succeeds but describes no parameter, so the driver refuses the bind before anything
  executes (`kind:Unsupported`). Each DDL row's effect is checked inside its transaction: the
  table is absent, the column has no default (`pg_attrdef`). Hacivat's own scan refuses the DDL
  rows (`ParamInDdl`) and binds the others (asserted both ways).
- **I3: the error position's encoding.** `pg_error_position_is_in_characters` reads and asserts
  `SHOW server_encoding` = `UTF8` and prints it with the `P` fact. Supersedes the Task 39 carry:
  **`P` counts characters in the server encoding (Unicode characters on UTF8; bytes under
  SQL_ASCII)**; Task 39 converts with the session's `server_encoding` and treats `SQL_ASCII`
  as bytes.
- **Minors:** `dialect_deltas.rs`'s stale doc comment on
  `sqlite_order_by_in_a_trigger_body_sees_the_trigger_rows` is corrected; `m5-t37`'s "Rows not
  checked" points to `## m5-t37-rulings`; CI run 46923421439 is recorded above.


## m5-t36-fr1 — review fix round 1 (supersedes the m5-t36 points named below)

(Review of `680610d8`: no Critical. Three Important findings and minors. `m5` at `f0fb5b3a`
was merged first; the ADR appends of both sides are kept.)

- **I1: chunked passes starved each other.** This supersedes `## m5-t36` "Cancellation by
  writes" and the sweep points of "Diagnostics passes".
  - The cause: every `sweep()` cancels every reader in flight, the retries counted across a
    whole pass, and a pass that ran out stored an **empty** list (a false clean, and flicker).
  - **Sweeps are serialised.** A chunk's `SweepThen` only marks a sweep as pending. The host
    sweeps once no read of either lane is in flight. Until then no background read starts, and
    the chunks that asked for the sweep wait for it. Immediate reads (completion, hover) still
    start at once.
  - **The retries count per chunk** (reset when a chunk completes).
  - **A read that runs out of retries answers `GaveUp`**, never an empty list. The stored
    diagnostics stay, and the stage is asked again after 150 ms, at most 3 times in a row
    (`DIAG_RETRIES`). A timeout (5 s) is handled the same way. Only a panic still answers
    empty (UI-EDIT-15 step 7).
  - **Test:** `concurrent_chunked_passes_end_with_full_diagnostics`, the reviewer's probe on a
    4-thread host:
    - 15,000 statements and twice 9,000, both stages, with a slow reader that checks
      cancellation;
    - every diagnostic lands, with **no** re-issued read and no `GaveUp`;
    - the old sweep rule (sweeping at once) re-issues 15 reads and fails it.
  - **Test:** `a_pass_that_gives_up_keeps_the_shown_diagnostics`.
- **I2: flaky host tests.** The `reads` counter is now read before anything is sent. The host,
  host fix-round, bridge and service suites ran 10 times each.
- **I3: a dropped service frees its documents.** `impl Drop for SqlLanguageService` sends
  `Close` and `Unbind` for every open document. A test hook, `AnalysisHost::open_files`,
  counts the files the host holds. Tests: `dropping_a_service_frees_its_files` (three rounds of
  two consoles, one of them bound) and `a_closed_document_gets_nothing` (the reviewer's probe).
- **Minors:**
  - **A panicking host write resets the database instead of ending the host.** Every
    command, the bridge poll and the sweep run under `catch_unwind`. On a panic the database is
    made again from what the host keeps: each open file's newest text, context and
    configuration, the bound catalogs, and the sessions. If the rebuild panics too, the host
    starts empty. Test: `a_panicking_write_resets_the_host`.
  - **A job the pool drops without running is abandoned** (`Unrun` guard), so its request
    is answered `GaveUp`.
  - **Completion reuse.** An answer with `valid_for: Nothing` is used only at its own
    version. Otherwise, edits that do not touch its replace range map it, and typing
    identifier characters at its end extends it; any other edit drops it (UI-EDIT-03 test 6).
    Test: `a_far_edit_keeps_the_completion_answer`.
  - **Re-requests.**
    - Diagnostics are asked again after a timeout or a `GaveUp` (above).
    - Completion and hover answers that come back `Stale` or `GaveUp` are dropped; the editor
      asks again on its next keystroke, which is its own idle rule (UI-EDIT-16 step 2).
  - **The viewport-only tier asks again when the viewport moves.** `statements()` (which has
    no `App`) sends both stages' viewport passes. Their outcomes land when the diagnostics are
    next read, without calling the `on_diagnostics` listener; Task 39 reads them every frame.
  - **Connection ids are never reused** (a fresh `ConnId` per binding), so no binding can meet
    another's catalog.
  - **A closed catalog subscription** sets `ConnState.closed`, and `status()` then answers
    `CatalogFreshness::Failed`. Task 38 binds again on a new `ProfileCatalog`.
  - **A catalog publish refreshes (UI-EDIT-15 step 5).** Each bound document has a watcher
    task that looks at the bridge's written generation every 100 ms (polled: nothing on the
    host wakes a GPUI task). A new generation asks both diagnostics stages again. Cost: one
    100 ms foreground timer per bound document (Task 38 binds consoles; Task 43 measures it).
  - **Run's oracle uses the app's host** (`AnalysisHost::current()`) and never starts one for
    a Run. Without a host it parses on a scoped big-stack thread as before.
    - Priority: background diagnostics hold at most `threads - 1` pool threads, so one thread
      is left for Run's parse and the immediate reads.
    - The worker's passes share the pool and are not capped; a lane of the pool's own would be
      a named exception in `sql-parser`'s `pool.rs` (Task 43 measures first).
  - **Mapped diagnostics are cached per version** (`Lang.mapped`), so reading them each frame
    no longer costs O(diagnostics × edits).
  - **Settings and origins.** Settings' resolve modes now follow into open consoles (an
    `AppState` observer calls `set_resolve_defaults`). A script tab's library and path never
    change while the tab lives (R-M4b-4), so there is no rename to follow. A moved file is a
    new tab, which calls `set_origin` again.
- **Task 43 carry (added):** on a file over 2,000 statements, the parse stage asks a chunked
  pass on every keystroke. Each pass cancels the previous one, so only the last runs to its
  end. Measure it on the 16,000-statement file, and consider asking only the edited
  statements' parse errors.

## m5-t36-fr2 — review fix round 2 (supersedes the m5-t36-fr1 points named below)

(Re-review of `8fc53392`: I1–I3 verified fixed. One more Important finding, a new ruling,
and minors. The reviewer's two probes are now the tests `a_rebuild_failure_drops_only_what_panics`
and `a_hover_stream_never_postpones_the_sweep`, in `tests/host_fr2.rs`.)

- **1: a failed rebuild dropped every file for good.** This supersedes `## m5-t36-fr1`'s
  reset minor.
  - **Item by item.** `reset` rebuilds each bound catalog, each session and each file under
    its own `catch_unwind`, and drops only the item that panics again. It never clears every
    file.
  - **A catalog that panics** (in the rebuild, or on the bind path before it is held) is a
    failed binding. `Bridge::fail` sets its `ConnState`, `status()` answers
    `CatalogFreshness::Failed`, and the host holds it no more.
  - **A file the host does not hold** answers `NotOpen` to every read (never the old
    "abandon"). The service then sends `Open` again from what it keeps (`Lang.opened`: the
    context, the flavor, the configuration last sent; the newest rope; the editor's version),
    and asks the read again within the retry bound.
  - **Tests** (in `tests/host_fr2.rs` and `tests/host_fr1.rs`):
    - `a_rebuild_failure_drops_only_what_panics` (the reviewer's probe 1): every file is kept,
      both panicking bindings are `Failed`, and an unbound console's new diagnostics land;
    - `a_bind_that_panics_ends_failed`;
    - `a_panicking_write_resets_the_host` (`host_fr1.rs`) now also asserts the lost binding's
      status and that the file is kept.
- **2: the deferred sweep had no upper bound. Ruling R-M5-89:**
  - While a sweep is pending, **no read of either lane starts**.
  - Completion and hover then wait at most for the reads already in flight. The sweep runs,
    then the held reads start, immediate ones first.
  - This supersedes `## m5-t36-fr1` I1's "Immediate reads still start at once".
  - **Test:** `a_hover_stream_never_postpones_the_sweep` (a hover every ~20 ms, each read
    ~40 ms): the 3,000-statement document's diagnostics land while the stream runs. It fails
    when immediate reads may start during a pending sweep.
- **Minors:**
  - **3: `Finished` on every exit.** A `Report` guard sends `Finished { lane, next }` when a pool
    job ends, `Next::Done` if it unwound, so a lane is never frozen.
  - **4: sweep and dispatch loop.** The host repeats `maybe_sweep` and `dispatch` until
    neither changes anything, so a failed spawn that ends the last read lets a pending sweep
    run in the same turn.
  - **5: an explicit invoke always answers.** `Trigger::Invoked` with a `GaveUp` (or
    `NotOpen`) answers as the timeout does (empty, `timed_out`). Automatic triggers stay
    silent. Test: `an_invoked_completion_that_gives_up_still_answers`.
  - **6: the catalog watcher.** Each diagnostics request records the generation it was sent
    at (`asked_generation`). The watcher asks again only when the bridge wrote a newer one
    after its first write, so binding no longer restarts the first pass.
  - **7: viewport-tier results.**
    - The pull from `statements()` is gone. Once a pass finds the document in sema's
      viewport-only tier, a task with `App` looks at the viewport every 50 ms
      (`VIEWPORT_POLL`) while the document stays large, and asks both stages again when the
      viewport moved.
    - Their landing calls the `on_diagnostics` listener.
  - **8: retry counts.** Edit- and context-driven requests reset the stage's retry count; only
    the retry path counts.
  - **9: tests tightened.**
    - The concurrent pass test asserts that no stage of any document falls below full once it
      landed.
    - `a_pass_that_gives_up_…` asserts the re-asks stop after 3 per stage (8 give-ups), and
      that an edit starts the count again.
    - `dropping_a_service_frees_its_files` asserts the binding is released (new hook
      `AnalysisHost::open_bridges`).
  - **10: a second `open` of an open document** also clears the mapped cache, the retry counts,
    the viewport read last and its watcher.
- **Tests:** the host, host fix-round 1 and 2, bridge and service suites ran 10 times each.

## m5-t36-fr3 — review fix round 3 (supersedes the m5-t36-fr2 points named below)

(Re-review of `be3af854`: items 1–5 and 8–10 verified. One Important finding and minors. The
reviewer's probe is now `a_switch_to_a_younger_catalog_keeps_refreshing` (with its control
`a_publish_refreshes_a_fresh_binding`) in `tests/host_fr3.rs`.)

- **Important: the watcher stopped after a connection switch.** This supersedes
  `## m5-t36-fr2` minor 6.
  - Catalog generations are per catalog, but `asked_generation` only grew. After a switch from
    a catalog at generation ~41 to one at generation 1, the new catalog's publishes were
    skipped.
  - `set_connection` now resets it to 0 for the new binding.
  - The probe fails without the reset (60 s timeout) and passes with it.
- **Minor 1: an `Open` that always panics.**
  - The host runs `Open` under its own `catch_unwind`. On a panic it drops the file,
    remembers `(file, editor version)` in `failed_opens`, and makes the database again.
  - Reads of such a file answer `OpenFailed(version)` (not `NotOpen`).
  - The service opens a file again (`reopen_for`) at most once per editor version, and only
    for a version newer than the failed one. Otherwise the outcome is final until the next
    edit: no re-ask, no more resets.
  - **Test:** `an_open_that_always_panics_resets_once_per_version`. At most one reset per
    version, none while idle; the other console stays open and its new diagnostics land. A
    test hook, `AnalysisHost::panic_on_open(marker)`, provides the panic.
- **Minor 2: no reset for a panic before the write; every rebuild step is safe.**
  - The bridge now reads its view (`prepare`: generation, rules) before it touches the
    database (`write`). A bind that panics in `prepare` only fails the binding; one that panics
    inside the write fails it and makes the database again.
  - `reset` now rebuilds from a fresh database each time and drops the first item that panics
    (a bridge is failed, a session is dropped, a file goes to `failed_opens`), then starts
    again. Each round drops one item, so it ends.
  - This replaces `rebuild_db_if_poisoned`: a panicking session or file write can leave the
    database half written too, so every item now takes the bridge path's care.
  - **Named test changes**, because a bind that panics in `prepare` no longer resets the host:
    - `a_panicking_write_resets_the_host` (`host_fr1`) now asserts the binding failed with
      **no** reset.
    - `a_rebuild_failure_drops_only_what_panics` (`host_fr2`) now makes its reset with a file
      whose open panics. The rebuild still meets A's panicking catalog and drops only it and
      that file.
- **Minor 3 (accepted trade-off of R-M5-89, carried to Task 43):** while a large file's chunked
  passes run, a completion or hover read waits for the reads in flight before each sweep (at
  most one chunk read). Task 43 measures completion p95 against the B3 budget while a
  16,000-statement file's passes run. If it misses, sweep only between passes, not between
  chunks.
- **Minor 4: the viewport watch parks when idle.**
  - Without a `statements()` call for 2 s (`VIEWPORT_IDLE`: the editor is hidden or idle), the
    watch parks on a oneshot.
  - The next `statements()` call wakes it. That wake comes from the UI thread, which the
    test scheduler drives, so it is allowed.
  - So there are no 20 Hz wakeups while idle.
- **Minor 5: new tests.**
  - `a_lost_file_is_opened_again_and_its_read_lands`: the host forgets a file (test hook
    `AnalysisHost::forget_file`); after an edit, the next read answers `NotOpen`, the file is
    opened again with the newest text, and the read lands.
  - `the_viewport_tier_follows_the_viewport`: in the reduced tier each viewport move asks
    again, its diagnostics cover only the new viewport, and the listener is called. After
    2.2 s with no call the watch is parked, and the next call wakes it (test hook
    `SqlLanguageService::viewport_watch`).
- **Tests:** the host suites (host, host_fr1, host_fr2, host_fr3, bridge, service_m5) ran 10
  times each.

## m5-t36-fr4 — follow-ups after the round 3 approval

- **`reopen_for` gives a three-way answer** (`Reopen`):
  - `Opened`: `Open` was sent again now.
  - `Already`: another request already re-opened the file for this editor version.
  - `Failed`: the open failed for this version, so the outcome is final until the next edit.
- **A diagnostics stage is asked again after `Opened` and `Already`.** Before this, when both
  stages met a lost file at once, the second stage was never asked again for that version.
- **Test:** `both_stages_land_after_a_lost_file` (`host_fr3`, the reviewer's probe). It fails
  when `Already` stops the stage (60 s timeout).
- **Rename:** `host_fr1`'s `a_panicking_write_resets_the_host` is now
  `a_catalog_that_panics_when_bound_fails_its_binding`. The earlier sections keep the old
  name.

## m5-t42 — Settings keys, the formatter preview and the lint seams

The UI is ADR 0007 `## m5-t42`. The engine-facing parts:

- **Three keys added to `hacivat-settings`' append-only list** (named exception; ADR `## m5-t33b`'s
  carry, R-M5-55; `## m5-t31`'s R-M5-80 switch):
  - `completion.suggest_scope`: `"search_path"` (default) or `"all_schemas"` (`SuggestScope`,
    `sql_ide`'s `InsertConfig::suggest_scope`).
  - `completion.custom_aliases`: a table of `table = "alias"` (`CustomAliases`), written as one
    inline table. Validated constructors: `AliasTable::new` (1–128 bytes, no control character,
    no `=` or `,`, no blank at either end; `name` or `schema.name`) and `AliasWord::new` (1–64
    bytes, a letter or `_` first, then letters, digits, `_`, `$`); at most 200 entries. An entry
    the file holds that is not valid is left out with `settings-invalid-value`
    (`completion.custom_aliases.<name>`) and stays in the file until the user changes the setting
    (`Pref::from_item` reads strictly, so an unreadable file value is never "already meant").
    Whether the dialect reads an alias as one word, a keyword or a taken name is still decided
    where it is inserted (`sql_ide::completion::alias::generate_alias`), so a word valid here
    and not there is not used. `CompletionSettings` is no longer `Copy`.
  - `lint.missing_group_by_on_sqlite` (bool, default `true`; `LintSettings` has a hand-written
    `Default` now), `sql_lint::LintConfig::missing_group_by_on_sqlite`.
- **`[format]` → `FormatOptions`**: `hacivat_sql_editor::format_preview::format_options` (the
  preset's options, then every option the user set; `identifier_case` has its one value).
  **Carry (Task 40):** the reformat commands use this mapping, so the preview and the commands
  never disagree.
- **The preview runs on a big stack** (R-M5-25): `format_preview::PreviewRunner` starts one
  `spawn_big_stack` thread per request (16 MiB, as `ParsePool::spawn`'s one-off fallback does; a
  request is one click or one committed field, never a stream): split as the editor splits
  (psql), parse each statement Tolerant, `format_range`, apply the edits, lex the result into
  painted pieces; the answer comes back on a `futures` oneshot. No parse or format work runs on
  the UI thread or the GPUI executor. **Deviation:** not the parse pool. On `m5` the pool is
  `service::shared_pool` (private) and Task 36 moves it into the analysis host
  (`AnalysisHost::shared().pool()`); a runner that holds neither leaves both untouched and
  starts no pool or host while only the Settings page is open. The sample formats whole in
  every preset (`the_sample_formats_whole_with_every_preset`).
- **R-M5-70** is said in the Settings help, under the preview (`hv-settings-fmt-result-names`).
- **The project lint file** (R-M5-35): Task 42 adds no reader; it shows what Task 40 hands it
  (`settings_ui::lint::set_project_lint`), with `sql_lint::LintConfig`'s key rule (rule id >
  group > `all`). `LintConfig::connection_profile` stays Task 40's (`## m5-t32`'s carry).
- **Completion usage** (R-M5-15, R-M5-47): "Clear completion history" calls
  `history::usage::clear(store, None)`; deleting a profile calls `usage::clear(store,
  Some(profile))` (`## m5-t01c`'s carry). With the history off, the file is opened for that
  clear only (no retention) and closed, as M4's "Clear query history" does. Until Task 36's
  bodies merge, `usage::clear` is the stub and the two tests that count rows stay red.

## m5-t42-fr1 — review fix round 1 (supersedes the m5-t42 points named below)

- **I2, the new keys feed nothing yet: carries.**
  - **Task 38:** map `completion.suggest_scope` into `InsertConfig::suggest_scope`
    (`SuggestScope::{SearchPath, AllSchemas}` one to one) and `completion.custom_aliases` into
    `InsertConfig::custom_aliases`, converting `hacivat_settings::CustomAliases` (its `iter()`
    pairs, table then alias) into `sql_ide::completion::alias::CustomAliases` with one `insert`
    per pair. Until then both are saved and shown but completion ignores them.
  - **Task 40:** map `lint.missing_group_by_on_sqlite` into
    `LintConfig::missing_group_by_on_sqlite`, and the `lint.rules` rows into the user layer's
    `LintConfig::levels` (`Default` absent; `Off`/`Error`/`Warning`/`Info` as `RuleLevel`;
    `WeakWarning` as `Info`, the nearest level `sql_lint` has), under the project file's layer
    (`LintConfig::layered`). Until then both are saved and shown but lint ignores them.
- **Task 43 (deviation 5's carry):** once Task 36 has merged, move `PreviewRunner`'s job onto
  `AnalysisHost::shared().pool()` (one thread per request today, `## m5-t42`).
- **M6, `AliasTable::new` (supersedes `## m5-t42`'s rule).** It also refuses Unicode format
  characters (`Cf`: bidi embeddings, overrides and isolates such as U+202E, zero-width joiners,
  the BOM, tags; `hacivat_settings::is_format_char`, the ranges listed by hand: the crate has no
  Unicode-category table and no manifest change is allowed) and an empty dotted part (`.`,
  `.a`, `a.`, `a..b`). `AliasWord` is unchanged (a letter or `_` first, then letters, digits,
  `_` or `$`; a joiner is not alphanumeric, so it is refused); the field's error text now says
  exactly that. Tests `m5_t42_alias_tables_refuse_format_characters_and_empty_parts` and the
  review's P2/P3 as `m5_t42_alias_tables_round_trip_over_a_standard_table_and_odd_keys`.
- **The preview's runner** gained `PreviewRunner::run(job)` (the test hook's panicking job goes
  through it; a panic cancels the answer: `the_runner_answers_off_the_calling_thread`).

## m5-t42-fr2 — review fix round 2 (supersedes the m5-t42-fr1 points named below)

- **M9.** `is_format_char` is pinned at Unicode 15.1's 170 `Cf` code points
  (`m5_t42_the_format_character_table_is_unicode_15_1`: a Unicode bump that adds some fails
  there). `AliasTable::new` and `AliasWord::new` also refuse the default-ignorable characters
  outside `Cf` that draw nothing (`is_invisible_char`: U+034F, U+FE00–FE0F, U+115F, U+1160,
  U+3164, U+FFA0, U+2800; 22 code points); `AliasWord` needed it because the Hangul fillers are
  letters to Unicode. Test `m5_t42_invisible_characters_are_refused_in_table_names_and_aliases`.
- The preview's wrapping is ADR 0007 `## m5-t42-fr2` (I3).

## m5-t39 — diagnostics, hover, the Problems tab and execution-error positions (UI-EDIT-18 app half)

(Task 39: `hacivat-sql-editor/src/{diagnostics,exec_diagnostics}.rs`, named lines in `host.rs`,
`service.rs`, `worker.rs`, `statements.rs`, `preview.rs`; `hacivat-app/src/console/lang.rs`,
`results/problems.rs`, named lines in `results/{tabs,toolbar,view}.rs` and
`exec_ui/{orchestrator,marks}.rs`; tests `hacivat-app/tests/{diagnostics_m5,problems}.rs`.
The editor surfaces are ADR 0007 `## m5-t39`.)

### libpg_query's first error (the `## m5-t35` and `## m5-t36` carries)

- `diagnostics::PgOracle` implements `sql_ide::diagnostics::PgFirstError` over
  `sql_oracle_pg::stack::submit_coalesced(CoalesceKey { document, statement: index },
  VersionGate::new(current, version), statement_count)` at `OraclePriority::Diagnostics`,
  waited on the reader's pool thread. **Deviation:** `sql_oracle_pg::statement_count` (the raw
  parser's verdict, the same guard and `PgError` cursor) instead of the carry's
  `tree::parse_tree`: `check-deps` keeps `sql_oracle_pg::tree` to its owners
  (`BackendOutsideOwner`), and the raw parse builds no protobuf tree, so a deep statement that
  would hit the decoder's 100-message limit still gets a verdict. `document` is a process-unique id per open document (two services
  can hold the same `DocId`); `current` is an `Arc<AtomicU64>` the UI thread stores every editor
  version into (`DocShared::record`, `open`). The verdict mapping is the carry's: `Ok` →
  `Accepts`; the oracle's own refusals (`refused_by_guard`) and `Panicked`/`Unavailable` →
  `Unavailable`; `Stale`/`Superseded` → `Stale` (the read is then `PendingWrite` and retried).
- **Verdicts are cached per document by statement text** (at most 4,096, statements up to
  64 KiB; only `Accepts`/`Rejects`). A verdict is a function of the text alone (libpg_query reads
  with `standard_conforming_strings` on, which `asks_pg_oracle` requires), so an unchanged
  statement never asks again and the two stages of one version ask once.
- **Readers take the oracle** (deviation in the T36 seam): `Readers::{hover, diagnostics}` are
  now `hover_with`/`diagnostics_with` shaped (`Option<&dyn PgFirstError>`). The test fakes of
  `hacivat-sql-editor/tests` gained the argument (named exception, no assertion changed).
- **Stages** (the T36 carry): the parse stage keeps every syntax item, ours and libpg_query's
  (`is_syntax`: the editor's `Parse` source and R-M5-13's hold); the semantic stage everything
  else. Both stages read with the oracle, so `Rejects`/`Accepts` act the same in each.
- **Hover** reads with the same oracle (`hover_with`, the `## m5-t35-fr1` I4 carry).

### Rendering (`console::lang`)

- `SqlLanguageService::on_diagnostics` (never the editor's notifier) calls `feed`, which reads
  `all_diagnostics(doc, version)` (both stages mapped to the editor's version) and pushes three
  **whole-document** pushes: syntax (`Parse` + `PgOracle`, plus the refinement hints) → editor
  `Parse`, `Resolve` → `Semantic`, `Lint` → `Lint`. The viewport tier's landings call the
  listener too (`## m5-t36-fr2` 7), so nothing polls per frame.
- **Semantic items after a catalog refresh:** a whole-document push replaces everything its
  source had, so an item computed under the older catalog is gone once the recomputation lands
  (the `## m5-t35` carry's "cleared on refresh", without a blank in between).
- Messages: `fluent_id(code)` with the variables of `sql_ide::diagnostics::message_args`, then
  `sql_ide::hover::message_args` (which reads `sql_lint::rules::message_args` for `lint.*`, the 3
  `meta.*` notes included): argument `i` is variable `i` (the T32 and T35 carries). `Sql`
  arguments are text, `Int` a Fluent count (locale digits). The rule id is the item's `code`.
- **Bidi** (the `## m5-t35-fr1` carry): every bidirectional control (U+061C, U+200E/F,
  U+202A–202E, U+2066–2069) in verbatim SQL arguments, server messages, signatures and comments
  is drawn as a visible `<U+202E>` (`visible_bidi`), so it cannot reorder the card, the list or
  a squiggle's message.
- **C-M5-10 (SQLite DQS):** on SQLite, `resolve.missing-column` (and lint's `unknown-column`) on
  a token written in double quotes is a **warning** with `hv-diag-sqlite-dqs` ("… SQLite would
  read it as the text "x"; use single quotes for text"): the statement runs, reading a string.
- **Hover:** `diagnostics::Presenter` (implemented by the app; the service declines hovers
  without one) renders `HoverInfo` into the card's **symbol part**: title, rows (SQL values in the
  code face, numbers through `hv-hover-number`, `Msg` values rendered), signatures (the first
  labelled with `hover.signatures` or `hv-hover-signature`), the source line, the comment as
  verbatim text. **Deviation:** the card's diagnostic part stays the editor's own (the drawn item
  at the offset) instead of `HoverInfo::problems`: the editor replaces its part with a service
  problem part, which would hide an execution error the service does not know; both come from
  the same aggregated diagnostics otherwise. `HoverKind::Problem` answers no symbol part.
- **Fixes are Task 40's:** no `FixId` is offered (`EditorDiagnostic::fixes` empty, no Apply fix
  action) until `apply_fix` can verify and apply one.

### Execution errors (`exec_diagnostics`, UI-EDIT-18 step 4)

- `exec_diagnostics::error_range` is pure (no `hacivat-exec` edge): PostgreSQL `P` as
  characters or bytes of the sent text, or the document offset `hacivat-exec` already mapped
  through the unit's `OffsetMap` (`ErrorView::doc_offset`), widened to the word there and
  clamped to the unit; MySQL/MariaDB `near '<fragment>' at line N` underlined when the fragment
  occurs exactly once in the sent text (an empty fragment: an empty range at the unit's end),
  else the whole unit; SQLite and the rest: the whole unit.
- The app pushes it with the unit as the scope at the version the run started from
  (`run_started`, a named line after `add_exec_marks`), from `marks::apply` when a unit reaches
  a final status (`unit_ended`): `Failed` with server text → the item ("Server error {sqlstate}:
  {message}", `hv-diag-server-error`; the server text verbatim), `Succeeded`/`Suspended`/
  `Cancelled` → an empty push (a re-run removes the error whatever its outcome); a refusal that
  never reached a server has no item (the gutter's mark says it). The editor marks it stale on
  an edit (`## m5-t08`).
- **Deviation (server encoding, `## m5-t37-fr1` I3):** the session does not report
  `server_encoding`, so the app uses `ErrorView::doc_offset` (characters). `error_range` takes
  `ServerPosition::Bytes` and is tested for it; wiring it needs the PG context probe to read
  `current_setting('server_encoding')` (carry below).

### Boundary refinement (Task 46's wiring, R-M5-30)

- After a version's parse passes, the worker refines its editor items when the editor split has
  a `MissingSemicolonSuspected` cut, as a pool job (big stack): `PgSplitOracle` on PostgreSQL
  with `standard_conforming_strings` on (off: not asked, the `## m5-t46-fr1` m4 carry),
  `OwnStrictOracle` on MySQL/MariaDB/SQLite. The job drops itself when stale and answers through
  `Refined::if_current(current)`; the worker publishes it (a `Syntax` with `refined`) only while
  no newer job waits.
- The PG refinement coalesces under its own document id (`PgShared::refine_document`), not the
  diagnostics' one: their keys' statement parts are an offset and an index, so one id would let
  a diagnostics job for statement 0 supersede the refinement check at offset 0, which then
  answers `Unavailable` (found by `refinement_applies_only_to_an_unchanged_version` under load).
- `statements` reads the refined spans when the refinement's version and generation are the
  analysis's (a merged run stays `Heuristic`); the statements cache is cleared when one lands.
  Run, the band, the same-frame copy and D-011 never read it.
- `refinement_hints(doc, version)`: the confirmed cuts, pushed as `Hint`s
  (`hv-diag-missing-semicolon`) with the parse push; a landing calls the diagnostics listener.
- `set_refinement(bool)` (hidden; on by default) lets the app tests compare Run's answers with
  and without refinement (the app's tests build `hacivat-sql-editor` without `test-support`).

### C-M5-5 (the band's closing quotes after a client command)

`DocSnapshot::split_lexing(window, max)` (named addition in `sql-split`): the splitter's own
reading of the window from its last restart or checkpoint, lexed in the state it picked up
there; `None` when a client command or `COPY` data holds the window start, another restart lies
inside it, or it would lex more than `max` bytes. `preview::closing_quotes` uses it where the
splitter lexed again before the window (bounded: `SPLIT_LEXING_MAX` = 12 KiB, the window both
ways plus a checkpoint's 2 KiB), so the exemption no longer ends at a script's first `\set`.
Unit test `closing_quotes_after_a_client_command_are_read_from_the_split_lexing`.

### Hover on DML target columns (the `## m5-t35-fr1` T38/T39 carry)

- The resolver already resolved INSERT column lists and `SET` targets as target columns; the
  builder now also keeps them in `ScopeTree.targets` (the written name's range, the target
  scope, the path; on MySQL the whole, maybe qualified, `SET` target, elsewhere its first part).
- `sql_resolve::target_columns` resolves each in its target scope, never a FROM table's; a miss
  becomes `Unknown` under `resolve_name`'s rule. `Analysis::target_names` returns them in
  document offsets and `sql_ide::hover_with` adds them to `names`. `Analysis::names`, the
  diagnostics and the lint never read the list, so no new `resolve.missing-*` appears.
- Forms: INSERT column lists (a subscripted target's first part included), UPDATE `SET a` and
  `SET (a, b)`, MySQL `INSERT … SET` and ON DUPLICATE KEY UPDATE, PostgreSQL `ON CONFLICT … DO
  UPDATE SET`.
- **Fixed on the way:** MySQL/MariaDB multi-table `UPDATE t, u SET …` put only `t` in scope
  (`targets()` is the first `FromItem`), so `u.x` was a false certain `resolve.missing-column`;
  `update()` now adds every `target_items()` entry on MySQL-like dialects.
- Tests: `sql-ide/tests/hover.rs` block `## m5-t39` (5).

### Tests

- `hacivat-app/tests/diagnostics_m5.rs` (7): `pg_position_is_character_based`,
  `mysql_near_fragment_is_underlined_when_unique`, `rerun_success_removes_the_execution_error`
  (with the stale mark on an edit), `turkish_server_message_is_shown_verbatim` (a fake with
  pg17-tr's wording; the Docker `P` fact is Task 37's `pg_error_position_is_in_characters`),
  `refinement_applies_only_to_an_unchanged_version`,
  `refined_boundary_never_changes_the_run_preview`,
  `hover_shows_the_service_answer_through_fluent`.
- `hacivat-app/tests/problems.rs` (2): `problems_panel_counts_and_navigates`,
  `the_problems_tab_stays_and_counts`.
- Unit tests: `hacivat-sql-editor` `diagnostics` (4, one over the real libpg_query thread), `exec_diagnostics` (4), `preview` (1);
  `hacivat-app` `console::lang` (2).
- Named exception: `hacivat-app/tests/seams_m5.rs` (Show problems is filled; 4 stubs left).

### Carries

- **Controller / session:** read PostgreSQL's `server_encoding` with the context probe so a
  `SQL_ASCII` server's `P` is read as bytes (`ServerPosition::Bytes` is ready).
- **Task 40:** `EditorDiagnostic::fixes` and the card's Apply fix (Safe fixes only); the problems
  list's Apply fix.
- **Task 38:** completion's `enum_column` path reads only `Analysis::names`; a `SET status =
  '…'` target is in `Analysis::target_names`.
- **Task 44:** shots of the Problems tab (EN/TR at 960×600) and VoiceOver on its list.

## m5-t41 — the status bar's language segments, titles from the source table, catalog collation

(Task 41. The UI is ADR 0007 `## m5-t41`. D-055, R-M5-16; the carries of `## m5-t22` and
`## m5-t36`, ADR 0007 `## m5-t12b`, the plan's P-7 and the M3c T36 ruling R1.)

### Status segments (`hacivat-sql-editor/src/status_lang.rs`)

- `segments(LanguageStatus) -> LangSegments`: the mode as a label id and its tooltip id; "Reduced
  analysis" for `Reduction::ReducedAnalysis` only (`Reduction::Reduced` is the editor's own
  "Reduced mode"); the catalog only for `Loading` and `Failed`. Fluent ids only: the crate stays
  l10n-free.
- `SqlLanguageService::toggle_resolve_mode(doc)` sets the other mode with `set_resolve_mode(doc,
  Some(mode))` (T36's carry: "the toggle calls `set_resolve_mode`"), so the host file is
  reconfigured and both diagnostics stages are asked at once; `None` for a document that is not
  open. `lang_segments(doc)` is `segments(status(doc))`.

### Titles from the source table (`hacivat-app/src/results/titles.rs`)

- **Rule** (`single_read_relation`): over Task 22's `touched_objects_for_text` of the unit's
  final text (the bytes Run classifies and sends), as `## m5-t22`'s carry says ("the result tab's
  single read relation is `reads()` of the statement"): exactly one statement; not
  `explain_only`, not `external`; no write and no DDL; every read a `Relation` and every read
  naming the same `QualifiedName` as written. The title is its parts joined by `.`, quotes undone,
  never re-cased. Names resolve through nothing (`PinnedSession::unknown()`, no catalog): the
  title is what was written, so it needs no catalog and no binding.
- **Off the UI thread** (R-M5-25): one job per run on the app's analysis host's parse pool
  (`AnalysisHost::current()`; the facade's `run_blocking` runs inline there), started beside the
  classification and awaited with it before the run is sent; its answer comes back on a oneshot
  (as the classifier pool's does). Without a host, or if the pool refuses the job, there is no
  title from the source. The answers are kept per console and unit as the prepared units are
  (`orchestrator::source_title`), and `ConsoleResults::apply` reads them when it opens or reuses
  a tab.
- **Order:** the comment title first, then the table, then `Result N` (datagrip/07 ALG-EXEC-04).

### Catalog collation for the local sort (`hacivat-app/src/results/sort.rs`)

- `catalog_collation(meta, catalog)`: the column the result's `OriginHint` names, in the console's
  catalog (`explorer::adapter::catalog_of(profile)`), and its declared `ColumnProps::collation`
  (M4-3):
  - PostgreSQL: the relation with server id `Oid(table_oid)` among tables, views, materialized
    views, foreign tables, virtual tables and partitions, found in **one** namespace only (OIDs
    are per database; two hits are unknown), then its column whose `ordinal` is `attnum`
    (attribute numbers ≤ 0 are system columns: unknown);
  - MySQL/MariaDB and SQLite: namespace `[schema]`, the one relation of that name (the stored
    name compared exactly), its column by name (`child_by_name`).
- `job_keys_in(snapshot, spec, engine, catalog)` uses it where the result names no collation
  (`collation_of`, still `None` for every engine); `comparator_for` maps the name as M3c does.
  The console is handed to `sort::on_requested` (and kept for Re-sort).
- **A column at the database's default declares no collation**, so it keeps the code-point
  fallback (the database default is not in the snapshot's column facts).

### Not absorbed (reported)

- **"Reveal in explorer" in the hover card (M4-9, A-17).** The hover's mapping to the editor's
  `HoverContent` is Task 39's (parallel, `## m5-t36` carry), and `sql_ide::HoverInfo` carries no
  object identity to reveal. **Carry (Task 39 or a follow-up):** add the resolved object's
  identity (kind, path) to `HoverInfo`, give relation and column parts a
  `HoverAction { target: HoverTarget::Service(id) }`, and in the app map
  `EditorEvent::HoverAction(id)` to `explorer::live::reveal(profile, &ObjectKey, …)`.
- **`## m5-t21`'s "M4 / Task 41: `ColumnInfo` needs MySQL/MariaDB's `INVISIBLE` flag before `*`
  can expand there."** Not done here: it changes `sql_catalog::ColumnInfo` (eight struct
  literals in `sql-catalog` and `hacivat-meta`), the overlay (in-file `CREATE TABLE … INVISIBLE`)
  and `sql-resolve`'s star expansion that M6 consumes; none of it is W6 wiring. The fail-closed
  answer stands (`*` on a MySQL/MariaDB relation expands to `Unknown`). `hacivat-meta` already
  keeps the flag (`ColumnProps::hidden`). Owner: the controller (M6 pre-flight or a small task).

### Carries

- **Task 38:**
  - When a console is bound or its catalog publishes, call `EditorSegment::refresh_lang` (through
    `console::view::segment_of`) so the catalog segment follows without waiting for an editor
    event.
  - The catalog segment's design wants "Loading `<schema>`…" only when completion met `Unknown`
    for a schema it needed, and a retry on failure: completion would report the unloaded
    schema to the service (a status field), and the failed segment's click would bind again.
- **Task 39:** "Reveal in explorer" (above).
- **Task 43:** the title job is one extra Strict parse per unit per Run on the pool (beside the
  classification); measure it with the Run latency.

## m5-t40 — format and lint wiring; one-click Safe fixes (SQL-FMT in the editor; R-M5-12)

(Task 40: `hacivat-sql-editor/src/{format,lint_config}.rs`, `service.rs` (named items: the
`Lang` fields `lint`/`fixes`, `ReqKind::{Format, Fix}`, the trait's `format`, `keyword_case`,
`apply_fix`, `config_of`'s lint), `hacivat-app/src/console/{format_toast,lint_wiring}.rs`
(named lines in `console/{mod,view,registry}.rs`, `exec_ui/context.rs`,
`scripts/projection.rs`); named exceptions `hacivat-scripts/src/manifest.rs`
(`read_project_lint`) and the editor's seam (ADR 0007 `## m5-t40`). Tests
`hacivat-sql-editor/tests/format_m5.rs` (10), `hacivat-app/tests/{format_m5,lint_m5}.rs`
(4 + 7), `hacivat-ui-editor/tests/format_commands.rs` (4), unit tests in `format.rs`,
`lint_config.rs` and `commands/format.rs`.)

### Format and keyword case

- **Every job is a point read of the analysis host on the parse pool** (`point_job`, the
  immediate lane), over the snapshot of exactly the request's version: the text, sema's split
  (the editor's client), each statement's Tolerant parse (`Analysis::parse`), the dialect.
  Nothing parses on the UI thread or a GPUI executor thread (R-M5-25); libpg_query is reached
  only through `sql-fmt`'s verification at `Format` priority (R-M5-28). An answer for another
  version is never given (the editor refuses one too). Timeout 30 s (`FORMAT_TIMEOUT`): a
  format that has not answered by then changes nothing.
- **Scope** (`format::selected`): a caret → `statement_at` (touching counts); selections →
  every statement a non-empty range intersects; the document → all. The selected statements
  are formatted in runs of neighbours, one `format_range` per run, so a multi-caret selection
  never formats the statements between its ranges.
- **Options:** `format_preview::format_options(settings.format)`, the preview's mapping
  (`## m5-t42`'s carry), handed to the service by the app at start and on every settings change
  (`set_format_settings`).
- **Skips** become `SkippedUnit { index (in the scope, from 1), kind }`: `ParseError` →
  `SyntaxError`; `VerifyFailed`, `SplitChanged`, `CommentUnplaceable`, `OracleUnavailable` →
  `Verification`; anything else → `NotImplemented`. `FormatOff` (the user's own
  `-- hacivat-format: off`) is neither formatted nor reported. A skipped statement keeps every
  byte (`format_range`'s rule); the others are formatted.
- **No builders (SQLite, Generic, …): a reformat is keyword case only** (NOTES surface 8),
  with the options' keyword case (`Preserve`: nothing). `FormatOutcome::keyword_case_only`
  (new field, ADR 0007) says so; the toast adds the SQLite note.
- **`editor.keyword_case`** is "Keyword case: UPPER" (`hv-cmd-editor-keyword-case`, one
  command): `normalize_keywords(…, Upper)` per selected statement (FMT-03, every dialect; a
  statement whose re-cased text does not verify keeps its case). `formatted` counts the
  statements that changed. **Deviation:** the NOTES palette's "Keyword case: lower" has no
  command (the keymap seam has one id); a lower-case command is a later row.

### One-click fixes (R-M5-12)

- **Offered** only by `SqlLanguageService::fix_ids(doc, version, &Diag)`: a lint diagnostic of
  a rule whose `FixSafety` is `Safe`, with **exactly one** fix (an ambiguous column with
  several qualifiers is the user's pick, not one click), stored fresh at the editor's version
  (a mapped diagnostic is never fresh, and its fixes are cleared, `## m5-t36`). The id is
  remembered with the version, the diagnostic and the text its range had then; entries of
  another version are dropped at the next call. The same diagnostic at the same version keeps
  its id. **Carry (T39 / the merge):** the diagnostics renderer fills
  `EditorDiagnostic::fixes` from `fix_ids` (the editor shows Apply fix for exactly these, in
  the hover card and the problems panel; ADR 0007 `## m5-t08` fr1's contract).
- **`apply_fix`** answers `Refused(Stale)` for a version that is not the editor's or an id not
  offered at it, else runs `format::fix_job` as a point read: the diagnostic's text in that
  version must equal the remembered text (**C-M5-9**: a stale qualifier — or any — fix never
  applies), the fix must still be one-click, and `sql_lint::apply_fixes_in(text, [diag],
  FixPick::Fix { 0, 0 }, ctx, env)` re-reads it as its closed form and verifies it (R-M5-77,
  R-M5-80: `SplitShape` / `same_boundaries` inside). `env` is the diagnostic's statement's
  `view_before` and `context_before` (the catalog and context it was found with, ADR 0010
  `## m5-t31-fr1` M8) and the session's `sql_mode_known`. The fixed text comes back as one
  edit (common prefix and suffix kept, on char boundaries); the editor lands it as one
  `input.apply_fix` group (Task 8).
- **Never unverified.** Any `FixError` — `OracleUnavailable` included — and a verification
  that does not answer within 5 s (`FIX_TIMEOUT`: the job waits for the oracle's queue, where
  `FixVerify` overtakes `Format` and `Diagnostics`) answer `Refused(NotVerified)`.
  `fix_waits_for_the_oracle_or_refuses`: with 200 diagnostics jobs queued (10 ms each), the
  fix's answer lands verified while more than 100 are still queued; with the oracle
  unavailable (test hook `simulate_oracle_unavailable`, which runs the pool job with
  `sql_oracle_pg::stack::simulate_unavailable_on_this_thread`) it is refused and the text is
  unchanged. Test hook `OracleLoad` (doc-hidden) queues the diagnostics jobs (the app has no
  `sql-oracle-pg` edge).

### Lint configuration (`lint_config.rs`)

- `user_layer(LintSettings)`: each `lint.rules` row (`Default` absent; `WeakWarning` → `Info`)
  and `lint.missing_group_by_on_sqlite` (`## m5-t42-fr1`'s carry).
- **The project file** (R-M5-35): `hacivat_scripts::manifest::read_project_lint(library_dir)`
  reads `.hacivat/sql.toml` exactly as the manifest is read (directory handles, no link
  followed — a `.hacivat` or `sql.toml` link anywhere is `LinkIgnored` —, a plain file of at
  most 64 KiB, never a dataless one). `parse_project_file` reads only `[lint.rules]`: keys a
  rule id, a group or `all` (`sql_lint::rule_ids`), values `off`/`info`/`warning`/`error`
  (`weak_warning` → `info`). Anything else — another table or key, an unknown rule, a bad
  value, too large, not UTF-8, nested deeper than 8, invalid TOML — is a `ProjectDiag`
  (escaped and cut keys, never a value; at most 32, then a count) and sets nothing. It is read
  once per script tab, on the background executor; Hacivat never writes it. The diagnostics are
  logged (`tracing`, counts only); **carry (T44 or later):** show them (a notice in Settings ›
  Lint).
- `lint_config(user, project, facts)`: `LintConfig::layered(user, project)`, then the
  session's facts set last, so no layer can change them:
  - `SessionFacts::from_sql_mode(dialect, sql_mode)` (MySQL/MariaDB only, the comma-separated
    words ASCII case-insensitively): `only_full_group_by`, `sql_mode_known`, `strict_mode`
    (`STRICT_TRANS_TABLES` or `STRICT_ALL_TABLES`). The app passes the raw value its context
    probe read (`exec_ui/context.rs`, named lines; ADR 0010 near `## m5-t32`'s rule 17 carry
    "per-console session facts").
  - `with_session(read_only)`: **`LintConfig::connection_profile`** (`## m5-t32`'s carry) is
    `ReadOnlyPlusExplain` for a read-only session (what Run's gate checks a read-only session
    with, `hacivat-exec` `gate.rs`), `Admin` for a read-write one, `None` without a session.
- **The app** (`console/lint_wiring.rs`): every console's service gets
  `set_lint_config(doc, lint_config(…))` (the host file's `FileConfig.lint`, Task 36's carry;
  a change reconfigures the file and asks its diagnostics again) and `set_format_settings` at
  open, on every `AppState` change, on each context probe, and when a script tab's project
  file has been read. `settings_ui::lint::set_project_lint` gets the project file of the
  console in front (the editor that took the focus last; `None` for a console of its own).
- Suppression comments are the engine's (`apply_suppressions`, Task 31), unchanged.

### Deviations and carries

- **Format on save** (`format.on_save`, D-060) is off by default and nothing formats a saved
  file (`format_never_runs_on_save_by_default`). Turning it on does nothing yet. **Carry:** a
  later task formats a library file before its save when it is on (after the PO's call).
- **The toolbar's Format button and Explain ▾ menu** (NOTES surface 8/9, Q6; R-M5-67 handed the
  menu to this task) are **not added**: they change the console toolbar every M3–M4b shot
  draws and the Overflow Rule's order; ⇧⌥F and the palette reach both. Carry to T44 (shots) or
  a controller ruling.
- **The toast's "Show" button** (move the caret to the skipped statement) is not drawn: the
  outcome gives the statement's index in the scope, not its place. Carry with the toolbar.
- **"Already formatted"** is the editor's status message (`commands::say`), which holds until
  the caret or the text moves, not 3 s.
- **psql variables** (`## m5-t30`'s carry) are fingerprinted as Run sends them; no Strict-accepted
  statement with one reaches `format_range` yet (the grammar), so the path stays unexercised.

## m5-t16c — MySQL/MariaDB grammar completeness (R-M5-81: the ≥ 980 ‰ gate)

(Task 16c, a controller-ruled task (R-M5-81) after Task 16b. Worklist: the pinned we-reject
listings of CI run 46968950308 (`docker-full` on Task 20's `cf0b7912`; MySQL 8.0.46 and 8.4.13,
MariaDB 10.6.28, 10.11.19 and 11.4.13), equal to the committed ones. Code
`src/grammar/mysql/{select,expr,dml,ddl,utility,compound}.rs`, `src/grammar/core/atom.rs`
(`CAST` hooks), `src/parser.rs` (`dispatch_in`'s unknown head, C-M5-12); grammar `core.ungram`,
`pg_stmt.ungram`, `sqlite_stmt.ungram`, `mysql_stmt.ungram` (regenerated with `cargo xtask
gen-syntax`); tests `sql-parser/tests/mysql_t16c.rs` (new) and `sql-split/tests/split.rs`
(`mariadb_labelled_blocks_are_one_unit`); the probe rows and test assertions named below; the
re-enabled gate tests in `hacivat-exec/tests/docker_m5_parse_oracle.rs`; the pinned listings.)

### The rate, per line (R-M5-73: deliberate gap entries out of the denominator)

No server ran here (no Docker). The rate was computed locally: a throw-away harness (not
committed) rebuilt every corpus statement's server verdict from the pinned listings plus our
Strict verdicts at `cf0b7912` (it reproduced every pinned listing byte for byte), then ran
`Report::build` over the new Strict verdicts at each line's server version. The corpus is
unchanged (no statement added, moved or removed; split probe rows keep their first source), so
the server answers are the run's own.

| line | before (`cf0b7912`) | after (this branch, predicted) | dangerous | unexplained |
|---|---|---|---|---|
| mysql80 (8.0.46) | 956 ‰ (1748/1828) | **982 ‰** (1804/1836) | 0 | 0 |
| mysql84 (8.4.13) | 956 ‰ (1749/1829) | **982 ‰** (1805/1837) | 0 | 0 |
| mariadb106 (10.6.28) | 958 ‰ (1741/1817) | **984 ‰** (1796/1825) | 0 | 0 |
| mariadb1011 (10.11.19) | 958 ‰ (1741/1817) | **984 ‰** (1796/1825) | 0 | 0 |
| mariadb114 (11.4.13) | 958 ‰ (1743/1819) | **984 ‰** (1798/1827) | 0 | 0 |

The denominators grow by the `gap` probe rows this task closed (now `ok`, so in the rate) and
shrink by one where `CREATE SPATIAL REFERENCE SYSTEM` became `UNKNOWN_STMT` (unsupported, see
below). The pinned listings were rewritten from the same computation
(`HACIVAT_DIFFERENTIAL_WRITE=1` over the rebuilt verdicts): every row that left a we-reject
listing is a statement the server read and Strict now accepts; those the server answered with an
error after its twin's 1064 entered `<line>-accepted-on-error.tsv` (reviewed: 1146/1054 missing
table or column, 1142 privilege, 1792 read-only transaction, 3667/4177 `JSON_TABLE` without its
alias, 1235 "not supported yet" for `CAST(… AS … ARRAY)` outside an index and a numeric
`JSON_TABLE` default: every one a check after the grammar's rules). The `not-comparable`,
`unsupported-ps` and `sqlparser-gaps` listings and `early-answers.tsv` do not move. The confirming
`docker-full` run is the controller's.

### What the grammar reads now (each from the server's answer; probe rows flipped or split)

- **Both products:** repeated `DISTINCT`/`DISTINCTROW`; `FULL` as a table alias (`a FULL JOIN b
  ON …` is `a` aliased `full`, then an inner join; `FULL OUTER JOIN` stays an error); `member` as
  a name (no `OF` after it); `SQL_CACHE` on MySQL 8 too; `ORDER BY`/`LIMIT` after a multi-table
  `UPDATE` (refused after the parse: 1146 on MySQL, 1792 on MariaDB came first; a multi-table
  `DELETE` still has no such place); `UTC_DATE`, `UTC_TIME`, `UTC_TIMESTAMP` without brackets
  (`LITERAL`); `SUBSTR`/`MID` in their `FROM` form and `WEIGHT_STRING(s AS CHAR(n)|BINARY(n))`
  (`SPECIAL_FORM_CALL`); `JSON_TABLE` without its alias (the servers refuse it after the parse:
  supersedes `m5-t16b`'s "alias required" refusal), `… ON ERROR … ON EMPTY` in either order, a
  whole-number `DEFAULT n ON EMPTY|ERROR`; `ALTER TABLE t` with no action; the `ALTER TABLE`
  subcommands `TRUNCATE|DROP|COALESCE|DISCARD … PARTITION …`, `DISCARD|IMPORT TABLESPACE`,
  `REMOVE PARTITIONING`, `EXCHANGE PARTITION p WITH TABLE t [WITH|WITHOUT VALIDATION]`,
  `ENABLE|DISABLE KEYS`, `FORCE`, `ORDER BY …`, `CONVERT TO CHARACTER SET cs [COLLATE c]`, `RENAME
  INDEX|KEY i TO j` (`ALTER_TABLE_CMD`, `pg_stmt.ungram`'s node with MySQL alternatives); `CREATE
  TABLE t` alone (privilege error first; "at least 1 column" comes later); loadable functions
  `CREATE [AGGREGATE] FUNCTION [IF NOT EXISTS] f RETURNS STRING|INTEGER|REAL|DECIMAL SONAME
  'lib'` (`CreateFunction`; no `DEFINER` before one); `KILL [CONNECTION|QUERY] (expr)` with the
  expression a node (a query in it a `SUBQUERY_EXPR`, superseding `m5-t16-fr1` (I1)'s refusal of
  this form; the opaque run still refuses `SELECT`/`VALUES`/`TABLE`/`WITH`); `SET CHARSET
  DEFAULT | CHARACTER SET DEFAULT`; `SHOW CREATE DATABASE|SCHEMA IF NOT EXISTS db`.
- **MySQL only:** `offset` and `returning` as names (also after `AS`); a `GROUPS` frame (refused
  after the parse); `TABLE …` and `VALUES …` statements with their trailing `INTO` (supersedes
  `m5-t15-fr1`'s "no `INTO`"); an `INTO` in the last operand of the statement's own set operation
  (`SELECT a FROM t UNION SELECT b INTO @x FROM u`; another operator after it stays an error);
  `NTH_VALUE(…) FROM FIRST|LAST`, `RESPECT|IGNORE NULLS` on `FIRST_VALUE`, `LAST_VALUE`,
  `NTH_VALUE`, `LAG`, `LEAD`; `CAST(ts AT TIME ZONE [INTERVAL] 'tz' AS DATETIME)` (8.0.22+);
  `CAST(x AS type ARRAY)` (8.0.17+; `CONVERT` takes none); a response after `EXISTS PATH`;
  `CREATE PROCEDURE|TRIGGER IF NOT EXISTS` (8.0.29+); `ALTER INDEX i VISIBLE|INVISIBLE`, `ALTER
  CHECK|CONSTRAINT c [NOT] ENFORCED` (8.0.16+/8.0.19+); `ALTER USER USER() IDENTIFIED BY …`
  (`USER_NAME { 'USER' '(' ')' }`); `ANALYZE TABLE t UPDATE HISTOGRAM ON … [WITH n BUCKETS |
  USING DATA 'json']` (`USING DATA` 8.0.31+) and `DROP HISTOGRAM ON …`, one table.
- **MariaDB only:** `window` as a name; `CURRENT_ROLE` without brackets (`LITERAL`); `CAST(… AS
  VARCHAR(n))`; `NATURAL INNER JOIN`; `FOR UPDATE … WAIT n`, `LOCK IN SHARE MODE WAIT n`; `LIMIT
  [n [, m]] ROWS EXAMINED k` on a query; the DDL lock wait `WAIT n | NOWAIT` after `ALTER TABLE
  t`, `CREATE INDEX … (cols)` and `DROP TABLE …`; `[NOT] IGNORED` indexes (10.6+); `RENAME TABLE
  IF EXISTS`; the table options `ENCRYPTED` and `ENCRYPTION_KEY_ID`; a role list of plain names in
  `CREATE ROLE` (a list with a host part stays `m5-t20-fr2`'s 1064); `BEGIN NOT ATOMIC` inside a
  stored program's body; `FETCH GROUP NEXT ROW` in a stored function.

Version gates follow R-M5-88: a known older server is `VersionGate` at the word, an unknown
version reads the form.

### Left out (the we-rejects that stay, with the reason)

- **Executable comments** (`/*!…*/`, `/*M!…*/` with code inside; 7 rows per MySQL line, 9 per
  MariaDB line, the SAFE-06 `M1` rows among them): the parser never reads a comment's body as
  code; the classifier denies them (`ExecutableComment`). Deliberate, fail closed.
- **Refusals raised in a grammar action** that the broken twin cannot see (`m5-t20`'s caveat):
  `CREATE PROCEDURE p() RETURN 1` (1313), `HANDLER` and `SET autocommit` in a trigger (1314,
  1445), `SET [@@[session.]]password = …` (1193). The servers refuse these statements; Strict
  keeps refusing them.
- **Refusals after the parse that we keep** (the server never runs the statement): `SELECT ALL
  DISTINCT` (1221), misplaced or doubled `INTO` (3953, 3954, 1327 for an undeclared local),
  `VALUES ROW()` (3942), `INTO` inside `INSERT … SELECT` and `CREATE TABLE … AS SELECT`,
  MariaDB's `WITH ROLLUP … ORDER BY` and `SQL_CACHE SQL_NO_CACHE` (1221, `m5-t20-fr3`).
- **Safety:** `EXPLAIN ANALYZE INSERT|UPDATE|DELETE` (MySQL; it runs the statement:
  `m5-t16-fr1` keeps `EXPLAIN ANALYZE` to queries so an `Explain` never hides a write); a query
  inside the opaque `PARTITION BY` clause (`HASH(a + (SELECT 1))`, `LESS THAN ((TABLE u))`).
- **P-M3b-8:** MariaDB system versioning (`FOR SYSTEM_TIME …`, `WITH SYSTEM VERSIONING`,
  `PERIOD FOR SYSTEM_TIME`, `DELETE HISTORY`) stays classifier-unsupported.
- **Not written (small, each a shared-node or lexer change for one row):** the bracketed table
  list `FROM (a, b)` (`ParenFromItem::from_item` would become a list for every consumer), `ADD
  COLUMN (a INT, b INT)` (the same for `AddColumn::column_def`), quoted user variables
  `@`quoted`` (the lexer reads `@` + a quoted name as an account's host), MySQL's `MEMBER` without
  `OF` (the shared precedence table), MariaDB's `PROCEDURE ANALYSE()`.

No new deliberate gap entry; the `gaps_t15.sql`/`gaps_t16.sql` sections are unchanged (their
entries this task closed stay tagged, so they count in neither rate; R-M5-73's count check in
`corpora_hold_every_input` is untouched).

### `CREATE SPATIAL REFERENCE SYSTEM` (the Task 35 carry)

It is read as one not-modelled statement: `NotModelled` at its head, `UNKNOWN_STMT`, nothing
inside read as `CREATE SPATIAL INDEX` (no more syntax errors in its body). No statement kind
models a spatial reference system (a server-wide catalog object), so Strict fails closed and the
classifier denies it; its gap row (`gaps_t16.sql`, 1295) stays a we-reject, now `[unsupported]`.

### C-M5-12: a labelled MariaDB block is one statement

The cut was not the splitter's: `sql-split` keeps `lbl: BEGIN NOT ATOMIC … END lbl`, `lbl: LOOP
… END LOOP lbl` and the other labelled blocks whole in the editor and the execution split, with
and without a client flavor (pinned: `mariadb_labelled_blocks_are_one_unit`). The parser cut
them: an unknown head (a label, `LOOP`, `IF`, …) was skipped to its first `;`, so the `END …`
tail became a second statement. Now (`compound::top_level_block`, from `dispatch_in`'s
no-row branch, MariaDB outside `sql_mode=ORACLE`, top level only): `lbl: BEGIN NOT ATOMIC … END
[lbl]` is a `Compound`; `[lbl:] LOOP|WHILE|REPEAT …`, `IF …`, `CASE …` and a labelled `BEGIN`
without `NOT ATOMIC` are one `UNKNOWN_STMT` holding the block's statement node, `NotModelled` at
the head (no statement kind models a top-level loop; fail closed, as before). MySQL is unchanged
(no top-level compound statements; its split cuts them too).

### Shared-rule changes (named exceptions, `## m5-t16c`)

`core.ungram`: `LockingClause` (`WAIT number`), `AlterTableStmt` (no action; `WAIT n | NOWAIT`),
`CreateFunctionStmt` (the loadable-function alternative), `CharacterSetClause` (`DEFAULT`),
`LimitClause` (`ROWS EXAMINED`, the leading limit optional), `IndexOption` (`[NOT] IGNORED`),
`CreateIndexStmt` and `DropStmt` (`WAIT n | NOWAIT`), `CallExpr` (`FROM FIRST|LAST`,
`RESPECT|IGNORE NULLS`), `CastExpr` (`AT TIME ZONE`, `ARRAY`), `SpecialFormCall` (`WEIGHT_STRING`,
`SUBSTR`, `MID`), `SpecialFormArg` (`AS TypeRef`), `Literal` (`UTC_*`); `pg_stmt.ungram`:
`AlterTableCmd` (the MySQL alternatives), `RenameStmt` (`IfExists?`); `sqlite_stmt.ungram`:
`AnalyzeStmt` (the histogram forms); `mysql_stmt.ungram`: `UserName` (`USER()`), `AdminStmt`
(`'KILL' 'ident'? Expr`), `FetchCursorStmt` (`FETCH GROUP NEXT ROW`). No new node kind, so no
`VisitExhaustive`, walker or diagnostics arm is needed; `AlterTableCmd::name_ref()`/`name()`
became `name_refs()`/`names()` (no caller). PostgreSQL and SQLite still refuse every new form
(their rules never produce the tokens; `ALTER TABLE t` with no action still fails there by the
dialect's own placeholder).

Probe and assertion changes (named exceptions, each with this evidence): `probes.txt`,
`stmt_probes.txt`, `t16b_probes.txt` (a `# ## m5-t16c` note; rows flipped `err|gap → ok` or split
per product; a split row's first line keeps the corpus entry's gap tag);
`tests/mysql_query.rs` (`update_order_limit_and_table_into_follow_the_parsed_shape`, the
multi-table rows of `mysql_dml_parses`, the GROUPS/VARCHAR/SQL_CACHE/WAIT/FULL JOIN/JSON_TABLE
rows of `mysql_expressions_parse` and `mysql_queries_parse`), `tests/m5_t15_review_hostile.rs`
(`multi_table_update_with_limit_is_rejected_after_partition_or_index_hint` now asserts `Update`),
`tests/mysql_t16b.rs` (`json_table_alias_is_required`, the fuzz's response/alias/`EXISTS PATH`
models).

### The gate tests (R-M5-81 closed)

`mysql_parse_agrees_with_the_server` and `mariadb_parse_agrees_with_the_server` are
`#[ignore = "docker"]` like every Docker test of the file (`xtask docker test` runs the ignored
tests, so they run in every `docker-full` run again); the `HACIVAT_M5_GATE` switch is removed.

### Carries

- **Controller:** the confirming `docker-full` run (the listings are predicted from run
  46968950308's answers; an exact-set move names its row).
- **Task 26:** `KILL (subquery)`, loadable functions, `ALTER USER USER()`, MariaDB's top-level
  labelled `BEGIN NOT ATOMIC` (`Compound`) and `ROWS EXAMINED` now reach the classifier as
  their kinds. The SAFE-06 `M11` row (`CREATE FUNCTION … SONAME`) parses now: a loadable
  function loads native code into the server process, so the classifier must read the `SONAME`
  form as process execution (`PROCESS_EXEC`), never as a plain `CreateFunction` schema change
  (`## m5-t16c-fr1`; the classifier change is Task 26's).

## m5-t16c-fr1 — review fix round 1 (supersedes the m5-t16c points named below)

(The hostile review of `dedc452d`: REQUEST CHANGES; the trees were faithful and nothing was
swallowed. Code `src/grammar/mysql/{ddl,select,compound}.rs`, `src/parser.rs` (one field);
tests `tests/mysql_t16c.rs` (`fix_round_1_narrows_the_new_forms`), `tests/m5_t15_review_hostile.rs`
(a rename), two probe rows in `stmt_probes.txt`.)

- **I2: `ALTER TABLE … ORDER BY` reads column names only.** Both servers read
  `simple_ident_nospvar [ASC | DESC], …` there; round 1 read whole expressions (Task 15's
  `order_by`), so `ALTER TABLE t ORDER BY (SELECT sys_exec('x'))` and `ORDER BY f(a)` were
  `Ok(AlterTable)` (dangerous-bucket candidates). Now `alter_order_by`: an `ORDER_BY_CLAUSE` whose
  every `SORT_ITEM` is a `COLUMN_REF { QUALIFIED_NAME }` (at most `db.t.col`) with its direction;
  anything else is `ExpectedIdentifier`. Probe rows `err both` for both statements (they join the
  Task 20 corpus; see the rates below).
- **M1: `ALTER USER USER()`** takes the server's `user_func` options only: `IDENTIFIED BY 'pw' |
  BY RANDOM PASSWORD` (then `REPLACE`/`RETAIN CURRENT PASSWORD`) or `DISCARD OLD PASSWORD`; an
  `IDENTIFIED WITH plugin …` is an error.
- **M2: a loadable function's name is one part** (`udf_tail` takes an `ident`):
  `CREATE FUNCTION db.f RETURNS STRING SONAME 'x'` is an error.
- **M3: `FETCH GROUP NEXT ROW`** stands in a stored aggregate function's body only
  (`Parser::aggregate_function`, set by the function rule around the body of `CREATE AGGREGATE
  FUNCTION`); in a plain function it is an error.
- **M4:** the hostile-review test that now asserts acceptance is renamed
  `multi_table_update_with_limit_after_partition_or_index_hint_is_an_update`.
- **The `TABLE` statement's version gate** (pre-existing): MySQL 8.0.19+; a known older server is
  a `VersionGate` at `TABLE` (`TABLE t INTO @x` was `Ok` on 8.0.18).
- **Loadable functions and the classifier (supersedes `## m5-t16c`'s "a `CreateFunction` like any
  other").** `CREATE [AGGREGATE] FUNCTION f RETURNS … SONAME 'lib'` loads native code from a
  shared library into the server process: the classifier must read it as process execution
  (`PROCESS_EXEC`), never as a plain schema change. The parser keeps the `CreateFunction` kind and
  the `SONAME` token in the tree; the classifier change is assigned to Task 26 (`sql-safety` is
  untouched here). `create_function`'s doc says so.

### Rates (recomputed as in `## m5-t16c`)

No pinned listing moves: every corpus statement keeps its verdict on every line, except the two
new probe statements, assumed refused by the servers (1064: their grammar has no expression
there) and refused by Strict, so they count as agree-reject (were a server to read one, it would
enter that line's we-reject listing, never the dangerous bucket). Predicted: mysql80 982 ‰
(1806/1838), mysql84 982 ‰ (1807/1839), mariadb106 984 ‰ (1798/1827), mariadb1011 984 ‰
(1798/1827), mariadb114 984 ‰ (1800/1829); dangerous 0 and unexplained 0 on every line.

## m5-t16c-fr2 — re-review minor m1 (supersedes the m5-t16c-fr1 I2 point named below)

`alter_order_by` (`## m5-t16c-fr1` I2) also reads the shared stop sets' words the server does
not reserve as column names, the same exceptions as select and table aliases
(`expr::unreserved_name_word`, an unreserved `FULL`): `ALTER TABLE t ORDER BY offset` and `ORDER BY
returning` on MySQL, `ORDER BY window` on MariaDB, `ORDER BY full` on both (they were
`MissingChild(SORT_ITEM)`). Pinned by four `ok` rows in `stmt_probes.txt`; they join the Task 20
corpus. Like `ALTER TABLE t ORDER BY a` (the servers answered `OK` to it as `hv_ro`) they are
expected to agree-accept with no listing row; the confirming run names any that moves.

## m5-t40-fr1 — review fix round 1 (supersedes the m5-t40 points named below)

(Strict review of `3dadaec8`: REQUEST CHANGES, four Important findings, two rulings, minors.
`m5` at `6c503c82` was merged first; both sides of the ADR appends are kept. The reviewer's
probes are now tests: probe 1 and 1b → `a_caret_in_a_keyword_next_to_collapsed_blanks_stays_in_the_word`
(app) and `a_coalesced_keyword_and_blank_edit_keeps_the_caret_in_the_word` (editor unit);
probe 2 → `keyword_case_scales_linearly`; probe 3 → `hidden_nesting_is_refused_on_a_small_stack`;
probe 4 → `sql_mode_facts_never_outlive_their_probe`.)

- **I1 (security): the `sql_mode` facts never outlive their probe.** Supersedes `## m5-t40`'s
  "The app passes the raw value its context probe read".
  - `exec_ui::context::probe` sets the facts to unknown when a probe starts (and when it cannot
    run: no profile, no session), and calls `lint_wiring::on_probe` again **after**
    `set(console, ctx)` (m2) with the row of a `Value` answer, or `None` after `NoValue`. A
    `Gone` answer leaves them unknown (they were reset at the start).
  - `on_probe(console, sql_mode, read_only)` takes the dialect and the knownness from the
    console's `SqlContext` as set: `Known(ctx)` with a row → `SessionFacts::from_sql_mode`;
    anything else → unknown. So between a `SET sql_mode` and its re-probe's answer, and after
    an answer with no value, `only_full_group_by`, `sql_mode_known` and `strict_mode` are
    unknown, never the previous probe's.
  - Test `sql_mode_facts_never_outlive_their_probe` (app, MySQL fake): the first probe's facts
    land (it fails when the `on_probe` calls are removed: I4c); after `SET sql_mode = ''` the
    re-probe (answering no value 1.5 s late) makes them unknown at once and they stay unknown.
- **I2: carets keep their anchor by non-blank characters.** Supersedes `## m5-t40` (ADR 0007)
  "Carets kept by anchors". The real formatter coalesces a re-cased keyword with the blank run
  next to it into one edit of another length (`select   a` → `SELECT a`), so the column rule
  sent a caret in `sel|ect` to the end of the edit. Inside a replaced range the caret now goes
  after the same number of non-blank characters in the new text (ADR 0007 `## m5-t40-fr1`).
- **I3: keyword case is linear and cancellable.** `keyword_case_job` makes one
  `normalize_keywords` call per run of neighbouring statements, over the run's cover range
  (each call splits the whole text, so one per statement was O(statements × size)); the
  statements that changed are counted from the edits. `keyword_case_job` and `format_job` call
  a salsa query (`statement_count`) between runs, so a request that was cancelled (a newer one,
  or its timeout, which cancels the ticket and with it the snapshot) ends there and frees its
  pool thread. Test `keyword_case_scales_linearly`: 500 → 2,000 statements may cost at most
  10× (SQLite reformat and PostgreSQL keyword case).
- **I4: tests that would catch the failures.**
  - (a) `a_diagnostic_with_several_candidate_fixes_gets_no_id` (a fake reader's Safe-rule
    diagnostic with two fixes).
  - (b) **C-M5-9 wording (supersedes `## m5-t40`):** the version check is the first line of
    defence (a fix id belongs to one version; any edit makes it `Stale`); `fix_job`'s re-read
    of the diagnostic's text in the asked version is the **second**, for a remembered text that
    does not match at the same version. `the_fix_job_rechecks_the_diagnostic_text` reaches it
    through the test hook `set_fix_expected_text` (`test-support` only).
  - (c) `with_session`'s mapping (unit test) and the probe → facts wiring (I1's app test).
  - (d) **The data half of Apply fix:** `SqlLanguageService::editor_diagnostics(doc, version,
    range, message)` maps the analysis' diagnostics to `EditorDiagnostic`s (severity, source:
    `Parse`/`PgOracle` → `Parse`, `Resolve` → `Semantic`, `Lint`, `Execution`; the code; the
    caller's rendered message) and fills **`fixes` from `fix_ids`**.
    `editor_diagnostics_carry_exactly_the_one_click_fixes`: the Safe diagnostic carries one id
    that applies as verified edits, the Unsafe one none. **Blocking carry (T39):** the trait's
    `LanguageService::diagnostics` (T39's, with its Fluent messages) returns
    `editor_diagnostics(…)`; then the hover card (Task 8's Apply fix, one `input.apply_fix`
    undo group) and the problems panel show the button. No `LanguageService::diagnostics` exists
    on this branch, so the end-to-end hover test is T39's.
- **R-M5-97 (controller ruling):** the toolbar's Format button and Explain ▾ menu (R-M5-67)
  move to **Task 44**: they change every console shot. Supersedes `## m5-t40`'s carry of them.
- **`format.on_save` (controller ruling):** the Settings row offers no choice until on-save
  formatting exists: it says "Coming later. Hacivat does not format files when they are saved
  yet." (`hv-settings-fmt-on-save-later`, EN and TR). The key keeps its value (off by default,
  D-060).
- **Minors.**
  - m1: a read-only session's profile is `Profile::ReadOnly` (Run's gate refuses EXPLAIN on a
    read-only session too), supersedes `ReadOnlyPlusExplain` in `## m5-t40`.
  - m3: the project file's nesting bound is `hacivat_scripts::manifest::nesting_depth` (public
    now, named exception), which reads multi-line strings; the hand-rolled scanner is gone.
  - m4: a skipped range no selected statement holds is `index 0`; the toast says "A statement
    was left as it was" / "N statements skipped", never "statement 1".
  - m5: "Already formatted" only when a statement was formatted; with none in the scope the
    status says "No statement to format here" (`hv-format-nothing`).
  - m6: the verification note says the other statements were formatted only when some were
    (`hv-format-verify-note-none` otherwise).
  - m7: the toast's lines are Fluent at render time (re-localised), and a toast with no second
    line puts its one line in the body (no empty body).
  - m9: the stale "Empty until Task 40" / "still decline" docs are corrected.
  - m10: keyword case has its own `ReqKind::KeywordCase`, so a reformat and a keyword-case
    request never drop each other's replies.

## m5-t40-fr2 — follow-ups after the round 1 approval

- **A probe answer counts only for its own probe of its own binding.** `exec_ui::context::probe`
  takes the console's request generation (`e.request`, bumped by `rebind`) when it sends; its
  answer sets the context and the lint facts only while that generation and `e.probe == Some(seq)`
  still hold. A late answer of an older probe or session is dropped (it still clears its own
  `e.probe`). Test `a_late_probe_answer_sets_nothing`.
- **`rebind` resets the lint facts** (named line `lint_wiring::on_probe(console, None, None)`):
  the old session's `sql_mode` and profile go at once. Test `rebind_resets_the_facts`.
- **Carets right before a word** (supersedes `## m5-t40-fr1` I2 for that case): inside a
  replaced range, a caret whose old character is not blank goes to the start of the (n+1)-th
  non-blank character of the new text (n: the non-blank characters before it); a caret in
  blanks still goes after the n-th. `probe_caret_right_before_a_keyword_in_a_coalesced_edit`
  (the re-review's probe: `select\ta\tfrom\tt`, caret 9 stays 9).
- **"No statement to format here" follows the scope.** `FormatOutcome::selected` (named item,
  ADR 0007's seam) counts the statements the scope selected; the editor says
  `hv-format-nothing` only when it is 0, so keyword case on text already in upper case says
  "Already formatted". Test `the_scope_says_already_formatted_or_nothing_here`.
- **Whole-document jobs are cut into runs** of at most `MAX_RUN` = 2,000 statements (the host's
  chunk size), so a document has a cancellation point every 2,000 statements. A gap between two
  runs is left as written (`format_range` normalises gaps inside its range only).
- **`keyword_case_scales_linearly` counts, not times:** the service counts `normalize_keywords`
  calls (test hook `normalize_calls`); 500 and 2,000 statements take one call, 4,500 take three,
  for a SQLite reformat and PostgreSQL keyword case alike.

## m5-t16d — the plain reads the classifier switch denied (R-M5-94)

(Task 16d, controller-ruled (R-M5-94: Task 26's switch must not deny a plain read the interim
path allowed), on Task 16c's tip `eaa48988`. Worklist: the read rows of Task 26's pinned
`switch_false_denials.tsv` (branch `m5-t26`) that a trial merge with Task 16c leaves: 16 MySQL,
14 MariaDB, 16 SQLite. Code `src/grammar/sqlite/{mod,select,expr}.rs`,
`src/grammar/core/atom.rs`, `src/expr.rs` (`COLLATE`), `src/grammar/mysql/{expr,select,utility}.rs`;
grammar `core.ungram` (regenerated with `cargo xtask gen-syntax`; `xtask/src/gen_syntax.rs`
learns the `'{'`/`'}'` token literals); tests `sql-parser/tests/t16d.rs` (new),
`sql-resolve/tests/touched.rs` (`sqlite_t16d_reads`); the probe rows, test assertions and pinned
listings named below.)

### What the grammar reads now (each from the server's answer)

- **SQLite (3.54.1, the bundled server; its differential runs in every `cargo test`):**
  - a string alias (`as ::= AS nm | ids`, both taking a `STRING`): `SELECT a AS 'x'`, `SELECT a
    'x'`, `SELECT 1 'alias'`, `FROM t 'x'`, `FROM t AS 'x'`, a `RETURNING` target's: the
    `ALIAS`'s own `STRING` token (`Alias = 'AS'? (Name | 'string')`, MySQL's shape), a name and
    never an expression;
  - the tokenizer-context words as bare aliases (`tokenize.c`'s `analyze*Keyword`): `OVER` and
    `FILTER` unless `(` follows, `WINDOW` unless `name AS` follows, `END` (it falls back to a
    name): `SELECT a end`, `FROM t over`, `FROM t filter`, `FROM t window`;
  - 3.44's aggregate `ORDER BY` (`idj LP distinct exprlist ORDER BY sortlist RP`) after at least
    one argument expression: an `ORDER_BY_CLAUSE` inside the call's `ARG_LIST` (the node PG and
    MySQL already use), its sort expressions walked like any other (a subquery there is a
    `SUBQUERY_EXPR`); `string_agg`, `count(DISTINCT a ORDER BY a)` and a `FILTER` after it read;
    an `OVER` after it is `UnsupportedFeature` (the server refuses it after its parse: fail
    closed); 3.43 and older: `VersionGate` at `ORDER`;
  - a string collation (`expr COLLATE ids`): `COLLATE 'nocase'`, the `COLLATE_EXPR`'s own token;
  - `x [NOT] IN [schema.]table` and `x IN [schema.]f(args)` (`expr in_op nm dbnm
    paren_exprlist`): the operand a `TABLE_REF { QUALIFIED_NAME }` (a relation read: Task 22's
    `touched_objects` lists it among the reads, pinned) or a `FUNCTION_REF { CALL_EXPR }` (the
    call walked as any call); a string names a table there on the server, not read (fail
    closed);
  - a comma as a join operator (`joinop ::= COMMA | JOIN`): `FROM t, u ON …` and `FROM t, u
    USING (a)` are `JOIN_EXPR { lhs JOIN_TYPE { ',' } rhs constraint }` (a bounded look ahead
    over the next table decides; a plain comma list stays one);
  - R-M5-88 for SQLite: an unknown version reads `RETURNING` (3.35) and `UPDATE … FROM` (3.33)
    (Task 17 marked them `classifier_unsupported`, so Strict refused every `RETURNING` and
    `UPDATE … FROM` of a connection whose version it did not know, and the switch lost their DML
    confirmation); a known older version stays a `VersionGate`. The trees were already the
    classifier's: the `RETURNING` list a `TARGET_LIST` of walked expressions, `UPDATE … FROM`'s
    sources a `FROM_CLAUSE` beside the written target (the statement's first `TABLE_REF`),
    pinned in `t16d.rs` and `touched.rs`.
- **Both MySQL products:** a string collation in an expression (`collation_name:
  ident_or_text`: a plain `'…'`/`"…"` string, the `COLLATE_EXPR`'s token; a column's or `SET
  NAMES`'s `COLLATE 'x'` is a `COLLATE_CONSTRAINT` that holds a name and stays unread); the
  right-nested joins (below); the ODBC escapes `{d '…'}`, `{t '…'}`, `{ts '…'}` as one `LITERAL {
  '{' IDENT 'string' '}' }` (the servers take any word and expression there; only these three
  words with one plain string are read, so the escape holds no expression); plain strings
  continuing an introduced one (`_latin1'a' 'b'`: `LITERAL { INTRODUCER 'string'* }`, supersedes
  `## m5-t35-fr1`'s `NotModelled` for it); `SHOW PROFILE [type [, type] …] [FOR QUERY n] [LIMIT
  …]` (`ShowKind::Profile`; `SHOW PROFILES` was read).
- **MySQL only:** the spatial cast types (`CAST(a AS POINT|LINESTRING|POLYGON|MULTIPOINT|
  MULTILINESTRING|MULTIPOLYGON|GEOMETRYCOLLECTION)`, 8.0.24+; a known older server is a
  `VersionGate`, MariaDB `UnsupportedFeature`); `VALUES ROW()` (an empty row in a query: 3942
  after the parse; MariaDB has no `ROW` there); `JSON_TABLE`'s table path as a `text_literal`
  (`'$' '[*]'`: `LITERAL { 'string' 'string'+ }`; a column's path stays one string) and an
  `ENUM`/`SET` column type.
- **MariaDB only:** `WITH ROLLUP` with an `ORDER BY` of the same query (its grammar reads it, the
  1221 comes after its parse: supersedes `## m5-t20-fr3`'s refusal); `SHOW TABLE_STATISTICS` and
  `SHOW INDEX_STATISTICS` with an optional `LIKE`/`WHERE` (`ShowKind::TableStatistics |
  IndexStatistics`; `SHOW USER_STATISTICS`/`CLIENT_STATISTICS` stay unread: the interim path
  denied them too, they show other accounts' activity).

**The right-nested joins.** Both products' grammars shift a join operator that follows a join's
right table (`%left CONDITIONLESS_JOIN` below the join words), so `t JOIN u JOIN v ON c1 ON c2`
is `t JOIN (u JOIN v ON c1) ON c2`; a join left without a condition is re-associated to the left
(`add_cross_join`). The tree follows: an outer join's right operand nests whenever a join follows
its table (it needs its condition after it); an inner join's nests only when a bounded run (512
tokens) of the servers' shift/reduce choice over the rest of the chain hands that join a
condition (`condition_comes_back`); otherwise the chain stays left-deep as before (`t JOIN u JOIN
v ON c` keeps its tree). The nested chain is one nesting level deeper (`Parser::nest`). Not nested
(fail closed): a `NATURAL` join's or `STRAIGHT_JOIN`'s right operand, and `USING` after a nested
outer join's right operand (MariaDB's grammar takes a table factor in those places). A natural
join no longer takes the `ON` after its table (it is the enclosing join's, or an error as
before).

**Tightenings (forms the servers refuse; no corpus verdict moved):** MySQL's select alias string
is a plain `'…'`/`"…"` one (`SELECT a N'x'` was an alias); a `_charset` word is never a
collation's name (`COLLATE _utf8mb4` was one: the servers lex it as the introducer token).

### Shared-rule changes (named exceptions, `## m5-t16d`)

`core.ungram`: `Literal` (`Introducer 'string'*`, `'{' 'ident' 'string' '}'`), `CollateExpr`
(`'string'` beside `QualifiedName`), `InExpr` (`TableRef | FunctionRef`), `JoinType` (`','`),
`ShowStmt` (the `SHOW PROFILE` alternative: words, commas, a number, a limit). No new node kind,
so no `VisitExhaustive`, walker or diagnostics arm is needed; the generated accessors gain
`JoinType::comma_token`, `Literal::{l_brace_token, ident_token, r_brace_token}`,
`InExpr::{table_ref, function_ref}`, `CollateExpr::string_token`, `ShowStmt::{comma_token,
number_token}`. `xtask/src/gen_syntax.rs`: the `'{'`/`'}'` token literals (`L_BRACE`/`R_BRACE`).
`sql-safety` is untouched.

Probe and assertion changes (named exceptions, each with this evidence): `probes.txt` (`VALUES
ROW()` split `ok mysql`/`err mariadb`; `COLLATE 'utf8mb4_bin'`, the nested join, `{d …}`,
`_latin1'a' 'b'`, `CAST(a AS POINT)`, MariaDB's `WITH ROLLUP … ORDER BY` → `ok`),
`stmt_probes.txt` (`SHOW PROFILE CPU FOR QUERY 1` → `ok`), `t16b_probes.txt` (the two
`JSON_TABLE` rows → `ok my`), SQLite's `probes.txt` (five `gap` rows → `ok Select`);
`tests/core_grammar.rs` (`SQLITE_DML_READS`), `tests/sqlite.rs` (`returning_gated_by_version`,
`update_from_gated_by_3_33`: an unknown version reads; `what_sqlite_does_not_have_is_an_error`
loses the three forms read now), `tests/mysql_query.rs` (`t17_carries_are_errors`,
`t4b_carries_are_read`, `mysql_queries_parse`), `tests/mysql_utility.rs`
(`show_forms_have_kinds`), `tests/mysql_t16b.rs` (the fuzz model's MySQL-only `ENUM` column and
table path), `hacivat-exec/tests/m5_t17_review_hostile.rs` (the gate checks: an unknown version
reads, a known older one stays refused), `hacivat-exec/tests/docker_m5_parse_oracle.rs`
(`corpora_hold_every_input`: the gap-probe minimums 40 → 35 for the MySQL family and 10 → 6 for
SQLite, the closed gaps being `ok` now).

### The rates (recomputed as in `## m5-t16c`)

MySQL/MariaDB: no server ran (no Docker); a throw-away harness (not committed) rebuilt every
corpus statement's server verdict from the pinned listings plus the Strict verdicts at
`eaa48988` (it reproduced every pinned listing and Task 16c's rates), ran `Report::build` over
this branch's Strict verdicts at each line's version, and rewrote the listings
(`HACIVAT_DIFFERENTIAL_WRITE=1`). Every verdict that moved is a we-reject → agree-accept move (a
statement the server read that Strict now accepts); nothing moved the other way; the post-parse
answers entered `<line>-accepted-on-error.tsv` (1146 missing table, 1054 missing column, 3942
empty row, 1221 rollup with order). The corpus is unchanged (the split `VALUES ROW()` and
`ANALYZE SELECT 1` rows keep their first source).

| line | before (`eaa48988`) | after (predicted) | dangerous | unexplained |
|---|---|---|---|---|
| mysql80 (8.0.46) | 982 ‰ (1810/1842) | **983 ‰** (1826/1857) | 0 | 0 |
| mysql84 (8.4.13) | 982 ‰ (1811/1843) | **983 ‰** (1827/1858) | 0 | 0 |
| mariadb106 (10.6.28) | 984 ‰ (1802/1831) | **984 ‰** (1818/1846) | 0 | 0 |
| mariadb1011 (10.11.19) | 984 ‰ (1802/1831) | **984 ‰** (1818/1846) | 0 | 0 |
| mariadb114 (11.4.13) | 984 ‰ (1804/1833) | **984 ‰** (1820/1848) | 0 | 0 |

The we-reject listings lose 18 rows per MySQL line, 21 on MariaDB 10.6 and 25 on 10.11 and 11.4
(the `ANALYZE SELECT …` and `SHOW` rows of the two subsections below among them; 1227 answers
entered the MySQL accepted-on-error listings). SQLite (the live
differential, `sqlite_dangerous_bucket_is_empty_and_pinned`): 17 rows left
`sqlite-we-reject.tsv`, two entered `sqlite-accepted-on-name-error.tsv` (`1 IN t`, `a NOT IN
main.u`: "sub-select returns 2 columns", a check after the parse), dangerous 0; the rate is
998 ‰ over 745 (997 ‰ over 740 in `## m5-t20`).


### MariaDB's `ANALYZE statement` (the controller's addition: a Task 26 merge blocker)

Task 26's `docker-full` run (CI 47029445392) failed `docker_m3b_matrix::
explain_analyze_dml_is_rolled_back`: `ANALYZE DELETE FROM t WHERE a > 0` on MariaDB 10.6 under the
production profile answered `deny`, not `confirm` (the test's fix-round-1 ruling: MariaDB's
`ANALYZE <dml>` runs its statement and is gated exactly like the bare DML). Our grammar kept the
form `NotModelled` (`## m5-t35-fr1`), so after the switch it was an own-parser gap.

Now MariaDB's `ANALYZE [FORMAT=JSON] SELECT|WITH|INSERT|REPLACE|UPDATE|DELETE …` (the Knowledge
Base's "ANALYZE Statement": it runs the statement and reports its plan with real counts) is read
as **the inner statement's own node and kind**: `DELETE_STMT { EXPLAIN_OPTIONS { EXPLAIN_FLAG {
'ANALYZE' } EXPLAIN_FLAG { 'FORMAT' '=' NAME }? } 'DELETE' … }` (`SELECT_STMT`, `INSERT_STMT`,
`UPDATE_STMT` alike; `analyze_statement_run`, the inner statement parsed by its own row). Why not
an `EXPLAIN_STMT` with an `ANALYZE` flag (`EXPLAIN ANALYZE`'s shape): Task 26's second opinion
reads `ANALYZE <dml>` as the inner statement's kind (`own.rs` `second_reading`), so an `Explain`
kind from our side would be a `ParserDisagreement` (a denial), and the ruling wants the bare
DML's gate; the inner kind with its own effects is that gate. The analyze flag stays in the tree
(the leading `EXPLAIN_OPTIONS { EXPLAIN_FLAG { ANALYZE } }`) for a classifier that wants to mark it;
Task 26's walk visits `EXPLAIN_OPTIONS` as structure and reads only an `EXPLAIN_STMT`'s flag, so
the report is the bare statement's. Only `FORMAT=JSON` is read (fail closed); MySQL's `ANALYZE`
stays `ANALYZE TABLE` (the statement form is `UnsupportedFeature` there); `ANALYZE TABLE` is
unchanged on both. `core.ungram` (named exception): `SelectStmt`, `InsertStmt`, `UpdateStmt`,
`DeleteStmt` start with an optional `ExplainOptions` (accessor `explain_options()`); the MySQL
`ANALYZE` row lists the five statement kinds beside `Analyze`. Pinned by `t16d.rs`
(`mariadb_analyze_statement`: kinds, the tree, `ANALYZE TABLE`, the near misses) and the
dispatch table's example list (`grammar/mod.rs`); `sql-ide/tests/diagnostics.rs`
(`vendor_statements_we_do_not_read_are_notes_never_errors`, named exception: `ANALYZE SELECT 1`
is read now, MariaDB 11.4's `ANALYZE TABLE t PERSISTENT FOR ALL` stands in). Corpus: `stmt_probes.txt`'s `gap mariadb
ANALYZE SELECT 1` is `ok mariadb` (with `err mysql` beside it); it and `gaps_t16.sql`'s `ANALYZE
SELECT * FROM t` and `ANALYZE FORMAT=JSON SELECT * FROM t` (1146 after the parse) left the three
MariaDB we-reject listings (counted in the rates above).

### The `SHOW` reads Task 26's fix round 5 moved to its read side

Task 26's fix round 5 (`eeb47b4a`: rows split by side, `read` = the interim path allowed the
statement read-only) put 17 more pinned rows on the read side. The plain reads among them are
read now, each from the server's answer (Task 20's listings): MariaDB's `SHOW ALL SLAVES STATUS`
(`ShowKind::ReplicaStatus`), `SHOW CLIENT_STATISTICS` and `SHOW USER_STATISTICS` (like
`TABLE_STATISTICS`: with an optional filter), `SHOW EXPLAIN [FORMAT=JSON] FOR n` and `SHOW ANALYZE
[FORMAT=JSON] FOR n` (`ShowKind::Explain|Analyze`; another connection's plan; `FORMAT` and `SHOW
ANALYZE` are 10.9's, 1064 on 10.6: version gates; the connection a whole number, the server's
expression not read), and `FOR CHANNEL ch` after `SHOW REPLICA|SLAVE STATUS` and `SHOW RELAYLOG
EVENTS …` (MySQL, 1227 after the parse; MariaDB 10.7+, 1064 on 10.6: a version gate). `core.ungram`
(named exception): two more `ShowStmt` alternatives (`'SHOW' 'ident' ('ident' 'op' 'ident')?
'ident' 'number'`; `… 'ident' 'ident' ('ident' | 'string')` after the limit). Pinned by `t16d.rs`
(`replication_and_session_show_forms`); `stmt_probes.txt`'s `gap mariadb SHOW EXPLAIN FOR 1` is `ok
mariadb` (`err mysql` beside it); `sql-ide/tests/diagnostics.rs` (named exception: `SHOW SLAVE 'c'
STATUS` stands in for `SHOW EXPLAIN FOR 1` as an unread vendor statement); `corpora_hold_every_input`'s
MySQL-family gap minimum stays 35 (36 stay). Not read, left for the PO list (not plain reads,
whatever the interim path did): MariaDB's `EXECUTE IMMEDIATE '…'` and `EXECUTE IMMEDIATE
CONCAT(…)` (dynamic SQL: it runs whatever its string holds, a write included; the interim path's
read-only allowance looks wrong) and `CREATE SERVER s FOREIGN DATA WRAPPER …` on both products (a
server definition, DDL).

### The trial merge with Task 26 (R-M5-94)

`git merge --no-commit m5-t26` (tip `eeb47b4a`) over this branch, `cargo xtask gen-syntax`, then
`cargo test -p sql-safety --test switch_props` (aborted after, never committed):
`HV-FACT t26 switch_false_denials read: mysql=1 mariadb=3 sqlite=0; write: mysql=38 mariadb=23
sqlite=11`. The four read rows left are the PO-list ones above (`CREATE SERVER` on each product,
MariaDB's two `EXECUTE IMMEDIATE`); every plain read is gone (the Task 16c trial left 46 on
`a1259fbc`'s split, 63 on `eeb47b4a`'s). `switch_false_denials_are_pinned` names 115 pinned rows as
fixed (96 read, 19 write: Task 16c's writes and these reads), no new row; Task 26 removes them
at its merge. Its ignored merge gates: `t16c_forms_are_read_by_our_grammar` passes;
`no_read_false_denials_remain` fails on exactly the four PO-list rows;
`convert_forms_are_read_by_our_grammar` (MariaDB's `ALTER TABLE … CONVERT`, DDL, "Task 16d or
later") still fails (carry below). `cargo test -p hacivat-exec --test docker_m3b_matrix --no-run`
compiles on the merge (Docker itself is the controller's CI). The MariaDB `ANALYZE <dml>` fix,
checked on the merge with `classify` (a throw-away test, not committed): `ANALYZE DELETE FROM t
WHERE a > 0`, `ANALYZE UPDATE …` and `ANALYZE INSERT …` report the bare statement's kind, class,
effects, reasons and gate class, on an unknown version and on 10.6.28.

### Carries

- **Task 26:** remove the 115 fixed rows of `switch_false_denials.tsv` at the merge (re-run
  `gen-syntax`); the four PO-list read rows (`CREATE SERVER`, `EXECUTE IMMEDIATE`) keep
  `no_read_false_denials_remain` failing until the PO rules on them; the SQLite `RETURNING` and
  `UPDATE … FROM` hand probes (`INSERT INTO t DEFAULT VALUES RETURNING *`, `DELETE FROM t WHERE a
  = 1 RETURNING *`, `UPDATE t SET a = 1 FROM u`) now reach the classifier as their DML kinds at
  an unknown version; a SQLite `IN t`'s `TABLE_REF` and a `FUNCTION_REF` operand, an aggregate's
  `ORDER_BY_CLAUSE` in an `ARG_LIST`, `JOIN_TYPE { ',' }`, a `COLLATE_EXPR` string and the
  `{d '…'}` `LITERAL` are new shapes of existing nodes (the own walk visits them as before).
- **A later grammar task:** MariaDB's `ALTER TABLE … CONVERT` subcommands (Task 26's
  `convert_forms_are_read_by_our_grammar`); a column's and `SET NAMES`'s `COLLATE 'x'`; the rest
  of `## m5-t16c`'s "Left out" list stands.
- **Controller:** the confirming `docker-full` run (the MySQL/MariaDB listings are predicted from
  run 46968950308's answers).

## m5-t16d-fr1 — review minors (supersedes the m5-t16d points named below)

(The approved review of `6ec90e9d`: three minors. Code `src/grammar/mysql/{utility,select}.rs`,
`src/parser.rs` (two fields, one test hook); tests `tests/t16d.rs`
(`statistics_show_filters_hold_no_query`, `join_chain_lookahead_is_linear`).)

- **F1 (fail closed):** MariaDB's userstat `SHOW` forms (`TABLE_STATISTICS`, `INDEX_STATISTICS`,
  `CLIENT_STATISTICS`, `USER_STATISTICS`) take `LIKE 'x'` or a `WHERE` that holds no query: a
  `SELECT`, `WITH`, `VALUES` or `TABLE` word after their `WHERE` is `UnsupportedFeature` (the
  second opinion reads none of these forms, so a query there would be read by our walk alone).
  `SHOW INDEX_STATISTICS WHERE a IN (SELECT b FROM mysql.user)` is refused by Strict.
- **F2 (linear join lookahead; supersedes `## m5-t16d`'s `condition_comes_back`, which ran up to
  512 tokens for every join):** `simulate_join_chain` runs the servers' shift/reduce choice once
  per join chain, at its first join operator, and records every join operator's answer by its
  first token's index (`Parser::join_condition`); a join's answer depends only on what follows
  it, so one pass is exact. Past 16,384 tokens the open joins are answered no (left-deep, fail
  closed). The test hook `parser::last_parse_join_scan` counts the tokens stepped over: a
  1,000-join chain without a condition costs at most 4.5 times a 250-join chain (pinned) and at
  most four times its tokens.
- **F3:** the `## m5-t16d` "MariaDB only" point that `SHOW USER_STATISTICS`/`CLIENT_STATISTICS`
  stay unread is superseded by its "The `SHOW` reads Task 26's fix round 5 moved to its read
  side" subsection: both are read now. And for the classifiers: these forms only closed the
  parser gap. `SHOW EXPLAIN|ANALYZE [FORMAT=JSON] FOR n`, `SHOW ALL SLAVES STATUS`, `SHOW
  USER_STATISTICS|CLIENT_STATISTICS`, `… FOR CHANNEL ch`, and MariaDB's `ANALYZE SELECT|WITH …`
  and `ANALYZE FORMAT=JSON <dml>` stay `Unknown` (denied on read-only) in both classifiers, the
  interim path and Task 26's switch (the review's finding). Reading them as reads is a
  classifier decision (Task 26 or later), not this grammar's.

## m5-t39-fr1 — review fix round 1 (supersedes the m5-t39 points named below)

(Strict review of `70b47c39`: REQUEST CHANGES, five Important findings and minors. `m5` at
`a46bd377` was merged first, both appended ADR sections kept. The reviewer's probes are tests:
P1 `sql-ide/tests/t39_dqs.rs`, P2 `two_readers_at_one_version_share_the_verdict`, P3/P4 the
mutation check of the rewritten refinement test.)

- **I1: SQLite DQS only on a one-part quoted name** (supersedes `## m5-t39` C-M5-10). The
  wording applied to any item whose text began with `"`, so `"t".nope` (a range starting at the
  quoted qualifier) read as a string constant. `console::lang::is_sqlite_dqs(code, written,
  before)`: the item's text must be exactly one quoted identifier (inner quotes only doubled)
  and not follow a `.`. Tests: `sqlite_dqs_is_only_a_one_part_quoted_name` (`"nope"` DQS;
  `"t".nope`, `"t"."nope"`, a last part after `.` errors) and P1, which pins the ranges sema
  reports for the three forms.
- **I2: the PG refinement no longer holds a pool thread** (supersedes `## m5-t39` "Boundary
  refinement", first point). Every refinement runs on one process-wide big-stack thread
  (`worker::submit_refinement`, `hacivat-refine`): a PG check waits there on libpg_query's
  thread, an own-Strict check parses there inline. The pool keeps its threads for completion,
  hover and the counted Background lane. A stale job answers at once (its version gate), so the
  queue does not grow behind a busy oracle for long. Hovers read **cached verdicts only**
  (`PgShared::cached_at`): a hover never waits on libpg_query; without a verdict the statement's
  own errors stand (`Unavailable`), which the squiggles show too until the stage's verdict
  lands. Test: `refine_fr1.rs` `completion_and_hover_answer_while_a_refinement_waits_on_a_busy_oracle`
  (2-thread pool, oracle held busy). The `hold_pg_oracle` test hook (doc-hidden) keeps
  libpg_query's thread busy.
- **I3: readers of one version share one job** (supersedes the `## m5-t39` verdict mapping
  for `Superseded`). `submit_coalesced` keeps one queued job per key, so two readers of the
  same statement at the same version (the two stages, a chunk and a hover) superseded each
  other and the loser's read became `PendingWrite`. `PgShared::ask` keeps one `Asked` per
  `(statement index, version)`: the first reader submits, the others wait for its answer; the
  leader stores the verdict before it answers. `Superseded` now only reaches a reader of an
  older version (stale). Test: `two_readers_at_one_version_share_the_verdict` (the review's P2).
- **I4: the refinement version test pins the guards.** `refinement_applies_only_to_an_unchanged_version`
  now holds the oracle busy, edits twice while a refinement is queued or running (each edit
  moves the cut), releases it, and asserts: nothing served at the new versions while busy, the
  old cut never served, only the newest version's refinement published
  (`SqlLanguageService::refinements_landed`, doc-hidden), and only its hint drawn. Mutation
  checks (each fails the test): the `refinement_hints` version filter removed (P3); the worker's
  `if_current`, both `has_changed` checks and the poll loop's `NewJob` return removed (P4 with
  the third guard the worker has: the stale refinement is then awaited and published, and the
  newest version's never lands).
- **I5: the Problems list scrolls by line, not row.** `problems::line_of(rows, ix)` counts the
  group headers before a row; F8, ⇧F8, ↑ and ↓ scroll to that line. Test:
  `f8_scrolls_to_the_line_of_the_problem_across_many_statements` (30 statements).
- **Minors.**
  - M1: the verdict cache is bounded by its texts' bytes (`VERDICT_CACHE_BYTES` = 8 MiB per
    document), least recently used out (half the bytes at once). Test
    `the_cache_is_bounded_by_bytes_least_recently_used_out`.
  - M2: the Problems tab follows the editor entity (an observer compares the field's
    `DiagnosticsSummary` and the text version; a caret blink changes neither), the timers are
    gone. The tab still joins the strip from the push (quietly: the results model is never
    notified by typing).
  - M3: the list's keys are keymap commands of the `Problems` context: `problems.next` /
    `problems.prev` (F8 / ⇧F8; macOS also ⌃⌥⌘↓ / ⌃⌥⌘↑; the DataGrip preset F2 / ⇧F2) and
    `problems.open` (Enter); ↑/↓ stay the list's own keys. Named exception: the keymap files
    (Task 1b's) gain the rows (`default-{macos,linux,windows}.toml`, `presets/datagrip.toml`,
    block `## m5-t39-fr1`); FTL `## m5-t39-fr1-commands`. Test `the_list_keys_come_from_the_keymap`.
  - M4: the filter toggles are tab stops (Space or Enter toggles); each row declares its
    position, and the selected row is the list's active descendant.
  - M5: the SQLSTATE goes through `visible_bidi`; the unit test covers U+061C, U+200E/F,
    U+202A–202E and U+2066–2069 and leaves their neighbours alone.
  - M6: `feed` ranks (most severe, then text order) and keeps `MAX_DRAWN` before Fluent runs.
  - M7: **carry (T43/T44):** a version's refined spans land after its unrefined analysis, so
    a merged run shows the splitter's cut for one landing after each keystroke (gutter bars, the
    hold region). Measure it in T43; T44's shots decide whether the previous refinement's merges
    should be carried forward through the edit.
  - M8: stray `\'` in test comments.
- **The `## m5-t37-fr1` I3 carry (server encoding) is done** (supersedes `## m5-t39`'s
  deviation). After the first PostgreSQL error with a position, the console's session is asked
  `SHOW server_encoding` once (an internal statement; never at connect, which most consoles
  would not need). Under `SQL_ASCII` the error is placed again with `P` as bytes (recovered from
  `ErrorView::doc_offset` through the sent text). Tests: `sql_ascii_server_position_is_in_bytes`,
  `utf8_server_position_stays_in_characters`.
- **Reveal in explorer from the hover card (M4-9, the T41 carry): carried to Task 44.** It
  needs an object identity in `sql_ide::HoverInfo` (the resolved catalog object's key, absent
  today), a `HoverTarget::Service` id the presenter maps per document, and the host's
  `EditorEvent::HoverAction` routed to `explorer::live::reveal`: three crates and a new
  `HoverInfo` field the other W6 tasks read, not a small change.

## m5-t41-fr1 — review fix round 1 (supersedes the m5-t41 points named below)

(Strict review of `f1abd673`. The UI is ADR 0007 `## m5-t41-fr1`.)

- **I1: `hacivat_exec::data_title`** (named exception in `hacivat-exec/src/titles.rs`): the
  comment-title cleaner for data (no comment markers, a leading `*` kept), sharing `cleaned`
  (formerly the body of `sanitized`) and `TITLE_MAX_GRAPHEMES`. `results::titles` builds the
  name as written, passes it through `data_title`, and keeps it only when it comes back
  unchanged (`single_read_relation_in`); else no title.
- **I2: `SqlLanguageService::on_status(doc, listener)`** (named exception in `service.rs`): one
  listener per document, always called deferred (it reads the service and the editor; the tier
  change reaches `reconfigure` from inside the editor's update). It is called by `reconfigure`
  (a mode, an origin default, a tier or a binding change), by the binding's watcher when the
  freshness `status()` answers changes kind (failed, loading, read: `freshness_key`), and when
  a diagnostics pass changes `large`. Nothing is polled beyond the watcher T36 already runs.
- **I3: the PostgreSQL lookup is scoped to the console session's database**
  (`catalog_collation(meta, catalog, database)`): only namespaces whose path starts with it, and
  found once there; `None` without a database. The database is what the console's session read
  of its context, else the profile's database (a PostgreSQL session never changes database).
  MySQL/MariaDB/SQLite origins name their schema, so they need none. Tests
  `a_pg_oid_is_never_matched_outside_the_console_database` (the reviewer's probe) and the
  two-database case in `the_catalog_collation_follows_the_origin`.
- **`job_keys_in` looks up the sorted columns only** (`only_the_sorted_columns_are_looked_up`).
- **I4: Run's wait for the titles is bounded:** the title future is raced against a 50 ms timer
  (`TITLE_WAIT`) that starts once the classification is in; if the timer wins, every unit has
  no source title. With a saturated pool the tab opens with the pool still held
  (`a_saturated_parse_pool_never_delays_run`).
- **Ruling, CTEs** (supersedes `## m5-t41`): a CTE is titled by the single table under it (Task
  22's reads never list a CTE's own name); pinned with UNION, scalar subquery and `TABLE`.
- **Carries:** Task 43 (precomputed ICU sort keys, the 24× probe), Task 44 (View > Soft wrap
  disabled in reduced mode); `## m5-t41`'s Task 38 carry about `refresh_lang` is done by
  `on_status` (Task 38 needs only to bind).

## m5-t41-fr2 — follow-up after the fix round 1 approval

- **`set_origin` tells the status listener** (supersedes `## m5-t41-fr1` I2's list): an origin
  changed in place (a future save of a console into a library) can change the mode `status()`
  answers, so `SqlLanguageService::set_origin` now takes `cx` (named exception; callers in
  `console/view.rs` and the tests) and calls `status_changed` when the origin changed. Test
  `an_origin_change_tells_the_status_listener` (`hacivat-sql-editor/tests/service_m5.rs`):
  told once, deferred, the mode reads Script; the same origin again tells nothing.

## m5-t38 — completion end to end with the language service (UI-EDIT-16)

(Task 38: `hacivat-sql-editor/src/completion.rs`, named items in `service.rs`; the editor's
named items in `hacivat-ui-editor/src/{completion.rs, completion/state.rs, completion/popup.rs,
service.rs}` (ADR 0007 `## m5-t38`); the app's `console/language.rs` (new) with named lines in
`console/{mod,view}.rs` and `explorer/live.rs`; `sql-ide` named items for the carries below; FTL
block `## m5-t38-completion` in `locales/{en,tr}/hacivat-ui.ftl`. Tests
`hacivat-app/tests/completion_m5.rs`, `sql-ide/tests/outer_qualifier.rs`, unit tests in
`hacivat-sql-editor/src/completion.rs`.)

### The service answers the editor

- **`request_completion`** calls `SqlLanguageService::complete` (the trigger mapped: `Invoked`,
  a typed word character → `Typing`, `.`/a space → `Character`) and maps the
  `CompletionAnswer` (`completion::response`):
  - kinds: table and view → `Record`, column → `Field`, schema and database → `Namespace`,
    function and procedure → `Function`, alias, CTE, variable and parameter → `Variable`, a
    JOIN item → `Snippet`, everything else (types, settings, values) → `Text`;
  - `valid_for`: `IdentifierPrefix` → `WordExtension`, `Nothing` → `Version`;
  - the tolerant key is the editor's own `tolerant_fold` of the filter key;
  - each detail is rendered through Fluent (`hv-compl-detail-*`, `hv-compl-kind-*`): the codes
    of `## m5-t33a` and `## m5-t34`, an `-unverified` code wrapped in "… · not verified", an
    unknown code or a missing argument shown as the kind's word. The row estimate is a Fluent
    number (`UiArg::Count`), so its digits follow the region (L15(d): "~12.345 satır").
  - **Why an empty answer is empty** (`CompletionResponse::notice`, ADR 0007 `## m5-t38`):
    `timed_out` → "No suggestions (timed out)"; `CompletionList::unavailable` → "No
    suggestions available here"; incomplete while the document is bound to a catalog whose
    subscription runs → "Loading suggestions…" (the editor asks again); otherwise "No
    suggestions". An unbound console's incomplete list is "No suggestions": nothing will load.
- **Stale and given-up answers** (the `## m5-t36-fr1` carry): `complete` already drops `Stale`
  and an automatic `GaveUp`; the editor's next keystroke asks again (UI-EDIT-16 step 2). An
  explicit invoke that gives up answers `timed_out` (`## m5-t36-fr2` 5), shown as above.
- **Triggers** (`completion_triggers`, ADR 0007 `## m5-t07`'s carry): `.`; `FROM`, `JOIN`,
  `INTO`, `UPDATE`, `TABLE`; the quote openers by dialect (PostgreSQL and the others `"`;
  MySQL/MariaDB `` ` `` and `"`; SQLite `"`, `` ` `` and `[`).
- **Usage** (R-M5-15): the editor's new accept hook (`completion_accepted`) calls
  `record_accepted` with the item's kind and label. A JOIN clause and a value (`Snippet`,
  `Text`) are text, not names, and are never counted. Each request ranks with the profile's
  `usage_top(200)` (`CompletionConfig::usage`), mapped back to `sql-ide` kinds (a `Record`
  counts for tables and views).

### Settings (the `## m5-t33b` and `## m5-t42-fr1` carries)

`hacivat_sql_editor::completion_config` maps every `[completion]` key the service reads:
`after_relation_keyword`; `aliases`; `qualify.{database,schema,table}`; `keyword_case`;
`suggest_scope` (`SearchPath`/`AllSchemas` one to one); `custom_aliases` (one
`CustomAliases::insert` per `iter()` pair, table then alias); `join_operand_order`,
`name_heuristics`, and `joins.use_aliases` (aliases not `off`). `auto_popup` and
`after_relation_keyword` also stay the editor's (`## m5-t42`). The app sends it at console
creation and on every settings change. The defaults map to `sql-ide`'s defaults
(`every_completion_setting_reaches_the_config`).

### The app binds each console (`console::language`, the `## m5-t36` carries)

- `attach(console)` from the console host's `open_editor` (named line), then `sync` whenever
  the explorer's `CatalogHost`, the consoles' registry, `AppState` or `ConnectionsModel` change,
  and whenever the console's session reports new schema facts (a watcher on its
  `SessionSnapshot::schema`). `sync` sends only what changed.
- **The connection:** while the explorer holds the profile's catalog open
  (`explorer::live::profile_catalog`, a named item: the hub's `Catalog` and `IntroHandle`),
  `set_connection` with `CatalogSource::Live { catalog, hooks: lookup_hooks(), search_path }`.
  - The search path is the session's (`SearchPath::for_pg` from its database, its
    `search_path` setting and its user; `for_mysql` from its database; `for_sqlite` from its
    attached schemas). Before the session reported them, the profile's database with an
    unknown setting: `pg_catalog` resolves and every other unqualified name is `Unknown`.
  - A new catalog (by identity), a new path, or a binding whose subscription closed
    (`CatalogFreshness::Failed`) binds again, which gives a fresh connection id (the
    `## m5-t36-fr1` carry). A profile with no open catalog is unbound.
  - **Deviation:** `session` stays `None` in the binding; the view's search path carries the
    session's order (`sql-sema` reads the catalog's order when the session's is unknown).
- **A publish:** a moved `live::applied(profile)` calls `refresh` (the host drains its bridges,
  the diagnostics are asked again).
- **Usage recording:** `set_usage_recording(doc, history.enabled && profile.record_history)`
  (there is no private console yet, so D-061's other half has nothing to read).
- **The sink** (`AppUsage`, one per app): `record` sends `history::usage::record` to the
  store's writer on the core runtime (`HistoryMeta { private: false, origin: Console }`); `top`
  answers a per-profile cache at once and refreshes it there when it is older than 30 s or a
  record changed it (`top` never blocks); `clear` clears the cache and the rows. It follows the
  store (opened only while history is on), the runtime and `completion.usage_ranking` (off:
  `top` answers nothing).
- **Not wired:** the profile's `[completion]` virtual-FK rules (`joins.vfk_rules`, the profile
  data file) stay empty (carry below).

### `sql-ide` (named exceptions)

- **`CompletionList::unavailable`** (`mod.rs`, `providers.rs`): set where a role name or an
  object name is asked, or the statement is not modelled (the `## m5-t33a-fr1` carry: such a
  list is "No suggestions available here", not "Loading…").
- **A relation's row estimate** (`insert.rs` `render_deferred`): `compl.detail.relation`
  gains a second argument, `DiagArg::Int(rows)`, read for the kept items only (≤ 200 lookups).
- **Built-ins without a search path** (`providers.rs`, the function provider): an unknown
  search path no longer ends the provider before the curated built-ins. A MySQL/MariaDB
  console with no database chosen completes `concat_ws`; no stored routine is listed and the
  list stays incomplete.
- **C-M5-11** (`insert.rs`): an unaliased relation inserted where the owning block writes
  `name.` and an **outer** level's item answers to `name` today would take that qualifier over.
  `Renderer::rebinds_outer` makes such an alias required (as a self-join's is, whatever
  `completion.aliases` says); where no alias can be made the relation (or CTE, or file-DDL
  relation) is refused, and a JOIN item is not offered. The T33b rule is kept when no outer
  item answers (`SELECT users.name FROM use┃` inserts `users`).

### Reduced mode (R-M5-42)

The plan's `reduced_mode_offers_keywords_only` is inverted, as R-M5-42 rules: in the editor's
reduced tier completion still reads the statement at the caret, so names are offered. Test
`reduced_mode_offers_names_not_keywords_only` (renamed for what it asserts).

### Deviations

1. **`completes_in_literal`** keeps the fail-closed default: typing inside a string never opens
   the list automatically. An explicit invoke inside an enum literal still asks (the editor's
   `may_ask(explicit)`), and `sql-ide` answers the labels.
2. **The plan's "~12k rows" example** is written in full ("~12,345 rows" / "~12.345 satır"):
   the plan's fixed test value is the full number in the region's format; no compact number
   formatter is used.
3. **Row estimates for views and CTEs**: only catalog relations carry one.
4. **Synonyms** (the `## m5-t34` deviation 1 carry) are not shown: the detail line names the
   owner already.
5. **MySQL executable comments** (the `## m5-t33a` carries): completion inside `/*! … */` is
   unchanged (fails closed: fewer items, never a wrong insertion).

### Found while testing (for the controller)

- **System-schema lists are never complete on MySQL/MariaDB**, and on PostgreSQL only with the
  initdb-only fact (`ServerFacts::system_schema_extras == Some(false)`, rulings R-W5-6/R-W5-7):
  `SnapshotView::relations` answers such a `Partial` list `Unknown`, so completion lists no
  relation of `information_schema.` there (the popup says "Loading suggestions…", then "No
  suggestions" after 5 s). The system views still resolve (point lookups, columns:
  `SELECT SCHEMA_NA┃ FROM information_schema.SCHEMATA` completes). Offering the known part
  of a partial list needs a `CatalogView` answer it does not have (a `Lookup` that carries a
  partial list), a seam change in `sql-catalog`/`hacivat-meta`: not made here.
  `builtins_complete_offline_per_version` therefore proves the PostgreSQL view by its name
  (with the initdb fact an offline cache keeps) and the MySQL/MariaDB view by its columns.

### Tests

`completion_m5.rs`: the plan's `corpus_compl_rows_through_the_real_popup` (COMPL-04, -25, -27,
JOIN-01 typed, completed over the seed and accepted with Enter), `space_after_from_opens_after_100ms`,
`production_console_completion_never_hides_trust_signals`,
`reduced_mode_offers_names_not_keywords_only` (R-M5-42),
`completion_works_on_a_read_only_production_console`, `builtins_complete_offline_per_version`
(every shipped PostgreSQL, MySQL and MariaDB line: a system view and a built-in function),
`detail_numbers_follow_the_region_locale`; and `an_empty_explicit_answer_says_so_and_closes`,
`an_accepted_name_is_counted_and_a_join_clause_is_not`, `a_console_binds_its_profiles_open_catalog`
(the real binding: the explorer's fake source opens the profile's catalog, the console host's
console is bound to it and completes its tables). `sql-ide/tests/insertion.rs`
`an_alias_never_rebinds_written_names` (T33b) now expects `customers c` in its correlated
case (named exception: that line asserted the C-M5-11 hazard). Mutation checked: with
`rebinds_outer` answering `false`, two of the three `outer_qualifier.rs` tests fail. `outer_qualifier.rs` (C-M5-11): 3.
`hacivat-sql-editor` unit tests: 3.

### Carries

- **Task 43:** measure the explicit invoke → visible popup (B3 ≤ 50 ms) through this path; the
  "Loading…" re-ask runs every 250 ms for at most 5 s.
- **Task 44:** the notice row in the shots (EN/TR, 960×600), VoiceOver for the notices
  (announced politely).
- **Controller (seam):** partial catalog lists for completion (above).
- **Later (profile data):** `joins.vfk_rules` from the profile's `[completion]` section.
- **Later (private consoles):** `set_usage_recording` takes the console's private flag once
  one exists (D-061).

## m5-t38-fr1 — review fix round 1 (supersedes the m5-t38 points named below)

(Strict review of `dc5e1cf1`: C-M5-11, the settings mapping, the triggers, FTL and the binding
held. The reviewer's probes A1–A5 are tests in `hacivat-ui-editor/tests/completion_popup.rs`;
the editor half is ADR 0007 `## m5-t38-fr1`.)

- **I1 (↑/↓ under a notice).** `editor.complete_select_{next,prev}` are on only while the popup
  has rows (`o.notice.is_none()`). Under a notice the keys keep their editor meaning: the caret
  moves and the notice closes. Test `arrow_keys_under_a_notice_move_the_caret`.
- **I2 ("Loading suggestions…" forever).** Supersedes `## m5-t38`'s notice rule for Loading:
  - a re-ask the service declines (`RequestId::NONE`) turns a Loading notice into "No
    suggestions" at once;
  - Loading has an overall deadline, `LOADING_LIMIT` = 5 s from its first showing, that does not
    depend on replies: then the request in flight is cancelled and the popup says "No
    suggestions" (and closes 1.5 s later). The 20-re-ask cap stays.
  - Tests `a_declined_reask_ends_loading`, `loading_without_a_reply_ends_after_the_limit`,
    `loading_retry_is_bounded` (probe A1, pinned: ≤ 22 requests).
- **I3 (a store opened after `attach`).** `history::set_store` (named line) calls
  `console::language::refresh_usage`, so the sink takes the store the first Run opens. Test
  `the_usage_store_follows_the_app_and_clear_empties_the_ranking`.
- **I4 (Clear left the ranking).** `AppUsage::forget(profile)` drops the cached ranking and
  moves a generation counter; a `top` read started before a record or a clear is not cached.
  `history::clear::clear_completion_usage` (Settings' "Clear completion history" and profile
  deletion, named line) and `UsageSink::clear` both go through it, before the rows are deleted.
  Same test as I3 (the cache is empty at once; the rows go).
- **M1.** An answer that replaces a notice is refiltered as a first answer, so an explicit
  invoke whose answer matches nothing at the caret says "No suggestions". Test
  `a_nonmatching_answer_after_loading_says_no_suggestions`.
- **M2.** A re-invoke under a notice drops its hold: the popup says "Loading suggestions…" for
  the new request (with its own deadline) until it answers. Test
  `a_reinvoke_during_the_empty_hold_keeps_its_answer`.
- **M3.** `SqlLanguageService::on_catalog_failed(doc, listener)` (named item): the bound
  catalog's watch ends when the subscription closes and tells the app (deferred), which binds
  again at once. Test hook `close_catalog_for_test`.
- **M4 (row estimates).** `SnapshotView::row_estimate` answers `None` until Task 15b loads the
  `Statistics` facet, so the real app shows no "~N rows" yet; the tests read them from
  `MemCatalog` fixtures.
- **M5 (tests).**
  - Editor: the TimedOut and NotHere notices, and an automatic request that shows none
    (`the_service_notices_show_for_explicit_requests_only`).
  - App, through the real `console::language` sync with a test explorer source whose every
    open makes a new catalog: `the_binding_follows_publishes_reopens_and_failures` (a publish
    the explorer applied refreshes and keeps the binding; a reopened catalog is bound in its
    place; a closed subscription is bound again with no other event), and
    `usage_gating_and_settings_follow_the_real_sync` (history off and `record_history = false`
    count nothing; a `[completion]` change reaches an open console). Test hooks:
    `console::language::{refreshes, app_usage}`, `AppUsage::cached_profiles`,
    `SqlLanguageService::completion_settings`.
- **Nits.** Usage recording fails closed without `AppState`. `AppUsage::clear(Some(name))` for
  a name that is no profile id clears nothing (it cleared every profile's cache).
- **Probe C** (`sql-ide/src/completion/context.rs`, named line): PostgreSQL's `SELECT … INTO ┃` names a table it creates (`INTO_TABLE`), so it offers nothing: a space after `INTO` (one of the trigger words) no longer opens a list of existing tables to overwrite. The probes B (C-M5-11 shapes, both alias modes, and an alias never equal to an outer one) and C are tests in `sql-ide/tests/outer_qualifier.rs`.
- **Mutation checks:** with the notice gate on ↑/↓ removed, the declined re-ask's Empty turned off, or the cache `forget` dropped from `clear_completion_usage`, `arrow_keys_under_a_notice_move_the_caret`, `a_declined_reask_ends_loading` and `the_usage_store_follows_the_app_and_clear_empties_the_ranking` fail.

## m5-t38-fr2 — follow-ups after the round 1 approval (supersedes the m5-t38-fr1 points named below)

- **N1.** `the_usage_store_follows_the_app_and_clear_empties_the_ranking` now asserts the sink
  holds the store in the same update as `history::set_store` (test hook `AppUsage::has_store`).
  Without the I3 line it passed through a later sync; it now fails without it (checked).
- **N2.** A re-invoke under "Loading suggestions…" starts its own `LOADING_LIMIT` and resets the
  re-ask count (supersedes fr1 M2's carried deadline). Test
  `a_reinvoke_under_loading_gets_its_own_deadline` (the review's probe E).
- **N3, N4** (`sql-ide` `context.rs`, named items `set_into_roles`, `is_statement`): a SELECT's
  `INTO` position (a marker inside `INTO_CLAUSE`, PostgreSQL's `INTO_TABLE`, or the fallback's
  `INTO` after a `SELECT` with no `INSERT`/`REPLACE`/`MERGE` before it) never lists tables:
  PostgreSQL offers its keywords (`TEMP`, `TEMPORARY`, `UNLOGGED`, `TABLE`; `Keyword` before
  `NewName`, since a `NewName` primary role offers keywords only once something is typed),
  MySQL/MariaDB keywords only (`OUTFILE`, `DUMPFILE`), before `FROM` and at the end. Tests
  `sql-ide/tests/into_positions.rs` (the review's probe D and case h, adopted; `INSERT`,
  `REPLACE`, `MERGE INTO` and the `FROM` of a SELECT with `INTO` still list tables).
- **N5.** `clear_completion_usage` calls `AppUsage::forget(profile)` again when its task ends,
  so a `top` read that ran between the first forget and the delete is not kept.

## m5-t26 — the classifier switch (parser-facing notes; the decision is ADR 0005 `## m5-t26`)

- **What reads our parser now.** `sql_safety::classify` runs our Strict parser on every MySQL,
  MariaDB and SQLite statement view (with the `sqlparser` second opinion and the pre-scan,
  `deny_if_any_fails`) and on every PostgreSQL/PG-wire statement libpg_query read (the kind
  cross-check). `sql_dialect::purpose::parse_plan(_, Purpose::SafetyClassify)` records it (named
  exception in Task 1a's table). The classifier runs on its 16 MiB pool threads, so every own
  parse there is on a big stack (R-M5-25).
- **A grammar gap is a denial on MySQL, MariaDB and SQLite.** Where Task 20's servers accept what
  Strict refuses, the switch adds a false denial; `sql-safety/tests/data/switch_false_denials.tsv`
  pins them exactly (191: MySQL 88, MariaDB 76, SQLite 27). Per R-M5-75 the switch merges after
  Task 16c closes the MySQL-family rows; each fixed form removes its row (the test fails until it
  is removed), none is ever added. The SQLite rows (and SQLite `CREATE [UNIQUE] INDEX IF NOT EXISTS
  <schema>.<name>`, refused at the dot: `ddl_effects.rs` `OWN_GAPS_OPAQUE`) are the SQLite grammar's.
- **PostgreSQL: a gap is recorded, not denied** (R-M5-6): `SafetyReport.own_parser_gap`. 67 of the
  golden's 1,115 PostgreSQL cases record one (`SELECT … INTO`, `SET SESSION CHARACTERISTICS`,
  `CHECKPOINT`, `COMMIT PREPARED`, role/database DDL, `CREATE RULE`, `BEGIN ATOMIC` bodies, …): the
  PG grammar's worklist for the audit record. The PG-wire flavours take the same rule (whether
  PARSE-01's PG-wire row, "either fails", should deny there is a controller question).
- **Kinds the cross-check compares** (Task 23's `data/pg/own_kinds.toml` met the PG backend's
  refinements here): a top-level `VALUES` list is the backend's `Values`, `VALUES … UNION …` its
  `Select` (compared as one query kind); `SELECT … INTO t` is `CreateTable` (refined from our
  `INTO_TABLE` child); `ROLLBACK TO` is `Savepoint` (Task 23). A new refinement in the PG backend's
  `Classifier::statement` needs the same in `own::pg_cross_check`, or every such statement denies:
  `pg_cross_check_agrees_on_the_t14b_carries` and the read corpus catch the common forms.
- **The walk's new rule:** `Rule::ColumnRef` (MySQL/MariaDB: a qualified `….nextval` advances a
  sequence). `own_kinds.toml` gains `GrantRole` on MySQL and MariaDB.
- **Carries:** Task 16c (the pinned rows above; `ANALYZE <dml>` and `RETURNING` on MariaDB, still
  classifier-unsupported, so denied; after merging, regenerate the interim golden's `t20:` rows with
  `HACIVAT_GOLDEN_WRITE=1` if corpus statements changed: the writer is the interim reference); the
  SQLite grammar owner (its rows); Task 45 (the reference's deletion, ADR 0005).

## m5-t26-r92-r93 — rulings R-M5-92 and R-M5-93 (supersede `## m5-t26`'s two open points)

- **R-M5-92.** On the PG-wire flavours our Strict parser's gap denies (`ParseError`) and is
  recorded; on PostgreSQL it is only recorded (R-M5-6). Every PG grammar gap is therefore a PG-wire
  false denial until the grammar reads the form (67 golden cases record one on PostgreSQL).
- **`DROP OWNED BY` (named exception, shared-rule change):** `pg_stmt.ungram` `DropOwnedStmt =
  'DROP' 'OWNED' 'BY' Name (',' Name)* ('CASCADE' | 'RESTRICT')?`, listed in `core.ungram`'s
  statements, `StmtKind::DropOwned` (`DROP_OWNED_STMT`), the PG statement table's `DROP OWNED` row
  (`ddl::drop_owned_statement`, roles by `role_spec`). Generated files regenerated; at merge with
  T16c re-run `gen-syntax`. `pg_supported_kinds.toml` `[[also_accepted]]` `DropOwnedStmt` (frozen
  file, changed under R-M5-92); the PG differential stays at 0 dangerous and 100 % kind agreement;
  35 we-reject rows removed from the pinned listings.
- **R-M5-93.** The classifier's 10 KB bound is ≤ 5 ms best for now. **Carry → Task 43:**
  `validate_strict` costs ~1.1 ms per 10 KB (with ~0.7 ms of parse): bring the classifier back to
  2 ms, then 1 ms.
- **T16c hostile review, two own-walk items (ADR 0005 `## m5-t26`):** a `CREATE_FUNCTION_STMT`
  with `SONAME` is `PROCESS_EXEC`; `ALTER_TABLE_CMD` (`Rule::AlterTableCmd`, MySQL/MariaDB) reads
  `TRUNCATE|DROP PARTITION`, `DISCARD … TABLESPACE` (destructive on the table) and `EXCHANGE
  PARTITION … WITH TABLE u` (writes `u`, destructive on `u`) by their first words. The tests
  wait for Task 16c's grammar (`t16c_forms_are_read_by_our_grammar`, ignored until it merges).

## m5-t26-fr3 — fix round 3 (the decision record is ADR 0005 `## m5-t26`, "Fix round 3")

- **R-M5-94 (read false denials):** `sql-safety/tests/data/switch_false_denials.tsv` has a `side`
  column (`read` | `write`); the merge gate `no_read_false_denials_remain` (ignored) wants 0 read
  rows. On m5 before Task 16c: 83 read rows (MySQL 36, MariaDB 31, SQLite 16); Task 16d closes
  the reads left after Task 16c (46 by the controller's count), each row it reads leaving the file.
- **Own walk, `Rule::AlterTableCmd`:** MySQL `IMPORT … TABLESPACE` and MariaDB `CONVERT TABLE … TO
  PARTITION` / `CONVERT PARTITION … TO TABLE` are read by their first words; the `CONVERT` forms
  wait for a grammar task (no grammar reads them yet; denied until then).
- **The golden writer is append-only** (missing `t20:` rows only).

## m5-t26-fr4 — fix round 4 (the record is ADR 0005 `## m5-t26`, "Fix round 4")

- `relaxed.toml`'s shape check reads each weakening structurally and ties a `false_denial` to an
  old report that denied by doubt; R-M5-95 fixes who may approve a row (`t26-review-2`, then the
  PO and named second reviewers) and requires a real date that is not in the future.
- The Docker read-only proof is an allow-shape read with our lexer
  (`sql-safety/tests/support/read_only_proof.rs`): one lone `SELECT`/`WITH`/`VALUES`/`TABLE`/
  `SHOW`, no `:=`/`INTO`/`FOR`, calls only from a read-safe list.
- The golden writer appends only ids new to their corpus (`t20:` content ids; positions above the
  highest frozen one).
- `switch_false_denials.tsv`'s side is labelled by the old effects: read MySQL 39, MariaDB 45,
  SQLite 16; write MySQL 49, MariaDB 31, SQLite 11 (before T16c).

## m5-t26-fr5 — fix round 5 (the record is ADR 0005 `## m5-t26`, "Fix round 5")

- The Docker read-only proof (`sql-safety/tests/support/read_only_proof.rs`):
  - refuses `DELETE`/`UPDATE`/`INSERT`/`REPLACE`/`MERGE`/`CALL`/`DO`/`HANDLER`/`LOAD` anywhere,
    so a data-modifying CTE is refused;
  - refuses `.NEXTVAL`/`.CURRVAL`/`.LASTVAL`;
  - lexes under every server mode reading (MySQL and MariaDB `NO_BACKSLASH_ESCAPES` ×
    `ANSI_QUOTES`; PostgreSQL `standard_conforming_strings`).
- Kind `Other` counts as an old read kind only because that proof refuses every DML or routine
  word first.
- A `reason_refined` row loses a destructive target only with its kind. The remaining targets
  must be a subset of the old ones.
- The golden's third header line records its frozen ids (count and FNV-1a 64). The writer
  refuses rows that disagree with it.
- Task 45 carry: after the reference is deleted, `old` comes from the golden (no `writes` or
  `dest_targets`), so `false_denial` rows and `reason_refined` rows with a remaining pattern
  fail closed.

## m5-t26-fr6 — fix round 6 (the record is ADR 0005 `## m5-t26`, "Fix round 6")

- `sqlparser` 0.64 nests MySQL/MariaDB joins without `ON` (`parse_joins` recurses once per
  join, outside its recursion limit). Its parse overflowed the 16 MiB classifier stack at 281
  joins in debug and 2,418 in release, which aborts the process. Our own parser reads the same
  text.
- `MAX_JOIN_CHAIN = 128` joins per statement (any form, with or without `ON`) is checked
  before `sqlparser` runs: at L0, in both backends and in `second_opinion::read`. Past it the
  statement is `TooComplex` and denied.
- The public `second_opinion::opinion` runs on a classifier stack. On a 2 MiB caller stack it
  overflowed at 18 nested parentheses.
- Tests and the measurement: `sql-safety/tests/deep_inputs.rs` (child processes, debug and
  release). The fuzz dictionary is `fuzz/dictionaries/classify_switch_monotone.dict`.

## m5-t26-merge — Task 16d merged in; R-M5-96 (the record is ADR 0005 `## m5-t26`)

- After the merge with `m5` at `a46bd377`, the generated syntax files were regenerated, and
  `switch_false_denials.tsv` lost the 96 read and 19 write rows Task 16c/16d's grammar fixed.
- Left: 72 write rows, plus four R-M5-96 `interim_wrong` rows (MariaDB `EXECUTE IMMEDIATE` ×2,
  `CREATE SERVER` on MySQL and MariaDB). These are correct denials, not reads.
- `no_read_false_denials_remain` and `t16c_forms_are_read_by_our_grammar` are live.
- Carry: our grammar does not yet read MariaDB's `ALTER TABLE … CONVERT`
  (`convert_forms_are_read_by_our_grammar` stays ignored).

## m5-t26-ci — CI run 47230034461 (the record is ADR 0005 `## m5-t26`, "CI round")

- The switch target's crash was `CALL "lower"(1); SELECT 1`. Our Strict parser refuses it and
  the script is pre-decided, which dropped what the second opinion read. On the switched plans,
  a pre-decision taken after a reading now keeps its effects, flags and item reasons; the
  reference keeps its frozen shape. Tests: `an_own_parse_failure_keeps_the_union`,
  `scripts_of_golden_cases_keep_the_union`.
- `safe06:mysql.toml#X4` is a sqlparser gap on all five lines because of fix round 6's bound in
  `second_opinion::read`.
- R-M5-98: MariaDB `EXECUTE IMMEDIATE` is denied everywhere until a grammar reads it.
- Carry: a grammar task reads MariaDB `EXECUTE IMMEDIATE` and `CREATE SERVER` as
  `DynamicSql`/`EffectsUnknown`.

## m5-t26-ci-review — the re-review of `c1581c4f` (the record is ADR 0005 `## m5-t26`)

- I-1: on the switched plans, a lexing reading pre-decided after its backend read no longer
  ends the readings; the other readings' evidence unites with it. A pre-decision taken before
  any read still returns at once.
- M-1: unit tests with a fake backend cover the evidence kept on a count mismatch, a
  pre-decided alternative reading and two readings cut differently. Mutating each branch fails
  a test.
- M-2: a pre-decided union always names a deciding reason (`AmbiguousBoundary` by default).

## m5-t26b-explain-analyze-dml — MySQL `EXPLAIN ANALYZE` of UPDATE/DELETE (R-M5-99)

(Task 26b, controller-ruled (R-M5-99: the classifier switch must not regress M3b's D-062
`EXPLAIN ANALYZE` handling), on the m5 tip `2364215c`. The regression: after Task 26 made our
Strict parser primary, `hacivat-app/tests/exec_ui_m3b.rs`
`mysql_explain_analyze_execute_keeps_the_rollback_wrap` failed: MySQL production `EXPLAIN ANALYZE
UPDATE t SET a = 1 WHERE id = 1` was `Deny(safety-reason-parse-error)` (class `Unknown`), not
`Confirm` with verdict `ExplainAnalyzeRollback`. `m5-t16-fr1` had kept `EXPLAIN ANALYZE` to
queries and listed its UPDATE/DELETE forms as gaps; before the switch sqlparser read them.)

- **Grammar (supersedes `m5-t16-fr1`'s query-only `EXPLAIN ANALYZE` and the "Safety" entry of
  `m5-t16c`'s "Left out" list for UPDATE/DELETE):** MySQL's `EXPLAIN ANALYZE [FORMAT = x]
  UPDATE|DELETE …`, single- and multi-table (`UPDATE t JOIN u … SET`, `UPDATE t, u SET`, `DELETE
  t FROM t JOIN u`, `DELETE t, u FROM …`, `DELETE FROM t USING …`, a leading `WITH`), is an
  `EXPLAIN_STMT { EXPLAIN_OPTIONS { EXPLAIN_FLAG { 'ANALYZE' } EXPLAIN_FLAG { 'FORMAT' '=' NAME
  }? } UPDATE_STMT | DELETE_STMT }`, the write read by its own dispatch row
  (`grammar/mysql/utility.rs` `ANALYZABLE` gains `Update` and `Delete`). No node or `.ungram`
  change (`gen-syntax --check` clean). The `FORMAT` values are the ones the query form already
  took (no new acceptance there).
- **Server evidence (Task 20's listings, CI run 46968950308):** MySQL 8.0.46 and 8.4.13 answered
  `1142` (table access denied, after the parse) to `EXPLAIN ANALYZE UPDATE t SET a = 1`,
  `EXPLAIN ANALYZE DELETE FROM t` and `EXPLAIN ANALYZE FORMAT = TREE DELETE FROM t`: the
  grammar takes them. The multi-table forms have no server row; they follow the reference
  manual ("multi-table UPDATE and DELETE") and run the same rule as the plain `EXPLAIN` of
  them, which the servers parse (`EXPLAIN UPDATE|DELETE`, accepted-on-error `1142`). MariaDB
  has no `EXPLAIN ANALYZE` (its statement is `ANALYZE <stmt>`, read since `m5-t16d`): the
  `ANALYZE` flag stays `UnsupportedFeature` there; MariaDB's listings hold no row for these
  statements (agree-reject).
- **Still unread (fail closed, a parse-error denial):** `EXPLAIN ANALYZE INSERT|REPLACE` (the
  servers parse `EXPLAIN ANALYZE INSERT …` (1142), but R-M5-99 rules UPDATE/DELETE only; it stays
  in the we-reject listings and `switch_false_denials.tsv`), a `FORMAT` before `ANALYZE`, a
  second `ANALYZE`/`EXPLAIN` inside, MariaDB's `EXPLAIN ANALYZE`.
- **The classifier (`sql-safety` untouched):** the own walk already gives an `EXPLAIN_STMT` with
  an `ANALYZE` flag the inner statement's effects, the `EXPLAIN_ANALYZE` flag and reason and the
  kind `Explain { analyze: true }`, and the second opinion (`sqlparser`) reads these statements
  with the same kind, so the switched report equals the interim one: class `Write`, gate class
  `Dml` (with a `WHERE`) or `DmlUnsafe` (`NoWhere`), the same `decide` in all 15 cells, and the
  gate's D-062 wrap (`ExplainAnalyzeRollback`; `Confirm` on production). One exception, not a
  regression: `EXPLAIN ANALYZE UPDATE t, u SET …` (comma join) is read by our grammar, but
  sqlparser refuses it under `EXPLAIN ANALYZE` (the interim path denied it too), so either
  reading failing denies it (R-M5-7).
- **Corpus and pinned listings (the documented procedures):** `gaps_t16.sql`'s two `EXPLAIN
  ANALYZE UPDATE|DELETE` entries moved to `inferred_t16.sql` (same text, so the golden's
  content-hash ids are unchanged; 143 gap entries stay, `corpora_hold_every_input`'s minimum 100
  holds); `stmt_probes.txt`: `EXPLAIN ANALYZE DELETE FROM t` and `EXPLAIN ANALYZE FORMAT = TREE
  DELETE FROM t` are `ok mysql` (`err mariadb` beside each). The MySQL listings are predicted
  as `## m5-t16d` did (no Docker here): three rows leave `mysql80-we-reject.tsv` and
  `mysql84-we-reject.tsv` (the two probes and the `UPDATE` entry), and the same three enter
  `mysql80|84-accepted-on-error.tsv` with their `1142` (the `UPDATE` row's source is now
  `inferred_t16.sql`); MySQL's rates gain three agreeing supported statements, MariaDB's one (the
  `UPDATE` entry leaves the gap section). `switch_props.rs` `switch_false_denials.tsv` loses its
  five fixed rows (`seed:752:t10all`, `seed:755:t10all`, `t20:mysql:1c615342576c7cb6`,
  `t20:mysql:1ca76e94ce7cf855`, `t20:mysql:da04301103facbd9`: "a grammar fix removes rows"); the
  frozen golden `interim_verdicts.tsv` and `relaxed.toml` are unchanged (the switch is monotone
  on them).
- **Tests:** `sql-parser/tests/mysql_utility.rs` `explain_analyze_of_update_and_delete` (the
  trees on an unknown version, 8.0.46 and 8.4.13; MariaDB and the unread forms rejected);
  `sql-safety/tests/own_backend.rs` `mysql_explain_analyze_of_update_and_delete_is_the_inner_write`
  (the switched report against the interim reference; the fail-closed forms denied);
  `hacivat-exec/tests/gate.rs` `mysql_explain_analyze_of_dml_keeps_the_rollback_wrap_over_real_classify`
  (dev/staging `ExplainAnalyzeRollback`, production `Confirm` with that verdict; MariaDB
  `safety-reason-parse-error`).
- **Carries:** the controller's `docker-full` run confirms the predicted MySQL listings; a later
  grammar task (or a PO ruling) may read `EXPLAIN ANALYZE INSERT|REPLACE`; `EXPLAIN ANALYZE` has
  no version gate below MySQL 8.0.18 (pre-existing, as for the query form).

## m5-t26b-fr1 — the MySQL-family wrap is never weaker than its plain write (R-M5-100)

(Task 26b fix round 1, on `5e63018c`, after the strict security review: finding 1 (Important)
ruled as R-M5-100, and the minors F2, F3, F5, F6.)

- **R-M5-100 (`hacivat-exec/src/gate.rs`, D-062 step 5):** before this round step 5 returned the
  unasked wrap (`ExplainAnalyzeRollback`) off production before step 6's `unsafe_dml &&
  confirm_unsafe_where` confirmation, so on a MySQL dev or staging connection `EXPLAIN ANALYZE
  DELETE FROM t` ran unasked while a plain `DELETE FROM t` asked; on a MyISAM/MEMORY/Aria table
  the rollback undoes nothing, so the table was emptied with no prompt. Now, on MySQL, MariaDB and
  TiDB off production, an inner unsafe-DML pattern (no `WHERE`, the facts' `unsafe_dml`) asks
  first while `confirm_unsafe_where` is on: the same calm `Confirm` the plain statement gets
  (no typed name, not irreversible, suppressible as the plain one is, not when the unit mixes
  writes), with the plain statement's reasons (the report's own, so the same `NoWhere` reason)
  plus the existing `exec-explain-analyze-not-undone` (its text already names non-transactional
  MyISAM tables; no new Fluent id). The verdict stays `ExplainAnalyzeRollback`: once confirmed it
  still runs wrapped, and a recorded "don't ask again" for its key returns the unasked wrap, as
  for the plain statement. With the setting off the wrap runs unasked, as the plain statement
  runs. Production is unchanged (asked, never suppressible). PostgreSQL is unchanged (its
  rollback undoes the write). The stale step-5 comment (it said MySQL-family inners asked
  everywhere, which `m3b-t26-prod-unlock` B-M2 had narrowed to production) now states what the
  code does; the gate's doc list says the same.
- **Tests (R-M5-100):** `gate.rs` `mysql_explain_analyze_wrap_is_never_weaker_than_the_plain_unsafe_statement`
  (dev/staging, over the real classifier: unsafe `EXPLAIN ANALYZE DELETE|UPDATE` and `DESC
  ANALYZE DELETE` ask with every reason of the plain statement's confirmation plus the rollback
  note, class `DmlUnsafe`, verdict wrap; suppression gives the wrap; the setting off gives the
  wrap while the plain statement runs; a `WHERE` is the unasked wrap either way; production asks
  unsuppressibly with the setting either way; PostgreSQL dev still wraps);
  `mysql_explain_analyze_of_dml_keeps_the_rollback_wrap_over_real_classify` now expects
  `confirm` for the unsafe forms off production; `explain_analyze_table_for_every_inner_class`
  gains the named row (MySQL family, `DmlUnsafe`, off production: `confirm`, suppressible; on
  production never suppressible); the `no_path_turns_deny_into_run` property adds that off
  production an unsafe-DML report on the MySQL family is never the unasked wrap.
- **F2:** `sql-safety/tests/own_backend.rs` `own_walk_alone_reads_the_write_under_mysql_explain_analyze`:
  through the own walk alone (`own_backend_hooks::own_walk_effects`) `EXPLAIN ANALYZE DELETE FROM
  t` (and the `UPDATE`, `WITH … DELETE` and `DESC ANALYZE` forms) carries `WRITE_DATA` and the
  `ExplainAnalyze` reason, and with the second opinion silent (`OwnWalkStub::second_silent`) the
  report is `Explain { analyze: true }` with `WRITE_DATA`, the flag, class `Dml`, read-only
  denied, so a regression in our parser or walk is caught while `sqlparser` still names the
  write. Found on the way (not a regression, pinned): with the second opinion silent the class is
  `Dml`, not `DmlUnsafe`, for the explained and the plain `DELETE FROM t` alike, because SAFE-07's
  destructive patterns (`NoWhere`) come from the second opinion's walk only (own.rs module docs;
  Task 27 adds the own tree's). The full classifier gives `DmlUnsafe` to both (asserted beside
  it), so R-M5-100's confirmation rests on the second opinion's `NoWhere` until Task 27: a carry
  for Task 27 to turn the silent rows `DmlUnsafe` together.
- **F3 (decided and pinned):** `EXPLAIN ANALYZE WITH … DELETE` is the `DELETE` under the flag
  (`Dml` with a `WHERE`, `DmlUnsafe` without), in the classifier test, the gate test and the
  grammar test. `DESCRIBE ANALYZE UPDATE …` and `DESC ANALYZE DELETE …` on MySQL are the same
  statement as `EXPLAIN ANALYZE` of the write: MySQL's grammar has one rule for `EXPLAIN`,
  `DESCRIBE` and `DESC` (the manual: "synonyms"), ours too (`explain_statement` serves all three
  rows), and `sqlparser` reads `DESCRIBE|DESC ANALYZE <stmt>` as its `Explain { analyze: true }`;
  so the report is `Explain { analyze: true }` with the write's effects and gate class, and the
  gate gives the same D-062 wrap (asked on production; asked off production without a `WHERE`
  under R-M5-100), never a `DESCRIBE t` read. On MariaDB both stay the parse-error denial (no
  `ANALYZE` after `EXPLAIN|DESCRIBE|DESC` there). Evidence class Inferred (manual), like the
  multi-table forms: not yet confirmed by any server. The docker oracle corpus holds no row for
  the multi-table forms, `WITH … DELETE` or `DESCRIBE|DESC ANALYZE` (it covers only the
  single-table `EXPLAIN ANALYZE UPDATE|DELETE` of `inferred_t16.sql` and the two `DELETE`
  probes), so `docker-full` does not check them.
- **F5:** the `ANALYZABLE` doc comment says the servers answered for the single-table forms only;
  the multi-table, `WITH` and `DESCRIBE|DESC ANALYZE` forms are read from the manual and not yet
  confirmed by any server.
- **F6:** `inferred_t16.sql`'s stale `EXPLAIN ANALYZE` header (it said MariaDB's `ANALYZE stmt` is
  not read and did not name the UPDATE/DELETE entries) now names what the section holds; a
  comment change only (no entry text changed, so no golden id or listing row moves).
- **Carries (fr1 confirmation review):**
  - **T45:** add the multi-table `EXPLAIN ANALYZE UPDATE|DELETE` forms, `EXPLAIN ANALYZE WITH …
    DELETE` and `DESCRIBE|DESC ANALYZE UPDATE|DELETE` texts to the docker oracle corpus, so
    `docker-full` confirms (or refutes) them on MySQL 8.0/8.4 and MariaDB.
  - **T27:** `same_kind` (`sql-safety/src/backend/own.rs`) treats every `Explain { .. }` pair as
    the same kind; a difference in `Explain { analyze }` between our reading and the second
    opinion should be a `ParserDisagreement`, so it fails closed.

## m5-t39x-integration — one-click fixes in the hover card and the Problems list (the T39 + T40 merge)

(Task 39x, the integration task after Task 39 (`c8d046b2`, fix round 1) and `m5` at `2364215c`
(Task 38, Task 26, Task 40) were merged; the merge is its own commit with both sides of every
append kept and `SqlLanguageService`'s fields of both sides initialised in `Default`. Code:
`hacivat-sql-editor/src/{service,diagnostics,lib}.rs` (named items below),
`hacivat-app/src/console/lang.rs`, `hacivat-app/src/results/problems.rs`,
`hacivat-ui-editor/src/{view,hover}.rs` (ADR 0007 `## m5-t39x-integration`), the keymap files
(block `## m5-t39x`), FTL block `## m5-t39x-apply-fix`. Tests
`hacivat-app/tests/fixes_m5.rs` (7).)

### `LanguageService::diagnostics` is `editor_diagnostics` (the `## m5-t40-fr1` I4d blocking carry)

- `SqlLanguageService::editor_diagnostics_with(doc, version, range, render)` (new; T40's
  `editor_diagnostics` is now it with only the message set, so its tests are unchanged) builds
  each editor item from the analysis diagnostics — range, severity, source (`Parse`/`PgOracle`
  → `Parse`, `Resolve` → `Semantic`, `Lint`, `Execution`), the full code and **`fixes` from
  `fix_ids`** — and hands it to `render`. At most `MAX_DRAWN`, the most severe first, then in
  text order, before anything is rendered (T39-fr1 M6 moved here).
- The trait's `diagnostics(doc, version, range)` (it answered nothing before) calls it with the
  app's presenter, then adds the boundary refinement's `MissingSemicolonSuspected` hints. **No
  presenter, no diagnostics**: nothing unrendered (a raw code or English) is ever answered.
- `Presenter` gains `diagnostic(doc, &Diag, &DiagRead, &mut EditorDiagnostic)` and
  `missing_semicolon(doc)` (the first defaults to no change; the second has no default: this
  crate holds no UI text, `l10n check` L900). `DiagRead` gives the presenter the document's
  dialect and a reader of its text, since the trait call has no `cx`.
- The app's `AppPresenter` holds the app's `Arc<L10n>` (a language switch swaps its runtime in
  place, `l10n_global::switch_locale`), and renders with T39's rules unchanged: the Fluent
  message of `(code, args)`, the SQLite DQS wording and warning (C-M5-10, `## m5-t39-fr1` I1),
  and the shown code (a lint rule's id without `lint.`; nothing for the other codes).
- `console::lang::feed` pushes exactly `LanguageService::diagnostics` over the whole text, split
  by source into the three whole-document pushes (`Parse`, `Semantic`, `Lint`). The hover card,
  the squiggles and the Problems list therefore read one list, the fix ids included.

### Apply fix in the hover card

Task 8's card already offered Apply fix for an item's first `FixId` and landed the verified
edits as one `input.apply_fix` undo group; it now gets the ids. A fix whose rule is `Unsafe`, a
diagnostic with several candidate fixes, and a mapped (older-version) diagnostic have no id,
so no button (R-M5-12, `## m5-t40`).

### Apply fix in the Problems list

- `ProblemRow::fixes` (the drawn item's). A row with a fix draws a compact ghost **Apply fix**
  button (`hv-problems-apply-fix`; not a tab stop: the list keeps the focus and the keyboard
  uses the command).
- **`problems.apply_fix`** (context `Problems`, `hv-cmd-problems-apply-fix`, in the palette),
  enabled only while the selected row has a fix. Both it and the button go through the editor's
  own path, `EditorView::apply_fix` (the card's, `hover::request_fix`): one undo group,
  verified at the editor's version, a refusal said by the editor (`hv-hover-fix-not-applied`).
  The list keeps the focus.
- **The key: Alt+Enter (⌥↩ on macOS) on every platform**, in the `Problems` context. Enter stays
  `problems.open` (reveal the problem, focus the editor). Alt+Enter is the quick-fix chord of
  the IntelliJ family (DataGrip's "Show Context Actions"), so the DataGrip preset needs no row
  of its own. It collides with nothing: no keymap file or preset binds `alt-enter` in any
  context; the `Console`/`Workspace` chords around the list are `cmd-.`/`ctrl-.` (cancel) and
  `cmd-enter`/`ctrl-enter` (run, `Editor` only). Not `cmd-.` (VS Code's quick fix: it is
  `exec.cancel` in `Console`, which holds the list) and not plain Enter. Enter is not a
  printable key, so the macOS rule against Option-only printable chords does not apply.

### A fix belongs to one version (pinned)

`fix_ids` remembers each id with the editor's version; `apply_fix` answers `Refused(Stale)` for
any other version. Applying a fix is an edit, so it moves the version on: the same id asked
again is stale. After any other edit the old id is refused too, whichever path asks (the
service, the card, the list). `a_stale_fix_is_refused` pins both: the old id after an edit,
through the service and through `EditorView::apply_fix`, never changes the text; the new
version's id applies once, moves the version on, and is refused the second time.
Mutation check: with `apply_fix`'s version filter removed, the test fails at the first
refusal (the old id answered `Edits`): the version, not the text recheck, refuses it.

### Tests (`hacivat-app/tests/fixes_m5.rs`)

- `lint_fix_applies_from_the_hover_card_in_{english,turkish}`: the NULL comparison's message is
  the locale's Fluent text in the drawn item and the Problems row, both carry the one fix, the
  card's diagnostic part has Apply fix in the locale; Show info twice and Enter apply it
  (`SELECT * FROM t WHERE a IS NULL;`), the version moved on, one `editor.undo` restores the
  text.
- `lint_fix_applies_from_the_problems_list_in_{english,turkish}`: F8 selects the row, the
  frame declares the row's Apply fix button in the locale, Alt+Enter applies it, the list keeps
  the focus, one undo restores the text.
- `an_unsafe_fix_offers_no_apply`: `suspicious.unused-cte` (an `Unsafe` fix): no id on the
  drawn item, no button in the card or the list, Alt+Enter changes nothing.
- `a_stale_fix_is_refused` (above).
- `the_service_diagnostics_are_what_the_editor_draws`: the trait's answer has the drawn item's
  message and fix ids, no raw id as a message, nothing at a version that is not the editor's.

### Shots

No shot scene draws the hover card or the Problems tab (the shots have no M5 module yet:
ADR 0010 `## m5-t39`'s carry gives the Problems tab's shots to Task 44). **Carry (T44):** shots
of the hover card with Apply fix and of the Problems list with a row's Apply fix (EN/TR); the
existing shards were run for the touched console surfaces.

## m5-t39-fr2 — re-review minors (supersedes the m5-t39-fr1 points named below)

(Re-review of `c8d046b2`: APPROVE with four minors. F1 and F3 are fixed here; F2 and F4 are
carries.)

- **F1, the server encoding (supersedes `## m5-t39-fr1`'s "asked once").** An entry is keyed
  by the session it was asked on (`SessionId`): after a rebind the console's new session is
  asked again, so an answer never carries across servers. Asking marks the entry `Asking`
  (later errors keep characters meanwhile and do not ask again); only a real reply latches
  `Chars` or `Bytes`. An error reply clears the entry, so the next positioned error asks
  again. One such reply is the session's `FailedNeedsRollback` inside a failed PostgreSQL
  transaction (a Manual-mode `BEGIN` whose statement failed); a lost connection is another.
  A reply only moves its own ask's entry. Test:
  `a_refused_encoding_question_is_asked_again_after_rollback`. In Manual mode the editor's
  statement fails with a position inside the user's transaction; Hacivat runs it under
  `SAVEPOINT hv_cursor`, so the statement alone leaves the transaction open. The `SHOW` is
  then refused with the server's 25P02, which fails the transaction. The session's own
  `FailedNeedsRollback` answer takes the same error path. Nothing is latched and the error
  stays in characters. After the rollback the next positioned error asks again (the
  connection heard `SHOW server_encoding` twice) and is placed by bytes (`SQL_ASCII`).
  Mutation: latching an error reply as characters fails the test.
- **F3, the refinement thread.** Each job on `hacivat-refine` runs under `catch_unwind`. A
  panicking job ends only itself: its answer's sender drops, the pass fails closed and the
  provisional split stands. The thread lives on for every later refinement of the process.
  Unit test: `a_panicking_refinement_job_leaves_the_thread_running`.
- **F2: carry (T43).** The refinement queue is FIFO across documents. Behind a busy oracle,
  stale jobs wait their turn; each answers at once when reached (its version gate), but the
  queue still grows by one job per keystroke. T43 should do one of two things: coalesce the
  queue to the newest job per document, or check staleness while a job waits (drop a
  superseded job before it reaches the thread).
- **F4: carry (T44).** A hover reads cached libpg_query verdicts only (`cached_at`). While a
  statement's diagnostics job is in flight, a hover at the same version answers `Unavailable`
  for it, so only the statement's own errors stand. The drawn squiggles can meanwhile be the
  held previous version's (R-M5-13), which may show a PostgreSQL error the hover does not
  name. They agree again once the verdict lands. Test-backed:
  `a_hover_reads_no_verdict_until_the_diagnostics_verdict_lands`
  (`hacivat-sql-editor/src/diagnostics.rs`). T44 decides whether a hover over a held squiggle
  should name the held message or wait briefly for the verdict.

## m5-t39x-fr1 — one-click fixes, review fix round 1 (supersedes the m5-t39x-integration points named below)

(After merging m5 484a98bd: Task 41, the Windows clippy fix in `lint_m5.rs`. ADR 0007
`## m5-t39x-fr1` holds the editor side.)

- **I1, a click on a row's Apply fix** (supersedes "the list keeps the focus" for the button).
  The button's click stops propagation, so the row's own click (reveal the problem, focus the
  editor) does not run. The press focused the button's own handle, so the handler gives the
  focus back to the list. Test `a_click_on_apply_fix_keeps_the_list_focused`: the list keeps the
  focus and the editor's caret does not move.
- **I3, accessibility.** A landed fix is announced politely: `hv-hover-fix-applied`, EN "Fix
  applied." and TR (`# Review: PO`), from the hover card and the Problems list alike. A row
  with a one-click fix is named `hv-problems-row-fix-a11y`: the row's name, then "fix
  available (<key>)", where the key is the active keymap's chord for `problems.apply_fix`. If
  the user unbound it, `hv-problems-row-fix-a11y-unbound` says no key. The row's button is
  named `hv-problems-apply-fix-a11y` ("Apply fix: <message>"). All of this is asserted in
  `tests/fixes_m5.rs`, in both locales. Shortcut text comes from the keymap
  (`shell::keymap_state::shortcut_label`), never written into the message, because the key can
  be remapped.
- **M1.** `Presenter::diagnostic` is a required method, like `missing_semicolon`. There is no
  default that leaves the message a raw code.
- **M2, `fix_ids_of(doc, version, diags)`** (named item). The fix ids for a whole push are
  computed at once: the fresh diagnostics go in a `HashSet<&Diag>` and the asked fixes in a
  `HashMap<&Diag, FixId>`, built once. A push of N items now costs O(N) on the UI thread, not
  O(N²). `fix_ids` is the one-item case, and `editor_diagnostics_with` calls the batch. Test
  `the_fix_ids_of_a_large_push_take_one_pass` (`tests/format_m5.rs`, 1000 findings).
- **M3.** `problems::selected_fix` no longer copies the drawn items. It shares
  `find_selected`, a single pass that finds the exact match or else the first item at or after
  the selection, with `selected_in`, over `EditorView::with_drawn_diagnostics`.
- **M4.** `the_service_diagnostics_are_what_the_editor_draws` now asserts the exact Fluent
  message and that no item starts with `hv-` or `lint.`. The several-places undo test is the
  editor's own (ADR 0007): no real rule's fix has two edits.
- **Merge.** `problems::STUB_COMMANDS` is empty now that Task 39 filled `console.show_problems`
  and Task 41 filled `console.toggle_resolve_mode`. `tests/seams_m5.rs` lists twelve filled
  rows and no stub (named exception).
