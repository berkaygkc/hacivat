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
`;` (at any depth), EOF, or a statement head that starts a line outside parentheses. **A head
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
  (`STACK_BUDGET` = 8 MiB − 1 MiB on a big-stack thread; `SMALL_STACK_BUDGET` = 256 KiB on any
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
  deeper than `limits::MAX_TREE_DEPTH` = 4,096 (root included): deeper nodes are not opened, their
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

**Carry for Task 4b (needs a controller ruling).** The plan's `long_chain_is_iterative`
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
defence. **Carry (Task 4b, after Task 3): the second line**, a seam today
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
