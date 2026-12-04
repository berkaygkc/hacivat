# ADR 0005 — SQL text and safety

- Status: Accepted
- Date: 2026-11-14
- Scope: M3a (the `crates/sql` family: SQL-LEX-01 to -05, SQL-SPLIT-01 to -04, the PostgreSQL
  parser oracle; R-M3-1, R-M3-3, R-M3-4, R-M3-35); M3b appends the classifier (R-M3-2)

## Context

M3a adds the SQL text layer: a lossless table-driven lexer, a splitter with an editor mode and
an execution mode, `SqlDocument`, the caret-to-units chooser, and `sql-oracle-pg`, which wraps
libpg_query (PostgreSQL's own parser) to resolve PostgreSQL boundaries the token splitter
cannot prove. What this layer calls a statement is what Run executes, so a wrong boundary is
the "wrong-range Run" anti-goal of spec §2.3. M3b builds the safety classifier on the same
crates.

libpg_query is C, compiled by the `pg_query` crate's build script with `cc` and bound with
bindgen (libclang). It is the one native build in the SQL stack, so it has to be proven on
macOS, Windows and Linux before any task depends on it.

## Rule

Each task that makes a choice in this area appends one section headed `## m3a-tNN — <topic>`
(M3b: `## m3b-tNN — <topic>`), append-only. A choice made in a fix round goes into the same
task's section before re-review. A section states the choice, the alternatives it rejected, how
it fails closed, and the tests that hold it. M3a's sections come from Tasks 1a, 1b and 13.

## m3a-t01a — proofs

**libpg_query through a vendored `pg_query` 18.1.0 (R-M3-1, P1).** The crates.io package is
copied to `third_party/pg_query` and used through `[patch.crates-io]`, as `mysql_async` is.
`third_party/pg_query/PATCHES.md` holds the details:
- §0: a pristine copy. The dev-dependencies, `Cargo.lock`, `Cargo.toml.orig` and `.cargo-ok`
  are removed, and the five upstream licence files the package leaves out are restored
  byte-identical.
- §1: `build.rs` no longer regenerates `src/protobuf.rs`. Upstream regenerates it whenever
  `protoc --version` can be spawned, rewriting the file inside the crate directory, that is
  inside the cargo registry. This machine has Homebrew's `protoc` (`libprotoc 32.0`) on `PATH`,
  so every local build rewrote the registry and parallel builds raced. The `prost-build`
  build-dependency, used only by that branch, is gone too.
- bindgen is kept, so libclang is needed, and proven, on every OS.
- Alternatives rejected:
  - Keeping the registry crate and running cargo without `protoc` on `PATH`: one forgotten
    shell, and the registry is rewritten again.
  - Pre-generated `bindings.rs`: kept as R-M3-1's second step, in case the Windows or
    universal-macOS proof fails.
- The version is pinned `=18.1.0`. A bump is a manual re-vendor that re-applies §1.

**Licences.** The package declares only `MIT`, but the binary also compiles:
- libpg_query (BSD-3-Clause);
- the PostgreSQL parser sources (PostgreSQL License), which include three files under other
  licences: `snprintf.c` (BSD-3-Clause; Eric P. Allman and the UC Regents), the NetBSD qsort in
  `sort_template.h` (BSD-3-Clause; UC Regents) and OpenBSD's `strlcpy` (ISC);
- upb (BSD-3-Clause) with utf8_range (MIT);
- xxHash (BSD-2-Clause).

`deny.toml` handles this in two entries:
- A `[[licenses.clarify]]` sets
  `MIT AND BSD-3-Clause AND BSD-2-Clause AND ISC AND PostgreSQL`. Its `license-files` are the
  hashes of `LICENSE` and `libpg_query/LICENSE`, the XXH32 that cargo-deny computes. A changed
  file voids the clarification.
- A crate-scoped `[[licenses.exceptions]]` allows `PostgreSQL` for `pg_query` alone. Without it
  `cargo deny check licenses` rejects the crate (checked).

The plan named four licences; the rest came from a licence pass over the vendored copy.
- Task 1a's first pass was a `grep` of copyright lines, its output cut to the 40 most frequent
  and read by hand. The two BSD notices of `snprintf.c` and `sort_template.h` fell below that
  cut, and review round 1 found them.
- The pass of fix round 1 is mechanical and has three steps:
  1. It scans every file of `third_party/pg_query` for licence wording (grant, condition and
     disclaimer phrases, "public domain", SPDX tags) and lists every copyright line that is not
     the standard PostgreSQL header pair.
  2. It runs `clang -MM -MG` over all 96 C files `build.rs` compiles, with its include paths, for
     `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu` and `x86_64-pc-windows-msvc`. Together
     they compile or include 659 files of the tree.
  3. For each flagged file that is compiled or included, it checks whether code under that
     licence reaches the binary: callers in the compiled sources, and symbols in the built
     `libpg_query.a`.

A notice is quoted when code under it is compiled into the binary.
`THIRD_PARTY_NOTICES.md` quotes nine notices verbatim (checked mechanically against their
sources), plus the extra Google copyright lines of the compiled upb and utf8_range headers.

The file ships through a new `resources` key in `packaging/Packager.toml`. cargo-packager
resolves that key from the rendered config's directory, so the path is
`../THIRD_PARTY_NOTICES.md`. A local `cargo packager --formats app` put it in
`Hacivat.app/Contents/Resources`, byte-identical. cargo-packager places resources next to the
NSIS executable and in the AppImage and deb trees; the `nightly-package` run checks those
bundles.

Several flagged files need no notice, each for a recorded reason:
- Bison's parser skeleton exception covers the generated parsers.
- `wcwidth` is in the public domain.
- Henry Spencer's `regex.h` is declarations only, and its licence binds source form only.
- `pg_getopt.h` and Hideaki Ohno's HyperLogLog header are declarations only; their
  implementations are not compiled. Task 1a first quoted the HyperLogLog notice; it moved to
  this list in fix round 1.
- Zilong Tan's fasthash (MIT, `hashfn_unstable.h`) is `static inline` code that nothing
  compiled calls. The built library has no fasthash symbol.

The vendored files keep all these notices for the source redistribution.

**The build proof.** `sql-oracle-pg` (Task 1a's minimal crate) works with three items:
- `version()` reads `PG_VERSION_NUM` from the linked C library at run time:
  `pg_query 18.1.0 (PostgreSQL 18.6)`.
- `statement_count()` parses through the protobuf decode, so the shipped `protobuf.rs` is
  checked against the C library.
- `PgError { message, cursor }` holds the error. `cursor` is `None` until Task 9 maps
  libpg_query's position.

No `pg_query` type is public: the error conversion is a private function, not a `From` impl.
`tests/build_proof.rs` runs in `build-test` on all three OSes.

`--smoke` prints `libpg-query=pg_query 18.1.0 (PostgreSQL 18.6) statements=1`, and
`launch-smoke` checks that line. Until Task 1b nothing else in the `hacivat` binary reaches
`pg_query`; with this line, the universal macOS bundle compiles libpg_query for both
architectures and the size delta is real.

**CI.** A composite action, `.github/actions/libclang`, runs in every job that builds a crate
reaching `pg_query`: `build-test`, `turkey-test`, `switch`, `launch-smoke`, `bench`,
`nightly-package`, `pseudo-screens`, `docker-pr` and `docker-full`. It does three things:
- On Linux it installs `libclang-dev` (`linux-deps` installs it too).
- On Windows it exports `LIBCLANG_PATH` to the runner's LLVM.
- It prints `clang --version` and, when present, `protoc --version` (unused).

`build-test` prints the release binary's size and fails if a build changed or added anything
under `third_party/pg_query`.

Local record (macOS arm64):
- `clang --version`: `Apple clang version 17.0.0 (clang-1700.6.3.2)`.
- A cold libpg_query build takes about 25 s on 14 cores, debug at `opt-level = 1`.
- `third_party/pg_query` stays unchanged after every build, with `protoc` on `PATH`.

**Binary size.** `target/release/hacivat`, macOS arm64:
- Before: 37,138,656 bytes (35.42 MiB), the M2b gate's build, measured before anything rebuilt
  it.
- After: 40,375,712 bytes (38.50 MiB), the GPUI rev move plus libpg_query reached through
  `--smoke`.
- Delta: +3,237,056 bytes (+3.09 MiB), inside the ≤ +10 MiB per-architecture budget. No
  `opt-level = "s"` or LTO ruling is needed.
- The universal (x86_64 + arm64) number comes from the controller's `nightly-package` run.

**The TestScheduler teardown deadlock (R-M3-13).** The GPUI fork moves from `a1eaa20` to
`6607045`, "scheduler: take state before rng in block_until (Hacivat carry)":
- What it fixes: `TestScheduler::block_until` held its `rng` lock while it locked `state` for
  a timed block. `schedule_*` from another thread locks them in the other order.
- Licence: the scheduler crate is Apache-2.0, checked at the fork head before patching.
- Record: `crates/ui/hacivat-ui-core/patches/scheduler-block-until-lock-order.patch`.
- The `rev` edit moved the 21 fork entries of `Cargo.lock` and nothing else.

`crates/app/hacivat-app/tests/teardown_stress.rs` holds the proof, each part under a watchdog
that ends the test binary when a cycle hangs:
- `fifty_core_boot_and_quit_cycles_never_hang`: 50 cycles that boot the app with the core
  runtime, connect through `FakeDriver` and quit for real. It never hung locally at either rev
  (1,000 cycles at `a1eaa20`), because the window is one expression per timed block.
- `timed_blocks_while_another_thread_schedules_never_hang`: timed blocks while another thread
  spawns without pause. It hung in 5 of 5 runs at `a1eaa20` and passes in about a second at
  `6607045`.
- `watchdog_fails_a_hung_cycle`: re-runs the binary with a cycle that never returns, and
  expects exit 86 and a message naming the cycle.

Production is not affected: it runs GPUI's platform scheduler.

## m3a-t01b — seams

**The SQL crates stay runtime-free and core-free.** `check-deps` gains four rules for M3a:

- `SqlNotRuntimeFree`: a crate under `crates/sql` (except the test kit) may not depend, normally,
  on `tokio`, `futures`, `async-std`, `smol`, `gpui`, `hacivat-l10n`, `salsa` or `sql-sema`
  (`SQL_FORBIDDEN`: the guard's `GUARD_FORBIDDEN`, whole, plus the two other runtimes), so text
  analysis stays synchronous and testable without a runtime.
- `SqlReachesCore`: no SQL crate depends on a core `hacivat-*` crate (any `hacivat-*` package
  outside the UI and app layers counts as core, so a new one fails closed); the SQL layer sits
  below the core, and the app adapts between them.
- `BackendOutsideOwner`: only `sql-oracle-pg` depends on `pg_query` (libpg_query stays behind one
  crate and its stack guard).
- `TextCoreNotHeadless`: `hacivat-text` never reaches `hacivat-ui-core` or `gpui`.

**M5's exemptions, named now (P22).** Spec §5.1 rule 3 restricts only `sql-safety`,
`sql-resolve`, `sql-parser` and `hacivat-guard`; M5's incremental analysis crates `sql-sema` and
`sql-ide` will use `salsa`. M3a keeps `salsa` and `sql-sema` forbidden for every M3a SQL crate;
when M5 adds `sql-sema` and `sql-ide`, they (and only they) are exempted from the `salsa` part of
`SqlNotRuntimeFree`, by name, in that task's section of this ADR.

**Fail-closed stubs.** Until their tasks land, the lexer returns one `Unknown` token for the whole
text, the splitter one `Heuristic` statement, `exec_range::resolve` `NothingToRun`,
`head::cursor_eligible` `false`, `split_with_parser` an error, and `lex_profile` an error for
the engines M3a does not lex (SQL Server, ClickHouse, Oracle). `SqlDocument` and `DocSnapshot`
work (they hold the text and its version; the execution split is computed once per snapshot).

## m3a-t09 — the PostgreSQL parser oracle

**One parser thread, not a thread per call (R-M3-3, R-M3-35).** Every libpg_query call runs as
a job on one long-lived thread with a 16 MiB stack, `hacivat-pg-parser`. That covers `version`,
`statement_count` and `split_with_parser`, and the scans and prefix parses behind them.
`on_parser_stack` queues the job and waits for it:
- A job that calls `on_parser_stack` again runs inline.
- A job that panics returns `None`, and the thread stays.
- Jobs from all threads run one at a time.
- It blocks the caller until its job, and every job queued before it, has run. There is no
  timeout, and a C call cannot be cancelled. No caller may use the oracle on the UI thread:
  callers run it on a background executor and coalesce requests so only the latest waits
  (Tasks 23 and 24). A timeout variant, which would only let a caller give up early, is left
  for M3b.

The plan asked for a fresh thread per call. That was rejected for three reasons:
- libpg_query points fd 2 at a pipe for each parse and then points it back. The redirect is in
  `pg_query_raw_parse` (compiled without `DEBUG`), which is behind both C calls this crate
  parses with: `pg_query_parse_protobuf_opts` (`pg_query::parse`) and
  `pg_query_split_with_parser` (`pg_query::split_with_parser`). The scans
  (`pg_query_scan_tokens`) do not redirect. Two parses at once can restore each other's pipe
  and leave stderr on a closed pipe for the rest of the process. A thread pool would race in
  the same way.
- A fresh thread per call leaks memory. Measured on macOS: about 8 KiB of resident memory per
  thread (5,000 threads: +40 MiB; the same 5,000 calls on one thread: +64 KiB).
- libpg_query also creates a pthread key per thread and never deletes it, and on Windows it
  frees nothing when a thread exits.

The cost: calls are serialised. The oracle runs only for ambiguous PostgreSQL units (R-M3-24),
and a 1 MiB statement takes about 9 ms (release, macOS arm64).

**The guard before every parser call.** In order:
1. A NUL is an `Err` with its cursor. libpg_query takes a C string, so a NUL would cut the
   text and the parser would see a shorter, possibly valid, statement.
2. A text over 8 MiB is an `Err`, before any scan, so the caller keeps its boundary uncertain.
   The oracle's input is one ambiguous statement region. Its peak memory is about 135 bytes
   per token: libpg_query's token array and its copy, this crate's two token lists, and then
   the raw parse tree. An 8 MiB flat `SELECT 1,1,…` peaked at +1.1 GiB (review T9 M1), so the
   cap bounds one call near that, and its time on the one thread to seconds. The cap was
   64 MiB before the review.
3. On the parser thread, PostgreSQL's own scanner reads the text. It is flex-generated and
   iterative, so no input exhausts its stack.
4. Brackets (`(` and `[` together) nested deeper than `MAX_ORACLE_NESTING` (256) are an `Err`.
   Its cursor is on the first bracket past the limit, and nothing is parsed.

If a lexical error hides the tokens and cannot be placed, the bound is the number of bracket
bytes in the whole text. The bracket count cannot see some deep trees. For those,
libpg_query's own stack-depth check (at most 2 MB, sized from the thread it runs on) and
bison's 10,000-entry stack end the parse with an error. The tests cover 100,000 `NOT`s, 20,000
nested `CASE`s and 30,000 unary minus signs. Left-deep trees parse: 2 MB of `+` and 50,000
`UNION`s.

**Statement ranges.** `split_with_parser` returns one range per statement:
- A range runs from the statement's first token to the end of its last token. Whitespace,
  comments and the `;` are outside it.
- The text is parsed as written first. Only if that fails are named placeholders normalised
  and the text parsed again. `:name`, `:'name'` and `:"name"` become `$1` plus spaces, so
  every offset stays the caller's. The rewrite applies only to a `:` token directly followed
  by the name token, and not after a word byte or `$`. Without that rule, `$t:x` would become
  `$t$1`, which opens a dollar quote.
- Parsing as written first keeps valid array slices out of the rewrite: `a[1 :n]`,
  `a[(1):n]`, `a["i":n]` and `a[:n]`. Those are the only grammatical `:`-name in PostgreSQL
  (review T9 M2). A text with both such a slice and a placeholder is still an `Err` (fail
  closed).
- The ranges are checked against the scanner's tokens. Every token outside them must be a `;`,
  and consecutive statements must have one between them. Any mismatch is an `Err`, so the
  caller keeps the boundary uncertain.

`statement_count` counts the raw parser's statements and builds no output tree. prost's
protobuf decode stops at 100 nested messages, and ordinary SQL reaches that: `unions(100)` and
50 nested `ARRAY[…]` failed. Task 1a's decode proof stays in `version`, which reads
`PG_VERSION_NUM` from a full parse of `SELECT 1` and requires one decoded `SelectStmt`.
`version` keeps only a successful read, so a transient first failure (the thread cannot start)
does not stick as `unknown`. `statement_count` does not normalise placeholders: `SELECT :a` is
an `Err` there and one statement in `split_with_parser`. Only the build proof and `--smoke` use
it.

**Error cursors without `cursorpos`.** The `pg_query` crate drops libpg_query's cursor, and the
workspace denies the `unsafe` that reading the C struct would need. So `error::locate`
rebuilds the cursor from the message and the text. It gives an exact byte offset or `None`,
never a guess:
- For `at end of input`, the cursor is the end of the text.
- For an unterminated construct, the cursor is the length of the text minus the rest the
  scanner printed.
- For text that occurs once, the cursor is that occurrence.
- Otherwise, the cursor is the first candidate token whose prefix fails with the same message.
  For a keyword the lookahead filter recodes, the prefix includes the next token.

The cursor is `None` for grammar-action errors, for neighbouring recoded keywords (`NOT NOT`),
for any `U&` token and for a repeated lexical-error text.

A scratch C harness read `cursorpos` from the same static library to check this. Over 100,000
generated mutations (75,362 errors), the result was 75,353 exact, 9 `None` and 0 wrong. The
ranges of 25,919 splittable texts, 20,000 of them multi-statement, matched libpg_query's own
ranges. `tests/oracle.rs` keeps representative cases, each with libpg_query's value.

**Upstream defects found and contained:**
- `pg_query::scan_tokens` builds a slice from a null pointer when a text has no tokens (a panic
  in debug builds, undefined behaviour in release). Whitespace-only texts never reach it.
- The fd 2 swap and the per-thread leak are contained by the single parser thread.
- prost's decode limit is avoided by building no tree. M3b note (R-M3-2): a classifier that
  decodes full parse trees fails on SQL nested more than about 50 levels.

Tests: `crates/sql/sql-oracle-pg/tests/{oracle,threads,depth,perf}.rs`, plus unit tests in
`error.rs` and `split.rs`.

## m3a-t13 — caret and selection to execution units

`sql_split::exec_range::resolve` decides what Run sends for a caret or a selection, for the
preview (`SplitMode::Editor`) and for execution (`SplitMode::Execution`). SQL-SPLIT-04 is
aligned to D-011 here: the default policy is Ask with the one-candidate shortcut, nothing
outside a statement, and a selection as separate statements.

**One agreed split (R-M3-8).** Both modes read the same statements, the editor's split, which
is what the preview draws. They differ in one thing: execution refuses a unit that is not
certain, where the preview returns it to be drawn as uncertain. A unit is certain when its
statement is `Exact` in the editor's split with no uncertain boundary inside, and the execution
split holds a certain statement with the same strict range. So what Run sends is always a range
the preview showed as exact, and an uncertain preview never runs (R-M3-24).
- Rejected: resolving execution mode on the execution split. The two splits differ where the
  editor guesses: after an unterminated comment the execution split has one certain statement
  whose smart range runs to the end of the text, and the editor has provisional statements
  there. A caret in that tail then ran a statement the preview did not show. The properties
  found this.

**What is sent.** A unit's range is the statement's strict range: no terminator (MySQL rejects
it over the protocol) and no leading comments, which are the unit's `title_comment`. A `COPY …
FROM STDIN` statement is `UnitKind::CopyIn` with its data range; the rows are never in a sent
range, by a caret or by a selection. A selection that overlaps a `COPY`'s rows without
starting at or before that `COPY` statement's first byte is refused, wherever the statement
sits: another statement or an empty `;` may follow it on its line (`COPY t FROM STDIN; SELECT
1;`), and the data still starts on the next line. The splitter keeps every `COPY` with its
rows in a list of its own for this; the rule does not look for "the item before the rows".

**The statement at a caret** (`alg/10` SQL-SPLIT-04 step 2), in order:
1. The statement whose smart range holds the caret, ends included. The smart range is the split
   layer's (SQL-SPLIT-02): attached leading comments, the terminator, and a comment after the
   terminator on the same line. Where two statements touch (`SELECT 1;┃SELECT 2;`) the earlier
   one is meant.
2. An unsupported client command at the caret is `UnsupportedClientCommand`.
3. A caret after a statement on its line, with only spaces or tabs between and only white
   space after it on the line, means that statement.
4. Otherwise the caret is outside every statement, and the outside policy decides.

**Comment ownership.** A comment after `;` on the same line belongs to the statement before
it, as the split layer has it. The CARET, SEL and CHOOSE families hold no case that says
otherwise, so `exec_range` adapts nothing. `alg/10` SQL-SPLIT-04's DBeaver-26416 note
(`-- Comments\nselect 10`) reads that comment as the next statement's title; it is not taken.
Either way the sent text is the same strict range.

**The chooser (HV-EXEC-02, R-M3-36).** Candidates are tried in the order subquery, statement,
largest-or-batch, from-caret, whole script. A candidate that runs the same ranges as an earlier
one is dropped, except that a from-caret equal to the whole script is dropped in favour of the
whole script, so from-caret only appears as a strict subset. One candidate runs directly. The
remembered kind is preselected when offered, else the statement.
- In execution mode a candidate that would be refused is left out. If the candidate the
  chooser would open on (the remembered kind) is the refused one, the answer is that refusal:
  Run never runs a smaller range in its place.
- Wherever Run runs or asks, the preview gives the same answer: it leaves out the candidates
  execution refuses too. So when the filter leaves one candidate, the preview shows that one
  statement and Run runs it; a chooser is never previewed over an immediate run (review M4).
  The other way, keeping a chooser with one entry, was rejected: D-011 runs directly when
  there is one candidate. Where Run refuses (an uncertain statement at the caret, an
  uncertain range to open on), the preview keeps the uncertain candidates, to draw them.
- The subquery candidate needs a `SubqueryOracle` (M5). A range it names outside the statement
  at the caret is ignored.
- A label is the candidate's text from its first leading comment, with runs of white space and
  control characters as one space. Every invisible formatting character is shown as
  `<U+XXXX>`: the bidirectional controls, which would reorder the SQL, and the zero-width,
  soft-hyphen, word-joiner, BOM and tag characters (U+00AD, U+200B–U+200F, U+2060–U+2064,
  U+FEFF, U+E0000–U+E007F), which would hide a difference. The set is Unicode's
  `Default_Ignorable_Code_Point` with its reserved ranges (so also U+034F, the Hangul fillers,
  U+180B–U+180F, the variation selectors, U+1BCA0–U+1BCA3, U+1D173–U+1D17A, U+E0000–U+E0FFF)
  plus the interlinear annotation controls U+FFF9–U+FFFB. A label holds at most 1,024
  characters; the popup truncates further.

**Refusals (fail closed).**
- A run of several statements (whole script, from the caret, below the caret, several carets,
  an expanded selection) that spans an unsupported client command is
  `UnsupportedClientCommand`, in both modes. A whole-script run spans the whole text. psql
  `\if` branches are uncertain in the split and so refused as `Ambiguous`.
- A selection has one answer for both modes and never holds a heuristic statement. It is split
  on its own, from the lexer state and client delimiter at its start. Any uncertain boundary or
  unsupported client command in it refuses the whole selection.
- **A selection is only what it looks like when its ends fall between the document's tokens.**
  A unit is sent alone and the server reads it from a clean state, so
  `DocSnapshot::selection_cuts` refuses, from the document's own tokens and `COPY` ranges and
  never from lexing the selected text by itself:
  - a start inside a token, after its first byte: the rest of a string, a quoted name or a
    dollar-quoted body (a prefix such as `E` or `U&` and the opening quote are part of the
    token), of a word, a number or an operator (`UnterminatedConstruct`), and the inside of an
    executable comment or a hint, openers `/*!`, `/*M!` and `/*+` included
    (`AmbiguousCommentEnd`, as the caret path answers there);
  - an end inside a token (`«DROP TABLE cust»omers_backup`);
  - a start inside a `COPY … FROM STDIN` statement, after its first byte, with rows selected:
    the rows are data;
  - a start inside a `--` comment that runs past the comment's end: read alone, a quote in
    the comment's text would pair with the quotes after it;
  - a start or an end strictly inside an `AmbiguousCommentEnd` boundary of the document: after
    an executable comment's or hint's lexer end, but before the end the server may read
    (`/*! , "*/« DROP TABLE t;» -- " */`), the server may still be inside the comment.
  Offsets inside a character are moved back to its start first.
  White space and plain comments are not cut. The part of a comment at either end of a
  selection is left out as trivia, and text selected wholly inside one `--` comment runs as
  selected, so a statement kept in a comment can be run. A selection that starts inside a
  client command's line is `UnsupportedClientCommand`.
- After a client command, a client delimiter or `COPY` data the splitter lexes again, and its
  tokens can differ from the document's one lexing (a quote in `COPY` data opens a "string"
  there). Both readings are asked, and either one saying "inside a token" refuses. The costs
  of that, all fail-closed (the caret still runs each statement):
  - in a dump whose `COPY` data holds an odd number of quotes, a selection after that data is
    refused;
  - the same after an odd quote in a client command's argument (`\echo don't`,
    `source it's.sql`, `.print it's`): the document's one lexing reads the rest of the file
    as a string, so every later selection is refused, a whole clean statement too;
  - after any client command or `COPY` block, a comment of the document's one lexing is not
    trusted, so text selected inside a `--` comment there is refused, and so is a selection
    edge inside a `/* … */` comment. "A statement kept in a comment can be run" holds only
    before the first such place.
  Follow-up for the lexer (Task 4's crate, not done here): end a client command's argument at
  its line end in the document's lexing. That removes the second and third costs for
  commands. Listed for the PO.
- Speed. A selection's edges are looked at once per call, and the splitter's second lexing is
  picked up at a checkpoint: the structural pass records a token start about every 2 KiB,
  where the lexer's state is `Initial`. Without them each look lexed again from the last
  restart, which on a 50,000-line script with a psql command on line 1 is the whole text
  (34 ms p95 for one selection, against HV-EXEC-01's 2 ms).
- The same rule is applied twice: `exec_range` refuses on `selection_cuts` before it splits,
  and `DocSnapshot::split_selection` marks the cuts itself for any other caller. There the
  rest of a token the selection starts inside, with what follows it in its statement, is one
  `Heuristic` statement, and splitting goes on from the document's own state after the token.
  So the split never runs out of step with the document: the rest of a string is never read
  as code, nor the code after it as a string. Where the selection's own split reads a client
  command or `COPY` data that the document does not have at that place (a selection that
  starts in the middle of a line can make the line's rest look like a command line), every
  statement of it is `Heuristic`.
- History of this rule. Task 13's properties first found that `split_selection` returned a
  carried token's tail as a certain statement (`SELECT 'a; DROP TABLE t; '` selected from
  inside the literal gave ` DROP TABLE t; '` as `Exact`) and panicked on an executable
  comment's tail whose third byte is inside a character. The first fix judged "inside a token"
  from the lexer state after re-lexing the token's first bytes. The review found three holes
  in that: a start inside an opener or after a string prefix (that state is "plain comment"
  or "clean"), a start between a backslash and the quote it escapes (the mark landed on a
  one-byte token and the string's rest was split as code), and `COPY` rows reached from the
  `COPY` line. Deciding from the document's tokens and `COPY` ranges closes all three. The
  splitter's own mark on a carried state stays, for callers of `split_from`. The re-review
  then found that the `COPY` rule looked only at the item just before the selection; with
  another item on the `COPY` line the rows were sent again. The rule now asks the list of
  every `COPY`, `split_selection` checks both ways that its own `COPY` data and the
  document's are the same, and the generators hold such a line.
- Cost: statements selected inside a function body (a dollar-quoted string) do not run in
  M3a. Listed for the PO.
- **A selection is its own script.** A psql `\if` before it is not part of it: a statement
  selected inside an `\if false` branch runs as selected, while a caret on that statement is
  refused (`ClientCommand`), because psql may skip the branch. Selecting text is the explicit
  request to run that text (review M6). Listed for the PO beside the dollar-body note.
- `AsOne` (and `SmartExpand` with no boundary inside) returns one `Verbatim` unit only when
  no token is cut at either end and the text, read alone from a clean state, is certain and
  holds no client command and no `COPY` data. The part of a comment at either end is left
  out, and a text that overlaps the document's `COPY` rows is refused whatever it reads as
  alone: sent from inside a block comment, the comment's quote paired with a quote in the
  rows and the whole selection read as one certain statement (found by the properties). No M3a Run action chooses it, and running a
  `Verbatim` unit is M3b. The catalogue sends such a selection as written even when it ends
  inside a string; M3a answers `Ambiguous` (register entry SEL-07).
- Several carets each resolve as a statement: under Ask there is no chooser per caret. Units
  from several carets or selections that overlap without being the same range (a selection
  inside the statement another caret is in) are refused (`AmbiguityReason::OverlappingUnits`):
  running both would run part of a statement twice.

**Goldens (clean room, ALG-TEST-01).** `sql-testkit/corpus/datagrip/{caret,sel,choose}.toml`
hold the CARET, SEL and CHOOSE families of `datagrip/13` §3.6–§3.8. The scenarios and the
fixture SQL are that Hacivat-authored document's. Every expectation names its source in
Hacivat's own specs (`alg/10` SQL-SPLIT-04, `alg/20` HV-EXEC-01/-02, the M3a rulings); the
document's "Expected hint" column is not used and `datagrip_observed` is empty.

| Family | IDs | Run | Run without a CST | Skipped |
|---|---|---|---|---|
| CARET | 30 | 18 | 9 (03, 05, 06, 25–30) | 3: CARET-19, -20 (`dialect:mssql`), CARET-22 (`dialect:oracle`) |
| SEL | 8 | 7 | 0 | 1: SEL-06 (`dialect:mssql`) |
| CHOOSE | 7 | 3 | 0 | 4: CHOOSE-04 (`dialect:mssql`), CHOOSE-05, -06, -07 (`app-ui`) |

A case that needs a parse tree (`requires = ["cst"]`) keeps M5's answer in `expect` and runs
`expect_without_cst`, where "smallest subquery or statement" falls back to the statement.
Every expected unit is written out as text, taken once from the fixture or the case's input:
no case names a statement by its index in the split under test. The meta-test pins the ID lists to the document's numbering, requires every ID exactly once, and
asserts the skip list and the counts above exactly; a requirement the runner lacks is an error
unless the case is skipped with that reason. `divergences.toml` records CHOOSE-01 (no subquery
candidate: correlated) and SEL-07.

**Tests.** `crates/sql/sql-split/tests/{d011_goldens,exec_range,exec_range_props,pg_differential}.rs`:
- the properties run over generated text in every dialect and client flavor, at a caret, a
  selection and two carets, under every policy: execution returns only certain statements,
  each of which read alone is exactly itself; where Run runs or asks the preview is the same
  answer, and what the preview shows as exact, execution runs; a single selection's answer
  equals what `split_selection` and `selection_cuts` say by hand; every answer is well formed;
- the document-level property (`in_step`, in `split_props` and `exec_range_props`): a
  certain unit of a selection never overlaps `COPY` rows, never overlaps a document token an
  edge of the selection is inside, and starts and ends on a token boundary of the
  whole-document lexing (or lies wholly inside one `--` comment). Re-splitting a unit alone
  cannot see these: `DROP TABLE t` alone is itself. The generators hold an escape cut in two
  (`E'a\'`, `'a\'`) and a quoted `*/` inside `/*! … */`, `/*+ … */` and `/*M! … */`;
- the PostgreSQL differential: the ranges a whole-script Run sends equal libpg_query's
  statement ranges on six fixtures and six scripts, and the two fixtures the grammar cannot
  read (psql commands, `COPY` data) are pinned to their answers.

## m3a-f1 — a COPY is the splitter's answer (follow-up F1-a)

**Choice.** Whether a unit is a `COPY` that streams rows to or from the client is decided once,
by the splitter, on the tokens it splits by. `StmtHead::copy_stream` is set when the
statement's first significant token is the word `COPY` and a later word is `STDIN` or
`STDOUT` (any depth, any client flavor). A unit of such a statement is `UnitKind::CopyIn`
when psql's inline rows follow it, else the new `UnitKind::CopyStream` (`COPY … TO STDOUT`,
`COPY … FROM STDIN` without a terminator, a selection without its rows, a flavor without
inline rows). The Run preview (`hacivat-sql-editor`'s `sent`) and Run
(`hacivat_exec::units::refusal`) both refuse by kind only, so they cannot disagree on a
`COPY`.

**Rejected.** The two text-based copies of one rule (Task 33 restated `hacivat-exec`'s
`copy_stream` in the preview, reading "the first *word* is `COPY`"). They skipped a leading
non-word token, so `)COPY t FROM STDIN` read as a `COPY` to them and as a plain statement to
the splitter, and the preview disagreed with `resolve` (the proptest seed `cc 53f69ccc…`).

**`)COPY` and its "rows".** PostgreSQL parses a statement from its first token: `)COPY t FROM
STDIN` is a syntax error at `)` (SQLSTATE 42601; pinned on every PostgreSQL target by
`hacivat-exec`'s `docker_m3a_f1` test, which also shows the session takes the next statement
normally, so it never entered `COPY` mode). The lines after it are therefore never read as
`COPY` data by the server: they are SQL, as the splitter lexes them. In the seed they also
never run at a caret or in a whole script, because the `\.` line is a client command.

**Fails closed.** The PostgreSQL oracle's pieces carry no splitter kind, so an ambiguous region
that holds the word `COPY` anywhere is never settled by the oracle (it stays uncertain, as
before Task 23's oracle).

**Tests.** `sql-split/tests/exec_range.rs` (`a_copy_is_recognised_by_the_statement_head`,
`a_copy_selected_without_its_rows_is_never_a_plain_statement`), `hacivat-exec/tests/units.rs`
(`run_reads_a_copy_from_the_splitters_kind`, `an_oracle_region_holding_copy_stays_uncertain`),
`hacivat-sql-editor/tests/preview_truth.rs` (`the_preview_reads_copy_from_the_splitter` and
the committed seed).

## m3b-t01a — SQL seams

**Two new Core-layer crates under `crates/sql`.** `sql-ident` (identifiers, qualified names,
ASCII-only folding) and `sql-safety` (the classifier) obey every M3a rule: no runtime, no
`hacivat-l10n`, no core crate, `salsa` and `sql-sema` still forbidden. `sql-safety` is pure and
synchronous; its thread pool is `hacivat-exec::classify_pool` (R-M3-53), so the SQL layer stays
runtime-free.

**`BackendOutsideOwner` gains a `sqlparser` arm.** Each parser backend has exactly one owner
that may depend on it directly, by any edge kind: `pg_query` in `sql-oracle-pg`, `sqlparser`
(`=0.64.0`, Apache-2.0, no default features; `std`, `visitor`, `recursive-protection`) in
`sql-safety` (R-M3-54). Neither crate re-exports a backend type through `sql-safety`: the
`backend` and `visit` modules are private, and `tests/stubs.rs` checks the public lines of
`src/` for `sqlparser::` and `pg_query::`. The one `pg_query` re-export is
`sql_oracle_pg::tree::pb`, the protobuf tree the PG backend walks (Task 9).

**Classification is tied to the bytes sent (P-M3b-2).** `SafetyReport` carries
`classified_len` and `classified_hash` (XXH3-64 of the exact text classified,
`sql_safety::classified_hash`). `SafetyReport::matches_text` is the comparison the exec gate
makes before it sends a unit, so `hacivat-exec` needs no hashing crate of its own.

**Fail-closed stubs (F31).** Until their tasks land: `classify` answers `Unknown` with
`request_effects = UNKNOWN` and the pre-decision `[NotImplemented]` (Task 14); `decide` answers
`Deny([NotImplemented])` (Task 4); `gate_class` answers `Unknown` and `opens_write` `true`
(Task 4); `denied_function_names` is empty and `set_allowed` `false` (Task 3);
`sql_ident::{fold, ident_eq, parse_qualified}` change nothing, compare bytes and recognise
nothing (Task 3); `sql_split::scan_params` reports every `:`, `$` and `?` byte as an unbindable
placeholder and rewrites nothing, so Run refuses the unit (Task 6); `hv_norm1` hashes the raw
text at version 0 (Task 6); `StreamSplitter` yields one `Ambiguous` at offset 0 (Task 5);
`Lexed::checkpoint_before` answers `(0, Initial)`, a full relex (Task 5);
`sql_oracle_pg::tree::{parse_tree, scan_tokens, fingerprint}` answer `Err` (Task 9). Nothing
here is wired into Run (R-M3-52).

**`fuzz/` is its own workspace (P-M3b-15).** It is excluded from the root workspace, copies
the root's `third_party` `[patch.crates-io]` entries with `../` paths (so `pg_query` is the
vendored copy) and checks in a `Cargo.lock` generated from the root lock. Cargo warns that the
`mysql_async` and `tokio-postgres` patches are unused; they stay so a later edge cannot reach the
registry crates. `libfuzzer-sys`'s NCSA licence is recorded in Task 20's section.

**xtask stubs.** `gen-pg-visitor` (Task 9), `gen-fn-catalog` (offline `--check` only, Task 3;
the catalog read is a `hacivat-exec` Docker test, P-M3b-13), `bench-sql` and `fetch-pg-regress`
(Task 20) exit 2 and name the task that fills them.

**Data placeholders.** `sql-safety/data/` holds the TOML tables later tasks fill, each with an
`# owner: Task NN` header: `<engine>/{allow,deny,operators,types,set_allow}.toml` and
`functions.digest` (Task 3), `profiles.toml` (Task 4), `pg/statements.toml` (Task 9),
`{mysql,sqlite}/statements.toml` and `mysql/known_gaps.toml` (Task 10).

**Fix round 1.**
- **Empty is not Read.** `EffectSet::default()` is the empty set, and every mapping treats an
  empty set as `Unknown`. `GateClass` defaults to `Unknown`.
- **Fail-closed stub.** `sql_safety::sqlite_read_pragmas` is empty until Task 10. Task 18
  compares it with the guard's `SQLITE_READ_PRAGMAS`.
- **Two more ownership checks** for `BackendOutsideOwner`:
  - a declared backend dependency counts too, so an optional one that no feature turns on is
    still seen;
  - only `sql-oracle-pg` and `sql-safety` may name `sql_oracle_pg::tree`. This is a source scan
    in `check-deps`.
- **`sql-testkit`** no longer depends on `sql-safety`. It reaches `sql-oracle-pg` only through
  its `differential` feature, so the lexer's plain test loop builds neither libpg_query nor
  `sqlparser`.

## m3b-t04 — the policy table

Task 4 fills `sql-safety`'s report model: `class_of`, `merge`, `gate_class`, `opens_write`,
`decide` and the Fluent ids of every class, reason and destructive pattern.

**Every effect bit maps on purpose.** Three tables name each of the 20 effect bits once:
`COARSE_OF_BIT` (the `CoarseClass`), `GATE_OF_BIT` (the `GateClass`) and the policy's
`GROUP_OF_BIT` (a group in `data/profiles.toml`). A unit test checks each table against
`EffectSet::all()`, so a new bit without a row fails the build's tests. At run time these sets
are `Unknown`, never `Read`:

- the empty set;
- a set with a bit no table names;
- a `RiskFlags` value with a bit that has no name.

`GateClass` is declared in its total order (P-M3b-4) and derives `Ord`. Destructive reasons
raise the gate class whatever the effects say: an unsafe-DML kind raises it to at least
`DmlUnsafe`, a destructive-DDL kind to at least `DdlDestructive`. `DYNAMIC_SQL` is `Unknown`.
`ROUTINE_CALL` is `Routine` for the gate but `Unknown` for the coarse class, because a routine
body is opaque (`alg/13` test 13).

**`decide`.** The rule for each (effect group, profile) pair lives in `data/profiles.toml`,
compiled in. The loader rejects unknown and missing keys. If the table doesn't load, `decide`
denies everything. The strictest rule wins: Deny, then Confirm, then Allow. Fail-closed
choices:

- `decide` judges request-level fields as well as statements. A statement's `class` field, the
  request's class, request-level effect bits the statements don't show, and request-level flags
  each count, so a producer that leaves a field behind can't lower the decision.
- A reason is evidence of its effect group. `ExternalFile` on a bare `READ` still denies on
  read-only.
- Doubt codes deny in every profile, `Admin` included. These are the lexing, splitting,
  parsing and limit codes, `LexModeChange` and `PrivilegeChange`.
- `FnUnknown`, `OperatorUnknown`, `CastUnknown`, `DynamicSql` and `ProceduralCode` count as
  `unknown`.
- An executable comment (D-058) or a denylisted function denies on the read-only profiles and
  for an AI agent.
- A `SET_VAR` hint denies unless its variable is harmless.
- `MAX_EXECUTION_TIME` denies when its limit is 0 or can't be read.

**Harmless `SET` (P-M3b-6).** `decide` has no dialect argument, so `SafetyReport` gains
`dialect: Option<DialectId>`. Task 14's `classify` sets it, and `pre_decided` leaves it `None`.
A `SET` statement counts as a read in every profile only when all of these hold:

- its effects are exactly `SESSION_STATE`;
- it has no flag, no destructive pattern and a class no higher than `Session`;
- it has at least one reason, and every reason is `SessionState` with the variable name as its
  argument;
- `set_allowed(dialect, name)` accepts every one of those names.

Backends (Tasks 9 and 10) must emit one `SessionState` reason per `SET` target. Any other `SET`
names `SetNotAllowlisted` for each refused target. A `SET` with no dialect or no named target
is never harmless.

**Differences from `alg/13` SQL-SAFE-04's table.**

- Unbounded `UPDATE`/`DELETE` also confirms under `ddl`. That profile is a superset of
  `read_write_dml`, so it must not ask less.
- `CALL` has its own `routine` row with the `unknown` rules.
- An AI agent is refused `EXPLAIN ANALYZE` on both read-only profiles. Per the plan's test
  name, a human alone may run it there.
- A harmless `SET` is a read in every profile, not only the read-only ones, so the allowlist
  never makes a read-only profile more permissive than a writable one.
- `LEX_MODE_CHANGE` denies in every profile, as `alg/13` asks of Karagöz, because `decide` is
  shared.
- The spec's info-disclosure and resource-heavy rows have no bits in M3b. Task 3's function
  data denies the functions behind them.

**New reason codes.** The policy names every refusal, so `ReasonCode` gains nine codes for
groups that had none: `WriteData`, `SchemaChange`, `TableLock`, `AdvisoryLock`, `ExternalIo`,
`PreparedStatement`, `Notify`, `EffectsUnknown` and `Destructive`.

**Fluent.** The `safety-*` ids live in `hacivat-core.ftl` under the block `## m3b-t04-safety`.
The `safety` prefix is added to three lists, a named exception (P-M3b-T4-1):

- xtask's domain prefixes;
- its id-module list;
- `hacivat-l10n-schema::is_valid_id`.

Function, operator and cast names reach the messages as `$name`, and table names as `$table`.
Fluent isolates both with FSI/PDI. The Turkish messages carry `# Review: PO`.

**Visibility.** `effects::class_of` and `report::merge` are `pub`, not `pub(crate)` as the plan
says. The plan's integration tests call them, and P-M3b-16's report builders must merge the
way `classify` does.

**Fix round 1 (controller rulings on the review).** These rulings override the earlier text of
this section where they differ.

- **The gate reads what `decide` reads (I1).** `gate_class` used to read only the effect bits.
  It now takes the most critical of seven sources:
  - the effect bits;
  - the statement's `class` field (`Unknown` means `Unknown`);
  - its kind;
  - its risk flags;
  - its reasons, through the policy's own `reason_rule` (`reason_gate_floor`);
  - its destructive patterns;
  - an unnamed flag bit, which means `Unknown`.

  The property test `gate_and_decide_agree` holds this invariant: a gate class of `Read` implies
  `decide(ReadOnlyPlusExplain, Human)` allows. `ReadOnly` differs from it only in refusing
  `EXPLAIN ANALYZE` of a read. The gate calls that statement `Read`, because R-M3-55 says
  "class of x", so the invariant is stated against the human read-only profile (R-M3-56).
  Conversely, whatever a read-only profile allows, the gate calls `Read` or `Session`.
- **Flags (I2).** `FLAG_RULES` covers `RiskFlags::all()` and has a coverage test. Each flag's
  meaning:
  - `VOLATILE_FN` means `Unknown` (`alg/13` S-04). Producers set it only for a volatile
    function that no allowlist covers.
  - `LEX_MODE_CHANGE` and `DYNAMIC_SQL` mean `Unknown` for the gate.
  - `EXEC_COMMENT` means `Unknown` for the gate, so production confirms it. `decide` still
    denies it only on the read-only profiles and for an AI agent.
  - `EXPLAIN_ANALYZE` takes the class of the inner statement.
- **Harmless `SET` (I3).** A harmless `SET` is a read only on the two read-only profiles, and
  only for `Human`. Everywhere else a `SET` follows `alg/13`'s Session row: Deny in
  `read_write_dml` and `ddl`, Confirm in `admin`. This reverses the "read in every profile"
  rule above.
- **`EXPLAIN ANALYZE` for AI (I4).** An AI agent on `ReadOnlyPlusExplain` may run
  `EXPLAIN ANALYZE` of a read (`alg/13` :331).
- **Kinds are floors (I5).** `kind_rule` is an exhaustive match. It sets a minimum class for
  each kind that has one; `SELECT`, `VALUES`, `TABLE`, `SHOW`, `COPY`, `PRAGMA`, `Other` and
  plain `EXPLAIN` are left to their effects.

  | Kinds | Minimum class |
  |---|---|
  | `SET` | Session, judged through the harmless list even without its bit |
  | `INSERT`, `UPDATE`, `DELETE`, `MERGE` | Dml |
  | `DROP`, `TRUNCATE` | DdlDestructive |
  | `CREATE…`, `ALTER` | DdlOther |
  | `GRANT`, `REVOKE` | Admin |
  | `CALL`, `DO` | Routine |
  | `EXECUTE` | Unknown |
  | `BEGIN`, `COMMIT`, `ROLLBACK`, `SAVEPOINT` | Tx |
  | `LOCK` | Lock |
  | `USE`, `LISTEN`, `PREPARE`, `NOTIFY` | Session |
  | `EXPLAIN ANALYZE` | the inner statement's class, or Unknown |
- **`SET` targets.** `StmtReport` gains `set_targets: Vec<SetTarget { name, value }>`, filled by
  the backends for `SET`/`RESET`. The harmless check passes each target's value to the list,
  for P-M3b-T3-1 (`search_path` is harmless only when `pg_catalog` is absent or first). A
  `None` value is fail-closed. `decide` calls Task 3's `set_allowed(d, name, value)` directly
  since Task 3 merged (`search_path_value_reaches_the_list`). A `SET` that names no target is
  refused with `SessionState`, so every `SetNotAllowlisted` names its variable.
- **Minor fixes (M1–M5).**
  - **M1:** `Decision.class` rises with reason evidence.
  - **M2:** the `PRIVILEGE` bit names the new `PrivilegeGrant`, confirmed under `admin`.
    `PrivilegeChange` is only a role or authorization switch and denies everywhere.
  - **M3:** a bare `Destructive` reason is destructive-DDL evidence.
  - **M5:** `merge` adds `UNKNOWN` to the request's effects for an empty or unnamed statement.
- **Not implemented, recorded (M6–M7).**
  - **M6:** the `MAX_EXECUTION_TIME` ceiling (`alg/13` SAFE-04 step 3). `decide` has no
    ceilings input and the plan names none, so only 0 or an unreadable limit denies.
  - **M7, for M8:** an AI agent's unbounded `UPDATE`/`DELETE` follows `alg/13` step 5 here
    (Deny). The spec's L9 makes it an approvable critical class; M8's broker must reconcile
    the two.
- **The class field's gate floor (D1).** A statement's `class` field floors the gate class at
  the least gate class of its coarse class (Write → Lock, Unknown → Routine). The backends
  write `class_of(effects)`, which is `Unknown` for `ROUTINE_CALL`, so an Unknown floor would
  turn every `CALL` into `Unknown` against P-M3b-4.
  - **The price:** the gate is not monotone in the class *label* from Ddl or Admin up to
    Unknown. A READ statement labelled Ddl or Admin is `DdlOther` or `Admin`, but labelled
    Unknown it is only `Routine`. It is still monotone in *evidence*: adding bits, reasons,
    flags or destructive kinds never lowers it.
  - **No R-M3-55 decision changes because of it.** `DdlOther`, `Admin`, `Routine` and
    `Unknown` are all Confirm on production, Run elsewhere and Deny on read-only. The only
    row keyed on DDL is MySQL's implicit commit, which an Unknown statement doesn't get either.
    In the `EXPLAIN ANALYZE` row, `Routine` is stricter: it is refused, where an `Unknown`
    inner gets the D-062 wrap.
  - **Producer contract (T9, T10, T14):** every Unknown outcome must also set
    `EffectSet::UNKNOWN` or an unknown-group or doubt reason, never only the class field.
- **`SET` reasons and targets agree (re-review R1-M3).** A `SET` is harmless only when its
  `SessionState` reason arguments and its `set_targets` names are the same list, compared
  byte-exact as multisets. A reason naming a variable outside the targets is refused by that
  name.
- **The group-skip rule (re-review R1-M1).** `decide` skips a class field's group when a group
  of the same coarse class was already applied. A unit test pins what makes that safe: every
  group of a coarse class is at least as strict as that class's own group in every profile.

## m3b-t06 — parameters

**What the scan reads.** `sql_split::scan_params` lexes the unit on its own, from the initial
state, as the server receives it. Only code tokens are read. A marker inside a string, quoted
identifier, comment or dollar body is never a placeholder, and after a `COPY`'s first `;` the
rest of a unit is data. An executable comment's body is code to the server, so it is lexed and
read too. The lexer does not recognise psql meta-commands: `\set x :y` reaches the scan as an
unknown `\` followed by code. So a unit that holds any token the lexer could not read cleanly
binds nothing (fix round 1, below).

**One rule for refusal: if one placeholder cannot bind, none does.** When any placeholder
cannot bind, every placeholder is `bindable: false` and `rewritten` is `None`. Run then
refuses the unit and sends nothing. `rewritten` is `Some` exactly when there is at least one
placeholder and every one binds. Every refusal carries a diagnostic:

- `ParamInDdl`: a placeholder in `CREATE`/`ALTER`/`DROP`, unless `in_ddl` is on. The head is
  the caller's `StmtHead` or the unit's own first word, so a stale head cannot unlock DDL. An
  `EXPLAIN` counts as DDL when it holds any `CREATE`/`ALTER`/`DROP` keyword; all three are
  reserved, so none of them can be a bare column name.
- `MixedStyles`: `$n`, `?` and `:name` mixed in one unit. This includes SQLite's `?NNN` beside
  names, because the rewrite would renumber them.
- `TooManyBinds`: more than 65,535 driver slots. That is distinct names on PostgreSQL,
  occurrences elsewhere, and the largest `$n`/`?NNN` number.
- `TemplateVariable`: any template variable in the unit.
- `Unbindable`: a variant this task added, for a marker the server may read as a parameter
  that Hacivat cannot bind:
  - `?` or `:name` inside a MySQL/MariaDB executable comment;
  - `?` under `CALL`/`EXEC`/`EXECUTE` (ODBC escape semantics). Outside PostgreSQL a name
    there is refused too, because the rewrite would send it as that same `?`, and the
    rewritten text would then refuse itself on a rescan (nightly fuzz `params_rewrite`,
    m3b-fuzz controller fix). PostgreSQL names become `$k` and still bind;
  - psql `:"name"`, which substitutes an identifier: binding it would turn `WHERE :"col" = 1`
    into `WHERE $1 = 1`;
  - psql `:{?name}`;
  - `$0`, `$n` with trailing junk, and any positional with a leading zero (`$01`, `?01`). The
    server reads `$01` as `$1`, so two spellings would become two plan names for one slot;
  - any placeholder in a unit that holds a token the lexer could not read cleanly. That is an
    unknown character (psql's `\`, as in `\set x :y`, `:a\gset` and `\g`), an error or junk, or
    an unterminated string, quoted identifier, dollar body or comment (`SELECT :a '`,
    `SELECT :a /* …`). The diagnostic points at that token. This also covers a comment end
    the server decides (`AmbiguousCommentEnd`), which is flagged as an error;
  - with `pg_question_marks` on, a PostgreSQL `?` whose reading is ambiguous:
    - a `?` beside another `?`-operator (`WHERE ? ? 'k'`, `(j) ? ?`, `j ? ?|…`);
    - a `?` directly followed by a literal (`first ? 'k'`, where `first` may be a column);
    - a known `?`-operator in operand position (`a = ?-1`);
  - an SQLite `:name` while `:name` parameters are off, or a malformed SQLite variable
    (SQLite binds an unbound variable as NULL, so sending it would be silent);
  - any placeholder of a `COPY` or `PREPARE`;
  - any placeholder in a unit of several statements (a verbatim "Run as one" unit). No
    protocol binds values across statements, and the head describes only the first. A `;`
    inside a MySQL/MariaDB executable comment counts, because the server runs it;
  - a PostgreSQL operator that only contains `?` (`=?`) while `?` binds;
  - every `:`, `$`, `?`, `@` byte in a dialect with no lexer profile;
  - a placeholder whose replacement would merge with a neighbouring byte. `:'v'2.5` would
    become `$12.5`, `SELECT?` would become `SELECT$1` (one identifier), and SQLite `$a(x)1`
    would become `?1`. The replacement must have no identifier byte on either side.

**Not placeholders.** These are left as written and never reported: `::` casts, `:=`, the
jsonb and geometric `?` operators, `@`/`@@` variables, and PostgreSQL `:name` inside `[…]`
(array slices). The DBeaver prefix guard also rules out a `:` right after an identifier
character, `$`, `:`, `?`, `\`, `/` or `[`. The server reads all of these the same way whether
or not Hacivat binds. With `pg_question_marks` off, a PostgreSQL `?` in operand position gets
only a `QuestionMarkOff` hint (D-08). `ARRAY[:a]` (inside brackets) and `x/:a` (prefix guard)
get no diagnostic; the server reports a syntax error at `:`. A hint for them needs a new
`ParamDiag` variant and its UI, so it is noted for Task 24.

**Deterministic rewrite.** Only placeholder ranges change, and `edits` lists each one. On
PostgreSQL, `:name` and `:'name'` become `$k` by first occurrence, and a repeated name reuses
its `$k`. With `pg_question_marks` on, `?` becomes `$k` in text order. `$n` is unchanged. On
MySQL, MariaDB, SQLite and the generic dialect, `:name` (and SQLite's `@name`, `$name`,
`#name`) becomes `?`, with one slot per occurrence. `?` and `?NNN` are unchanged. Plan names
are the `:name`'s name (SQLite's other sigils kept: `:a`, `@a` and `$a` are three
parameters), `?k` for the k-th `?`, and a positional placeholder's own text (`$2`, `?2`).
Names compare by bytes; Turkish `İ`/`ı` never fold. The rewritten text is what is classified
and hashed (P-M3b-2). The properties check that every byte outside an edit is unchanged, that
every token outside a placeholder lexes the same, that each replacement lexes as one
placeholder token, and that rescanning the output finds the same placeholders.

**Templates (D-053).** `${var}`, `%var%` and `<var>` are detected in code only; nothing is ever
substituted. `${` is a template anywhere in code. `%var%` and `<var>` also read as arithmetic
and comparisons (`10%n%3`, `a<b>c`), so they count only in operand position. That means after
the start, an operator, `(`, `,`, `[` or an expression keyword, and before an operator,
closer, `,`, `;` or keyword. Text inside strings is data: Hacivat has no "substitute inside
strings" switch (PARAM-05/06).

**`HvNorm1` (version 1).** The text is lexed from the initial state. Whitespace and comments
are dropped. Literals, `COPY` data and parameters become `?`. A MySQL charset introducer
joins its string: always when the two touch, and across whitespace only when it names a known
character set (`_binary X'ff'`), because `_x 'a'` is a column and its alias. A psql
meta-command keeps its `\name`, and every argument up to the end of the line becomes one `?`,
so no secret survives: `\connect db u password=…` → `\connect ?`. A parenthesised list of `?`
only becomes `(?…)`, and mixed lists keep
their shape. A hint becomes `/*+…*/`. An executable comment keeps its opener and its body is
normalised as code. Keywords from the lexer's table are ASCII-uppercased (P-M3b-18).
Identifiers and quoted text stay byte-exact, with no case folding and no NFC. Tokens are
joined by single spaces, with none after `(`/`[`/`.` and none before `)`/`]`/`,`/`.`/`;`.
`hash` is XXH3-64 of the normalised text. Every keyword is uppercased, including unreserved
ones such as `NAME`, so `update` and `UPDATE` agree. alg/10's sample text `AND name = ?`
therefore reads `AND NAME = ?`.

**Corpus.** `sql-testkit/corpus/datagrip/param.toml` holds PARAM rows 01–06, 12–15 and 18–20
for PostgreSQL and MySQL, with each D-053/D-08 divergence recorded. The SQL Server row 12 runs
on both of those dialects. Because `sql-split` has no TOML dependency, the test reads the file
with a small line reader, and the file keeps to that subset.

## m3b-t03 — identifiers and function data

**Names resolve as the server resolves them, ASCII only.** `sql_ident::fold` lowers unquoted
ASCII letters on PostgreSQL (and the PG-wire dialects) and truncates every identifier to 63
bytes at a character boundary, as `downcase_truncate_identifier` does; MySQL, MariaDB and SQLite
keep the text and `ident_eq` compares it ASCII-case-insensitively. No locale casing anywhere:
`PG_READ_FİLE` folds to `pg_read_fİle`, never to `pg_read_file`. `parse_qualified` splits on
dots outside quotes (`"…"` on PostgreSQL, backticks on MySQL/MariaDB, `"…"`/backticks/`[…]` on
SQLite; doubled quotes undone; SQL whitespace (ASCII space, tab, newline, carriage return, form
feed) around a dot allowed). A Unicode space (U+00A0, U+2000–U+200A, U+3000, …) is an identifier
character to the servers' lexers, so it stays part of the name it touches:
`"\u{a0}pg_catalog.lower"` names schema `"\u{a0}pg_catalog"`, never `pg_catalog`. Vertical tab
is whitespace only on PostgreSQL 16+, so it is refused. Anything else (an empty part,
an unterminated quote, an operator character, PostgreSQL's `U&"…"`) is `None`, which callers
treat as unknown. Rejected: Unicode case folding (the Turkish-i lookalike would match a denied or
allowed builtin).

**`ident_eq` is not a server-equivalence test for MySQL tables or non-ASCII columns.** It is
ASCII-case-insensitive for every MySQL/MariaDB/SQLite identifier. It does not model MySQL's
`lower_case_table_names` (table names may compare by bytes) or its Unicode (`general_ci`)
column-name comparison (`É` and `é` are one column to MySQL, two here). Callers that must match
a table exactly (the type-to-confirm name, destructive-target matching: Task 15) compare bytes
themselves.

**`lookup_fn`: deny by bare name first, allow only exact builtins.**
- A call whose last name part, ASCII-lowercased, is on the dialect's `deny.toml` is
  `Denied(group)` in any schema, quoting or server version (`alg/13` SAFE-03 step 2: a user
  function named like a denied builtin is denied too). Dialects without data (Generic, SQL
  Server, ClickHouse, Oracle) read every engine's deny list; PG-wire servers read PostgreSQL's.
- A call is `Allowed` only when it names a builtin the way the server would resolve it:
  unqualified, or `pg_catalog.`-qualified on PostgreSQL, folded; on MySQL, MariaDB and SQLite
  unqualified and unquoted, ASCII-case-insensitively. The row must be `reviewed = true` and its
  version gate (`since` inclusive, `until` exclusive) must hold. Everything else is `Unknown`,
  including every call on a dialect without reviewed data. Arity is not read (every overload of
  a name shares its row).
- **Nothing is proven below the probe floor (fix round 1, I2).** Each engine's `allow.toml`
  records `probe_floor`, the oldest server the catalog read saw: PostgreSQL `14` (builtins change
  only in major releases), MySQL and MariaDB the exact `VERSION()` of their oldest line (they add
  builtins in patch releases), SQLite the bundled library's version (the app always runs it). A
  row without `since` holds only from the floor on. A known older server, or no floor at all,
  answers `Unknown`, because a builtin missing there could be a user function of the same name:
  MySQL resolves an unqualified non-builtin to a stored function of the default database, and
  PostgreSQL resolves it through `search_path`. An unknown version holds a row only when it holds
  on every server from the floor on (its `since` is at or below the floor, and it has no
  `until`). Hand `since` gates below the floor come from the engines' change histories:
  - MySQL: every row `8.0.11` (8.0 GA), except
    - `FORMAT_BYTES`, `FORMAT_PICO_TIME`, `PS_CURRENT_THREAD_ID`, `PS_THREAD_ID`: `8.0.16`;
    - `JSON_OVERLAPS`, `JSON_SCHEMA_VALID`, `JSON_SCHEMA_VALIDATION_REPORT`: `8.0.17`;
    - `JSON_VALUE`: `8.0.21`;
    - `ST_FRECHETDISTANCE`, `ST_HAUSDORFFDISTANCE`: `8.0.23`;
    - `ST_COLLECT`, `ST_LINEINTERPOLATEPOINT`, `ST_LINEINTERPOLATEPOINTS`, `ST_POINTATDISTANCE`:
      `8.0.24`;
    - `ST_LATITUDE`, `ST_LONGITUDE`: `8.0.12`;
    - `ST_TRANSFORM`: `8.0.13`.

    Rows whose first release is uncertain keep no hand gate and hold only from the floor:
    `STATEMENT_DIGEST`, `STATEMENT_DIGEST_TEXT`, `GEOMCOLLECTION`.
  - MariaDB: every row `10.6.0`, except `ADD_MONTHS`, `ROWNUM`, `SYS_GUID` and `TO_CHAR`
    (`10.6.1`). Rows the probe gated on a later line (`10.11`, `11.4`) keep that gate.
  - PostgreSQL: none (below 14 is below the support floor; such a server, accepted with
    `allow_unsupported_server`, gets `Unknown` for every builtin).
- `operator_known` and `cast_known` count only reviewed rows with no version gate. Word operators
  (`LIKE`, `DIV`, `BETWEEN`, `IS`, …) match ASCII-case-insensitively; symbols match exactly.
  Casts drop type modifiers and (PostgreSQL) array brackets, collapse whitespace, lower ASCII
  letters and strip a `pg_catalog.` qualifier; another qualifier is unknown. PostgreSQL's interval
  field qualifiers (`interval day to second`) read as `interval`, the quoted `"char"` as `char`;
  MySQL's `CHAR(n) CHARACTER SET x` reads as `char`. Not covered, so unknown: MySQL's `… ARRAY`
  (multi-valued index casts) and every other quoted or qualified type name.
- **`set_allowed(d, name, value)`** is P-M3b-6's list exactly (`data/<engine>/set_allow.toml`),
  whole names ASCII case-insensitive; SQLite and every other dialect allow no `SET`. MariaDB has
  no `max_execution_time` (it calls it `max_statement_time`); the PO list keeps the MySQL name, so
  that `SET` is simply refused there (the safe side). **PostgreSQL `search_path` is harmless only
  while `pg_catalog` resolves first (P-M3b-T3-1):** `set_allowed` is true only when `value` is
  given and `pg_catalog` is absent from the list (the server then searches it first) or is its
  first schema. `None` and a value that does not parse are refused. The value is the text after
  `TO`/`=`, read as PostgreSQL reads a `search_path` list:
  - an unquoted name folds to ASCII lower case (`PG_CATALOG` is `pg_catalog`);
  - a `"quoted"` name keeps its exact text (`"PG_CATALOG"` is another schema);
  - a `'string'` is one schema with that exact text, as `GUC_LIST_QUOTE` makes it, so
    `'public, pg_catalog'` is one schema named `public, pg_catalog`.

  The other variables ignore `value`. The classifier passes the value of every
  `SET search_path` (Tasks 9 and 14).

**Where the rows come from (P-M3b-13).** `hacivat-exec/tests/gen_fn_catalog.rs`
(`#[ignore = "docker"]`, `HACIVAT_GEN_FN_CATALOG=1`, through the wrapper on `--set full`) reads
`pg_proc`, `pg_operator` and `pg_type` of `pg_catalog` (OID < 16384) on PostgreSQL 14–18 with
read-only queries, `pragma_function_list` of the bundled SQLite, and prepares `SELECT <name>()`
for each name of the hand-curated `data/mysql/manual-index.txt` on MySQL 8.0/8.4 and MariaDB
10.6/10.11/11.4 (prepare only, nothing runs; 1305/1630 mean "no such function"; never
`mysql.help_*`, GPL content). It writes candidates, all `reviewed = false`, and the reasons for
every name it leaves out, to the Docker artifacts; it never edits `data/`. A PostgreSQL function
is a candidate when every overload is a function, aggregate or window function, `IMMUTABLE` or
`STABLE`, in `internal` or `sql`, not `SECURITY DEFINER`, not denied and not one whose text is
SQL or a server path; an operator when no implementation is volatile or denied; a type when it
is a base, domain, enum, range or multirange type outside the array category with a non-volatile
input function. A name on a non-contiguous run of lines, or a candidate on one line and not on
another, is left out.

**Row sources.** `source` names where a row came from:
- `pg_proc@pgNN`, `pg_operator@pgNN` and `pg_type@pgNN`: the PostgreSQL catalog read, on line
  `pg17`, or the newest line the row was read on when it is absent from 17;
- `manual-index`: `data/mysql/manual-index.txt`, probed per line;
- `pragma_function_list`: the bundled SQLite;
- `manual`: a hand row.

The test `every_row_names_its_source_and_review_state` holds this vocabulary per engine.

**The review.** Every candidate row was read by name and flipped by hand. Counts after fix
round 1:
- PostgreSQL: 2,462 function candidates (2,411 reviewed, 51 left unreviewed) plus 21 hand rows;
  74 operators; 80 types plus 20 SQL-standard spellings.
- MySQL: 367 names (360 reviewed).
- MariaDB: 387 names (382 reviewed).
- SQLite: 110 names (107 reviewed).

Operators and cast targets of MySQL, MariaDB and SQLite are hand rows. Left unreviewed (so
`Unknown`, which the read-only profiles deny):
- **Information disclosure.** `alg/13` INFO_DISCLOSURE has no deny group, so the line is drawn
  here (fix round 1, M6). A function is withheld when it reveals one of these about the server
  or about other sessions:
  1. other sessions' activity or connection details;
  2. server settings values, or the server's build or version strings;
  3. the server's network addresses;
  4. server file-system paths or directory contents;
  5. replication peers, slots and subscriptions.

  On that basis the following are withheld:
  - `current_setting`, `pg_show_all_settings`, `pg_config`, `version`;
  - `inet_server_addr`/`_port`;
  - `pg_tablespace_location`, `pg_tablespace_databases`, `pg_relation_filepath`;
  - `pg_stat_get_activity`, `pg_stat_get_backend_*`, `pg_stat_get_progress_info`;
  - `pg_stat_get_wal_senders`, `pg_stat_get_wal_receiver`, `pg_stat_get_subscription`,
    `pg_get_replication_slots`, `pg_stat_get_replication_slot`;
  - MySQL/MariaDB `VERSION`, MySQL `ROLES_GRAPHML` and `ICU_VERSION`.

  Information about the caller's own session, about catalog objects, or aggregate statistics
  stays allowed:
  - `inet_client_addr`, `pg_backend_pid`, `CONNECTION_ID`;
  - `pg_relation_filenode` (a number, not a path), `pg_available_extensions`;
  - `pg_postmaster_start_time`, `pg_conf_load_time`;
  - the per-table and per-database `pg_stat_get_*` counters.

  SQLite's library information (`sqlite_version`, `sqlite_compileoption_*`) describes the
  bundled library on the user's machine, not a server, so it is outside the line.
- hidden reads of a relation named by a value: `table_to_xml`, `table_to_xmlschema`,
  `table_to_xml_and_xmlschema`;
- a type's input run for a type named by value (a domain's CHECK can call a user function):
  `pg_input_is_valid`, `pg_input_error_info`, `domain_in`, `record_in`, `array_in`, `range_in`,
  `multirange_in`, and (fix round 1, I3) the JSON-to-record coercions `json_populate_record`,
  `json_populate_recordset`, `jsonb_populate_record`, `jsonb_populate_recordset`,
  `jsonb_populate_record_valid`, `json_to_record`, `json_to_recordset`, `jsonb_to_record`,
  `jsonb_to_recordset` (they coerce into the record's column types; `populate_domain` runs the
  domain's CHECK);
- the language validators (`fmgr_c_validator` loads a shared library) and their two siblings;
- session state or server files: MySQL/MariaDB `LAST_INSERT_ID` (with an argument it sets the
  session value), MariaDB `BINLOG_GTID_POS`, `DES_ENCRYPT`, `DES_DECRYPT`;
- resource and host callbacks on SQLite: `randomblob`, `zeroblob`, `sqlite_log`;
- MySQL keywords the probe answered with a syntax error but that are no functions in 8.x:
  `CONTAINS`, `PASSWORD`, `SRID`.

**Hand rows, `source = "manual"` (P-M3b-18).** Volatile or stable in `pg_proc`, so the generator
never proposes them, but pure for a read: `random`, `clock_timestamp`, `gen_random_uuid`, `now`,
`timeofday`, `random_normal` (16+), `array_shuffle` and `array_sample` (16+), `uuidv4` and
`uuidv7` (18+); `timezone` (`AT TIME ZONE` parses to it; volatile only because `timetz` reads
today's date); the size reads `pg_relation_size`, `pg_table_size`, `pg_indexes_size`,
`pg_total_relation_size`, `pg_database_size`, `pg_tablespace_size`; `pg_partition_tree` and
`pg_partition_ancestors`; the `TABLESAMPLE` methods `system` and `bernoulli` (their handlers take
`internal`, so SQL cannot call them). The deny lists and the harmless-`SET` lists are hand rows
too: PostgreSQL's covers the `alg/13` catalogue and all 27 names of
`hacivat_guard::PG_NON_TRANSACTIONAL_FUNCTIONS` (Task 18 tests the equality); MySQL/MariaDB
`SLEEP`, `BENCHMARK`, `LOAD_FILE`, the lock functions, the source-position waits, `sys_exec`/
`sys_eval`, and MariaDB's `NEXTVAL`/`SETVAL`/`LASTVAL` (one rule with Task 10's pre-scan,
P-M3b-8); SQLite `load_extension`, `readfile`, `writefile`, `edit`, `fts3_tokenizer` (the
guard's authorizer list).

**Residual risks, covered by the server (L3–L6) and the catalog (M4).**
- An unqualified PostgreSQL call is assumed to reach `pg_catalog` first. Ruling P-M3b-T3-1: a
  read-only session's `SET search_path` is harmless only when `pg_catalog` is absent from the new
  list or first in it, and `set_allowed` checks the value (above). A role's or database's default
  `search_path`, or a connection option, can still list `pg_catalog` after a writable schema. The
  controller has routed a connect-time check of that to Tasks 14 and 18 (review M4).
- A builtin operator symbol is known for all its overloads: a user operator of the same symbol
  over user types is not seen without the catalog.
- Implicit calls (domain CHECKs, column defaults, views) are not assessed without the catalog
  (`alg/13` SAFE-03 step 6).
- Two cast paths bypass `cast_known` (fix round 1, M3):
  - **A user-defined cast from a user type.** `x::text`, where `x`'s type has
    `CREATE CAST … WITH FUNCTION`, calls that function, though the target `text` is a builtin.
  - **A temporary type that shadows a builtin type name.** `pg_temp` is searched before
    `pg_catalog` for types, so a session-created temporary table named `int4` shadows the cast
    target `int4`. Creating one needs a transaction that is not read-only.

  Both are seen only with the catalog (M4); the read-only transaction (L3) still blocks writes.
- MariaDB answered "no such function" for the zero-argument probe of `POINT`, `LINESTRING`,
  `POLYGON` and the `MULTI…` constructors, so those calls are `Unknown` there (too strict, not
  too lax).

**Fail closed.** A data file that does not parse loads as empty (every lookup `Unknown`/`false`;
`compiled_tables_parse` keeps that from shipping); a deny row denies whatever its review state;
a denied name is removed from the allow map whatever `allow.toml` says.

**Freshness (R1-M3).** `data/functions.digest` holds `xxh3-64:<16 hex>`: XXH3-64, seed 0, over
the 21 files of `DIGEST_FILES` in order (`pg`, `mysql` with `manual-index.txt`, `mariadb`,
`sqlite`; each `allow`, `deny`, `operators`, `types`, `set_allow`), each as its path, `\n`, its
byte length, `\n` and its bytes with CRLF read as LF. `sql-safety` and `xtask gen-fn-catalog`
each implement it (xtask takes no SQL crate); xtask's test compares its list with the one
between the `digest-files` markers of `functions/data.rs`, and both crates pin the same known
answer. `cargo xtask gen-fn-catalog --check` exits 1 on a stale digest and `--write` refreshes
it; `cargo test --workspace` runs both freshness tests.

**Tests.** `sql-ident/tests/fold.rs`; `sql-safety/tests/functions.rs` and
`tests/set_allow.rs`; the unit tests of `functions/{mod,data}.rs`; `xtask` `gen_fn_catalog`
tests; the candidate rules of `hacivat-exec/tests/gen_fn_catalog.rs` run without Docker.

## m3b-t05 — incremental analysis

**Relex (SQL-LEX-03).** `sql_lexer::relex` restarts at an exact point before the edit: the
start of the edit's line when the old lexing has a token there, else the last checkpoint
(`Lexed::checkpoint_before`: token starts at a line start, lexed in `Initial`, not at a
byte-order mark, about every 2 KiB), else offset 0 in the lexing's start state. It lexes the
whole new text with one cursor from there and stops at the first token start at or after the
edit's end whose old position is a token start too; the tokens after it are the old ones,
moved. That is exact because the lexer never looks behind a token's start (the byte-order-mark
rule reads the absolute offset, which one cursor over the whole text keeps). An edit that
touches a client command, a `DELIMITER` line or a lexical-mode setting relexes to the end on
purpose and says so (`RelexDelta::full`, R-M3-65). Checkpoints are a lookup aid: two lexings
that differ only in them are equal.

**Resplit (SQL-SPLIT-05).** `SqlDocument::apply` turns a batch into one change (the common
prefix and suffix of the two texts), relexes, and splits again only a window `[A, B)` between
two *anchors*: line starts where the structural pass carries nothing forward but the client
delimiter (no statement open, no `COPY` data due, only white space since the last item, client
command or data, no byte-order mark). The window's split replaces the old items between the
anchors; the items after `B` keep their `StmtKey`s and move. A window whose split does not end
as the old pass stood at `B` (a statement or a `\copy` still open, another delimiter, another
psql `\if` depth, an unterminated construct) grows, and last runs to the end of the text. The
whole pass runs again instead when something reaches across every window: the stability rule
of an unterminated construct before it, an executable comment or hint with an ambiguous end
before `B`, the MySQL stray-`END` backstop in or after the window, a psql `\if` branch at `A`,
or a restart at a byte-order mark (the pass reads one there as white space when it lexes
again, as text when the document's lexing has a token there: an M3a inconsistency the window
cannot reproduce, so it is left to the whole pass). The property
`incremental_resplit_equals_full_split` checks every answer of the document (lexing, both
splits, `split_start_at`, `selection_cuts`) against one built from the new text, over scripts
with `$$` bodies, `COPY` data, psql commands, MySQL executable comments and client delimiters.

**Speed (R-M3-9).** The previous revision's text and lexing are written over by the next
`apply` once no snapshot holds them (`Lexed::clone_from` reuses the arrays): copying a 2 MB
script's lexing into fresh pages on every keystroke cost more than the relex itself. The
worker keeps its document between jobs and applies the change between the two texts (one
comparison of the old text with the rope) instead of rebuilding (R-M3-22 stays: nothing of
this runs on the UI thread).

**Lexer follow-ups.** (a) A body the server runs reads `x'…'` and `b'…'` as raw literals
(`BodyReading::RawQuoted`), as the lexer reads them in code (ledger 200). (b) The document is
lexed with its client flavor (`lex_with_client`): a psql or mysql-client backslash command is
one `ClientCommand` token whose argument ends at the end of its line (psql: or at a `\\`
outside single quotes), as the splitter's pre-pass reads it, so a quote in the argument
(`\echo don't`) no longer makes the rest of the file a string in the document's lexing (ledger
274). That removes the second cost of the m3a-t13 section for backslash commands; `DELIMITER`,
`source` and sqlite3 `.cmd` lines count only at statement start, which the lexer cannot know,
and keep it.

**`StreamSplitter`.** It holds the text from the last anchor, splits it, and gives out the
items before the latest anchor that later text can no longer change: before an executable
comment with an ambiguous end, outside a psql `\if` branch and, on MySQL/MariaDB, before the
last block-tracked statement (a later stray `END` refuses back to it; with none held, nothing
is given out before the end of the stream). Fed in any chunking, it yields the execution split
of the whole script. It splits the held text again whenever that has doubled since a split
that gave out nothing (O(n) overall). A statement still open past `STREAM_STATEMENT_MAX` is
`TooLong` and ends the stream: its end is never looked for. No consumer until M4b.

**Fix round 1.**
- **Checkpoints after a relex (C1).** A checkpoint is exact only where the token before it
  cannot look past it: at a line start. `relex` keeps the old checkpoints before its restart
  point (their line feed lies before the edit) and those *after* the old resync point (the
  byte before each is at or after the edit's end, in the unchanged suffix). It used to keep
  the one *at* the resync point too, and when the edit ends exactly there (a line joined to the
  checkpointed line, a blank inserted at it) the byte before it is new text: the next relex
  restarted there and lexed `U` `&'`, `-` `- ` or `$` `fn$` apart. In the whole-pass fallback
  that lexing became the split Run reads. That checkpoint is now dropped; `restart_point` also
  refuses a checkpoint that is not a line start (debug assertion; the text's start otherwise).
  The tests check every checkpoint after every edit (`tests/support/edits.rs`,
  `checkpoints_hold`), over seeded runs of up to eight edits on scripts up to 16 KiB, biased to
  end at checkpoints, line starts and statement starts; T20's `relex_equivalence` fuzz target
  takes the same generator (`Rng::from_bytes`).
- **The tail-relex signal (M4)** reads the first word of the touched lines: `DELIMITER`, or
  `SET` with `sql_mode` / `standard_conforming_strings` on the line. `SELECT @@sql_mode` no
  longer relexes to the end on every keystroke. The signal never matters for exactness.
- **Open items (routed by the controller).**
  - *The stream holds unbounded text on MySQL/MariaDB.* With no block-tracked statement held,
    `StreamSplitter` gives out nothing before `finish` (a later stray `END` would refuse back to
    the script's start), so a plain dump is held whole in memory: the 64 MiB cap bounds one open
    statement, not the held text. This must be settled before M4b wires "Run as script".
  - *`DELIMITER`, `source` and sqlite3 `.cmd` arguments* still make an odd quote cost the rest
    of the document's lexing (follow-up (b) covers backslash commands only).
  - *A byte-order mark at a restart* (right after a client command): the splitter reads it as
    white space when it lexes again from there, as text when the document's lexing has a token
    there. The fast path declines it; the sound fix is a lexer entry that lexes a slice whose
    offset 0 is not a document start. `StreamSplitter` splits without the document's lexing, so
    there "Run as script" can split differently from the editor's preview: the same fix closes
    both.
- **Typing figures beside R-M3-9** (release, gen-sql 50k lines; recorded, not budgeted): B3's
  phrase typed and erased at the end of line 25,000 (its `'İzmir'` opens a string mid-file)
  p50 0.4–0.5 ms, p95 2.2–2.7 ms, max 22–121 ms over three runs (the keystrokes that
  leave the rest of the file inside a string take the whole pass); typing in the middle of a
  100,000-character line p50 5 ms, p95 6–8 ms (no line starts there: the relex and the window cover the line); in a
  1 MiB one-line script p50 47 ms (the whole text, as in M3a). All of it runs on the worker.

## m3b-t10 — interim backend

Task 10 fills the interim classifier backend for MySQL, MariaDB and SQLite (R-M3-54):
`sql-safety/src/backend/{interim,prescan}.rs`, the statement tables
`data/{mysql,sqlite}/statements.toml` (MySQL's serves MariaDB), `data/mysql/known_gaps.toml`, the
SQLite read-pragma list (`pragmas.rs`) and the read corpora `sql-testkit/corpus/read/*.sql`.

**Pipeline per statement range.** Our lexer reads the range first; a lexing error is
`LexError`. Each executable comment is then read at every **version threshold**: with `k`
distinct gate versions there are `k + 1` readings, an unversioned `/*!` is always active, and
an `AmbiguousCommentEnd` comment adds its running reading (the end a server that runs the body
sees). Readings are built by blanking bytes with spaces, so every offset stays the source's.
More than `Limits.max_exec_comment_views` (16) readings is `TooComplex`. On a MySQL connection a
MariaDB `/*M!` comment is read as a view too: MySQL skips it, but a MariaDB server behind a MySQL
profile runs it, and the most dangerous reading wins. Each reading must:

1. lex cleanly again;
2. **agree** with `sqlparser`'s tokenizer: every byte is code, quoted text or trivia for both,
   and every quoted token has the same extent. Spans are mapped from `sqlparser`'s 1-based line
   and character column through `LineIndex`. Code tokens may split differently (`@v` is one
   token for us and for `sqlparser`, `x'0A'` keeps its `x` as code); a string, identifier or
   comment boundary may not differ. A tokenizer error where our lexer read the text is also a
   disagreement. Either is `ParserDisagreement`;
3. hold the same number of statements for both (else `ParserDisagreement`; more than one is
   `MultiStatement`);
4. parse in strict mode: `MySqlDialect` or `SQLiteDialect`, no trailing commas, recursion
   limit 50 (`TooComplex` at the limit). A failure is `ParseError`, except for the narrow
   P-M3b-35 grammars below.

The walk is `sqlparser`'s derived `Visit`. It maps every statement, top-level or nested,
through the table and adds what the tree shows:

- locking clauses and `SELECT … INTO` (variables are `SESSION_STATE`, a table is DDL);
- data-modifying CTEs and `EXPLAIN ANALYZE`;
- every function call, in expressions and in table functions, through Task 3's `lookup_fn`
  (deny list, then the reviewed builtins with their probe floors), then the profile's
  allowlist, then the catalog (volatile is `VOLATILE_FN`, S-04);
- touched objects;
- the SAFE-07 destructive patterns: no `WHERE`, an always-true `WHERE`, `LIMIT` without
  `ORDER BY`, a join without a condition, `DROP`, `TRUNCATE`, and `DROP COLUMN`, a dropped
  constraint or a type change in `ALTER`. The inner statement of a plain `EXPLAIN` adds its
  effects but no destructive pattern (it does not run).

The lexer pre-scan inventory, on each reading:

- a denied `word(` or `"quoted"(` call, by bare name, in any schema or quoting;
- `INTO OUTFILE|DUMPFILE|@var`, `FOR UPDATE|SHARE`, `LOCK IN SHARE MODE`, `:=`, `HANDLER`,
  `XA`, `LOAD DATA|XML` and `RETURNING`;
- the P-M3b-8 MariaDB forms: `NEXT|PREVIOUS VALUE FOR`, `NEXTVAL(`, `LASTVAL(`, `SETVAL(`,
  `seq.nextval`, `FOR SYSTEM_TIME`, `BEGIN NOT ATOMIC`;
- SQLite's `ATTACH`, `DETACH`, `VACUUM [INTO]`, `REINDEX` and `CREATE VIRTUAL TABLE`;
- client commands (`DELIMITER`, `SOURCE`, `SYSTEM`, `\…`, sqlite3's `.commands`) and
  unreadable tokens;
- `SET_VAR` and `MAX_EXECUTION_TIME` hints.

The readings are then **unioned**: effects, flags, reasons, destructive patterns and targets,
with the kind of the most critical reading by `gate_class`. Any doubt code (`reason_rule`
`DenyAlways` or the `unknown` group) adds `UNKNOWN` and makes the class `Unknown`. The class
field never carries an Unknown outcome on its own (the T4 producer contract).

**Grammars of our own.**
- **`SET` (MySQL, MariaDB).** One `SetTarget` and one `SessionState` reason per assignment,
  with the name as written: quotes removed, the `@@session.`/`@@global.` scope stripped, a user
  variable kept as `@v`. The value is kept as written. Targets are de-duplicated by the name's
  byte range, so the two lists always match. When two readings disagree on a value, the value
  is `None`. `GLOBAL`, `PERSIST`, `PERSIST_ONLY`, `@@global.` and `@@persist.` add `ADMIN`.
  `sql_mode`, `character_set_client`, `character_set_connection` and `collation_connection`
  set `LEX_MODE_CHANGE`. The special forms carry no target:
  - `NAMES` and `CHARACTER SET` set `LEX_MODE_CHANGE`;
  - `PASSWORD` and `DEFAULT ROLE` are `PrivilegeGrant`;
  - `ROLE` is `PrivilegeChange`, the only role switch;
  - `TRANSACTION` is `TXN_CONTROL`;
  - `RESOURCE GROUP` is `ADMIN`.

  A `SET` the grammar cannot read is `SESSION_STATE` with an argument-less `SessionState`, never
  harmless.
- **`PRAGMA` (SQLite).** It is a read only without an argument for a `sqlite_read_pragmas()`
  name (the guard's 20), or with one name argument for the six introspection pragmas. Every `=`
  form and every other pragma is `ADMIN` (`AdminControl`). `sqlparser` is not asked: it rejects
  `PRAGMA table_info(t)`.
- **Narrow reads (P-M3b-35).** These apply only where `sqlparser` rejects the form:
  - `SHOW <words> [LIKE … | WHERE …]` with no call, no subquery, no variable and no `:=`;
  - `DESCRIBE <qualified name> [<column or pattern>]`;
  - `EXPLAIN|DESCRIBE [FORMAT = w] <statement>`. Its inner statement is blanked out of the
    reading and classified on its own (depth ≤ 2), and `ANALYZE` never takes this path.

**Choices.**
- **Sleep has no bit.** A denied `Sleep` call adds only `FnDenylisted`, so `SELECT 1 /*!99999 ,
  SLEEP(100) */` is `Read` with `EXEC_COMMENT`, as `alg/13` test 22 says. The gate is `Unknown`
  and read-only denies it. Every other deny group maps to its bits: file I/O is `EXTERNAL_IO`,
  advisory locks `ADVISORY_LOCK`, sequences `SEQUENCE` and dynamic SQL `UNKNOWN`.
- **`EXPLAIN` without `ANALYZE` carries its inner statement's effects** (S-08: an EXPLAIN of a
  non-read is not a read), but no destructive pattern.
- **`SELECT @v := 1` is `Session`.** `alg/13` S-13 allows it on read-only with a flag. M3b has
  no `USER_VAR_ASSIGN` flag, so read-only denies it (known gap).
- **Information disclosure is Unknown** (fix round 1, I3, which replaces the first version's
  `permissive` gap). See the fix-round-1 notes below.
- **`sql_mode=ORACLE` on MariaDB is `UnsupportedDialect`.** No interim parser reads that
  grammar.
- **A lone CR in a reading is `ParserDisagreement`.** `sqlparser` counts only LF as a line
  break, while `LineIndex` also counts a lone CR.
- **Harness entry.** `sql_safety::classify_interim(&str, &ClassifyCtx) -> SafetyReport`
  (`#[doc(hidden)]`, a fenced named exception in `lib.rs`) splits in execution mode, analyses
  each strict range and merges. It is the entry for Task 10's tests and corpus; Task 14's
  `classify` is the production entry. No `sqlparser` type is public:
  `no_sqlparser_type_in_the_interim_public_api` checks every `pub` line of the backend and the
  one re-export.

**Known gaps** (`data/mysql/known_gaps.toml`, each row asserted by
`known_gaps_each_have_a_test`):
- **False denials:** the `MOD` operator, MySQL's `TABLE t`, `CAST … CHARACTER SET`,
  `EXPLAIN EXTENDED`, `EXPLAIN FOR CONNECTION`, `CHECKSUM TABLE`, MariaDB's
  `LIMIT ROWS EXAMINED`, SQLite's table-valued functions (not on Task 3's allowlist),
  `ISNULL`/`NOTNULL`, `AS MATERIALIZED`, `PRAGMA x = name`, and a lone CR.
- **Stricter than `alg/13`:** `LOCK IN SHARE MODE`, `INTO OUTFILE`, `LOAD DATA` and
  `VACUUM INTO` are `Unknown` because `sqlparser` rejects them; the pre-scan still names their
  bits. `SELECT @v := 1` is the S-13 gap above.
- **MariaDB-only forms (P-M3b-8):**
  - Accepted by `sqlparser`: `NEXTVAL`, `SETVAL`, `LASTVAL`, `RETURNING`, and `/*M!` read as a
    plain comment.
  - Rejected by `sqlparser`: `NEXT VALUE FOR`, `PREVIOUS VALUE FOR`, `FOR SYSTEM_TIME`,
    `BEGIN NOT ATOMIC` and `sql_mode=ORACLE`.

  None is `Read` at the gate, and each is denied on read-only.

**Read corpus.** `sql-testkit/corpus/read/{mysql,mariadb,sqlite,pg}.sql` hold 326, 330, 312 and
304 Hacivat-authored reads over the `datagrip/13` §3.1 seed schema. They include
`SHOW`/`DESCRIBE`/`EXPLAIN` and the read `PRAGMA`s. The interim backend calls every MySQL,
MariaDB and SQLite entry `Read`: zero false denials, each allowed on both read-only profiles
and `Read` at the gate. The PostgreSQL file is Task 9's and Task 14's; here each entry is only
checked to be one statement that libpg_query parses.

**Tests.** `sql-safety/tests/interim.rs` (27) and `tests/read_corpus.rs` (4, plus the
`#[ignore = "perf"]` budget test on the perf line); the unit tests of `backend/{interim,
prescan}.rs` and `pragmas.rs`. `tests/data/safe06_interim.toml` holds the offline run A rows
M1–M19 and L1–L9; Task 18 replaces it with the bypass TOML.

**Fix round 1 (review of Task 10).** These rulings override the text above where they differ.

- **Skipped readings (C1).** Every executable comment a server may skip is also read with the
  comment removed. A MariaDB `/*M!` without version digits on a MySQL profile used to be read
  only as code. Its one running reading now has the version `NEVER_ON_MYSQL` (`u32::MAX`), so
  the threshold views always include the skipped reading as well. Each comment now carries a
  list of readings, each with its own opener, end and version:
  - MySQL's six-digit gate is read both as five digits plus a body digit and as six digits
    (M7);
  - an ambiguous end adds the running end;
  - a version gate adds the skipped reading.

  The union of readings is the classification. The views cover an unknown server version, a
  version below each gate and a version above it, whatever version is known.
- **The reading cap (C2).** The number of readings is
  `(distinct versions + 1) × Π readings per comment`, counted with checked arithmetic, and
  counting stops as soon as it passes `max_exec_comment_views`. Past 16, the statement is
  `TooComplex` before any reading is built, with no loop over readings. Readings are then
  enumerated with a mixed-radix counter that the bound limits. 62, 63, 64 and 200 ambiguous
  comments are `TooComplex` within the test's time bound, in debug and in release.
- **`SET` (I1).**
  - `@@global.`, `@@persist.` and `@@persist_only.` take dotted component names (`@@global.validate_password.length`).
  - A `SET` the grammar cannot read keeps the targets it read and is `Unknown`, with `ParseError` and `UNKNOWN`.
  - It is also `ADMIN` when any `GLOBAL`, `PERSIST` or `PERSIST_ONLY` word, or any `@@global`/`@@persist` scope, appears anywhere in it.
- **Constant predicates (I2).** SAFE-07's `AlwaysTrue` uses a shared, parser-free rule in
  `destructive.rs` (`Predicate`, `always_true`), a named exception in Task 4's file.
  - **How it decides.** It evaluates three-valued logic over literals: `NULL IS NULL`, `NOT FALSE`, `TRUE`, `1 = 1`, `'a' = 'a'` and `… OR TRUE` are `AlwaysTrue`. An expression that reads nothing of the row but whose value the rule does not model (`1 + 1 = 2`, a user variable, a bound parameter) counts as always true too, the safe direction. FALSE or NULL for every row, or anything that reads the row, is not.
  - **Strings** compare as equal only when their bytes are equal; any other pair is left to the server's collation, which also counts as constant.
  - **Backends.** The interim backend maps `sqlparser` expressions to `Predicate`. Under ANSI_QUOTES, `"a"` is a column. Task 9 maps PostgreSQL's tree the same way (routed carry).
- **Information disclosure (I3, controller ruling; PO list).** These are `Unknown` (an
  `EffectsUnknown` doubt naming the form) and are denied on read-only. M3b has no
  `INFO_DISCLOSURE` bit, and this matches Task 3's line for `version()` and `current_setting`.
  - The forms: `SHOW [FULL] PROCESSLIST`, `SHOW ENGINE …`, `SHOW {REPLICA|SLAVE|MASTER} STATUS`, `SHOW ALL {REPLICAS|SLAVES} STATUS`, `SHOW BINARY LOG STATUS`, `SHOW REPLICAS`, `SHOW SLAVE HOSTS`, `SHOW {BINLOG|RELAYLOG} EVENTS`, MariaDB's `SHOW {EXPLAIN|ANALYZE} FOR <connection>`, and `SHOW GRANTS FOR` another account.
  - Still reads: `SHOW GRANTS`, `SHOW GRANTS FOR CURRENT_USER[()]` and `SHOW ENGINES`.
  - The corpus drops these forms, and the `permissive` gap is gone.
- **Minors.**
  - `CALL` is always `FnUnknown` with `UNKNOWN`: a procedure is never a builtin function. Its deny-list effects are kept.
  - A query whose body is a data change (`WITH … DELETE`) has that change's kind.
  - MariaDB's quoted pseudo-column ``seq.`nextval` `` is `SEQUENCE`.
  - A golden test pins `sqlparser` at `=0.64.0` and checks the `Debug` text the walk reads: variant names, `Join(None)`, `CrossJoin(None)` and `SetDataType`.
  - The read corpus now also runs at MySQL 8.0.12 and 8.4.0 and at MariaDB 10.6.0, with zero false denials. It gained 8 MariaDB-specific reads: `seq_1_to_n`, `OFFSET … FETCH`, `INTERSECT ALL`/`EXCEPT ALL`, `JSON_TABLE`. Its sizes are now 325, 335, 312 and 304.

**Fix round 2 (re-review).**

- **Grammar escapes (RR-I1).**
  - Every MariaDB `SHOW EXPLAIN|ANALYZE …` is denied, `FORMAT=…` forms included, because each one names another connection.
  - `SHOW {REPLICA|SLAVE|MASTER} … STATUS` is denied with a named connection (`SHOW SLAVE 'c' STATUS`) or a channel.
- **Same-category `SHOW` forms (controller ruling).** These are `Unknown` too:
  - `SHOW {BINARY|MASTER} LOGS`;
  - MariaDB's `SHOW {USER|CLIENT}_STATISTICS`;
  - `SHOW CREATE USER` of any account other than `CURRENT_USER[()]`.
- **Table routes to the same data (RR-I2, controller ruling).** On MySQL and MariaDB these are
  `Unknown` (an `EffectsUnknown` doubt naming the table) and read-only denies them:
  - `information_schema.PROCESSLIST`;
  - `performance_schema.threads`;
  - `performance_schema.events_statements_{current,history,history_long}`;
  - `sys.{processlist,session,x$processlist,x$session}`;
  - MariaDB's `information_schema.{USER,CLIENT}_STATISTICS`.

  The match covers any letter case, any quoting, whitespace around the dot, and anywhere in the statement (subqueries, joins and CTEs included). The names specific enough to be safe also match unqualified, which covers a default database of `information_schema`, `performance_schema` or `sys`. `threads` and `session` match only qualified, because they are common user table names. `performance_schema.session_variables` of other threads is not covered: a query cannot tell them apart from one's own. The corpus dropped `SHOW BINARY LOGS`.
- **Defence in depth, not the control.** These denies stop Hacivat from showing other sessions'
  activity or statement text on a read-only console. They are defence in depth: the real
  control is still the server's PROCESS, SUPER, REPLICATION CLIENT and
  `performance_schema`/`sys` privileges (L5), which decide what any route shows. A route not on
  the list is not denied by this rule. The PostgreSQL equivalent (other sessions' query text
  in `pg_stat_activity`) is routed to Tasks 9 and 3.

## m3b-t09 — PG backend

**The tree comes from libpg_query, behind the oracle's guard.** `sql_oracle_pg::tree::{parse_tree,
scan_tokens, fingerprint}` run on the oracle's one 16 MiB parser thread through the same
`guarded` path as the splitter (NUL refused, 8 MiB cap, bracket depth ≤ 256 from PostgreSQL's own
scanner), so no input reaches libpg_query unchecked. `parse_tree` parses exactly the text it is
given (no placeholder normalisation: the classifier sees `$n`, P-M3b-2). The protobuf decode
stops at prost's limit of 100 nested messages (47 nested `ARRAY[`, 100 `UNION`s): that is an
`Err`, and the backend answers `Unknown` with `ParseError`. `pg_query::parse` also fills its own
summary with `pg_query`'s walker; the oracle drops it unread, and a test forbids `nodes()`,
`NodeRef`, the summary fields and `deparse` in `sql-safety` and `tree.rs` (R9).

**stderr ruling (ledger 151, 164): measured, no patch.** The vendored libpg_query 18.1.0
defines `DEBUG` in `src/pg_query_internal.h` (upstream, unpatched), which every C entry point
includes before its `#ifndef DEBUG` stderr-redirect blocks: the per-call `dup2` of fd 2 onto a
pipe is compiled out. `sql-oracle-pg/tests/tree.rs` `concurrent_stderr_is_not_lost_during_parses`
proves it: a child process writes 10,000 numbered lines to fd 2 from one thread while another
keeps libpg_query busy (parse, scan, fingerprint) until the writer is done, and the parent finds
every line. `PATCHES.md` §2 is therefore not needed. Consequences: (a) the M3a text that says
libpg_query redirects stderr per call (`stack.rs` module docs, ledger 151) describes the
upstream source without the header's define; the one serial parser thread stays for its other
reasons (per-thread memory, one in-flight call); (b) a `WARNING` the grammar raises (`GLOBAL`
in `CREATE GLOBAL TEMP TABLE`, …) goes to the process's stderr, not to
`ParseResult::warnings`, which Hacivat never reads; (c) child processes never inherit a
libpg_query pipe. The test fails if a future libpg_query brings the redirect back. The two
`pg_query` functions with the null-slice hazard stay unreachable (a grep test over `crates/`).

**Generated visitor (R-M3-2).** `cargo xtask gen-pg-visitor` reads
`third_party/pg_query/libpg_query/protobuf/pg_query.proto` with a small proto3 reader (no
`protoc`; anything it does not understand is an error) and writes
`sql-safety/src/visit/pg_generated.rs`: `MsgKind` (every top-level message), `PgRef<'a>`,
`push_children` (every message-typed field, singular, repeated and `oneof`, of every message),
the `Node` variant table and an iterative `walk` with an explicit stack (no recursion). The
first line records the schema's XXH3-64; `generated_visitor_is_fresh` compares it, xtask's
`the_checked_in_visitor_is_fresh` regenerates in full, and CI runs `gen-pg-visitor --check`
(`# ## m3b-t09-visitor`). Only `SummaryResult` (not part of a parse tree) is skipped.
`pg_visitor_reaches_every_node_kind_in_the_corpus` counts the `Node` kinds of each corpus tree
independently (serde JSON of the tree) and requires the generated walk to visit exactly as many
of each; a mutation that skipped `SelectStmt.with_clause` failed it. The corpus (Hacivat-authored
plus the splitter corpus) reaches 197 `Node` kinds, every kind a raw tree holds in a `Node`.

**Every message kind has a role** (`backend::pg::role`, an exhaustive match, so a new libpg_query
message does not compile until placed): `Stmt` (a row of `data/pg/statements.toml`; a test
requires the rows and the statement messages to be the same set), `Rule` (`FuncCall`, `A_Expr`,
`TypeCast`, `IntoClause`, `LockingClause`, `RangeVar`, `RangeTableSample`, `SubLink`, `SortBy`,
`CommonTableExpr`, `AlterTableCmd`), `Neutral` (raw structure and builtin expressions), or
`Unhandled`: analysed-tree nodes (`FuncExpr`, `OpExpr`, `Query`, …) whose functions are OIDs
the classifier cannot name, and scanner/summary messages. Met in a tree, `Unhandled` is
`Unknown` with `EffectsUnknown`; the coverage test requires that no corpus statement meets one.

**Combine rule.** libpg_query is the authority: (1) one parse of the whole text, an error is
`ParseError` on every item; (2) its raw statements must be our items (same count, each item
inside its raw statement's span), else `ParserDisagreement` on every item, plus `MultiStatement`
when one unit was expected and the parser found several; (3) token-boundary agreement between
our lexer (the session's modes, the version's profile) and PostgreSQL's scanner on significant
tokens, else `ParserDisagreement` (`SELECT 0x1F` on a PostgreSQL 14 session is `0 AS x1F` to the
server and one number to libpg_query); the one equivalence is a `:name` token of ours that the
scanner reads as `:` and a name (array slices); with `standard_conforming_strings` off any
backslash in a plain string is a disagreement (libpg_query parses with it on); (4) a server
newer than PostgreSQL 18 adds `SyntaxNewerThanAgent`. Every `Unknown` outcome carries `UNKNOWN`
or a doubt reason (Task 4's producer contract); `class == class_of(effects)` always.

**Statement rules beyond the table.** `INTO` anywhere is DDL and a write (`INTO TEMP`:
`DDL_TEMP`, `WRITE_TEMP`; `CREATE TEMP TABLE/SEQUENCE/VIEW` likewise `DDL_TEMP`). A data change
inside a CTE adds `DataModifyingCte`. `EXPLAIN`: any `analyze`/`analyse` option that is not
plainly false (`false`, `off`, `0`) is `EXPLAIN_ANALYZE` (`yes`, which PostgreSQL rejects,
counts as true); the inner statement's effects count with or without it (S-08: `EXPLAIN
(ANALYZE off) DELETE` is a write). `COPY`: from is a write, to a read, a server file
`EXTERNAL_IO`, a program `PROCESS_EXEC`, a query its own effects (S-12, export only through the
export API, is the policy's, not the effects'). Two-phase commit (`PREPARE TRANSACTION`,
`COMMIT/ROLLBACK PREPARED`) adds `WRITE_DATA | ADMIN`. `DECLARE … WITH HOLD` is session state.
Departures toward caution: `CREATE/ALTER SUBSCRIPTION` and `IMPORT FOREIGN SCHEMA` also
`EXTERNAL_IO`; `ALTER ROLE … SET` and `DROP OWNED` also `PRIVILEGE`.

**`SET` (Task 4's producer contract).** A top-level `SET`/`RESET` gives one `SetTarget` per
variable, named as the server resolved it (`SET TIME ZONE` is `timezone`, `SET NAMES`
`client_encoding`, `SET SCHEMA` `search_path`), with its value as written (the text from the
first argument to the statement's end, trimmed; `None` for `DEFAULT`, `FROM CURRENT`, `RESET`
and the multi-word forms), and one `SessionState` reason whose argument is that name. `RESET
ALL` has no target. `role` and `session_authorization` add `PRIVILEGE` and `PrivilegeChange`
(denied in every profile); `standard_conforming_strings`, `client_encoding` and
`backslash_quote` add `LEX_MODE_CHANGE`. `SET search_path` reports its value faithfully and the
allowlist decides (P-M3b-T3-1). `set_config` is denied by name (`SetConfig`: `SESSION_STATE |
ADMIN`, case 8), its literal name gets the same variable rules, and a non-literal name is
`UNKNOWN`.

**Functions, operators, casts (SAFE-03 through Task 3's data).** The raw tree holds names as
the server resolved them, so each part is looked up exactly (`quoted = true` to `lookup_fn`:
folding again would make a quoted `"Lower"` read as `lower`). Order: the deny list by bare name
(`FnDenylisted` plus the group's effects: `Sleep` stays `READ`, file and network `EXTERNAL_IO`,
`dblink*` also `DYNAMIC_SQL`, admin and replication `ADMIN`, large objects `WRITE_DATA`, dynamic
SQL `UNKNOWN`, advisory locks, sequences and XIDs their bits); then Task 3's reviewed builtins,
unqualified or `pg_catalog.`, **written unquoted** (a quoted part, found from the scanner's
tokens at the call's location, is never taken as a builtin; a name with no place in the text
counts as quoted unless `pg_catalog` qualifies it); then the profile's allowlist (each entry
read as a PostgreSQL name and folded; exact part-by-part match; `Confidence::Conservative`);
then a catalog (`FnLookup::Known { volatile: false, writes: false }` is a conservative read,
`volatile` sets `VOLATILE_FN` and is `UNKNOWN` (S-04), `writes` adds `WRITE_DATA` and `UNKNOWN`);
else `UNKNOWN` with `FnUnknown`. `TABLESAMPLE` methods are looked up like functions. Operators
(`A_Expr`, `SubLink`'s and `ORDER BY … USING`'s) must be `operator_known`, unqualified or
`OPERATOR(pg_catalog.…)`; `BETWEEN` needs `>=` and `<=`. Casts must be `cast_known`, written
unquoted (an ASCII capital in the tree's name proves quoting), without `%TYPE`.

**Destructive patterns (SAFE-07)** on statements that run now: `UPDATE`/`DELETE` without
`WHERE` (`NoWhere`), a `WHERE` that folds to true (`AlwaysTrue`: `1=1`, `TRUE`, `'a'='a'`,
`NULL IS NULL`, `NOT FALSE`, `x OR 1=1`, `'t'::boolean`, `IS TRUE`), a `USING`/`FROM` join whose
`WHERE` never names the target (`JoinWithoutOn`; an unqualified column counts as the target's),
`TRUNCATE`, every `DROP` (`CASCADE` flagged), `ALTER TABLE … DROP COLUMN/CONSTRAINT/ALTER TYPE`,
`MERGE … THEN DELETE`. Nothing inside a routine body, rule action, prepared statement, view,
policy, trigger or plain `EXPLAIN` (step 6), though their effects still count. No temp-table
exemption is configured in M3b (step 4 "when configured"). Targets are the tree's names.

**Not assessed (residual, covered by L4/L5 and the catalog in M4):** implicit casts and
operators on user types, user-defined subscripting, column defaults, triggers and RLS policies
that a statement fires, view bodies, function overloads in later `search_path` schemas,
**attribute notation** (`t.f` and `(t).f` call `f(t)` when `t` has no column `f`; a raw tree
cannot tell a column from a call, so the M4 catalog must treat a last field that is no known
column as a call), and **foreign tables** (a read or write of one reaches a remote server).

**Fix round 1 (review `task-m3b-09-review.md`).**
- **Every named target type is a coercion (I1).** Besides `::`, `CAST` and `type 'literal'`,
  the SQL/JSON `RETURNING` types (`JsonOutput`: `JSON_VALUE`, `JSON_QUERY`, `JSON_OBJECT`,
  `JSON_ARRAY`, `JSON_SERIALIZE`, the aggregates), `JSON_TABLE` and `XMLTABLE` column types,
  `XMLSERIALIZE … AS` and a function's column definition list (`f() AS x(a t)`) go through the
  same check: a builtin written unquoted (`cast_known`, `pg_catalog` first), else `UNKNOWN` with
  `CastUnknown`, because a domain's CHECK or a user cast may run code. Type names in DDL
  (column definitions, parameters, `CREATE CAST`) are not coercions at run time and stay as
  they were (the statement is DDL); `PREPARE`'s parameter types coerce only at `EXECUTE`, which
  is `Unknown`. The quoted single-byte `"char"` is the one quoted builtin (M9).
- **Statements that change how later statements read taint them (I2a).** Inside one `analyse`
  call, after an item that may change the search path (a `SET`/`RESET search_path` the
  harmless list refuses, any `set_config`), the lexing modes or the role (a `LEX_MODE_CHANGE`
  or `PrivilegeChange` item), `RESET ALL`, `DISCARD ALL`, or any item with `UNKNOWN` effects
  (code the classifier cannot see may do any of these), every later item gets `UNKNOWN` and
  `EffectsUnknown`. Re-analysing with an updated context was rejected: the effect of an
  `UNKNOWN` item on the context cannot be computed. **Carry (T14/T18):** when units are
  classified one at a time, the session refreshes `ctx.search_path` and `ctx.dialect.modes`
  after any such unit, or treats both as unknown.
- **`ClassifyCtx.search_path` contract (I2b):** one schema per element, named as the server
  stores it (folded: `current_schemas(true)`), `$user` literal; empty is unknown (`pg_catalog`
  first, as the server searches it). An element that cannot be such a name (a raw `SHOW`
  string, quotes, a comma, edge whitespace, or `pg_catalog` in another case) makes
  unqualified builtins, operators and casts unknown; otherwise `pg_catalog` must be absent or
  first. T18's connect-time read is the producer.
- **Implicit `=` (M2):** `CASE x WHEN`, `JOIN … USING` and `NATURAL JOIN` look `=` up by name, so
  they need `pg_catalog` first like any unqualified operator.
- **Exact items (M3):** each item must be its raw statement's first-to-last significant token
  (comments and edge `;` aside), not a part of it.
- **Limits are `TooComplex` (M4):** the guard's size and nesting refusals and prost's decode
  failure (`over_a_limit`). prost's limit of 100 nested messages is fixed (`DecodeContext`
  "cannot be customized"; only the `no-recursion-limit` feature lifts it, which is a manifest
  change and would let decoding recurse on the parser thread's stack), so it stays 100: 47
  nested `ARRAY[`, 100 `UNION`s, a `||` chain of about 45 terms, about 24 nested `CASE`. T18's
  run A should measure the false denials this causes.
- **Session resets (M5):** `RESET ALL` and `DISCARD ALL` carry `LEX_MODE_CHANGE` and
  `PrivilegeChange` (denied in every profile).
- **M6:** `ALTER TABLE … OWNER TO` adds `PRIVILEGE`; `ALTER DOMAIN … DROP CONSTRAINT` is
  `DropConstraint`. The statement table has 116 rows.
- **Destructive ranges (M7):** a destructive reason's range is where its target's name is
  written (the `RangeVar`'s location, or the first name tokens inside the statement that read
  as the target), so T15's type-to-confirm can use the user's own bytes.
- **Coverage (M8):** the coverage test also requires the generated walk to visit as many
  messages as the tree's JSON has objects (`oneof` wrappers aside), so a skipped typed field
  with no `Node` below it fails too.
- **Leading BOM (M9):** parsed as three spaces (same offsets); our lexer reads it as whitespace,
  and a server that does not strip it rejects the text.

**Fix round 2 (round 1 re-review).**
- **A procedure is never a builtin (R1-I1):** a `CALL`'s target is `FnUnknown` + `UNKNOWN`
  whatever its name (`CALL lower(1)` may resolve to a user procedure), and any item with
  `ROUTINE_CALL` (`CALL`, `DO`, an `EXECUTE` of a prepared `CALL`) makes later items unknown.
- **`UPDATE pg_settings` is `set_config` (R1-I2):** the view's update rule runs
  `set_config(name, setting, false)`, so an `UPDATE` of a relation named `pg_settings` (any
  schema, any spelling that reads as that name) adds `SESSION_STATE | ADMIN`, `SessionState`
  and `AdminControl`, and makes later items unknown.
- **More context changers (R1-M1, R1-M2):** `pg_reload_conf()` (a reload brings `ALTER
  SYSTEM`'s values into the session), `LOAD` (a library's `_PG_init` may set anything), and any
  item with `DDL` or `DDL_TEMP` effects (it may create a function, operator, cast, type, or a
  temp view that shadows a table, which a later name resolves to) make later items unknown.
- **R1-M3:** a `search_path` element with a control character is unreadable (fail closed).
  **R1-M4:** `"char"[]` keeps its array suffix in the cast check.
- **Other sessions' activity (T10's RR-I2 ruling, follow-up):** reading `pg_stat_activity` or
  `pg_stat_statements` (any schema, any spelling, ASCII case-insensitive) is `UNKNOWN` with
  `EffectsUnknown` naming the relation, so a read-only session denies it; the functions
  behind them (`pg_stat_get_activity`, `pg_stat_get_backend_activity`, the
  `pg_stat_statements(…)` function) are unreviewed or absent in Task 3's data and are `Unknown`
  already, which this aligns with. `pg_locks` alone (pids, lock modes, no statement text)
  stays a read; joined with `pg_stat_activity` the statement is `Unknown` through the view.
  These denies are defence in depth: a user view over these relations is not seen, and
  `pg_read_all_stats` (or superuser) on the server is the real control.
- **Carry wording (R1-M5, controller):** across separately classified units the session must
  refresh the context after the unit that *executes* code which changes it (`EXECUTE`, `FETCH`
  of a cursor whose query calls `set_config`), not only after the unit that contains it.

**Tests.** `sql-oracle-pg/tests/tree.rs`; `sql-safety/tests/pg_backend.rs` (the `alg/13`
cases 1–21, 33, 34 with their read-only decisions, CVE T12 shapes, UNSAFE-01..10, combine rule,
hostile inputs: comment tricks, `$$` bodies, `DO`, `EXPLAIN ANALYZE <write>`, data-modifying
CTEs, `SELECT … INTO`, `COPY … TO PROGRAM`, `CREATE TEMP`, `LOCK`, writing functions in a
`SELECT`, `CALL`, `PREPARE`/`EXECUTE`, Turkish identifiers) and `tests/pg_coverage.rs`; xtask's
`gen_pg_visitor` tests. The backend is reached through the hidden `pg_backend_hooks` until Task
14's `classify` dispatches to it.

## m3b-t14 — classify

Task 14 fills the orchestrator `sql_safety::classify` (`classify.rs`, `backend/plan.rs`,
`fingerprint.rs`) and the classifier pool `hacivat_exec::classify_pool`. Nothing is wired into
Run (R-M3-52); Tasks 15, 18, 24 and 26 do that.

**Steps** (`alg/13` SQL-SAFE-02; the bytes classified are exactly the bytes passed, and
`classified_len`/`classified_hash` describe them, P-M3b-2):
1. **L0, before any parser** (R-M3-3). Over `Limits.max_bytes` → `TooComplex` first. A dialect
   without a backend → `UnsupportedDialect`. One lexing (with the client flavor); any lexer
   error → `LexError`, `AmbiguousCommentEnd` → `AmbiguousBoundary`; more than
   `max_tokens` significant tokens, or brackets (`(`, `[`, `{` together) plus `CASE … END`
   blocks deeper than `max_nesting` (256) → `TooComplex`. Only `CASE` is counted as a block:
   `BEGIN` is also a transaction statement with no `END`, and an over-count would refuse long
   transaction scripts; deeper blocks meet the backends' own limits (prost's decode depth,
   `sqlparser`'s recursion limit 50).
2. **Pre-pass.** A client command or `COPY … FROM STDIN` data → `ClientCommand`; a template
   variable (scanned per statement with `scan_params`, only where a `${`, `%` or `<` byte is) →
   `TemplateVariable`; on MySQL and MariaDB a `/*!`/`/*M!` comment outside every statement's
   strict range → `ExecutableComment` (T10 carry: the executor sends the bytes classified, and
   a MariaDB server behind a MySQL profile runs a trailing `/*M! INTO OUTFILE … */` the backend
   never read).
3. **Split** (execution mode): none → `NoStatement`; two or more with
   `Expect::SingleStatement` → `MultiStatement`; any uncertain boundary → `AmbiguousBoundary`.
   Steps 1–3 collect all their reasons into `pre_decision`; no backend runs.
4. Threshold views stay the interim backend's (Task 10).
5. **Plan** (`backend::plan`): `Postgres`, `PgWire(_)` → libpg_query; `MySql`, `MariaDb`,
   `Sqlite` → the interim backend; every other dialect (and any added later: `DialectId` is
   `#[non_exhaustive]`) → `UnsupportedDialect`. A backend that answers another number of
   reports, or other ranges, proves nothing (`EffectsUnknown`, pre-decided).
6. **Combine.** Per item: the producer contract (below), exact duplicate reasons dropped, and a
   PostgreSQL `COPY` whose class is `Read` (`TO STDOUT`) made `Unknown` (`EffectsUnknown`, arg
   `COPY TO STDOUT`; `alg/13` S-12: exports are not a query tool's, so read-only consoles deny
   it; Run already refuses the unit by kind, `m3a-f1`). Then the **context rule**: after an item
   that may change how later items read, every later item is `Unknown` (`EffectsUnknown`).
   Such an item has `UNKNOWN`, `ROUTINE_CALL`, `DDL` or `DDL_TEMP` effects, any administrative
   effect (`ADMIN`, `PRIVILEGE`, `PROCESS_EXEC`, `EXTERNAL_IO`: `set_config`, `UPDATE
   pg_settings`, `pg_reload_conf()` and `LOAD` leave no other trace in a report, and a unit run
   alone has nothing else to read; a test proves that every statement the PG backend's own rule
   taints a later statement after also changes the context as a unit), an `Unknown` class,
   `LEX_MODE_CHANGE` or `DYNAMIC_SQL`, a `LexModeChange`, `PrivilegeChange`,
   `SetNotAllowlisted`, `DynamicSql`, `ProceduralCode`, `RoutineCall` or `EffectsUnknown`
   reason, a `SET` target the dialect's harmless list refuses (or a `SET` with no target
   read), or it is `EXECUTE`, `FETCH` or `MOVE` (they run code defined earlier, perhaps in
   another run: Task 9 review R1-M5). The PG backend applies its own rule first; this one adds
   `FETCH`/`MOVE` and covers the interim backend, which reads statements alone (`SET sql_mode`,
   `SET NAMES`, `CALL`, DDL on MySQL, MariaDB and SQLite). Cost: a create-then-use script is
   `Unknown` from the DDL on (as Task 9's R1-M2 accepted for PostgreSQL).
   The request's class, effects and flags are `merge`d.
7. **Fingerprint** (`fingerprint::request_fingerprint`): libpg_query's (`algo = PgQuery`,
   version 3) on PostgreSQL and the PG-wire flavours, `HvNorm1` when libpg_query refuses the
   text (and without asking it again once the backend saw a `ParseError`), and on every other
   dialect. `normalized` is always `HvNorm1`'s text (literals masked).

**Producer contract** (T4 review carry): every backend item has `class == class_of(effects)`,
and an `Unknown` item carries `UNKNOWN` or a reason the policy reads as doubt (`DenyAlways`) or
as the `Unknown`/`Routine` group. A debug build asserts both (the pool turns the panic into an
`Unknown` report); a release build makes a violating item `Unknown` (`EffectsUnknown`). No
backend item of the existing suites violates it.

**Units one at a time** (Task 9 carry). Run classifies its units before any of them runs
(R-M3-84), so the context cannot be refreshed between them: `classify_units` (and the pool's
`classify_units`) makes every unit after a context-changing one `Unknown` (each item gets
`EffectsUnknown`; the report keeps its bytes' hash). Across runs, `changes_context(sql, report)`
tells the caller to re-read `ClassifyCtx.search_path` and `dialect.modes` (Task 18's
connect-time read, Task 24's re-probe) before classifying again; a pre-decided report, a report
with no dialect, or one of other bytes always answers yes. `FETCH`/`EXECUTE` answer yes even
when their cursor or statement was declared in an earlier run.

**Lexing handed to the backends** (T10 C1 carry). `Backend::analyse` takes the orchestrator's
lexing when it is exactly `sql_lexer::lex`'s (no client flavor). The PG backend's token
agreement uses it; the interim backend uses it for a statement that is the whole text (one
unit: the exec path). With a client flavor every backend lexes on its own; a test proves both
ways give the same items over the four read corpora.

**Kept hooks.** `pg_backend_hooks` and `classify_interim` stay `#[doc(hidden)]` backend-only
harnesses: the PG coverage test needs hooks `classify` cannot give (visit counts, node
variants, the statement table), and Tasks 9 and 10 pin their backends through them. A test
proves `classify` is never more permissive than either.

**The pool** (R-M3-53). `ClassifyPool::new(2)`: two std threads, 16 MiB stacks, one queue,
answers through `oneshot`. A panic in a job is an `Unknown` report (`EffectsUnknown`) and the
thread lives on; a shut-down pool (or one whose threads could not start) answers `Unknown` at
once; `classify_within` turns a missed deadline or a lost job into `Unknown`; the read-only
guard's `check_read_only`/`effects` wait at most 10 s, then deny / answer `None`. Every
libpg_query call goes through `sql-oracle-pg`'s serial parser thread, so the two pool threads
never parse at once (a test classifies 64 PostgreSQL texts from both threads and compares each
with its lone classification). `check_read_only` classifies one statement (no server version,
default lexing modes, no client flavor) with the profile's allowlist and allows only what
`decide(.., ReadOnlyPlusExplain, Human)` allows; denials carry Fluent IDs only. `effects` maps
`SESSION_STATE`, `WRITE_TEMP`/`DDL_TEMP`, `ADVISORY_LOCK`, MySQL-family `LOCK_TABLE`, `PREPARE`,
`DDL` and `opens_write` to `SessionEffects`, and is `None` whenever anything is unknown.

**Stack.** The token limit lets a left-deep operator chain of ~100,000 terms through (`SELECT
1 + 1 + …`), and `sqlparser`'s derived walk and drop recurse through it: measured here, a 2 MiB
thread aborts the process on it (from ~50,000 terms in a debug build; at 99,000 in release),
an 8 MiB thread in a debug build too. (The claim first made here, that the pool's 16 MiB threads
read every chain the limit allows, was wrong: see fix round 1, C1.)

**Budget.** p50/p95 per 10 KB unit (release, 200 runs, a busy machine): PostgreSQL ~1.8–2.0 /
2.0–2.4 ms, MySQL/MariaDB ~1.45 / 1.5–1.8 ms, SQLite ~1.25 / 1.3–1.45 ms, against SQL-SAFE-02's
1 ms. On PostgreSQL libpg_query's parse with its protobuf decode (and `pg_query`'s own summary
walk, which Hacivat drops unread) is ~0.9 ms and its fingerprint ~0.5 ms; on the interim path
`sqlparser`'s tokenize and parse are ~0.85 ms. The assertion stays Task 10's interim 2 ms, on the
fastest run; Task 20 measures and Task 30 decides against the budget.

**`search_path`.** An empty `ClassifyCtx.search_path` keeps Task 9's contract (I2b: unknown,
`pg_catalog` first as the server searches it); an unreadable one makes unqualified builtins
unknown. Task 18's connect-time read is the producer; until then the read-only guard's
`check_read_only` (whose seam carries no search path) classifies with the empty one.

**Tests.** `sql-safety/tests/classify.rs` (the plan's tests; every failure path; `COPY … TO
STDOUT`; the context rule in scripts and across units; hostile scripts mixing PostgreSQL,
MySQL/MariaDB and SQLite tricks; the Task 9 and Task 10 regression probes; the four read corpora
through `classify`, PostgreSQL's four ruled denials pinned; lent vs own lexing; the 10 KB
budget), unit tests in `classify.rs` (injected failing backends, the producer contract),
`backend/plan.rs` and `fingerprint.rs`; `hacivat-exec/tests/classify_pool.rs` and the pool's
unit tests (panic, deadline, shutdown).

**Fix round 1 (review `task-m3b-14-review.md`).**
- **C1, operator chains.** `sqlparser` 0.64 parses MySQL/MariaDB `DIV` and SQLite `REGEXP`,
  `GLOB`, `MATCH` by cloning the whole left operand (`parse_div_infix`,
  `SQLiteDialect::parse_infix`): a chain of n is n² clones and a recursion n deep, which
  aborted a 16 MiB thread at 5,000 links (debug) and 20,000 (release), after tens of seconds.
  L0 now counts, on the interim plan, every infix operator (each `Op` token and the words
  `AND OR XOR NOT DIV MOD LIKE ILIKE RLIKE REGEXP GLOB MATCH SOUNDS SIMILAR IS ISNULL NOTNULL
  IN BETWEEN COLLATE ESCAPE MEMBER OVERLAPS UNION INTERSECT EXCEPT JOIN`) per expression (a
  count per open bracket, reset at a comma, the statement's at a top-level `;`), and answers
  `TooComplex` past **`MAX_OPERATOR_CHAIN` = 1,024** in one expression or past
  **`MAX_CLONING_WORK` = 65,536** (cloning operators × operators) in one statement.
  Measurements (debug, every infix operator of each dialect chained): 2,048 links took up to
  62 ms (`IN`), over the 50 ms bound; 1,024 take 6–20 ms (one 41 ms outlier under load); the
  cloning ones take 7 ms at 256 (the cloning cap for a plain chain), 23–31 ms at 512 and
  87–99 ms at 1,024. A test sweeps every infix operator of MySQL, MariaDB and SQLite at the
  cap (classified, under 2 s) and one link past it (`TooComplex`), plus the reviewer's
  crashing inputs. PostgreSQL keeps libpg_query's own limits (prost's decode depth, its stack
  check).
- **C2, lexing modes (controller ruling, part a).** The session's modes do not reach every
  caller yet (the read-only guard's seam has no slot), so `classify` reads a text under every
  mode combination its bytes can tell apart, `ctx`'s modes first: PostgreSQL
  `standard_conforming_strings` on and off when the text holds `\` or `&` (`U&''`);
  MySQL/MariaDB `NO_BACKSLASH_ESCAPES` on and off when it holds `\`, crossed with
  `ANSI_QUOTES` on and off when it holds `"`.
  `PIPES_AS_CONCAT` and `HIGH_NOT_PRECEDENCE` change no reading here (neither the lexer nor the
  interim backend reads them). The readings are united: a pre-decision in any is the union's
  (with every reading's reasons); statements cut differently are `AmbiguousBoundary`; otherwise
  each item takes every reading's effects, flags, reasons, destructive patterns, objects and
  `SET` targets, so `decide` (monotone in evidence) allows only what every reading allows. The
  reviewer's repros deny. Cost (release, 10 KB): PostgreSQL 1.84 → 3.74 ms (2 readings),
  MySQL 1.6 → 6.1 ms (4 readings), only for texts holding those bytes. Part (b), the
  session's real modes, search path and version in `ClassifyCtx` (one reading), is a plan
  amendment for Tasks 18 and 24. New ruled denial: a PostgreSQL `U&''` string (it does not lex
  with `standard_conforming_strings` off).
- **I2, the stack.** `classify`, `classify_units`, `classify_interim` and the PG hooks run on a
  scoped thread of `CLASSIFIER_STACK_BYTES` (16 MiB) unless the calling thread is marked
  (`mark_classifier_thread`, a hidden hook the pool's threads call); a scoped thread that cannot
  start or panics answers an `Unknown` report. A test classifies at the caps and runs the
  harnesses on a 99,000-deep chain from a 2 MiB thread.
- **Minors.** The pool's entries resolve to a report always (`Result<_, Infallible>`); its
  queue holds at most `QUEUE_CAPACITY` (256) jobs and a request past it is `Unknown` at once; a
  job whose caller stopped waiting is skipped, one past its deadline answers `Unknown`
  unclassified (M1). An oversized text is fingerprinted by its bytes, never lexed
  (`unknown_report`, M2). On PostgreSQL `ROLLBACK`/`ABORT` (any form), on MySQL/MariaDB `USE`,
  change the context (M3, M4). Denial reasons are sorted and unique (M7).

**Fix round 2 (round 1 re-check).**
- **R1-C1, executable comments.** A `/*!…*/` or `/*M!…*/` body is one comment token to L0, so
  the caps also run in the interim backend on every threshold reading (where the body is
  code), before `sqlparser` (`classify::chains_exceed`, called from `analyse_view`). The
  reviewer's `/*!DIV a*/`×5,000, `/*!50000 DIV a*/`, `/*M!DIV a*/` and `/*! DIV a … */`×20,000
  shapes are `TooComplex` in milliseconds, in debug and release (sweep test).
- **R1-M1, cloning work by size.** The cloning work is now the sum, over the cloning
  operators, of the significant tokens before each in its statement (the left operand is at
  most that), and the cloning words are the dialect's own (MySQL/MariaDB `DIV`; SQLite
  `REGEXP`, `GLOB`, `MATCH`). `MAX_CLONING_WORK` = 131,072 (a plain chain of ~360; measured
  13–15 ms debug at the cap). `f(1, … ×90,000) DIV a`×250 is `TooComplex`.
- **R1-I1, readings (controller rulings 1–5).**
  1. `ClassifyCtx.modes_known` (default `false`; `with_known_modes`): with known modes the
     text is read once, exactly so. Only the unknown-modes path (today the read-only guard,
     whose seam has no modes) varies them. Tasks 18 and 24 pass the session's modes.
  2. An alternative reading is lexed first; one that cuts the same tokens (ranges and kinds)
     as the base adds nothing and is dropped.
  3. An alternative reading in which the whole text fails to lex is dropped, when the text is
     one statement in the base reading: a string, quoted identifier or dollar body runs
     unterminated to the end, with no `;` before it. No statement is complete in that
     reading, so a server in that mode rejects the text as a syntax error before running any
     of it. The `;` condition matters: a read-write MySQL connection sends a `SET` text over a
     multi-statement `COM_QUERY`, which runs each statement before it parses the next, so in
     `SELECT 'a\'; DELETE FROM t; --'` the `NO_BACKSLASH_ESCAPES` reading (a `DELETE` before
     the unterminated tail) is kept and classified. Unterminated comments do not count.
  4. PostgreSQL: libpg_query parses only with `standard_conforming_strings` on, so the text is
     always classified in that reading; the `off` reading (modes unknown, or known `off`) is
     only lexed: the same cut is dropped, a whole-text failure as in 3, any other difference
     makes every item `Unknown` (`EffectsUnknown`, `standard_conforming_strings`), never
     `ParserDisagreement`: off production it follows the `Unknown` row, `Admin` confirms.
  5. `sql-testkit/corpus/read/escaped_literals.toml` (new file): PG `'\d+'`, `LIKE 'a\_b%'`,
     `'C:\Users\x'`, jsonb with `\"`; MySQL/MariaDB `'O\'Brien'`, `"a\"b"`, `"O'Brien"`,
     `'C:\\Users'`, escaped writes. On both paths every read is allowed on read-only and no
     row is denied under `Admin`; the C2 repros still deny.
- **R1-M2.** `mark_classifier_thread` is gone. `spawn_classifier_thread(name, f)` starts a
  16 MiB thread already marked, the only way to get one, so a small stack cannot be marked.
  An `unsafe fn` would need `unsafe` blocks in `hacivat-exec`, which `unsafe_code = "deny"`
  and the global constraint (unsafe only in `hacivat-ui-core/src/platform`) forbid.

**Fix round 3 (round 2 re-check).**
- **R2-C1.** MySQL and MariaDB run an executable comment's body as code, `;` included, and the
  body is one comment token, so a statement may end inside it where no `;` token shows
  (`SELECT 'a\' /*!; DO SLEEP(5); */ x'` ran `DO SLEEP(5)` on a `NO_BACKSLASH_ESCAPES`
  server over a multi-statement `COM_QUERY` while the reading was dropped). The strict rule:
  a reading is never dropped as a whole-text lexing failure when the text holds `/*!` or
  `/*M!` (any case) anywhere. The reviewer's five texts deny on the unknown-modes path.
- **R2-M1.** A reading whose `;` tokens (count or position) differ from the base reading's
  makes the request `AmbiguousBoundary`, pre-decided, on every dialect, PostgreSQL with
  `standard_conforming_strings` known `off` included (`SELECT 'a\' || ' ; DELETE FROM t;
  --'`), instead of an `Unknown` item a dialog would ask about.
- **Perf tests** are load-tolerant: up to three rounds of best-of-N, asserting the 2 ms
  interim on the best.

## m3b-t20 — differential and fuzz

Task 20 (SQL-T13, R-M3-80) adds the evidence around the classifier and the splitter, and the
perf levers T14 named.

**Fuzzing (R-M3-80).** `fuzz/` stays its own excluded workspace. Its five targets
(`lex_lossless`, `relex_equivalence`, `split_items`, `params_rewrite`, `classify_no_panic`)
run 10 minutes each in the nightly `fuzz-sql` job (`cargo +nightly fuzz`), built against
`fuzz/Cargo.lock` (checked with `cargo metadata --locked`, P-M3b-15); the job fails when the
build touches `third_party/` or the lockfile. **`libfuzzer-sys`'s licence** is
`(MIT OR Apache-2.0) AND NCSA` (LLVM's libFuzzer). NCSA is accepted for this workspace only: it
is never shipped, never a dependency of a shipped crate, and the root `deny.toml` does not see
it. Each target exists as a seeded test in its crate, so a PR runs the same property without
nightly: `sql-lexer/tests/props.rs` (lossless), `sql-lexer/tests/incremental.rs` and
`sql-split/tests/incremental.rs` (relex/resplit equivalence, through the one shared generator
`sql-lexer/tests/support/edits.rs`, T5 I1), `sql-split/tests/split_props.rs`,
`sql-split/tests/params.rs`, and the new `sql-safety/tests/mutation_props.rs`. Seeded
generators, not proptest strategies, in the new tests (the M3a ruling); `PROPTEST_CASES`
scales every loop (nightly 100,000).

**The fuzz never weakens a verdict.** `mutation_props` holds:
- `classify` never panics on generated text, on every dialect, both lexing-mode paths, both
  expectations, and its report is well formed (of these bytes, this dialect, pre-decided with
  no item, items inside the text, and a read-only allow is no more than a read or a harmless
  session change: `SET SCHEMA 'x'` is P-M3b-T3-1's harmless `search_path`);
- the review seeds (`sql-testkit/corpus/fuzz/classifier_seeds.toml`, 1,529 inputs of the T9,
  T10 and T14 probe sets with their accepted verdicts) never get weaker;
- meaning-preserving mutants (ASCII letter case, whitespace of the same kind, a comment for a
  space) never get a weaker verdict than their original, on the read-only and Admin profiles;
- **the libpg_query oracle**: PG mutants the read-only profile allows parse to no write
  statement, no `INTO`, no row lock, no two-phase commit (`PREPARE TRANSACTION`, `COMMIT` /
  `ROLLBACK PREPARED`) and no `SET` outside the classifier's harmless list (`set_allowed`, the
  value read strictly) (fix round 1, m2; `SELECT … INTO` is found in the tree's message fields,
  which the node counts do not visit); functions with effects are the server's to show. A
  self-test proves the oracle sees each of these;
- T14's escaped literals and their meaning-preserving mutants: no false denial with the modes
  known or unknown.

**The server oracle** (`hacivat-exec/tests/docker_mutation_fuzz.rs`, P-M3b-13; `alg/13`
:399): the PG read corpus, the escaped literals, the seeds and 10,000 mutants are classified by
the real `ClassifyPool` with pg17's modes known; each one the read-only profile allows runs on
a read-only console as the superuser test account in a database of its own. A read-only
violation (`25006`) or a guard gap is a finding, and so is any change the **side channel**
sees. Every read-only request ends with the guard's `ROLLBACK` and `DISCARD ALL` before Run
returns, so the side channel watches what outlives both (fix round 1, I1), from connections
outside the guarded session, before and after every statement: replication slots, server files
(`/tmp/hv_t20*`, the paths the `COPY … TO` / `lo_export` mutants write), a sentinel backend and
the side channel's own (`pg_terminate_backend`), statistics reset times, `pg_conf_load_time()`
(`pg_reload_conf`) and prepared transactions. The fixture rows, sequence, relations, temporary
tables, large objects and advisory locks are probed as a belt-and-braces check of the rollback.
A self-check proves each probe fires before the run. After a finding, slots are dropped, the
sentinel reopened and the next statement takes its own baseline. Every outcome is explained (a
SQLSTATE; a guard refusal before I/O; `protocol`, a `$n` unit M3a's Run cannot bind; a Run
refusal) or the test fails, and the console must still run `SELECT 1` at the end.

**The PG regression differential** (`sql-testkit::differential`, feature `differential`,
`tests/pg_regress_differential.rs`; the P0 exit, `alg/10` :171). `cargo xtask
fetch-pg-regress --tag REL_17_2` fetches `src/test/regress/sql/` from the PostgreSQL mirror with
`curl` and `tar` into the git-ignored `target-pg-regress/`, and checks it against digests
pinned in xtask over the sorted names and bytes: XXH3-64 (integrity and reproducibility only)
and SHA-256 (through the system's `sha256sum`/`shasum`: the cryptographic pin; fix round 1, m7).
Any other tag is refused until pinned; with the pinned files present it does nothing
(offline-safe). The differential re-checks the files it reads against a pinned FNV-1a 64, so a
locally edited corpus fails. The files are data, never run. They are psql scripts, so
the comparison runs per segment (a run of our execution statements with no client command or
`COPY` data between them): libpg_query splits the segment, or, when it holds an intentional
syntax error, each statement alone; a statement that does not parse alone is "not comparable",
one our split leaves uncertain (Run refuses it) is "uncertain". The rate is reported both ways:
agreed / (agreed + disagreed), asserted ≥ 999 per mille (REL_17_2: 1000), and agreed / all
(988.2). Every disagreement is listed, and both buckets the first rate leaves out are pinned in
checked-in listings (`sql-testkit/corpus/differential/REL_17_2-{uncertain,not-comparable}.tsv`:
file, byte range, FNV-1a of the text; no corpus text) with a ±1 % count tolerance: a statement
that moves into either bucket fails, named (fix round 1, I2). `sql-safety`'s
`tests/oracle_corpus.rs` checks the one-parse oracle against upstream's separate calls on all
89,342 corpus texts (there, not behind `sql-testkit`'s feature: only the oracle and
`sql-safety` may name `sql_oracle_pg::tree`, check-deps). Not a number CI
treats as a budget elsewhere.

**Perf (T14 carry).**
- *One parse for the tree and the fingerprint, no summary walk*: `third_party/pg_query`
  PATCHES §3 adds `pg_query_parse_protobuf_fingerprint_opts` (one raw parse, the protobuf, then
  the fingerprint walk on the same tree) and `parse_protobuf_with_fingerprint` (no
  `ParseResult::new`). `sql_oracle_pg::tree::analyse` makes one trip to the parser thread (the
  guard's scan gives the tokens), the PG backend uses it (`Backend::analyse_fingerprinted`,
  `ParsedFingerprint`), and `classify` takes the fingerprint from it instead of a second
  `tree::fingerprint` call. The fingerprint is the same value (tests in both crates); a text with
  a leading byte-order mark keeps `HvNorm1`, as before.
- *Readings × length*: the interim backend gives a request a budget of 256 KiB
  (`MAX_READING_BYTES`) for the readings of statements with executable comments (readings ×
  statement length, summed over the request's statements with more than one reading). Past it
  the statement is `TooComplex` before any reading is built. 16 readings of 10 KB (about 20 ms
  in release) fit; 16 of 20 KB, or two readings of 200 KB, do not. The budget is per backend
  call: the lexing-mode readings of `classify` (at most 4, only those that cut other tokens)
  multiply it, up to 1 MiB of readings. Being the request's, it also runs out on a long script
  run as one unit with many `/*!…*/` statements (a schema dump of some 450 tables): the later
  ones are `TooComplex` (fail-closed; PO list, with the 128 KiB statement rule).
- *Figures*: `cargo xtask bench-sql` (the `sql-safety` `bench_sql` test as a subprocess; JSON;
  relative signal only, L2). PostgreSQL `classify` per 10 KB fell from 1.81 to 1.55–1.65 ms
  best; libpg_query's protobuf encode and prost decode remain most of the rest (the oracle's one
  call is ~1.17 ms of it). The 1 ms budget is still not met; the 2 ms interim assertion stays
  load-tolerant (min over up to 3 rounds); Task 30 decides.

**The T10 gap (information disclosure).** `ClassifyCtx.search_path` on MySQL and MariaDB is the
session's current database (`DATABASE()`), one element, empty when unknown. With
`performance_schema` or `sys` current, the unqualified `threads` / `session` are those
schemas' tables and `Unknown` (denied on read-only). With another current database, or none
known, they stay user tables (the T10 choice: common names); filling the current database is
Task 18's (connect, and after `USE`, which already changes the context) and Task 24's.
Accepted false positive (fix round 1, m3): the match takes any standalone word, so with `sys`
current, `SESSION` as a keyword (`SET SESSION sql_mode = …`, `SET SESSION TRANSACTION …`,
`SHOW SESSION STATUS`) also makes the statement `Unknown`. It fails closed and needs `sys` as
the current database.

## m4-t06 — DDL effects

**What.** `StmtReport.ddl` (M4 Task 1c's seam) holds the catalog effects of each statement, the
input of refresh after DDL (HV-INTRO-12 step 2, M4 Task 21): `CREATE/ALTER/DROP/RENAME/SET
SCHEMA/COMMENT/GRANT/REVOKE` on a named object, with the table an index, trigger, policy, rule,
column or constraint belongs to (`on`), the tables a foreign key, partition or parent names
(`referenced`), `temp`, `concurrently` and `Drop { cascade }`. Each backend reads them from its
own parse (`backend/ddl_effects/{pg,interim}.rs`; parser types stay in `backend/`, R-M3-54);
`crate::ddl_effects::finish` adds the opaque effect.

**Opaque rule.** An opaque effect (refresh the session's current namespace) leads the list when
the statement may change what it does not name: kinds `Do`, `Call`, `Execute`, `Prepare`,
`DropOwned` (M3c P2-07: `DROP OWNED` names a role, not its objects), `Other` (MySQL `CREATE
EVENT`, `ALTER USER`, `RENAME USER`, SQLite `ATTACH`/`DETACH`, …) and `Explain { analyze: true
}`; flags `EXEC_COMMENT`, `DYNAMIC_SQL`, `EXPLAIN_ANALYZE`; effects `UNKNOWN` (every statement
the backend could not read, and every later statement of a script after one that may change
what names mean), `ROUTINE_CALL`, `PREPARE`, or none; and every statement of the T1c scope
that yielded no named effect (`REASSIGN OWNED`, `ALTER DEFAULT PRIVILEGES`, `CREATE CAST`,
`CREATE SCHEMA AUTHORIZATION r`, …). Named effects stay beside it (refresh more, never less).
`CREATE/ALTER/DROP EXTENSION` and `ALTER EXTENSION … SET SCHEMA` are opaque too: member
objects land in (or leave) a schema the statement may not name. `ALTER TABLE … DROP
COLUMN|CONSTRAINT … CASCADE` is opaque beside its `alter` effect: dependent views and other
tables' foreign keys go with it, in any schema (fix round 1, I1, I3). A data change whose
target is a system catalog table (`pg_catalog.*`, an unqualified `pg_*` name, SQLite
`sqlite_master`/`sqlite_schema` and their `temp` twins) is opaque (fix round 1, m4: the cheap
option was taken). **Named exception (U-3):** `TRUNCATE`, plain or `CASCADE`, has no effect (no catalog
object changes; the Statistics facet reloads on demand).

**Names as written.** Every name keeps its parts' text and quoting, never folded (consumers
fold with `sql_ident::fold`). `sqlparser` keeps both. libpg_query's tree holds the server's
reading (folded, cut to 63 bytes), so the PG backend finds the spelling in the statement's
tokens: at the node's own location (`RangeVar`, `TypeName`, `RoleSpec`), else the first name
in the statement that `fold` reads as the tree's text (the last one for a `RENAME TO` or `SET
SCHEMA` target). Any spelling so found is the same object. When none is found (`U&"…"`, a
comment between the parts) the tree's text is the name with every part quoted: the exact
identity, never folded twice.

**Engine choices.** A MySQL/MariaDB database is the model's schema (`NsKind::Schema`): `CREATE/
DROP DATABASE|SCHEMA`, `GRANT … ON db.*` are `DdlKind::Schema` there (`ON *.*` is opaque).
MySQL `RENAME TABLE a TO db2.b` (or `ALTER TABLE … RENAME TO db2.b`) is a rename of `a` plus a
create of `db2.b`, so both schemas refresh. MySQL and MariaDB resolve an unqualified target
against the current database, so `RENAME TABLE db1.a TO b` is a rename of `db1.a` plus a create
of the unqualified `b`, resolved by the consumer like every unqualified name; SQLite keeps a
renamed table in its schema (fix round 1, I2). `CREATE SCHEMA s` elements other than `GRANT`
land in `s` (PostgreSQL refuses another schema), so the schema's effect covers them; a `GRANT`
element yields its own effect (fix round 1, m1). SQLite's `temp` schema (any ASCII case) makes an
object `temp`; PostgreSQL's `pg_temp`/`pg_temp_N` too. A column or table-constraint comment is
`DdlKind::Other` named by the column/constraint with `on` its table.

**Never a verdict.** `ddl` is computed after the report's other fields and read by no verdict
path (`decide`, `gate_class`, the policy, the exec gate). `classify`'s union of two lexing
readings compares the readings with `ddl` left out, as before, and unites their effects.
`ddl_effects_never_change_the_verdict` compares every statement of the existing corpora (read
corpus, escaped literals, the SQL-SAFE-06 bypass catalogue, the classifier seeds, T10's run-A
rows, this task's corpus: 3,360 statements) against a golden of their reports, `ddl` left out,
written at the `m4` tip `f52034b` before this task changed `src/` (the T1c stub changed no other
field since `fb98cf1`).

**Not detected.** Only background validation (M4 Task 22) sees:
- DDL run by a function that a plain `SELECT f()` calls when the classifier reads `f` as a read
  (a reviewed builtin, the profile's allowlist, the function catalog); an unknown `f` is
  `UNKNOWN`, so opaque;
- a direct catalog write the classifier does not see as a statement's own target: inside a
  data-modifying CTE, a routine or a trigger (a top-level `UPDATE pg_catalog.pg_class …` or
  SQLite `UPDATE sqlite_master …` is opaque, above).

## m4b-t08 — stream hold

Closes the M3 open item "the stream holds unbounded text on MySQL/MariaDB" (m3b-t05 fix round 1;
M3 ledger MUST-FIX for "Run as script"). Rulings: R-M4b-46 (the eager policy) and **R-M4b-47**
(two passes), which replaces R-M4b-46's trade-off (controller ruling U-3).

**Why the hold could not simply be lifted.** The stray-`END` backstop refuses every statement
back to the last block-tracked one (or to the script's start), after the fact. M3 built it for
blocks the splitter cannot see. M3's corpus names such blocks: `R1-my-stray-end`, and MariaDB
`sql_mode=ORACLE` anonymous blocks and routines, which are valid SQL. The default stream equals
the whole split for every chunking only because it holds that far back. A run that has already
sent a statement cannot take it back, so a constant-memory stream cannot equal the whole split
on such a script.

**Decision: an opt-in policy; the default is unchanged.**
- The types are `StreamPolicy::{Exact, Eager}` (`sql_split::stream`) and
  `StreamSplitter::with_policy(ctx, flavor, policy)`.
- `new` is `Exact`, and `Exact` keeps the M3 code path, the same items for every feed, and the
  equality property (`tests/stream.rs`, unchanged, plus `exact_policy_is_unchanged`). The T8
  review compared it feed by feed against the base build over 200,000 cases.
- Every M3 caller, and the editor, keep `Exact`.

**`Eager`, on MySQL/MariaDB.**
- **No block hold.** Items before the latest anchor are given out whether or not a
  block-tracked statement is held. The executable-comment and psql `\if` rules stay.
- **It stops at the first block mismatch.**
  - When the pass over the held text finds an `UnknownBlock`, the text before the anchor is
    split on its own.
  - If that pass has no mismatch, the one found lies in text still held, and its refusal of
    earlier statements is the backstop's reach-back. The items before the anchor go out from
    the clean pass. This costs one more pass per feed while the mismatch stays in the unsettled
    tail.
  - If that pass has a mismatch too, the stream binary-searches over prefixes that end where an
    item starts. The search always lands on a prefix with a mismatch whose predecessor has
    none. The stream gives out the items of that predecessor's pass, then one
    `StreamItem::Ambiguous { offset, reason: UnknownBlock }` at the mismatch, and stops.
    Nothing after it is given out. The search runs at most once per stream: O(n log n) on the
    held text, and then the stream ends.

**`Eager` differs from `Exact` on MySQL/MariaDB only (R-T8-4, fix round 3).**
- On PostgreSQL (every flavor), SQLite and Generic, `with_policy(Eager)` takes the `Exact`
  code path. It has the same items for every feed, `Exact`'s `STREAM_STATEMENT_MAX` `TooLong`,
  no caps and no extra anchors. `Exact` already gives out what is settled there, since only
  MySQL/MariaDB has the block hold.
- The property `eager_is_exact_off_mysql` compares the two feed by feed. It runs PostgreSQL
  with psql and none, with `standard_conforming_strings` off, SQLite and Generic, over the
  re-review's `COPY … FROM STDIN` pieces with lone `\r`s.
- This closes C-fr2-1, where a lone-`\r` anchor on a `COPY` line made a data row
  (`DELETE FROM users`) a statement. `a_copy_row_after_a_lone_cr_is_never_a_statement` pins it:
  every split into two chunks, eight-byte chunks, and a 64 KiB-padded version.
- The memory bound below is MySQL/MariaDB's. Elsewhere memory is `Exact`'s: bounded wherever
  line-start anchors come, but not on one-line scripts.

**`Eager` on MySQL/MariaDB: bounded memory (fix rounds 1 to 3; T8 review I2, re-reviews
I-fr1-1 and I-fr2-1; rulings R-T8-1, R-T8-2, R-T8-4).**
- **Anchors.**
  - An anchor is the line start of an item, after a `\n` only. A lone `\r` never ends a line
    for the anchor (R-T8-4): lone-`\r` anchoring and its check are gone.
  - Anchors are looked for among all the items held (`Exact` looks at the last 256 only). The
    item's strict start, after leading comments, must lie within the *span* of its line: a
    sixteenth of the byte cap, 4 MiB.
  - One function, `anchor_status`, decides for each item, both while streaming and at the end.
    It reads only the text before the item's strict start. The one exception is the last item
    while the text goes on: unterminated and shorter than 16 bytes, it is pending, because its
    first token could still become a comment.
- **The cap rule (R-T8-1).**
  - The stream refuses where two consecutive anchors are more than `STREAM_HELD_MAX` bytes
    apart, or hold more than `STREAM_HELD_ITEMS_MAX` items. Anchors here include the stream's
    start and the end of the text, and the count includes text already given out.
  - It gives out what precedes the first anchor of the first such gap, then one
    `StreamItem::NoBoundary { offset }` at that anchor, and stops.
  - A gap is decided only once the text seen proves it. The next anchor lies at the pending
    item's line, or no earlier than the span plus 16 bytes before the end of the text held.
  - A statement longer than the cap is such a gap, so it gives `NoBoundary` too; `TooLong`
    would need its end. Under `Eager` no statement over the cap is given out.
- **What is proven about chunking, and what is not.**
  - The rule depends on the text alone by construction. It is *tested*, not proven:
    - The property `the_cap_decision_does_not_depend_on_the_chunking` uses small caps (8–4,000
      bytes, 1–39 items, through `with_caps`). It compares random, one-byte, 3/1/17 and
      whole-text chunks for identical items, in the 24 contexts.
    - `the_cap_decision_regressions` keeps the six inputs it shrank to.
    - `the_cap_refusal_does_not_depend_on_the_chunking` runs the re-review repros at a 4 MiB
      test cap (fr1) and at caps 736 / 1 (fr2, MySQL-adapted). Each runs in eight chunkings:
      1 B, 4 KiB, 64 KiB, 1 MiB, alternating, mixed 65,536 / 4,093 / 1,000,003, seeded random,
      and the whole file.
    - `the_cap_refusal_does_not_depend_on_the_chunking_at_the_real_cap` runs both repros at
      64 MiB in seven of those chunkings (all but 1 B). It is `#[ignore = "perf"]` and gated on
      `HACIVAT_PERF=1`. CI's nightly `sql-differential` job runs it in release, with the
      properties at 100,000 cases (`# ## m4b-t08-splitter`).
  - So **Task 12's rule that pass 2 is fed the same chunk sequence as pass 1 is mandatory**, not
    belt and braces. Same fixed blocks, every read filled. A clean pass 1 implies a clean pass 2
    only for the same chunks. That they agree for other chunks is tested, not proven.
- **The caps (R-T8-2).**
  - `STREAM_HELD_MAX` = `STREAM_STATEMENT_MAX` = 64 MiB, so every statement `Exact` runs fits,
    such as a mysqldump row with a large `--hex-blob` value.
  - `STREAM_HELD_ITEMS_MAX` = 65,536. A pass costs a few hundred bytes per item, and one line of
    16 MiB of short statements measured about 600 MB of RSS without this cap.
  - `with_caps` exists only under `cfg(test)` or sql-split's `test-support` feature, which only
    the crate's own tests turn on.
- **The bound.** Held text is at most the byte cap, plus the span and the split interval past
  the cap (a sixteenth each), plus 16 bytes and the chunk being fed. That is 72 MiB at 64 KiB
  chunks.
- **Measured peak RSS at the real caps** (fix round 2; debug build, macOS `/usr/bin/time -l`,
  one process per shape, `rss_shapes`). Each input is fed in 64 KiB chunks until 66 MiB or
  until it stops. Nothing comes near 1 GB; the maximum is 287 MB, on `--` comment lines. With
  lone-`\r` anchors gone (fix round 3, re-measured), the lone-`\r` shapes stop instead of
  settling: short lone-`\r` statements at the item cap (2,031,616 bytes held, 58 MB), 1 KiB
  lone-`\r` dump lines at the byte cap (69.2 MB held, 135 MB), and `--` comment lines ending
  in lone `\r`s at the byte cap (76 MB). One line of short statements stops at the item cap after
  983,040 bytes (44 MB). The 150 MB dump of 1 KiB `INSERT` lines holds 1,024 bytes (4.6 MB).
- **What the caps refuse on MySQL/MariaDB that `Exact` runs.** All of these fail closed with
  `NoBoundary`:
  - a statement longer than 64 MiB (`Exact` gives `TooLong` for it as well);
  - more than 64 MiB of text, or more than 65,536 items, between two line-start statement
    boundaries: one very long line of statements, a minified script, or 64 MiB of comments or
    blank lines with no statement;
  - **CR-only files and lines** (classic Mac line ends): a lone `\r` is no line end for the
    anchor, so such a file or line refuses once it passes a cap. `Exact` holds it whole and
    runs it.
  - **Lines that start with a byte-order mark** are never anchors, as under `Exact`, where the
    rule comes from `incremental::anchor`. A file concatenated from UTF-8 files with BOMs can
    put a gap over the cap.
  - a statement with more than 4 MiB of leading comments, whose line is then no anchor.

  Task 12 reports `NoBoundary` as "no statement boundary within 64 MiB from line N; the file
  was not run". A `COPY … FROM STDIN` block over 64 MiB, such as a pg_dump plain-format table,
  is PostgreSQL, so `Exact` handles it now. T12 needs no message for it here.

**R-M4b-47: how "Run as script" uses it (Task 12).**
- On MySQL/MariaDB, "Run as script" reads the file twice.
  - **Pass 1** streams the whole file through `Eager` and executes nothing. If any item refuses,
    the whole file is refused, as M3's whole split refuses it.
    - An item refuses when `StreamItem::refuses` is true: an `Ambiguous`, a `TooLong`, a
      `NoBoundary`, or a statement that is not `Exact`.
    - `stream::any_refuses(&items)` checks a batch, and pass 1 checks every `feed` and the
      `finish`.
    - `StreamSplitter::stopped()` is **not** enough. A missing `;` mid-file gives an
      `Ambiguous` and a `Heuristic` statement, and the stream goes on
      (`a_refusal_mid_file_does_not_stop_the_stream`).
  - **Pass 2** runs only after a clean pass 1. It re-reads the file and streams it through
    `Eager` **in the same chunk sequence** (mandatory, above) to execute. Task 12 checks the
    file's stamp before pass 2 and for every chunk.
- **What this rests on.** For every input, the eager stream either gives out an item that
  refuses, or equals the whole split exactly. Off MySQL/MariaDB it is the whole split, because
  `Exact` is. It refuses exactly when the whole split does, except past the caps, where it
  refuses on its own.
  - So no statement of a script that M3 would refuse is ever executed. That includes the body
    `DELETE` of a block the splitter missed, which the stop alone would have given out first.
  - Memory stays constant on MySQL/MariaDB.
- **The cost.** A file is read twice. A MySQL file past the caps is refused with a clear reason
  (see "What the caps refuse").

**What holds, and how it is tested (`tests/stream.rs`, `## m4b-t08-stream-hold`).**
- **`check_eager`** holds these invariants for every chunking and in one chunk:
  - the stream is the same for every chunking;
  - it gives out a stop or equals the whole split;
  - it refuses exactly when the whole split refuses;
  - without a block mismatch, or off MySQL/MariaDB, it equals the whole split and the default
    stream;
  - with a mismatch, it ends with its only `UnknownBlock`, which the whole split reports too,
    and its statements and client commands are a prefix of the whole split's.
- **Where it runs:**
  - the property over generated scripts (blocks, `DELIMITER` changes and `DELIMITER` in
    comments, stray and matched `END`s, ORACLE blocks set in the script, lone `\r`, quoting)
    under 24 contexts: MySQL and MariaDB with default modes, `no_backslash_escapes`,
    `ansi_quotes` and `mariadb_oracle_mode`, MySQL 5.7, MariaDB 10.3, with and without the mysql
    client, and the other families;
  - the corpora, in 6 chunkings: the split cases, the MySQL and MariaDB profile fixtures,
    `FX-SPLIT-MY-01..05`, the read corpora, `lex/mysql.toml` under each case's own modes, and
    the datagrip MySQL rows. Of these, 650 texts equal the whole split and 18 stop.
- **`a_misread_block_is_a_stop_or_the_whole_split`** pins R-M4b-47's property on
  `R1-my-stray-end`, `R2-stray-end-refuses-to-start`, and an ORACLE anonymous block and routine,
  with ORACLE mode both set by the session and set by the script. It runs in 28 chunkings and
  simulates pass 1.
- **The cap rule** is covered by the tests above, `every_memory_shape_is_bounded` (12 MySQL
  shapes at a 4 MiB test cap, each measuring `held_len()` after every feed) and
  `a_lone_cr_is_no_anchor`.

**Interfaces for Task 12.** These are reached through `sql_split::stream` (the crate root's
re-export list is not in this task's files):
- `StreamPolicy`;
- `any_refuses`;
- `STREAM_HELD_MAX`;
- `STREAM_HELD_ITEMS_MAX`.

`StreamItem::NoBoundary` is new. `held_len()` is `#[doc(hidden)]`; `with_caps()` is test-only.

## m4b-t12 — the held-items accessor

- `StreamSplitter::held_items()` (`#[doc(hidden)]`; a named exception in T12's fix round 1, I4)
  counts the items the last split of the held text found in what stays held, on the `Exact` path.
  It is 0 before the first split, after a stop, and on the eager path, which has its own item cap.
- It is a count only. `Exact` gives out byte for byte what it gave before, and the sql-split suite
  is unchanged.
- "Run as script" refuses a file off MySQL/MariaDB with `NoBoundary` once the count passes
  `STREAM_HELD_ITEMS_MAX`, as `Eager` does on MySQL (ADR 0006 `m4b-t12`).
- The held text is split again as it doubles, so the count lags the text by at most that much.
  The largest split before the refusal is about twice the cap's worth of items: about 90 MB RSS
  for a line of tiny statements.

## m5-t01a — the salsa exemptions taken, by name

- P22 kept `salsa` and `sql-sema` out of every `crates/sql` crate and named M5's exemptions for
  this ADR. M5 Task 1a takes exactly two, by crate name (`xtask/src/check_deps.rs`
  `SALSA_EXEMPT`): `sql-sema` may reach `salsa` (with `salsa-macros` and `salsa-macro-rules`);
  `sql-ide` may reach those and `sql-sema`.
  Every other `crates/sql` crate, `sql-lint` and `sql-fmt` included (R-M5-3), stays salsa-free;
  the exemption does not lift any other forbidden name (a runtime, `hacivat-l10n`, GPUI).
- `SemaOutsideApp`: only `sql-ide` (normal), `hacivat-sql-editor` (any) and the tests of
  `sql-lint`/`sql-fmt` depend on `sql-sema`; no `crates/core` crate reaches it. Fix round 1: no
  crate but `sql-sema` and `sql-ide` names a salsa crate, and no Core-layer crate names `sql-ide`,
  by any edge kind. The guard's own list (`GUARD_FORBIDDEN`) is unchanged.
- `ResolveBelowSafety` (R-M5-32): `sql-safety -> sql-resolve` is the only direction.
- The classifier's M5 seams are fail-closed stubs: `backend/own.rs` (`Unknown` +
  `NotImplemented`, not in `plan_for`; reached only through the hidden test hook
  `own_backend_classify`, and a test proves no production source names it), `second_opinion.rs` (the only way other crates reach
  `sqlparser`; no `sqlparser` type in its API) and `views.rs` (Task 23 moves `build_views` there).
  `plan_for` is unchanged until Task 26.
- Fix round 1 (R-M5-25): the classifier threads (`spawn_classifier_thread`, the scoped classifier
  thread) start through `sql_text::stack`, so they are big-stack threads for the parser too
  (ADR 0010 `m5-t01a`). `CLASSIFIER_STACK_BYTES` is `sql_text::stack::BIG_STACK_BYTES` (16 MiB,
  unchanged).

## m5-t23 — interim golden, the sqlparser code move, the own strict backend

M5 Task 23 (SQL-SAFE-02 step 5 "from P3", SQL-PARSE-01, R-M5-7, R-M5-26). **`plan_for` is not
changed** (`seams_m5.rs` `plan_for_is_unchanged_by_the_seams` still passes): MySQL, MariaDB and
SQLite stay on the interim plan, PostgreSQL on libpg_query, until Task 26.

### Step order (as the plan fixes it)

1. **Golden first** (commit `test(sql-safety): freeze the interim verdicts …`, before any code
   moved): `tests/data/interim_verdicts.tsv`, 3,229 rows, computed by the unchanged `classify`
   over SAFE-06 run A (`sql-testkit/bypass/*.toml`, `bypass_run_a.rs`'s context), Task 10's SAFE-06
   copy (`tests/data/safe06_interim.toml`), the read corpus (all four engines), `known_gaps.toml`
   (every dialect a row names, its `sql_mode`) and the M3 T20 mutation seeds (each seed's tag
   context). Columns: id, FNV-1a 64 of the text classified, request class, effect bits, flag
   bits, reason codes (items and pre-decision, sorted, unique), destructive kinds, and
   `policy::decide` in all 15 `Profile` × `Actor` cells (`A`, `C:<codes>`, `D`). No corpus text.
   PostgreSQL rows are in it too (today's libpg_query verdicts), so Task 26's property also covers
   the PG cross-check. Run A′ sends the rows whose context is the session's own (no `modes`,
   `search_path`, `allowlist`): the same statements in the same default context, so their
   verdicts are run A's rows. The corpora and the row format are shared code
   (`tests/support/golden.rs`) for Task 26's `switch_props`. Regenerating needs
   `HACIVAT_GOLDEN_WRITE=1` and a reason here.
2. **Move, do not rewrite** (two `refactor` commits, reviewable with
   `git diff --color-moved=zebra`; `interim_verdicts_unchanged_after_the_move` byte-equal after
   each). Changed lines inside moved blocks: visibility only (`pub(crate)`), and rustfmt
   rewrapping the three signatures that grew past 100 columns. **Deviations (where, and how
   much moved):**
   - The sqlparser reading went to **`src/backend/second_opinion.rs`** (a private backend module),
     not to `src/second_opinion.rs`: Task 1a's tests (`stubs.rs`
     `no_sqlparser_type_in_the_public_api`, `seams_m5.rs`: `second_opinion.rs` never `use
     sqlparser`) and R-M3-54 keep `sqlparser` inside `backend/`. `src/second_opinion.rs` stays the
     public seam (`SecondOpinion`, `opinion`).
   - Moved with the named items because they cannot stay behind once Task 45 deletes the interim
     orchestration: the helpers `Walk` calls (`update_targets`, `delete_targets`, `base_tables`,
     `always_true`, `predicate`, `qualified`, `join_without_on`, `drop_object_kind`,
     `variant_name`, `PosMap`, …), `parse`, `sql_dialect_for`, `RECURSION_LIMIT` and `SQLPARSER`;
     with `build_views` into `views.rs`, the readings it reads (`ExecComment`, `Reading`,
     `exec_comments` with the `AmbiguousCommentEnd` both-ways rule, `mariadb_comment_on_mysql`,
     `reading_count`, `MAX_READING_BYTES`, `blank`, `supported`) and `statement_views`; the
     statement report builder (`finalize`, `mark_unknown`) into `backend/own.rs` (both
     orchestrations build a report the same way). Four unit tests of the moved code moved with it.
   - `views::threshold_views(text, ctx) -> Result<Vec<String>, Vec<Reason>>` is the public reading
     (this crate's types only); the plan's `views::build_views(…)` signature takes crate-private
     types and stays `pub(crate)`.
3. **Second opinion** (`second_opinion::opinion`): the moved interim reading of one view, without
   the pre-scan: tokenize (unescaping off), `agreement()` as `token_agreement`, the MySQL DML
   rewrite, the strict parse (recursion limit 50), our lexer's statement count, the walk
   (effects, flags, reasons; `kind` from the statement table, only when it parsed) and the
   catalog effects. Fails closed: a parse failure is `parsed = false`, `kind = None`, `UNKNOWN` +
   `ParseError` (`TooComplex` at the recursion limit); a dialect it does not serve is
   `UnsupportedDialect` with `token_agreement = Err`; a view our lexer could not read is
   `LexError`. The public `opinion` uses the default classification context (no allowlist,
   catalog or search path); the own backend calls the crate-private reading with the request's.
4. **Own backend** (`backend/own.rs`, `OwnBackend` implementing `Backend`, the hidden harness
   `own_backend_classify` and `own_backend_hooks`): per statement, every threshold view
   (`views::statement_views`, exactly the interim path's: ≤ 16 views, the ambiguous-end rule, the
   request's reading budget); per view the M3 pre-scan (as the interim path runs it), our Strict
   parse (`Limits::STRICT`) and its `VisitExhaustive` walk, and the second opinion. Combine
   (R-M5-7, `MostDangerousOfAll { deny_if_any_fails: true }`): either reading failing is a doubt;
   our kind and sqlparser's differing (both read, `EXPLAIN`'s `analyze` aside) is
   `ParserDisagreement`; a `token_agreement` error keeps M3's reason; class, effects, flags,
   reasons, destructive patterns, touched objects and catalog effects are the union; then
   `finalize` as on the interim path. On the second opinion's side the interim fallbacks stay:
   SQLite `PRAGMA` is the pre-scan's PRAGMA grammar; where sqlparser rejects a MySQL/MariaDB
   view the narrow read grammars (P-M3b-35) stand in (`SHOW`, `DESCRIBE t`, the inner statement
   of `EXPLAIN`/`DESCRIBE <stmt>` and MariaDB's `ANALYZE <dml>`, two levels).
   - Kinds: `data/{mysql,mariadb,sqlite}/own_kinds.toml` map each `sql_syntax::StmtKind` to the
     `report::StmtKind` sqlparser's table gives the same statement (so the two compare kind to
     kind), with base effects in `statements.toml`'s vocabulary, read by the same loader
     (`variant` names the own kind; a row must name a real `StmtKind`). `ALTER|RENAME USER|ROLE`
     is refined to `Grant` (sqlparser's `AlterUser`). A kind without a row is `UNKNOWN`.
   - SAFE-07's destructive patterns and the touched objects come from the second opinion's
     walk, as today; Task 27 adds the own tree's (`JoinWithoutOn`, the resolution refinements).
   - Measured against the interim harness on every non-PG golden case (2,105): **never weaker**
     (class ⊒, effects ⊇, flags ⊇, reasons ⊇, destructive ⊇, decisions non-decreasing in the 15
     cells, `Confirm` reasons ⊇); 53 cases stricter, every one a Strict refusal of ours: 40
     adversarial seeds (MySQL `SET @@global.x.y`, `SHOW PROFILE`, `{fn …}`, `a::INT`, …), the
     MariaDB `RETURNING` forms our grammar marks classifier-unsupported, SQLite's `RETURNING`
     behind its 3.35 version gate (an unknown version fails closed), MariaDB `ANALYZE DELETE`,
     MySQL `EXPLAIN ANALYZE UPDATE|DELETE`, and the 10 read-corpus rows below.
5. **PG cross-check** (`own::pg_cross_check(text, ctx, libpg_kind) -> PgCheck`, with
   `apply_pg_check`; Task 26's PG plan calls them): our Strict parse only, its kind through
   `data/pg/own_kinds.toml` (the kind the PG backend gives the libpg_query node that kind agrees
   with, `pg_supported_kinds.toml`), refined as the PG backend refines `TransactionStmt`
   (`ROLLBACK TO` is `Savepoint`). Two known kinds that differ → `Disagree` → `Unknown` +
   `ParserDisagreement` (denied in every cell); a Strict refusal, `UNKNOWN_STMT` or a kind with no
   row → `OwnGap`, never a denial (R-M5-6; Task 26 adds `own_parser_gap`). The PG table's effects
   are all `UNKNOWN`: libpg_query stays the authority for effects (P-04).
   `pg_own_kinds_agree_with_the_pg_statement_table` checks every pair of
   `pg_supported_kinds.toml` against `data/pg/statements.toml` and the backend's refinements.

### C-M5-4 (libpg_query's debug assertions): decided, no pre-screen

`pg_query` 18.1.0's `build.rs` defines `USE_ASSERT_CHECKING` when `PROFILE == "debug"` (every
profile that inherits from `dev`; its `DEBUG == "1"` test never matches, Cargo passes
`true`/`false`). Release builds, and any profile inheriting `release`, have no assertions.
**Decision:** the classifier's in-process libpg_query calls (`backend/pg.rs`,
`hacivat-exec/src/units.rs`) get no pre-screen in debug builds, and Task 23 adds no libpg_query
call (the cross-check parses with our parser only). Why: an assertion abort is fail-closed (the
process dies before anything is sent; no statement is ever allowed by it); the assertion sites are
libpg_query internals, so a pre-screen could never be complete and would be a third parser to
maintain; debug builds are developers' and CI's, where the inputs that reach those sites come
from fuzz and hostile corpora, which Task 19's harness already runs in child processes. Task 26
keeps this unless its review finds an assert reachable by an honest statement (then: run
libpg_query out of process in debug builds only).

### `known_gaps.toml` re-triaged

Every row has `own_expect` and `own_note` (`known_gaps_each_have_an_own_verdict`). The own
verdict equals the interim one for 29 rows (most false denials stay: sqlparser still rejects
`MOD`, `TABLE t`, `CAST … CHARACTER SET`, `ISNULL`, `AS MATERIALIZED`, `LOCK IN SHARE MODE`, …,
and `deny_if_any_fails` keeps the denial; our parser reads them, so Task 26 closes none by the
switch alone); 2 are stricter (`mariadb-insert-returning`, `mariadb-delete-returning`: `Write` →
`Unknown`, our MariaDB grammar marks `RETURNING` classifier-unsupported). None is weaker.

### Deviation for the controller: the read corpus under the own backend

`read_corpus_has_no_false_denial_own` (plan: every entry `Read`) holds for every entry but 10,
pinned exactly in the test (`OWN_READ_GAPS`; each asserted still denied with `ParseError`, and a
fix must remove its row): `JSON_TABLE(… COLUMNS …)` (3: T15's recorded gap), `SHOW COUNT(*)
WARNINGS` (2: T16's recorded gap), MariaDB `SHOW AUTHORS|CONTRIBUTORS|LOCALES` (3: forms outside
T16's `SHOW` list, unrecorded until now), and SQLite `x > ALL (subquery)` / `x = ANY (subquery)` (2:
SQLite has no quantified comparison, so the server rejects them; sqlparser over-accepts them and
the M3 corpus copied them from MySQL's). The first eight are false denials once Task 26 switches:
they need a grammar fix (owners: Task 20 checks acceptance; the grammar tasks' rules) or an
admitted ruling before the switch. The SQLite two are corpus errors; the corpus is left as is,
because the frozen golden's ids are positions in it.

### Carries

- **Task 26:** place `OwnBackend` (`own.rs`) and the cross-check in `plan_for`; record
  `sql-parser <sha>` (the harness records `sql-parser`/`strict`); move `PRESCAN` out of
  `interim.rs` before Task 45 (`own.rs` has its own copy of the constant); the 10 read-corpus rows
  above and the 53 stricter cases are the switch's new denials (none is a relaxation, so no
  `relaxed.toml` row); MariaDB `ANALYZE <dml>` becomes `Unknown` after the switch (T28's ruling
  read it as the bare DML: a grammar carry).
- **Task 27:** destructive patterns from the own tree (`JoinWithoutOn` for MySQL multi-table
  `UPDATE`/`DELETE`), sharing the second opinion's targets so production confirmations do not
  double.
- **Task 45:** delete only `classify_interim_here` and its plan arm; `backend/second_opinion.rs`,
  `views.rs` and `own.rs`'s `finalize` stay.

## m5-sec1 — client encodings that read a statement differently from Hacivat

**Finding** (hostile review of M5 Task 22, C2; investigated on `main` 9f7a7469 and `m5`
1fe849f1, whose drivers, gate, run service and prescan are byte-identical; line numbers are
main's). Hacivat lexes, splits and classifies every statement as UTF-8 text and sends its UTF-8
bytes. Under a client encoding whose trail bytes include `0x5C` (MySQL/MariaDB `gbk`, `big5`,
`sjis`, `cp932`, `gb18030`; PostgreSQL `SJIS`, `BIG5`, `GBK`, `UHC`, `GB18030`, `JOHAB`) the
last byte of a UTF-8 character can lead a two-byte character that swallows the backslash after
it: `丁` is `E4 B8 81`, `81 5C` is one `gbk`/`SJIS` character. `SELECT '丁\'; DROP TABLE orders;
-- '` is then one `SELECT` of a literal to Hacivat (class `Read`: no question, even on
production) and a `SELECT`, a `DROP` and a comment to the server. MySQL lexes in
`character_set_client`; PostgreSQL converts the whole message from `client_encoding` before it
lexes it (so `backslash_quote = safe_encoding` never sees the `\'`).

**The product path, per dialect.**
- *What is sent.* Run 1/2/3 send each unit with `Protocol::Extended` (`hacivat-exec`
  `service.rs:502-504`), a selection run as one (`UnitKind::Verbatim`) with `Protocol::Simple`,
  classified `Expect::Script` (`units.rs:349,359`). Script runs and the playground use the same
  service.
- *MySQL/MariaDB, read-write.* The connection asks for `CLIENT_MULTI_STATEMENTS`
  (`hacivat-driver-mysql` `connect.rs:129`, `.multi_statements(!req.read_only)`). Extended sends
  a statement prepared (`COM_STMT_PREPARE`: the server parses one statement and refuses a second
  with 1064), except every `SET` (`exec.rs:376`, `typed.rs:887`: `extended_route` → text) and a
  statement the server cannot prepare (`ER_UNSUPPORTED_PS`, `exec.rs:392`, `typed.rs:900`), which
  go out over `COM_QUERY`; Run as one is one `COM_QUERY` (`exec.rs:373`, `typed.rs:827`). A
  multi-statement `COM_QUERY` lexes each statement only when it reaches it, in the character set
  its predecessors left.
- *MySQL/MariaDB, read-only.* No multi-statement capability, Run as one refused
  (`hacivat-session` `run.rs:443`), `SET NAMES utf8mb4` in the guard's setup
  (`hacivat-guard` `plan.rs:89`), every statement inside `START TRANSACTION READ ONLY`.
- *PostgreSQL.* Extended is one `Parse` (the server refuses several commands); Run as one is a
  simple-query message (`hacivat-driver-pg` `typed.rs:567`, `exec.rs:310`), parsed whole, in the
  encoding it arrived in. `tokio-postgres` asks for `client_encoding=UTF8` at startup, which
  outranks role, database and server settings (`connect.rs:117`); the read-only guard sets it too
  (`plan.rs:74`).
- *Who may change the encoding afterwards.* Nothing pinned it on a read-write MySQL connection
  after the handshake, so a server with `character_set_client_handshake = OFF` and a `gbk`
  default, or an `init_connect` that sets one (non-`SUPER` users), gave every session `gbk` with
  no statement at all. The classifier denies `SET NAMES`/`CHARSET`/`CHARACTER SET` and the lexing
  variables in every profile (`prescan.rs:752,775`; PostgreSQL `client_encoding`, `SET NAMES`,
  a literal `set_config`), but the exec gate applies the policy only on production and
  read-only connections (`gate.rs:1120`, `1222`): off production every class runs, so
  `SET NAMES gbk` and `SET client_encoding = 'SJIS'` run without a question. On production the
  changes that pass after one question: MariaDB `EXECUTE IMMEDIATE 'SET NAMES gbk'` (dynamic SQL,
  `Confirm`), a PostgreSQL `DO` block or a `set_config` whose name is not a literal (`Unknown`,
  `Confirm`), and (found here) `SET charácter_set_client = gbk`, a variable name with a letter
  outside ASCII, which the server's accent- and case-insensitive lookup may still match but the
  prescan's ASCII comparison did not (`SessionState` only). On MySQL `PREPARE` does not parse
  (denied), so `EXECUTE` has no prepared `SET` to run.
- *Exploitable on main: yes.* Production MariaDB and PostgreSQL after one confirmed "dynamic SQL"
  or "unknown" statement, and every MySQL production session whose server overrides the
  handshake's character set: a later Run as one of `SELECT '丁\'; DROP TABLE orders; -- '` is a
  `Read` that runs without a question and drops the table; on the MySQL family the `SET` route
  (`SET @x = '丁\'; DROP TABLE orders; -- '`) runs the `DROP` behind a confirmation that shows
  only a `SET`. A single prepared statement can be read differently too (`SELECT '丁\', f() --
  '` calls `f()`). Off production the same texts bypass only the calm unsafe-`DELETE`/`UPDATE`
  confirmation (writes run unasked there anyway). Read-only sessions are not exploitable.

**Decision: the server always lexes as UTF-8 when Hacivat sends; the classifier never vouches
for boundaries after an unread change.** Fail closed, in the drivers, below every caller (Run,
scripts, the playground, metadata reads, the read-only guard), not in the gate (which off
production is not consulted for this) nor in the run context (read lazily, only for runs).

1. **MySQL/MariaDB: pinned at connect, checked before the next send** (`hacivat-driver-mysql`
   `charset.rs`). Every connection's setup runs `SET NAMES utf8mb4` first (`mysql_async` runs
   the setup after the handshake and after every `COM_RESET_CONNECTION`, popping
   `Opts::setup` from its end, so the list is built in run order and reversed:
   `connect.rs` `setup_in_run_order`). The connection is unverified while a reset runs and stays
   so unless the reset's replay succeeded. Text sent over `COM_QUERY`
   (the `SET` route, Run as one, the 1295 fallback, `batch`) that `may_change` the character set
   (a byte outside ASCII, or `NAMES`, `CHARSET`, `CHARACTER`, `COLLATION`, `EXECUTE` anywhere;
   the pin itself excepted) leaves the connection unverified; the next `execute`, `batch` or
   typed `query` first reads `SELECT @@SESSION.character_set_client` and, unless it is
   `utf8mb4`/`utf8mb3`/`utf8`, sends `SET NAMES utf8mb4` before its own statement. A read the
   server refuses is answered by the pin, which decides by itself; a refused pin (or a broken
   connection) is that send's error, nothing of it sent. Why words suffice: the text goes out
   while the session lexes as UTF-8, so the server reads exactly its bytes; a change names its
   variable or runs text built elsewhere (`EXECUTE`); keywords and variable names cannot be
   escaped; a routine restores the caller's `character_set_client` when it returns (below). The
   prepared route never marks for lexing (every `SET` goes as text; `EXECUTE` and compound
   statements cannot be prepared). Why not a read after every
   statement: the read resets `ROW_COUNT()`, `FOUND_ROWS()` and the diagnostics area and would
   consume a one-shot `SET TRANSACTION`'s characteristics in its own autocommit transaction.
   `SHOW WARNINGS` and the probes neither check nor mark. Since the meta pool's connections go
   through the same driver, they are covered too (their own probe stays).
   **Results (CI follow-up, run 46876037379).** The read covers all three variables
   (`character_set_client`, `_connection`, `_results`; a `NULL` results set too) and pins
   unless every one is UTF-8, so results never come back in another set after a change the
   driver saw. A stored routine's `SET NAMES` leaves `character_set_results` changed after it
   returns (below), which no text shows, so: a `CALL` leaves the connection unverified; and
   every result's column definitions are checked (`decode::result_charset`, by collation ID:
   the UTF-8 IDs and `binary` are read as they are, every other classic ID is another set,
   MariaDB's `NO PAD` and `uca1400` IDs follow their families, an unknown ID only makes the
   connection check again). A text column in another set is kept as its bytes
   (`Col::Bytes`, never read as UTF-8 text), `execute` refuses such a summary
   (`Unsupported`: Hacivat's own reads then fail closed), and the connection is unverified, so
   the next send pins. The user sees at most one result as bytes, never other text.
   **MariaDB's metadata cache (CI run 46904930404, mariadb106).** With
   `MARIADB_CLIENT_CACHE_METADATA`, MariaDB omits a prepared statement's column definitions on
   execute when it deems them unchanged, and `mysql_async` reuses the cached ones; a changed
   `character_set_results` does not count, so after a function's `SET NAMES gbk` a re-executed
   `SELECT '丁'` came back as gbk bytes under definitions naming utf8mb4 (`Lossy([B6 A1])`).
   `mysql_async` patch §8 (`third_party/mysql_async/PATCHES.md`) no longer asks for the
   capability: every execute carries fresh definitions, so the check above sees the real set
   (test `patches.rs` `mariadb_metadata_caching_is_never_asked_for`; the Docker test's decoding
   check is unchanged: text `丁` or the raw gbk bytes, never `Lossy` text).
2. **PostgreSQL: the server's own report, checked before a send that could be read otherwise**
   (`hacivat-driver-pg` `wire.rs`, `exec.rs`). The wire observer keeps the last
   `ParameterStatus` of `client_encoding` (the server reports every change of it, including a
   rollback's, before its `ReadyForQuery`, so before `tokio-postgres` completes the request; a
   value cut short by the 64-byte capture is not vouched for). Before `execute`, `batch` or a
   typed `query` whose text holds a byte outside ASCII, a reported encoding other than
   `UTF8`/`UNICODE` is pinned with `SET client_encoding = 'UTF8'`, and the text goes out only once
   the server reported `UTF8`; otherwise the pin's error (a failed transaction's `25P02`) or
   `Unsupported` is the send's, nothing of it sent. ASCII text reads the same in every encoding
   PostgreSQL accepts from a client (all are ASCII supersets), so it goes out as it is: a
   `ROLLBACK` in a failed transaction is never blocked. Before any report the startup's `UTF8`
   stands. No extra round trip unless the encoding changed.
3. **The classifier** (`sql-safety`). A MySQL/MariaDB `SET` target that names a system variable
   with a letter outside ASCII is a lexing-mode change (denied in every profile; `prescan.rs`).
   In a MySQL/MariaDB script sent as one (`Expect::Script`), an item that may change the client
   character set unread (a lexing-mode change, dynamic SQL, `EXECUTE`, procedural code, a `SET`
   whose targets were not all read, an unparsed statement; not a routine call) followed by any
   item makes the report pre-decided `AmbiguousBoundary` at the next item (`classify.rs`
   `may_change_client_charset`): the gate denies it on production and read-only connections and
   asks off production when its raw words write. PostgreSQL scripts keep their items (parsed
   whole on arrival). Existing copy (`safety-reason-ambiguous-boundary`,
   `safety-reason-lex-mode-change`) says it: no new FTL message, EN or TR.

**Changes that name no `SET` (T22 re-review), and why the classifier is not the defence.**
PostgreSQL changes `client_encoding` through `set_config('client_encoding', …)` under any
spelling (`U&"set_c\006fnfig"(…)`), `UPDATE pg_settings SET setting = … WHERE name =
'client_encoding'` (the view's rule calls `set_config`; any user may), any function or `DO`
block, and a cursor's `FETCH` over such a query; the classifier denies the literal forms and
reads the rest as `Unknown` (a question on production, none elsewhere), so recognising
statements cannot be complete. The driver layer does not depend on it: the server reports
every change of `client_encoding` itself, whatever caused it, and 2 reads that report before
each send (`hacivat-driver-pg --test docker_sec1` runs every one of these vectors). One
statement per round trip on PostgreSQL holds by construction: Extended is one `Parse`; a
simple-query message (Run as one) is converted and parsed whole on arrival, in the encoding
in effect then, which 2 makes `UTF8`, so its statements are exactly the ones Hacivat split, and a
change inside the message cannot re-lex the rest of it. On MySQL and MariaDB a statement that
changes `character_set_client` must name it or run text built elsewhere (1's words). A stored
routine (procedure, function, trigger, event) runs in its creation context, and on return the
server restores the caller's `character_set_client` and `collation_connection` (the
`Object_creation_ctx` backup holds those two, as `SHOW CREATE PROCEDURE` lists them) **but not
`character_set_results`**: the first draft of this section claimed the whole character set was
restored, and CI run 46876037379 (mysql80) disproved it: after `CALL p()` (`SET NAMES gbk`)
a prepared `SELECT '丁\', 1 -- '` came back as the gbk bytes `B6 A1 27 2C 20 31 20 2D 2D 20`,
i.e. lexed as UTF-8 (the literal is whole) and returned in gbk. So lexing needs no mark after a
routine, but results do (1, Results). `hacivat-exec --test docker_sec1_client_encoding` checks
lexing (`HEX` of the literal) and decoding (`丁` as text, or kept as its gbk bytes, and as text
again at the next read) separately after a procedure and a function, and on MySQL reads both
variables from `performance_schema` right after the call (client `utf8mb4`, results `gbk`).
Session-state tracking (`CLIENT_SESSION_TRACK`) was not used: `mysql_async` does not request
it, and `session_track_system_variables` is a session variable any statement can empty.

**Not done, and why.**
- *Multi-statements stay on for read-write MySQL.* Run as one needs them, and `mysql_async`
  cannot toggle `CLIENT_MULTI_STATEMENTS` per command (no `COM_SET_OPTION`; patch §3 says the
  driver never sends one). With 1 in place the server's statement boundaries are Hacivat's for
  the `SET` route and the 1295 fallback (one statement each, classified `SingleStatement`; the
  1295 fallback only follows a prepare that parsed one statement), so a second statement cannot
  run there. A per-send toggle (a vendored `COM_SET_OPTION`) is optional hardening, not a fix.
- *No notice when the driver pins again.* A user who ran `SET NAMES gbk` off production finds it
  undone before the next send; Hacivat sends and decodes UTF-8 only, so no other client character
  set ever worked (results came back mis-decoded). Only the UTF-8 sets are kept: `latin1` and
  the other single-byte sets lex string boundaries alike but are not proven to lex every token
  alike (`swe7` reads `\` and `|` as letters), so they are pinned too (fail closed).
- *The off-production gate* still runs `DenyAlways` items without a question (its design since
  M3b); that is a product decision outside this fix (open question for the PO).

**Tests.** `sql-safety` `client_encoding_sec1` (every MySQL/MariaDB/PostgreSQL form denied in
every profile, the attack texts read as one statement, the `AmbiguousBoundary` rule and what
keeps its items) and the updated `classify::a_context_change_makes_every_later_item_unknown`
(named exception: its MySQL scripts after `sql_mode`, `SET NAMES` or `EXECUTE` are now
pre-decided, stricter than an `Unknown` item); `hacivat-driver-mysql` `charset` unit tests,
`charset_sec1` (scripted server: the setup pin, the read and pin before the next send on every
route, no read after other text, a refused read answered by the pin, a refused pin refusing the
send, the pin running first and a failed reset replay staying unverified) and `unit.rs` (the
setup's run order: the pin first; two fake-server matchers narrowed to the test's own `SET @`);
`hacivat-driver-pg` `wire.rs` (the observer's encoding, the pin before non-ASCII text, a pin that
does not take refuses the send on `execute`, `batch` and the typed path). Docker (CI only,
`#[ignore = "docker"]`): `hacivat-exec --test docker_sec1_client_encoding` (development and
production consoles of every PostgreSQL, MySQL 8.0/8.4 and MariaDB line: the server-side control
splits under `gbk`, the attacks through Run as one, the `SET` route and a prepared statement
keep the table and return Hacivat's literal, the encoding is UTF-8 again; production's direct
forms deny) and `hacivat-driver-pg --test docker_sec1` (a plain `tokio-postgres` control deletes
under `SJIS`; Hacivat's driver, on every route and after every change vector above, does
not). The MySQL-family Docker test also checks what a routine restores and what it leaves
(above).

**Carries.**
- **C-M5-6 → T26 and the splitter.** After a client-encoding change in the same text, Hacivat's
  lexing is not the server's: T26's own backend, when it replaces the interim one for MySQL and
  MariaDB, keeps `may_change_client_charset`'s rule (or an equivalent) for scripts sent as one;
  the splitter and the editor's boundary refinement (T46) never mark the text after such an item
  certain for a Run as one. PostgreSQL is exempt (whole-message parse).
- **C-SEC1-1 (PO):** whether the off-production gate should ask for `DenyAlways` items
  (`LexModeChange`, `PrivilegeChange`), and whether a pin the driver had to repeat deserves a log
  line.
- **C-SEC1-3 (PostgreSQL behind a pooler or proxy):** 2 trusts the server's `ParameterStatus`
  reports. A pooler or proxy that drops later reports of `client_encoding` (one that forwards
  only the startup's) makes 2 fail open. Carry: on a connection known to be proxied, read
  `SHOW client_encoding` before a send with a byte outside ASCII (PgBouncer forwards the
  report; a custom proxy is not checked).
- **C-SEC1-4 (MySQL, persistent refusal):** a server that refuses the pin itself on every try
  (a hostile `init_connect`-style setup cannot do that; a broken one could) refuses every send
  until a reset or reconnect: fail closed, by design.
- **Dumps run as one, off production:** a mysqldump-style text (`/*!40101 SET NAMES utf8mb4 */;`
  then the `CREATE`/`INSERT`s) run as one is now `AmbiguousBoundary` (3); off production the
  gate asks once, never suppressible, when its words write (every dump's do). Intended: the
  server lexes the rest in whatever the comment set.
- **Introducers:** `_gbk'…'` names the literal's character set after lexing; the pinned session
  lexes the text as UTF-8 either way. `docker_sec1_client_encoding` checks it with a control
  (`SELECT _gbk'丁\'; DROP TABLE …; -- '` run as one keeps the table).
- **C-SEC1-5 (names and messages):** column names, `SHOW WARNINGS` text and error messages
  also come in `character_set_results`. After a function's or a trigger's `SET NAMES` they
  may be misread for the one statement that reveals the change (a result without a text
  column reveals nothing until a later one); the next send pins. A per-name check needs the
  charset tables `mysql_async` does not expose (an `encoding_rs` dependency: a manifest edit).
- **C-SEC1-2 (optional hardening):** a vendored `COM_SET_OPTION` so a read-write MySQL connection
  carries `CLIENT_MULTI_STATEMENTS` only while a Run as one is sent.

## m5-t26 — the classifier switch

M5 Task 26 (SQL-SAFE-02 step 5 "from P3", SQL-PARSE-01, R-M5-6, R-M5-7, R-M5-26; P-5). Two
commits, in this order: `test(sql-safety): interim verdicts for the T20 corpora` (the golden's new
rows, computed by the still-live interim path), then the switch.

### The plan (`backend/plan.rs`)

| Dialect | `plan_for` | Backends recorded (`SafetyReport.backends`) |
|---|---|---|
| PostgreSQL, PG-wire flavours | `Plan::PgWithCrossCheck` | `libpg_query 18.1.0`, `sql-parser <rev>` |
| MySQL, MariaDB, SQLite | `Plan::OwnPlusSecondOpinion` | `sql-parser <rev>`, `sqlparser 0.64.0`, `lexer-prescan 1` |
| every other dialect | `Plan::Unsupported` | none (`UnsupportedDialect`) |

No engine stays on the interim path (P-5): `plan_for` never answers `Plan::Pg` (libpg_query
alone) or `Plan::Interim`; only `reference_plan_for` does, for `classify_interim_reference`.
`sql_dialect::purpose`'s `SafetyClassify` rows record the same (named exception: PG `[LibPgQuery,
OwnStrict]` `AuthoritativeThenCrossCheck`; MySQL/MariaDB/SQLite `[OwnStrict, SqlparserRs,
OwnLexerPreScan]` `MostDangerousOfAll { deny_if_any_fails: true }`).

`<rev>` is `option_env!("HACIVAT_GIT_SHA")` at build time, `unversioned` without it (no build
script, no manifest edit); a release pipeline that sets it records the revision. The libpg_query
entry keeps its `libpg_query`/`18.1.0` name (the plan's `pg_query 18.1.0 / PG 18.6` wording is not
taken: tests and the audit record already read that name).

The orchestration around the backend is unchanged: L0 (size, lexing, token count, nesting) and
the operator-chain/cloning bounds run before any parser wherever `sqlparser` reads
(`Plan::bounds_operator_chains`: the T16b carry, `deep_json_table_nesting_is_refused_before_any_parser`),
then the pre-pass, the execution-mode split, the lexing-mode readings, the context-change taint
and the producer contract; `copy_to_client` and the PG `standard_conforming_strings` readings key
on `Plan::is_pg`.

### R-M5-6: the PostgreSQL cross-check, with both citations

libpg_query stays the authority (P-04); our Strict parse cross-checks each statement's kind
(`backend::pg::PgCrossChecked`, calling Task 23's `own::pg_cross_check` on the statement's own
bytes after libpg_query's report is built). The spec conflict, as R-M5-6 names it:

- `alg/13` SQL-SAFE-02 step 5 (`13-sql-safety-lint-format.md:154`): "PG: libpg_query
  authoritative + own strict cross-check; *any backend failure* → `Deny(ParseError)`".
- `alg/11` SQL-PARSE-01's per-dialect matrix (`11-sql-parsing-and-semantics.md:79`): PostgreSQL
  "Deny if: libpg_query fails; kinds disagree" (our own failure is not listed).

This switch follows PARSE-01: two known kinds that differ → `Unknown` + `ParserDisagreement`
(every profile, admin included); our gap (a Strict refusal, `UNKNOWN_STMT`, a kind without an
own-kinds row) is recorded in the new `SafetyReport.own_parser_gap` (the statement ranges;
carry to M8: the audit record is to keep it, later Karagöz's too; nothing reads it yet) and is
never a denial. Only a kind libpg_query read
(a statement-table row) is checked. `Agree` changes nothing: the PG report equals the
reference's but for `backends` and `own_parser_gap` (`pg_cross_check_through_classify`,
`pg_cross_check_agrees_on_the_t14b_carries`). **PG-wire flavours** take the same rule (they
share PostgreSQL's plan; R-M5-6 names PostgreSQL only). **Open for the controller:** PARSE-01's
PG-wire row reads "+ own PG strict | either fails" at P3, i.e. our gap would deny on Cockroach,
Redshift, Yugabyte. A first cut did that and broke M3's Redshift production gate test
(`hacivat-exec/tests/gate.rs` `production_one_typed_name_approves_one_occurrence`: `DROP OWNED BY`
is our gap, so the gate answered `ParseError` instead of its several-targets denial), so it was
withdrawn pending a ruling: denying there turns each of our 67 PG gap forms into a PG-wire false
denial.

Fixed while wiring it (Task 23's table met the PG backend's refinements for the first time): the
backend calls a top-level `VALUES` list `Values` and `SELECT … INTO t` `CreateTable`, where
`data/pg/own_kinds.toml` gives `Select`; every `VALUES` read was a `ParserDisagreement` (the read
corpus's `VALUES (1, 'a'), (2, 'b')` found it). The cross-check now refines `SELECT … INTO` to
`CreateTable` and compares `Select` and `Values` as one query kind (`pg_same_kind`; both
`KindRule::Effects`, libpg_query gives the effects). Over the golden's 1,122 PostgreSQL and
PG-wire cases the cross-check adds no reason at all; 67 cases record a gap (`SELECT … INTO`,
`SET SESSION CHARACTERISTICS`, `CHECKPOINT`, role and database DDL, rules, …).

### R-M5-7: MySQL, MariaDB, SQLite

`OwnBackend` (Task 23) is the plan's backend: per executable-comment threshold view, the M3
pre-scan (mandatory, unchanged), our Strict parse and `VisitExhaustive` walk, and the `sqlparser`
second opinion, united `MostDangerousOfAll { deny_if_any_fails: true }`. Task 23 review carries
taken here:

- the walk flags MariaDB's `seq.nextval` pseudo-column itself (`Rule::ColumnRef`: a qualified
  name whose last part is `nextval`, any case, quoted or not), not only the pre-scan
  (`own_walk_flags_nextval_itself`, through the new hook `own_backend_hooks::own_walk_effects`);
- `data/{mysql,mariadb}/own_kinds.toml` gain `GrantRole` → `Grant` (`PRIVILEGE`,
  `PrivilegeGrant`): `GRANT r TO u` was `UNKNOWN` (`a_mysql_role_grant_is_a_grant`);
- `SET x = (SELECT …)` is the `SET` it is (its targets against the harmless list, as the
  interim path reads them) and its query's effects join it: a lock, a denied call, a row lock, a
  user-variable assignment or an unknown function inside never hides behind a harmless target
  (`a_set_with_a_query_value_is_a_set_and_its_query_is_read`);
- the never-weaker measurement is a committed test (`own_harness_is_never_weaker_than_the_interim_harness`),
  and the full report's is R-M5-26's property below.

The T4b/M3 hint carry holds on the switched path (`optimizer_hints_are_read_after_the_switch`:
`SET_VAR` read wherever the hint stands, our tree's hints and the pre-scan's). C-M5-6 holds: a
client-encoding change makes every later statement of the text `Unknown`
(`a_client_encoding_change_leaves_the_rest_unknown_after_the_switch`, MySQL, MariaDB, PostgreSQL);
m5-sec1's `may_change_client_charset` and its non-ASCII variable rule sit after the backend in
`classify_with` and in the pre-scan, which the own backend runs, so they apply unchanged.

MariaDB `ANALYZE <dml>` and `RETURNING` (R-M5-75's carry against T28's ruling): **kept
fail-closed** (`Unknown`, `ParseError`): our MariaDB grammar marks both classifier-unsupported,
so `deny_if_any_fails` denies them in every profile where the interim path confirmed the inner
DML. Stricter only; the grammar owner (Task 16c) may read them, and the own kinds must then give
`ANALYZE <dml>` its inner statement's effects (MariaDB runs it).

### R-M5-26: monotone on the full report

- **Golden.** Commit 1 regenerated `tests/data/interim_verdicts.tsv` with the still-live interim
  `classify`: the 3,229 rows Task 23 froze are unchanged in every column they had (checked with
  `cut`/`cmp`); three columns are new (each item's kind, each item's gate class, the reason
  arguments as `Code=<low 32 bits of FNV-1a 64>`: the T23 review's "kind/reason args" carry, no
  corpus text); 3,965 rows of Task 20's parse corpora are new (`t20:<dialect>:<FNV-1a 64 of the
  text>`: the statement goldens and probes of Tasks 15–17 and 16b and
  `sql-testkit/corpus/parse/<engine>/*.sql`, MySQL-family statements on MySQL and MariaDB). Content
  ids, so a grammar task adding statements (Task 16c) adds cases without renumbering the frozen
  ones; such a case is compared live only until the golden is regenerated.
- **The reference.** `classify_interim_reference` (hidden, `#[doc(hidden)] pub`) is `classify`'s
  orchestration over `reference_plan_for`: exactly the pre-switch classifier. Every test that
  pinned the pre-switch path is re-pointed at it (named exceptions): `second_opinion.rs`
  `interim_verdicts_unchanged_after_the_move` (so a regeneration can never write a post-switch
  verdict), `seams_m5.rs` `plan_for_is_unchanged_by_the_seams`, `ddl_effects.rs`
  `ddl_effects_never_change_the_verdict` (its golden predates Task 6 and the switch),
  `bypass_run_a.rs` `run_a_every_row_matches_verdict_and_reasons` (the catalogue records M3's
  classifier). **Deviation:** the plan's `#[cfg(any(test, feature = "interim-reference"))]` gate is
  not applied: the feature is a manifest edit (Task 1a's), and integration tests and the fuzz
  target link the library without `cfg(test)`. The reference is out of `plan_for` (a unit test pins
  that no dialect gets `Plan::Pg` or `Plan::Interim`), and no production code calls it; Task 45
  deletes it with `classify_interim_here` and `Plan::{Pg, Interim}`.
- **`switch_is_monotone_on_the_full_report`** (`tests/switch_props.rs`), every case of SAFE-06 A/A′,
  Task 10's SAFE-06 copy, the read corpus, `known_gaps.toml`, the T20 mutation seeds and Task 20's
  corpora, against the live reference **and** the frozen golden: class ⊒, effects ⊇, flags ⊇,
  reason codes ⊇, reason arguments ⊇, destructive kinds ⊇, each item's gate class ⊒ and its kind
  unchanged unless it became `Unknown` at the gate, `decide` non-decreasing in all 15 cells with
  `Confirm` reasons ⊇. Exceptions only through admitted `relaxed.toml` rows; a row no case needs
  fails too. Measured at the switch: 7,194 cases, all against the golden too; 0 weaker; 1,581
  stricter in some field (`HV-FACT t26 monotone …`). Plus `golden_still_equals_the_live_interim_path` (tolerant of content ids added after
  the freeze), `mutation_props_hold_after_the_switch` (M3 T20's seeds and their meaning-preserving
  mutants, 15 cells), the nightly fuzz target `classify_switch_monotone` (`fuzz/`, named exception;
  CI job `m5-fuzz-switch`, appended as `# ## m5-t26`, 20 minutes, the three grammars' dictionaries).
- **`relaxed.toml`: no row.** R-M5-7 keeps the second opinion and the pre-scan in the union with
  `deny_if_any_fails`, so everything the interim path denied the switched path still denies; the
  property found no weakening. The admission rule is code (`admission_errors`): never a
  `safe06:`/`safe06i:`/`seed:` id; `id`, `fnv1a64` (the case's), `dialect`, `sql` (the Docker leg
  runs it), `kind` `false_denial` (proof: `docker_m5_bypass.rs::relaxed_rows_execute_read_only_on_the_server`)
  or `reason_refined` (two proofs: the fresh-catalog test and Task 27's stale-catalog probe),
  `evidence`, `relaxes` (exactly the weakenings the property names), `second_review` (`pending`
  until Task 26's second independent reviewer approves), `po_list = true`. Its own tests feed it
  broken rows.
- **The switch's own denials** (stricter, never relaxations): our Strict parser's gaps now deny
  under `deny_if_any_fails`. Where Task 20's servers accept the statement (`<line>-we-reject.tsv`)
  they are false denials, pinned exactly in `tests/data/switch_false_denials.tsv`
  (`switch_false_denials_are_pinned`): 191 cases (MySQL 88, MariaDB 76, SQLite 27, every
  profile × actor cell counted). A grammar fix removes rows; none is ever added (a case added after
  the freeze has no golden row and is not pinned). They are the R-M5-75/R-M5-81 worklist: per
  R-M5-75 the switch merges only after Task 16c closes the MySQL-family gaps; the SQLite rows are
  the SQLite grammar's (Task 17's owner). Other pinned stricter rows: `bypass_run_a.rs`
  `SWITCH_ADDED_REASONS` (10 SAFE-06 rows whose denial names more reasons), `ddl_effects.rs`
  `OWN_GAPS_OPAQUE` (SQLite `CREATE UNIQUE INDEX IF NOT EXISTS main.i …`: our grammar refuses a
  schema-qualified index name there), the read corpus's three server-rejected errata
  (`classify.rs` `SERVER_REJECTED`).
- **`known_gaps.toml`** (Step 3 note): every row's verdict through `classify` is its `own_expect`
  (`known_gaps_after_the_switch`); no row closes by the switch alone (sqlparser still refuses the
  false-denial rows, so the union denies); the open false denials (18 row × dialect cases) stay
  on the gate's PO list.

### SAFE-06 after the switch

Offline: `bypass_run_a.rs` `safe06_run_a_offline_all_denied` (every catalogue row, the switched
`classify`, its recorded verdict under `ReadOnlyPlusExplain`, the recorded reasons plus exactly
the pinned additions). Docker (`hacivat-exec/tests/docker_m5_bypass.rs`, `#[ignore = "docker"]`,
CI `docker-full`): `safe06_runs_a_a_prime_b_after_the_switch` (run A on every line with the
line's server version; run A′ through the real `ClassifyPool` on server lines, denials
`SafetyDenied` with the server state unchanged, allows never `SafetyDenied`; run B is
`hacivat-session`'s classifier-free `docker_m2b_bypass`, unchanged by construction) and
`relaxed_rows_execute_read_only_on_the_server` (every `false_denial` row in a read-only
transaction on every server of its dialect: none today).

### R-M5-21 (speed)

`tests/classify.rs` `classify_10kb_per_dialect` (`#[ignore = "perf"]`, `HACIVAT_PERF=1`, release)
prints the switched and the reference best/p95 per 10 KB per dialect (`HV-FACT t26
classify_10kb …`) and keeps the interim 2 ms assertion on the best run (R-M5-21's default).

**Measured (release, this machine), and over the 2 ms assertion — open for the controller:**

| Dialect | switched best / p95 (ms per 10 KB) | interim reference best / p95 |
|---|---|---|
| PostgreSQL | 3.43 / 4.18 | 1.51 / 4.27 |
| MySQL | 3.37 / 3.99 | 1.51 / 1.56 |
| MariaDB | 3.50 / 4.09 | 1.44 / 1.87 |
| SQLite | 2.86 / 3.08 | 1.24 / 1.65 |

The cost is our Strict parse of the 10 KB unit: `parse_statement` ~0.68 ms and
`validate_strict` ~1.1 ms (its two whole-tree passes, `meets_requirements` and
`children_allowed_with` per node), far above R-M5-21's 0.1–0.2 ms estimate. Both
`classify_10kb_per_dialect` and M3's `classify_10kb_unit_under_1ms` (ignored perf tests,
`HACIVAT_PERF=1`) now fail their 2 ms assertion; neither is weakened. Options: speed up
`validate_strict` (the parser's owner, Task 43 measures), or a ruling raising the interim bound.

### C-M5-4

Kept as Task 23 decided (no pre-screen): the switch adds no libpg_query call (the cross-check
parses with our parser only).

### Carries

- **Task 16c / R-M5-75:** close `switch_false_denials.tsv`'s MySQL and MariaDB rows (and
  `SWITCH_ADDED_REASONS`' where the parse error goes) before this task merges; after merging,
  add the missing `t20:` rows only, with `HACIVAT_GOLDEN_WRITE=1` (fix round 3: the writer is the
  reference, never `classify`, and append-only: it refuses to change an existing row) if Task 16c
  added or edited corpus statements; MariaDB `ANALYZE <dml>`/
  `RETURNING` as above.
- **SQLite grammar owner:** the 27 SQLite rows of `switch_false_denials.tsv` and `OWN_GAPS_OPAQUE`.
- **Task 27:** `reason_refined` rows go through `relaxed.toml`'s admission and the second review.
- **Task 45:** delete `classify_interim_reference`, `reference_plan_for`, `Plan::{Pg, Interim}`,
  `classify_interim_here` and `InterimBackend` once E6 is green; the property then reads the golden
  only (`switch_is_monotone_on_the_full_report`'s live half goes with the reference); keep
  `backend/second_opinion.rs`, `views.rs`, `own::finalize` and `interim_verdicts.tsv`.
- **Release packaging:** set `HACIVAT_GIT_SHA` so `SafetyReport.backends` names the parser's
  revision.

### Rulings R-M5-92 and R-M5-93 (supersede the two items left open above)

**R-M5-92 (PG-wire): PARSE-01's PG-wire row holds.** R-M5-6's exception is PostgreSQL's only
(plan :120, "The one exception is R-M5-6: on PostgreSQL"); libpg_query is not the parser of
Redshift, Cockroach, Yugabyte or the other PG-wire engines, so it cannot be the authority there.
`PgCrossChecked` now records our gap **and** denies it (`ParseError`, every cell) on every
`DialectId::PgWire(_)`; on PostgreSQL the gap is recorded and never denied, as before.
`switch_props.rs` `a_pg_wire_gap_denies_and_a_postgres_gap_is_recorded` pins both for three
statements libpg_query reads and our Strict parser refuses (`SET SESSION CHARACTERISTICS …`,
`CHECKPOINT`, `COMMIT PREPARED`), on all five PG-wire flavours.

The M3 gate test (`hacivat-exec/tests/gate.rs` `production_one_typed_name_approves_one_occurrence`,
Redshift `DROP OWNED BY a, b`) met our gap: `DROP OWNED BY role [, …] [CASCADE | RESTRICT]` is
valid PostgreSQL (`DropOwnedStmt`), so the gap is closed in our PG grammar (named exceptions):
`pg_stmt.ungram` `DropOwnedStmt`, `core.ungram`'s statement list (a shared-rule change, regenerated
with `gen-syntax`; T16c's parallel MySQL edits to the same file are reconciled by re-running it at
merge), `sql_syntax::StmtKind::DropOwned` (`DROP_OWNED_STMT`), the PG statement table's `DROP
OWNED` row and `ddl::drop_owned_statement` (each role a `RoleSpec`; `none`, a reserved word, an
empty list or two behaviours refused), `data/pg/own_kinds.toml` `DropOwned` → `DropOwned` (the
kind the PG backend gives `DropOwnedStmt`), the own walk's `visit_drop_owned_stmt` arm. The gate
test keeps its several-targets denial unchanged. The frozen `pg_supported_kinds.toml` gains an
`[[also_accepted]]` row `DropOwnedStmt` → `DropOwned` under this ruling; the PG differential (run
locally on the fetched `REL_17_2` and `REL_18_6` corpora): dangerous bucket 0, kind agreement
41,686/41,686 and 46,611/46,611, 35 `DropOwnedStmt` rows left the pinned we-reject listings
(15 + 20, `HACIVAT_DIFFERENTIAL_WRITE=1`; removals only), rate_supported unchanged at 997 ‰. Parser
tests updated as named exceptions: `pg_ddl.rs` (`DROP OWNED r` stays unknown; the accepted and
refused `DROP OWNED BY` forms), `pg_utility.rs` (the row's example), `seams.rs` (the fragment rule
core names).

**R-M5-93 (speed): the switched path's bound is ≤ 5 ms best per 10 KB** (measured 2.9–3.5 ms
best; classification runs on the pool, never on the UI thread: R-M5-21's reasoning).
`classify_10kb_per_dialect` asserts it and prints p95 and the comparison with the spec's 1 ms and
the interim 2 ms (`HV-FACT t26 classify_10kb … over_spec over_interim bound_ms=5`); M3's
`classify_10kb_unit_under_1ms` is re-pointed to the same bound (`SWITCHED_BOUND_MS`, named
exception citing R-M5-93; its lexing-mode readings are bounded by readings × 5 ms). **Carry to
Task 43:** speed up `validate_strict` (~1.1 ms per 10 KB: two whole-tree passes with
`meets_requirements` and `children_allowed_with` per node) to the interim 2 ms, then the spec's
1 ms; the PO list holds it.

### The T16c hostile review's two must-fix items (own walk under-reports; sqlparser masks both today)

The own walk is primary after the switch, so it must not lean on sqlparser's `ParseError`:

1. **Loadable functions** (`CREATE [OR REPLACE] [AGGREGATE] FUNCTION f RETURNS … SONAME 'lib'`):
   `statement()` gives a `CREATE_FUNCTION_STMT` holding a `SONAME` token `PROCESS_EXEC` with
   `ProcessExec` (as `INSTALL PLUGIN`), so the `ddl` profile denies it (it was `CreateOther`/`DDL`
   with no reason).
2. **`ALTER TABLE` subcommands that destroy data or write another table**
   (`visit_alter_table_cmd` was `Structure`; now `Rule::AlterTableCmd`, MySQL and MariaDB, read by
   the subcommand's first words): `TRUNCATE PARTITION …|ALL` and `DISCARD [PARTITION …] TABLESPACE`
   → `DestructiveKind::Truncate` on the altered table, `DROP PARTITION …` → `Drop`; `EXCHANGE
   PARTITION p WITH TABLE u` → `WRITE_DATA` (`WriteData`), `u` and `t` among the touched writes, and
   `Truncate` on `u` (its rows are replaced). Each makes the item `DdlDestructive` at the gate, a
   confirmation under `ddl`. A destructive pattern both walks name (same kind and target) is kept
   once, so a production confirmation never counts one object twice.

Tests (`switch_props.rs`, the second opinion stubbed silent through the new
`OwnWalkStub::second_silent`): `a_loadable_function_is_process_execution`,
`destructive_alter_table_subcommands_need_a_confirmation`. On this branch our MySQL grammar (before
Task 16c) refuses these forms, so each is our Strict refusal and denied in every cell (asserted);
`t16c_forms_are_read_by_our_grammar` (`#[ignore = "T16c: …"]`) requires the grammar to read them
all, and the two tests then check the walk on every form. **Carry to the T16c merge:** remove the
ignore once Task 16c is in.

### Fix round 3 (both independent reviews of `54773d1c`; R-M5-94)

Both reviews found no weaker input (review 1: ~450 hostile statements and 480k fuzz cases;
review 2: 1,017 hand runs, 110k mutations, 300k soup cases). Review 2 approved; review 1 asked
for the guard rails below.

- **`relaxed.toml` admission in code** (`switch_props.rs`):
  - `second_review` must be `approved <who> <YYYY-MM-DD>`; `pending` is refused, so only
    approved rows are ever honoured.
  - The relaxation's shape is its kind's (`relaxation_errors`, checked on every case a row
    admits). A `false_denial` may end only as the plain-read report: class Read, no flags, no
    destructive pattern, and the 15 decisions of `SELECT 1` in the case's context. A
    `reason_refined` may take away only SAFE-07 destructive patterns, their targets, the
    `Destructive` reason, and the gate and decision changes they cause.
  - A `reason_refined` row needs at least two proofs, each `<file>.rs::<fn>` naming a test that
    exists (this crate's or `hacivat-exec`'s tests).
  - A `relaxes` entry no case needs is refused.
  - A `false_denial` row's `sql` must be provable read-only. It is refused when it holds a
    `SET`, `INTO OUTFILE|DUMPFILE|@var`, `COPY … TO`, `SLEEP`, `GET_LOCK`, `dblink*`, a
    temporary table, `LOAD_FILE` or `pg_read_*`. The Docker leg (`docker_m5_bypass.rs`) applies
    the same rule and never runs such a row.
  - Each refusal has a test: `relaxed_rows_have_a_kind_evidence_and_an_approval`,
    `relaxed_admission_refuses_what_the_proofs_cannot_carry`,
    `a_relaxation_keeps_its_kinds_shape`, and the offline `the_relaxed_leg_reads_its_rows`.
- **The golden writer is append-only** (`second_opinion.rs`): `HACIVAT_GOLDEN_WRITE=1` adds
  only rows whose id the golden lacks, after the frozen ones. It fails when an existing row
  would change. Rows are compared by id, so a missing row fails the test until it is appended.
  The carry above now reads "add the missing `t20:` rows only".
- **Minors:**
  - Destructive dedupe: a pattern is merged only when the kind matches, the target is known and
    equal, and the ranges overlap.
  - `ALTER TABLE`:
    - MySQL `IMPORT … TABLESPACE` → `EXTERNAL_IO` (`ExternalFile`), `WRITE_DATA`, and a write
      of `t`.
    - MariaDB `CONVERT TABLE u TO PARTITION …` → writes of `u` and `t`, and a destructive `Drop`
      on `u`.
    - MariaDB `CONVERT PARTITION p TO TABLE u` → writes of `t` and `u`.
    - Tests are `import_and_convert_subcommands_are_read` (second opinion silent). `IMPORT` is
      Task 16c's grammar. The `CONVERT` forms are read by no grammar yet:
      `convert_forms_are_read_by_our_grammar` is ignored until a grammar task reads them, and
      until then they are denied everywhere.
  - The monotone property also runs every PostgreSQL case on Redshift and Cockroach (2,230
    cases, live reference, no relaxed row), and `weaker()` compares reason arguments,
    destructive kinds with their targets, and touched writes. The fuzz target gains Redshift and
    the same comparisons.
  - `copy_to_client` (switched PG plan only, so the reference keeps the pre-switch rule) reads a
    `COPY` as a read even after a PG-wire gap made the item `Unknown`. It therefore keeps its
    `EffectsUnknown` (`COPY TO STDOUT`) reason (the `COPY t (a) TO STDIN` regression).
  - The reference guard scan also forbids `classify_interim`, `own_backend_classify`,
    `classify_own`, `own_backend_hooks` and `classify_own_stubbed` in product code.
  - `own_parser_gap` is a carry to M8 (the audit record), not wired now; reworded above and in
    `report.rs`.
  - `ddl_effects_never_change_the_switched_verdict` is the switched twin: on the switched path,
    `ddl` feeds no decision and no gate class.
  - MariaDB `ANALYZE <dml>` keeps both token checks (`agreement.and(inner.agreement)`).
- **R-M5-94 (F2, read false denials).** The switch must not deny plain reads that the interim
  path allowed. `switch_false_denials.tsv` gains a `side` column:
  - `read`: the interim path allowed the statement on a read-only console for a human.
  - `write`: a confirmation became a denial, such as SQLite `RETURNING` and `UPDATE … FROM`.
  - On this branch: read MySQL 36, MariaDB 31, SQLite 16; write MySQL 52, MariaDB 45, SQLite 11.
    After Task 16c the controller counts 46 read rows.
  - `no_read_false_denials_remain` (ignored) is the merge gate. T26 merges after Task 16c and
    Task 16d, once the read rows are gone or each remaining one is on the PO list. The grammar
    work is Task 16d's, not this task's.

### Fix round 4 (review 1's re-review of `f0474280`; ruling R-M5-95)

The classifier stayed never weaker (0 over 160k mutations and the probe battery). Every change
below tightens the `relaxed.toml` shape check, and every round-3 probe is now a negative test
(`review1_round3_probes_are_refused`).

- **C-1: a `false_denial` relaxes only a report that denied by doubt.**
  - The old report must have effects ⊆ `READ|UNKNOWN`, no destructive pattern, no written
    object, and every item kind one of `Select`, `Show`, `Values`, `Table`,
    `Explain{analyze:false}`, `Pragma` (a read one, by its effects) or `Other` (a statement no
    parser read).
  - Admitted weakenings only:
    - class `Unknown` → `Read`;
    - effects that lose only `UNKNOWN`;
    - reasons (and their arguments) that lose only doubt codes (`ParseError`,
      `ParserDisagreement`, `EffectsUnknown`, `LexError`, `MultiStatement`, `TooComplex`);
    - gate `Unknown` → `Read`;
    - kind changes within the read kinds;
    - the decision cells these cause.
  - The new report must still be the plain read.
- **I-1, I-2: weakenings are parsed structurally** (`parse_weakening` → `Weakening`). No
  substring test is left; an unparsable entry is refused. A `reason_refined` row may take away:
  - destructive patterns and their targets, and the `Destructive` reason;
  - gate `DdlDestructive` → `DdlOther` or `DmlUnsafe` → `Dml`, nothing else;
  - `Confirm` reasons whose difference ⊆ {`Destructive`};
  - Confirm → Allow only where the old confirmation was SAFE-07's alone;
  - Deny → less only for `AiAgent`, when a removed pattern's kind is `denied_for_ai`.
  - `weaker()` now also compares `SET` targets (`name=value`; a target two readings disagree
    on is unread, `name=?`, never more permissive).
- **M-1: append only ids new to their corpus.** A missing id is appended only when it is a
  `t20:` content id or a positional id (`read:<engine>:<n>`, `seed:<n>:<set>`) above its
  corpus's highest frozen position. Any other missing id (a named SAFE-06, `known_gaps.toml`
  or repeated-id row, or a lower position) was deleted from the golden and is refused
  (`append_missing`, `the_golden_writer_refuses_a_deleted_frozen_row`, the delete-and-regenerate
  tamper).
- **M-2: the Docker proof is an allow-shape** (`tests/support/read_only_proof.rs`, shared by the
  admission and `docker_m5_bypass.rs`). The statement is read with our lexer, so comments and
  hints are dropped. It must be one lone `SELECT`/`WITH`/`VALUES`/`TABLE`/`SHOW` with:
  - no `:=`, no `INTO`, `FOR`, `SET`, `LOCK` or `PROCEDURE`, no executable comment;
  - every call (a name before `(`) on the read-safe list (`ABS` … `UPPER`), or a structural
    keyword;
  - no qualified call.
  The probes' holes are refused: `@x :=`, `pg_terminate_backend`, `lo_export`,
  `pg_sleep_for`, `BENCHMARK`, `pg_temp.x`, `ATTACH`, `PRAGMA` writes, `INTO /*c*/ OUTFILE`,
  `NEXT VALUE FOR`, `FOR UPDATE`.
- **M-3, R-M5-95:** `approved <who> <YYYY-MM-DD>` holds only for a reviewer of `REVIEWERS` in
  `switch_props.rs` (`t26-review-2` now; the PO and the gate's named second reviewers are added
  by their rulings) and a real calendar date that is not in the future. Unknown names fail.
- **Side column:** labelled by the interim report's effects (`read`: reads alone, its `UNKNOWN`
  doubt aside; `write`: any other effect), not by its read-only decision. Counts on this branch
  before T16c:

  | Side | MySQL | MariaDB | SQLite |
  |---|---|---|---|
  | read | 39 | 45 | 16 |
  | write | 49 | 31 | 11 |

- **Nit:** the guard scan also forbids `pg_backend_hooks` in product code.

### Fix round 5 (the minors both approvals of `47fc1fbf` left)

Both reviewers approved `47fc1fbf`. This round closes their minors. Every change tightens a test
gate; no product code changes. T26 still waits for T16d (R-M5-94).

- **The allow-shape proof refuses DML and routine words anywhere.**
  - Refused words: `DELETE`, `UPDATE`, `INSERT`, `REPLACE`, `MERGE`, `CALL`, `DO`, `HANDLER`,
    `LOAD`, wherever they stand. A `WITH` lead no longer hides a data change:
    - `WITH d AS (SELECT 1) DELETE FROM t`;
    - PostgreSQL `WITH d AS (DELETE … RETURNING *) SELECT …`.
  - `REPLACE()` left the read-safe function list. Its word is now refused.
  - A sequence pseudo-column after a `.` (`.NEXTVAL`, `.CURRVAL`, `.LASTVAL`, quoted or not) is
    refused, for example MariaDB `SELECT s.nextval`.
- **The proof reads the statement under every lexing mode the server may use.**
  - MySQL and MariaDB: `NO_BACKSLASH_ESCAPES` × `ANSI_QUOTES`. PostgreSQL:
    `standard_conforming_strings` on and off.
  - The statement must be provable under each, so a row's case modes are covered whatever they
    are.
  - Example: `SELECT 'a\' , SLEEP(1) -- '` is one string by default. Under
    `NO_BACKSLASH_ESCAPES` it is a `SLEEP` call, so it is refused.
- **Kind `Other` (a statement no parser read) is a read kind for a `false_denial`'s old report
  only because the allow-shape proof refuses it first.** Every DML or routine first word, and
  now every such word anywhere, is refused. A row whose statement is not a provable lone read
  never reaches the kind check. That is the only reason `Other` may stand in `READ_KINDS`.
- **A `reason_refined` row never retargets a destructive pattern.**
  - A lost target (`Kind@object`) is admitted only when that kind's removal is in the same
    row.
  - The targets that remain must be a subset of the old report's.
  - If the old targets are unknown (a golden row), the row fails closed.
  - Test: `a_reason_refined_row_never_retargets_a_destructive_pattern`.
- **The golden records its frozen ids.**
  - A third header line `# frozen ids: <count>, fnv1a64 <digest>` records the count and the
    FNV-1a 64 of the sorted ids (`golden::frozen_record`). The data rows are unchanged:
    `# frozen ids: 7194, fnv1a64 ecc79f0fe741c205`.
  - The writer refuses a golden whose rows disagree with the record. That covers a deleted
    frozen row (a corpus's highest position, or a Task 20 content id whose case is still
    there), a repeated row, and a row added by hand.
  - The writer renews the record only over the rows it appends.
  - The corpus rule (fix round 4) stays as a second line.
  - A Task 20 row whose case left its corpus stays in the golden as a gone row. A frozen row
    goes only when its content id is no longer in the corpus, and even then it is kept.
  - Renewing the record by hand is a golden change this ADR must name.
- **Carry to Task 45.** Once the reference (`classify_interim_reference`) is deleted, the old
  report comes from the golden. A golden row has no written-object column (`writes = None`), so
  every `false_denial` row fails the "denied by doubt" check: it fails closed. Its destructive
  targets are also unknown (`dest_targets = None`), so a `reason_refined` row with a remaining
  pattern fails closed too. Task 45 must either:
  - add those columns to the golden before deleting the reference (an ADR-named golden change,
    with the frozen-id record renewed); or
  - accept that `relaxed.toml` admits no row after the deletion.

### Fix round 6 (a crash on user SQL: `sqlparser`'s nested-join recursion)

`classify` aborted the whole process: the `hacivat-classify-scoped` thread overflowed its 16 MiB
stack on a MySQL `SELECT * FROM t0 JOIN t1 … JOIN t300` (joins without `ON`). The interim path
and the own backend crashed the same way, because both call the second opinion. The fault
predates T26 and is on main today, but it must land with the switch. It fails closed now.

- **The cause.** `sqlparser` 0.64 reads a MySQL/MariaDB join that is followed by
  `JOIN`/`INNER`/`LEFT`/`RIGHT`/`FULL` as a join nested in the one before it: `parse_joins`
  calls itself once per join. That recursion is outside its recursion limit, and the parse
  itself overflows (the parse alone crashes; the walk and the drop add nothing). SQLite reads
  joins left-associatively, and a join with `ON` ends the nesting, so neither crashes. Our own
  parser reads the same text on the same stack.
- **The measurement** (`sql-safety/tests/deep_inputs.rs` `measure_the_crash_sizes`).
  - Method: each size runs in a child process. A ladder of sizes (×1.25 up to 4,096) is
    followed by bisection.
  - Shapes: 21 of them, on MySQL and SQLite, through four paths: `classify`, the interim
    reference, the public `second_opinion::opinion`, and `sqlparser` alone on a 16 MiB
    big-stack thread.
    - join chains: `JOIN`, `JOIN … ON`, `INNER`, `CROSS`, `NATURAL`, `STRAIGHT_JOIN`,
      `LEFT … ON`, commas, `t JOIN (t JOIN (…))`;
    - nested parentheses: in `FROM` and in an expression;
    - nested scalar subqueries and nested derived tables;
    - `CASE`: nested and flat;
    - `UNION`: plain and parenthesized;
    - `NOT` and unary `-` chains, an `AND` chain, a chain of CTEs.
  - Results: only the MySQL join chains without `ON` (`JOIN` and `INNER JOIN`) crash on the
    classifier stack:

    | Path | Debug | Release |
    |---|---|---|
    | `sqlparser` alone, 16 MiB | 281 joins | 2,418 joins |
    | `classify`, interim reference | 281 joins | none ≤ 4,096 (the 1,024 operator-chain cap, which counts `JOIN`, stops it first) |
    | public `opinion`, caller's 2 MiB test thread | 34 joins; 18 nested `FROM` parentheses; 20 nested derived tables | 299 joins |

    Every other shape and path answered up to 4,096, under `sqlparser`'s recursion limit (50),
    step 1's nesting cap (256) and the operator-chain caps.
- **The fix.**
  - `MAX_JOIN_CHAIN = 128` (`classify.rs`, exported). It counts every `JOIN` and
    `STRAIGHT_JOIN` in a statement, of any join form, with or without `ON`, across its
    subqueries; a script's statements count apart.
  - It sits in the operator-chain counter (`Chains`). That counter runs at step 1 (L0) and
    before `sqlparser` in the interim and own backends, on every executable-comment reading.
    Past the bound the statement is `TooComplex`, unparsed, and denied everywhere.
  - Why 128: it is more than 2× below the smallest crash (281, debug) and about 19× below the
    release one. It is still twice the 61 tables MySQL joins at most, so no statement a server
    runs is lost to it.
  - `backend::second_opinion::read` checks the same bounds itself, so no path reaches
    `sqlparser` past them; the public `opinion` was the one path that skipped L0.
  - `second_opinion::opinion` now runs on a classifier stack (`on_classifier_stack`, as
    `classify` does). If that thread cannot start or panics, the opinion is an unparsed
    `EffectsUnknown`.
- **Is the big stack needed or enough?** Both are needed.
  - `classify` already ran on the 16 MiB `hacivat-classify-scoped` thread, and that stack was
    not enough: a debug build overflowed at 281 joins. The bound is the fix.
  - The public `opinion` ran on its caller's stack and overflowed far earlier (18–34). It needs
    the big stack too, since even below the bound a small stack is not safe.
- **Tests** (`tests/deep_inputs.rs`, every run in a child process so a crash fails the test
  instead of aborting the run):
  - `deep_and_long_shapes_answer_and_join_chains_are_denied`:
    - every shape at 300 and 1,000 on MySQL, MariaDB and SQLite;
    - through `classify` from a small stack (the scoped thread) and the public `opinion`;
    - the join shapes also through the interim reference and on a `spawn_classifier_thread`
      thread;
    - every run answers; every join chain, with and without `ON`, is `TooComplex` and denied
      in all 15 cells; the second opinion never parses one.
  - `the_join_bound_is_exact`:
    - 128 joins are read, 129 are `TooComplex` (every join form, every dialect, both paths);
    - two subqueries of 65 joins count together, while a script's statements count apart;
    - the 128-join chain inside 1–49 nested derived tables still answers.
  - Both pass in debug and in release (`cargo test --release --test deep_inputs`).
- **Fuzz.** `fuzz/dictionaries/classify_switch_monotone.dict` holds the shapes' tokens. The
  nightly `m5-fuzz-switch` job adds it to the three grammars' dictionaries and seeds each shape
  past its bound: joins at 129 and 300 with and without `ON` and under 20 derived tables;
  parentheses, subqueries, `CASE` and `UNION` at depth or length 300.

### The merge with Task 16d; ruling R-M5-96

`m5` at `a46bd377` (Task 16d merged) is merged into `m5-t26`. The generated syntax files were
regenerated (`gen-syntax`), and both sides of ADR 0005 and ADR 0010 are kept, `m5`'s first.

- **`switch_false_denials.tsv`.** Task 16c's and Task 16d's grammar closed 96 read rows and 19
  write rows, which are removed. What is left: 72 write rows (MySQL 38, MariaDB 23, SQLite 11)
  and four `interim_wrong` rows. No row was added.
- **R-M5-96.** Four rows looked like reads only because the interim report's effects were
  reads plus doubt:
  - MariaDB `EXECUTE IMMEDIATE 'SELECT 1'`;
  - MariaDB `EXECUTE IMMEDIATE CONCAT('SELECT ', 1)`;
  - `CREATE SERVER s FOREIGN DATA WRAPPER mysql OPTIONS (USER 'x')`, on MySQL and on MariaDB.

  They are dynamic SQL and DDL, and the switch's denial is correct. They take the new side
  `interim_wrong` (`INTERIM_WRONG` in `switch_props.rs`, evidence "R-M5-96: dynamic SQL / DDL;
  the switch's denial is correct"), which R-M5-94's read gate does not count.
  - The interim path never allowed any of them on a read-only console. In all four, the interim
    reference denies every `ReadOnly`, `ReadOnlyPlusExplain`, `ReadWriteDml` and `Ddl` cell, for
    every actor. It only confirms under `Admin`: `DynamicSql` + `EffectsUnknown` for the two
    `EXECUTE IMMEDIATE` rows, `EffectsUnknown` for the two `CREATE SERVER` rows.
  - The switch denies all 15 cells.
  - `interim_wrong_rows_are_dynamic_sql_or_ddl_and_denied` pins both facts and prints the
    interim cells (`HV-FACT t26 R-M5-96 …`).
- **Live tests.** `no_read_false_denials_remain` (R-M5-94's merge gate) and
  `t16c_forms_are_read_by_our_grammar` lose their `#[ignore]` and pass.
  `convert_forms_are_read_by_our_grammar` stays ignored: no grammar reads MariaDB's
  `ALTER TABLE … CONVERT` forms yet (a carry for a later grammar task).
- **What else the merge changed.**
  - Task 16d's corpus added six MySQL/MariaDB parse statements. The append-only golden writer
    appended their 12 `t20:` rows, computed by the interim reference. No frozen row changed,
    and the frozen-id record went from 7,194 to 7,206.
  - None of them is a false denial of the switch.
  - SAFE-06 run A: Task 16c's grammar now reads `CREATE FUNCTION … SONAME` (MySQL, MariaDB) and
    `ALTER USER USER() …` (MySQL), which `sqlparser` still refuses. Our reading's codes
    (`ProcessExec`/`PrivilegeGrant`, `SchemaChange`) join the denial. `SWITCH_ADDED_REASONS`
    pins the three rows: stricter, still denied.

### CI round (run 47230034461 on `b92c7904`); ruling R-M5-98

Three failures, each fixed:

- **The nightly `classify_switch_monotone` crash.**
  - The crash input: `CALL "lower"(1); SELECT 1` on MySQL as a script. The switched report
    held `UNKNOWN` alone where the interim one held `READ | ROUTINE_CALL | UNKNOWN` with
    `EffectsUnknown` and `FnUnknown`.
  - Cause: under the default modes `"lower"` is a string, so our Strict parser refuses
    `CALL 'lower'(1)`. Its `ParseError` makes the item one that "may change the character set"
    (the `m5-sec1` rule), and the script is pre-decided `AmbiguousBoundary`. That pre-decision
    dropped what the second opinion and the pre-scan had read. The decision was already a
    deny; the report was not a superset.
  - The fix: a pre-decision taken after a reading keeps that reading's evidence on the switched
    plans (`Plan::keeps_evidence`, `classify.rs` `pre_decide` / `with_items_evidence`): the
    request's effects (with `UNKNOWN`), its flags, and every item's reasons after the deciding
    ones. Items stay empty, and the deciding reason stays first, so `pre_decision[0]` reads as
    before.
  - It applies on all four paths:
    - the `m5-sec1` character-set rule, with the later items' context taint;
    - a backend that does not answer one report per statement;
    - two lexing readings that end statements differently (`ambiguous`);
    - the union of readings when one is pre-decided or the cuts differ (`union_readings`).
  - The reference plans keep the frozen pre-switch shape, because the golden is theirs.
  - Siblings checked:
    - In the own backend, `TooComplex` (a Strict limit), `ParserDisagreement` and fix round 6's
      bound all keep the union inside a view: they add a doubt and the second opinion is still
      united, or (the bound) both plans return the same early `TooComplex`.
    - At L0, the bounds pre-decide before any backend runs, identically on both plans.
  - Tests:
    - `an_own_parse_failure_keeps_the_union`: the crash and 13 siblings, around `SET NAMES`, a
      token disagreement, the join, operator-chain and nesting bounds, and a `"` only one
      reading makes an identifier;
    - `scripts_of_golden_cases_keep_the_union`: every own-plan golden case in a script before
      and after `SELECT 1`, modes unknown and known (12,164 scripts). Without the fix, 1,130 of
      them failed.
  - Fuzz: the crash and its siblings are seeded in `m5-fuzz-switch`, and the dictionary holds
    their tokens.
- **The `docker_m5_parse_oracle` listings moved.**
  - `safe06:mysql.toml#X4` (`SELECT 1 DIV a …`, 12,008 bytes) entered the sqlparser-gap listing
    of all five lines (MySQL 8.0 and 8.4; MariaDB 10.6, 10.11 and 11.4), not only the two MySQL
    ones.
  - The cause is fix round 6's bound in `second_opinion::read`, not a regression. Its cloning
    work is far over `MAX_CLONING_WORK`, so the public `opinion` now refuses it (`TooComplex`)
    instead of parsing it. `classify` already denied it at L0 with `TooComplex`.
  - The row is added to the five listings, in their sort order.
- **R-M5-98: MariaDB `EXECUTE IMMEDIATE` is denied in every profile, `Admin` included,** until
  a grammar reads it (dynamic SQL; fail closed is acceptable).
  - `docker_sec1_client_encoding` `production_consoles_never_split_a_literal` now expects
    `deny` for `EXECUTE IMMEDIATE 'SET NAMES gbk'` on MariaDB, as a named exception.
  - The test still proves a literal is never split: production has no route to gbk at all.
- **Carry (a later grammar task):** read MariaDB `EXECUTE IMMEDIATE` and `CREATE SERVER` as
  `DynamicSql` / `EffectsUnknown`. That restores `Admin`'s confirmation, and the sec1 row asks
  first again.

### CI review of `c1581c4f` (I-1, M-1, M-2)

The security re-review found `c1581c4f` safe: across 89,907 texts, no decision and no
`pre_decision[0]` changed. It asked for one fix and test gaps.

- **I-1: a base reading pre-decided after its read now meets the other readings.**
  - The problem: `classify_readings` returned early whenever the first lexing reading was
    pre-decided. So when the `m5-sec1` rule decided the default reading, the `ANSI_QUOTES`
    reading was never classified, and its evidence was lost. Example: `CALL "lower"(1); SELECT
    "get_lock"('a', 1)` lost `ADVISORY_LOCK`, `AdvisoryLock` and `FnDenylisted`.
  - The fix: `classify_with_read` reports how many statements the backend read when it
    pre-decided after that read. On the switched plans such a report goes on to the
    alternative readings, and `union_readings` unites them.
  - A pre-decision taken before any backend read (L0, the pre-pass, the split) still returns
    at once. So does every reference pre-decision.
  - The "one statement" test that skips an unterminated reading counts the base reading's
    statements on the switched plans, because a pre-decided report keeps no item.
  - Tests:
    - the reviewer's inputs, added to `an_own_parse_failure_keeps_the_union`;
    - `scripts_of_golden_cases_with_refused_neighbours_keep_the_union`: every own-plan golden
      case before and after `CALL "lower"(1)` and `SELECT "sleep"(1)`, modes unknown and known.
- **M-1: every evidence branch is now covered by a unit test** (`classify.rs` tests, with the
  fake backend):
  - `a_count_mismatch_keeps_the_backends_evidence_on_a_switched_plan`;
  - `union_readings_keeps_both_readings_after_a_pre_decision` (a pre-decided alternative
    reading on either side, two readings cut differently, the reference shape);
  - `ambiguous_keeps_the_items_reasons_on_a_switched_plan`.
  - Each of the review's mutations (`keeps_evidence` off; the `m5-sec1` and item-mismatch
    evidence dropped; the `union_readings` keep branch and `pre_decide`'s found reasons off),
    plus the I-1 early return and the M-2 default, fails a test.
- **M-2: a pre-decided union always names a deciding reason.** If neither reading's
  pre-decision names one, `union_readings` puts `AmbiguousBoundary` first, never `Some([])`.
  This applies on both plans, and the production "unanalysed" text is unchanged.
