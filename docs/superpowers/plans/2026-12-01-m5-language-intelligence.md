# M5 "Language intelligence" Implementation Plan (v3, 2026-12-01)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

> **Status (v3, 2026-12-01):** v3 reconciles v2 with the code as M4 and M4b actually shipped, at the `m4b` tip **`359d686b`** (read-only worktree `/Users/berkaygokce/Documents/hobby-projects/hacivat-m4b-merge`). Every row of "Cross-milestone interface" and every code reference below is re-checked there; a reference not re-checked says so. A block marked **"v3 (359d686b)"** under a task heading overrides that task's v2 text wherever the two differ. The new **"Pre-flight (v3)"** section routes the M4/M4b carries; **"Changelog (v2 → v3)"** and **"Open points for the controller"** are at the end. v2 is kept unchanged as `plan-m5.md`.
>
> **Status (v2, kept for history):** v2 for the controller and the PO. Docs only: no product code and no cargo run went into it. v1 is kept as `plan-m5-draft1.md` (same folder). It was reviewed in `plan-m5-review.md` (4 Critical, 14 Important, 13 Minor). This version folds every accepted amendment and every controller ruling (C1–C4) into the task text. The **"Changelog (v1 → v2)"** at the end maps each change to its review finding, and lists where a finding was taken with a different branch or a corrected fact. The M4 interface is now **read**, not assumed: from `plan-m4.md` ("Amendments from the reconciliation", A-1..A-27, R-M4-26..36), `plan-m4-review.md` (I5, I6) and `reconciliation.md` (cross-plan X-1, X-4, X-5). M4 is being revised to its own v2 at the same time. The pre-flight therefore re-checks every row of "Cross-milestone interface" against M4 v2 **by amendment id**, not by M4 task number. Code references are at the m3c tip **`5feaa94`** (merge worktree `/Users/berkaygokce/Documents/hobby-projects/hacivat-m3a-merge`, read-only). Keymap references are also checked against `m3c-po-fixes`.

**Goal:** Ship the phases P1–P3 of `alg/10` §0.5 that M3 did not ship:
- our own lossless parser (PostgreSQL first, then MySQL/MariaDB and SQLite), checked against libpg_query and against the real servers;
- salsa-based semantics: scopes, layered tri-state name resolution, Script/Playground modes;
- completion with JOIN inference, aliases, qualification and ranking; hover; diagnostics; the 20 v1 lint rules;
- the formatter for PostgreSQL and MySQL/MariaDB, plus the token-level keyword-case normaliser (SQL-FMT-03);
- editor statement-boundary refinement (SQL-SPLIT-03 steps 4–5);
- the editor surfaces UI-EDIT-15, -16 and -18.

The non-PG safety classifier moves from the interim `sqlparser` path to **our strict parser plus sqlparser-rs as a second opinion**. SQL-SAFE-06 stays green throughout, and the switch never relaxes any part of the report without an admitted reason (R-M5-26).

**Spec exit (§6 M5, `docs/superpowers/specs/2026-11-12-hacivat-v1-design.md` :538-542):** completion p95 < 20 ms on a 1 MB file and the B3 popup budget met in the real app; COMPL/JOIN/ALIAS/QUAL corpus families green; formatter idempotency and token equivalence on the corpora; differential accept/reject vs libpg_query ≥ 98 %; SAFE-06 still green after the classifier switch. Task 45 (the gate) owns each of these, with the evidence listed there.

**Architecture (seven streams by crate; they meet only through the seams that Tasks 1a, 1b and 1c commit):**

| Stream | Crates (owned) | What |
|---|---|---|
| **P: Parser** | `crates/sql/sql-syntax` (new), `sql-parser` (new), `sql-dialect` (`prec`, `purpose` modules), `sql-lexer` (carries only) | `SyntaxKind` superset, `*.ungram` + codegen (kinds, typed AST, **both own-tree visitors** in `sql_syntax::visit`), the event parser with recovery, limits, tolerant/strict/probe modes, the **big-stack parse pool** (R-M5-25), Pratt tables, PG / MySQL-MariaDB / SQLite grammars, fragment and statement-head entries for M6/M7, per-statement incremental reparse |
| **S: Semantics** | `sql-catalog` (**M4's crate**, A-1; M5 adds `overlay`, `delta`, `builtin`, `fixture`), `sql-ident` (**M4's `key`/`quote`**, A-21/N-3; M5 extends), `sql-resolve` (new), `sql-sema` (new; salsa) | overlays over `CatalogView`, `DdlDelta`, scopes, resolution, `QueryShape`, effects, resolve modes, touched objects (+ the salsa-free facade for M8), the salsa query graph |
| **I: IDE features** | `sql-ide` (new; salsa reader), `sql-lint` (new; salsa-free), `sql-fmt` (new; salsa-free) | completion (COMPL-01..05), hover, diagnostics aggregation, L2 roles, fold candidates; lint engine + 20 rules; Doc IR formatter, verification, FMT-03 |
| **C: Classifier** | `sql-safety`, `sql-oracle-pg` (named items: job priorities, `split_check`) | own-tree safety visitor, own strict + sqlparser second opinion for MySQL/MariaDB/SQLite (sqlparser code **moved** from `interim.rs`, not rewritten), own-strict cross-check for PG, SAFE-07 semantic parts, the switch with a full-report monotonicity property |
| **T: Test assets** | `sql-testkit`, `sql-split` (`recover::refine`, `exec_range` subquery), `fuzz/**`, `xtask` (`gen-syntax`, `bench-ide`, `fetch-pg-regress`), `hacivat-exec/tests` (Docker conformance; P-M3b-13) | corpus goldens (COMPL/JOIN/ALIAS/QUAL/INSP/FMT/UNSAFE), differentials, the frozen interim-verdict golden, fuzz targets, benches |
| **E: Editor UI** | `crates/ui/hacivat-ui-editor`, `hacivat-text` (named items), `hacivat-ui-core` (keymap named items, the macOS Option-layer probe) | completion popup, hover card, diagnostics field/gutter/scrollbar, problems model, replace, soft wrap, inactive-window IME blur (fork) |
| **A: App** | `crates/app/hacivat-sql-editor`, `crates/app/hacivat-app` | the analysis host (salsa writer thread), the parse pool's owner, the `LanguageService` implementation, the catalog subscription, execution-error mapping, problems panel, status-bar resolve mode, format/lint commands, Settings rows |

- **Interface first, in five parts** (the M3a/M3b precedent, P-M3b-20). **Task 1d "M5 spikes"** and **Task 2 "Mocks"** start when W0 opens. **Task 1a "Manifests and SQL seams"** starts at the same time; its first commit (manifests only) waits for the spike verdicts (i) and (ii). That commit is the base of **Task 1b "UI and app seams"** (gpui) and **Task 1c "Core seams"**, which run in parallel.
- **Run is not touched by the new parser,** with one exception: the "smallest subquery or statement" candidate (Task 28), which goes through the `preview_truth` property and a security review. Run keeps resolving without the PG oracle (R-M3-59 stays, R-M5-4). Editor boundary refinement (Task 46) changes editor-mode items only; execution mode never reads it (SPLIT-03 step 6).
- **The classifier switch is one task** (Task 26). It starts only after the own strict backend (Task 23), the three grammars, both differentials, and **100 % kind agreement on every agree-accept PG statement** (Task 19) are merged. It gets two independent opus reviews (the T18/T26 precedent). Task 27 (destructive reasons over the own tree) runs after it.

**Tech Stack:**
- Everything M3 and M4 ship, with their manifests and rulings.
- New crates to pin in Task 1a (versions re-checked at Task 1a; `Cargo.lock` is the record):
  - `rowan` (crates.io release, not the git alpha; MIT/Apache-2.0; `alg/10` §0.4 asks to "pin one" [Unknown: current crates.io version; Task 1a records it]);
  - `salsa = "=0.28.x"` (0.28.5 confirmed at research time, `ver/02` S33; 0.x, so it is wrapped behind `sql-sema`'s own API; **Task 1d (i) confirms the handle, cancellation, LRU and panic model before Task 1a pins it**);
  - `rpds` 1.x (persistent maps for overlays; `alg/12` RES-03; Apache-2.0/MIT [verify licence in `cargo-deny`]);
  - `ungrammar` (rust-analyzer's grammar DSL; **xtask only**; MIT/Apache-2.0 [Inferred; verify]);
  - (v3) `unicode-width` is **already** in the graph (0.2, lock 0.2.3): an existing edge, not a new crate. At `359d686b` `rowan`, `salsa`, `rpds`, `ungrammar` are absent from `Cargo.toml`/`Cargo.lock` (checked).
- Already in the lock, used by M5 (listed as **existing** in Task 1a's table): `lru` 0.18.5 (green cache); the XXH3-128 implementation M4 picked: **`twox-hash` 2.1.5 with `xxhash3_64, xxhash3_128, alloc`** (`Cargo.toml:172`; `twox_hash::XxHash3_128`, used by `SourceRef` `hacivat-meta/src/ids.rs:206`), so the workspace keeps one XXH3 implementation; `rusqlite` 0.42 with `bundled, column_metadata` (`Cargo.toml:147`), extra features only if Task 1d (ii) needs one.
- **Not added:** `enum-map` (Task 8 uses an array indexed by `DiagSource as usize`); `insta` (goldens are text dumps through `sql-testkit`'s golden runner); a UnicodeData lowercase table (Task 6 no longer builds one: MySQL non-ASCII matching is M4's pinned rule, A-21).
- `sqlparser = "=0.64.0"` (`std, visitor, recursive-protection`, `Cargo.toml:194`) and `pg_query = "=18.1.0"` (`:167`, patched to `third_party/pg_query`, `:240`) stay as pinned in M3. GPUI stays at rev `e9dd32a4` (`Cargo.toml:30-31`).
- No other crate without a ruling.

**Spec reading list** (every task brief cites the parts it needs):
- Decision log L1, L8 (unpublished crates), L14 (script files → Script resolve mode), L15(d) (format locale).
- §3.3 budgets (typing ≤ 16 ms p95, popup ≤ 50 ms, engine p95 < 20 ms on 1 MB, open 2 MB first paint ≤ 150 ms / full tree ≤ 600 ms, warm completion < 1 s after cold start); §3.4; §4 rows "SQL editor component", "SQL language", "Parser, semantics, completion", "Lint and format", "Safety and read-only" (the "Non-PG classification path" paragraph, :231); §5.1 (layout; rule 3), §5.4 (the analysis thread), §5.6 (per-profile user data); §6 M5; §7.1 (golden, fuzz, corpus, perf); §8 items 1, 5, 8, 15, 17.
- Register: D-054, **D-055**, **D-056**, D-057, **D-060**, D-061 (private consoles), **D-071**, D-073, **D-074**, D-029 (keymap presets).
- Algorithms: **`alg/10`** §0.2–0.6, SQL-SPLIT-03 (steps 4–5), -04 (subquery policies), SQL-LEX-04; **`alg/11`** (all v1 parts: PARSE-01..04 statement level, SEM-01, -02); **`alg/12`** (RES-01..05, COMPL-01..05; COMPL-06 only for the function catalog data); **`alg/13`** SQL-SAFE-02 step 5, -04, -06, -07 (semantic parts), SQL-LINT-01/02, SQL-FMT-01..03; **`alg/25`** UI-EDIT-05 (step 7), -07 (soft wrap), -08 (step 2), -10/-11 (parser folds, L2), -12 (gap 2), -13 (remapping), **-15, -16, -18**, -22 (replace), -23 (large files), -24 (a11y); **`alg/02`** HV-MODEL-02 (tri-state `CatalogView`), HV-INTRO-14, -16 (what M5 reads from M4).
- `docs/research/datagrip/13-behavioral-test-corpus.md` §3.1 (seed schema), §3.11 (COMPL-01..50), §3.12 (JOIN-01..17, ALIAS-01..08, QUAL-01..06), §3.13 (INSP, FMT), ALG-TEST-01. `docs/research/clients/sql-tooling-03/-04/-05` as evidence. `verification/02` P35–P37, S33.
- ADR 0005 (`## m3a-t01b` M5 salsa exemptions by name; the CARET/CHOOSE "requires = cst" rows; `SubqueryOracle`), ADR 0007 (folds: "INSERT … VALUES rows and DELIMITER BEGIN … END: M5 lexer work"; **v3:** `## m3a-t24` with the same-frame preview exception, `## m3a-t28` the preview rule, `## m3b-t32` folding with R-DF-9, `## m4b-demofix-3` the carried band and F13 round 2), ADR 0008 (M4's catalog decisions), ADR 0009 (M4b's script workspace: untrusted library content, `.hacivat/` writes), ADR 0001 addenda `## m4b-demofix-7` (Still Focus) and demofix-11 (lost-key routing, `:54-63`), `docs/benchmarks/m3b.md` §4.3 (classifier time, binary size), `docs/benchmarks/m4b.md` §9-§10 (carried items, M5 pointer), DESIGN.md "The Still Focus Rule" (`:595-601`).
- M4: `.superpowers/sdd/2026-11-17-m4-metadata-explorer/{plan-m4.md (amendments section), reconciliation.md, plan-m4-review.md}`; **v3:** what shipped is read from the code at `359d686b`, `docs/superpowers/plans/2026-11-19-m4-metadata-and-explorer.md`, `docs/superpowers/plans/2026-11-21-m4b-script-workspace.md` and the M4b ledger `.superpowers/sdd/2026-11-17-m4b-script-workspace/{progress.md, carries-w1.md}` (rulings R-DF-*, R-EX-*, R-TD-*, R-IN-1, R-PO-IME-1). Downstream: `plan-m6.md` :59-72, `plan-m7.md` :96-97, `plan-m8.md` :155-160 (what they take from M5; see "Interfaces produced for M6–M8").
- The M3 ledger `<main>/.superpowers/sdd/2026-11-14-m3-walking-skeleton/progress.md` (rulings; the M5 routings collected in "Carried items").

## Global Constraints

Every task's requirements include this section. `<main>` is `/Users/berkaygokce/Documents/hobby-projects/hacivat`.

- **Inherited.** The M3b Global Constraints (`<main>/.superpowers/sdd/2026-11-14-m3-walking-skeleton/global-constraints-m3b.md`) and the M4b ones (`<main>/.superpowers/sdd/2026-11-17-m4b-script-workspace/global-constraints-m4b.md`: the **GPUI test facts** (`support::press_key` down + up, `support::full_frame`/`redraw_full` for cached views, `support::tab_order`), **keyboard focus** (R-T33-1 buttons are Tab stops; `focus_home::{focus_home, first_stop_home}` around anything that can remove the focused control), untrusted library content, R-C0-4 vendor-token literals) and whatever the M4/M4b plans add apply unchanged, except where a line below replaces or extends one: GPUI fork pin (today rev `e9dd32a` on `berkaygkc/zed` `hacivat/912159c`), the toolchain pin, `unsafe` only in `hacivat-ui-core/src/platform/**`, ASCII-only casing (`str::to_lowercase/to_uppercase` banned in `sql-*` by clippy), the Fluent rules, F31 (no silent weakening) and F9 (no tautological tests), secrets, modal layers, key bindings, single writers, threading, test timing, cross-platform tests, the shots harness.
- **Branches.** Feature branch **`m5`**, cut from the **M4b gate tip** (spec L1: milestones run one after another; M5 needs M4's catalog and M4b's file documents). **v3:** that tip is `main` after the PO-approved `m4b` → `main` merge (PO 2026-12-01, "once CI is green"); if M5 starts before that merge, `m5` is cut from `m4b` at `359d686b` or later and the controller records the base sha in the ledger. Task branches are `m5-<slug>`; first commands `git checkout -B m5-<slug> m5` then `git merge-base --is-ancestor m5 HEAD`; stop with BLOCKED if either fails. Implementers never push or merge. **Named exceptions:** Tasks 1b and 1c start from Task 1a's first (manifest) commit; Task 1d's spike branches `m5-spike-<x>` start from the M4b gate tip, are never merged, and are removed with their worktrees when the report lands.
- **SDD files** live in `<main>/.superpowers/sdd/2026-11-17-m5-language-intelligence/`: the ledger section, `global-constraints-m5.md` (an exact copy of this section), the retargeted implementer/reviewer rules (`m5`, `m5-tNN`, block headers `## m5-tNN-<slug>`). Reports: `task-m5-NN-report.md`, reviews `task-m5-NN-review.md`, the spike report `spike-m5-report.md`.
- **Targets and disk (v3: the slot pool as M4b ran it; supersedes v2's per-task `/Volumes/external/hacivat-build/m5-tNN` targets).** No task creates a `CARGO_TARGET_DIR` named after itself.
  - **Slots.** External (preferred while attached): `/Volumes/external/hacivat-build/target-core/ext-1`, `ext-2`, `ext-3`, any task kind. Internal fallback: `<main>/target-core/slot-core-1..3` (core tasks), `slot-ui-2` (gpui), `merge` (the controller's alone). **`slot-ui-1` is the PO demo slot** and is never taken by a task.
  - **Claim and release.** `mkdir <slot>.lock` (atomic) with the task id, the worktree path and the time in `<slot>.lock/owner`; release with `rm -rf <slot>.lock`; a slot is never deleted. Every slot of the allowed kinds locked → BLOCKED, never a new slot.
  - **Path switch.** A slot is shared across worktree paths: before the first build from a worktree path that differs from the slot's last one, `cargo clean -p <member>` for every workspace member (`cargo metadata --no-deps`; pass the `-p` arguments through `xargs`). Stale `CARGO_MANIFEST_DIR` otherwise breaks l10n and locale lookups (M4b ledger, 579 "missing Fluent string" failures on ext-3). Never touch `target/docker`.
  - **Environment:** `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_BUILD_JOBS=4`.
  - **Admission.** Check `ls /Volumes/external` before every dispatch; an agent whose external slot disappears stops and reports. External: keep `/Volumes/external` ≥ 50 GiB free and the internal data volume ≥ 10 GiB (`~/.cargo` lives there). Internal fallback: a gpui agent starts only with ≥ 25 GiB free on `/System/Volumes/Data` (never `df /`), a core agent with ≥ 8 GiB; **while internal free space is < 30 GiB only one gpui build runs at a time, the controller's merge checks included (R-C0-16)**. At most 3 gpui agents while Docker is up, 4 while it is down. **Non-gpui cap: at most 6 concurrent cold builds of the SQL stack** (libpg_query ~3 min, `sqlparser` ~1 min, `salsa` proc-macros), so W1 and W2 dispatch in two batches.
  - **External-disk flakes.** A transient `E0463 can't find crate` on an `ext-*` slot is rerun once before it counts as a failure (M4b ledger; suspected Spotlight or the disk sleeping).
  - **rust-analyzer.** The controller's watchdog keeps the session's rust-analyzer flycheck out of agent worktrees (memory `rust-analyzer-worktree-disk`); worktrees have no `target/` of their own. Spike and fuzz builds use a slot too; nothing over 100 MB under `/tmp`.
- **Dependencies.** Task 1a writes every manifest change of M5 (its Step 3 table is exhaustive), `deny.toml`, `[workspace] members` and the `fuzz/` workspace bins. **No later task edits a manifest.** Never a plain `cargo update`. Named exceptions: Task 11 (GPUI rev bump, the M3a F4 precedent) and Task 26 (one new fuzz bin, `classify_switch_monotone`, in `fuzz/Cargo.toml`).
- **Licences and clean room.** `deny.toml` allow-list unchanged (`rowan`, `salsa`, `rpds`, `ungrammar` must pass it; Task 1a proves it). **No Zed GPL crate, ever**; in the fork only `crates/gpui/**` and `crates/scheduler/**` are read. **No DataGrip decompilation**; the corpus expectations are Hacivat's (ALG-TEST-01), because `datagrip/13`'s "Observed" column is empty. **Third-party content is data:** the PostgreSQL regression corpus (fetched by `xtask fetch-pg-regress` at a pinned tag, never vendored), vendor documentation used for precedence, grammar and built-in function signature facts, MySQL manual function names and signatures (re-specified; never `mysql.help_*`), server catalogs read over Docker. rust-analyzer, rowan, salsa, biome, pgls (MIT/Apache) are cited for structure only; any ported code carries attribution in `THIRD_PARTY_NOTICES` (spec §3.1 rule 3). pgls/Squawk lint ideas are re-specified, not copied.
- **Layering (`cargo xtask check-deps`, extended by Task 1a).**
  - The M3 rules stand: `TextCoreNotHeadless`, `SqlNotRuntimeFree`, `SqlReachesCore` (no `crates/sql` crate, dev edges included, reaches a core crate; Docker tests of SQL behaviour live in `hacivat-exec/tests`, P-M3b-13), `BackendOutsideOwner` (`pg_query` only in `sql-oracle-pg`; `sqlparser` only in `sql-safety`). M4's rules (A-24) stand: `sql-catalog` under the SQL rules; `hacivat-meta → {sql-catalog, sql-ident}` allowed.
  - **`SqlNotRuntimeFree`'s `salsa` arm is lifted for `sql-sema` and `sql-ide` only, by name** (ADR 0005, `## m3a-t01b` P22). **v3:** at `359d686b` `salsa` is a plain forbidden name in `SQL_FORBIDDEN` (`xtask/src/check_deps.rs:240-243`, applied at `:816`) and in `GUARD_FORBIDDEN` (`:187`); the doc comment at `:239` says "ADR 0005 names M5's exemptions" but no exemption is implemented. Task 1a writes it (the only exempt crate today is `sql-testkit`). The `Rule` enum (`:46`) also holds M4's (`DdlIsPure` … `ActionNotPinnedBySha`) and M4b's (`ScriptsBelowExec`, `NoGitSubprocess`, `WatcherFollowsLinks`, `BackendInPublicApi`, `GitTestingHookOutsideTests`, `TrashDefaultContext`, `ScriptContentOutsideFileio`, `:139-176`) rules; they apply to M5 code unchanged. `sql-syntax`, `sql-parser`, `sql-catalog`, `sql-resolve`, `sql-lint`, `sql-fmt`, `sql-safety`, `sql-ident` stay salsa-free, tokio-free and l10n-free (spec §5.1 rule 3; R-M5-3 adds `sql-lint`/`sql-fmt` to the list). Plain `std::thread` pools are allowed in SQL crates (the classifier thread precedent: `CLASSIFIER_STACK_BYTES` `sql-safety/src/classify.rs:195`, `spawn_classifier_thread` `:207`, `.stack_size` `:212`; the pool itself is `hacivat-exec::classify_pool`).
  - New rule **`SemaOutsideApp`:** only `sql-ide`, `sql-lint`'s and `sql-fmt`'s tests and `crates/app/hacivat-sql-editor` depend on `sql-sema`; no core crate does (Karagöz must link without it, D-10).
  - New rule **`ResolveBelowSafety`** (R-M5-32): `sql-safety → sql-resolve` is allowed; `sql-resolve` (dev edges included) never depends on `sql-safety`. The own-tree visitors live in `sql-syntax`, so neither crate needs the other's visitor.
  - The MySQL/SQLite differential reaches `sqlparser` only through `sql_safety::second_opinion` (Task 23), never directly.
  - `PRODUCT_CRATES` gains nothing (no new UI/App crate).
- **Security review.** Tasks **1a, 4a, 4b, 13, 14a, 14b, 15, 16, 17, 19, 20, 22, 23, 26, 27, 28, 29, 30, 36, 40, 46** are security-sensitive. An **opus** reviewer runs the task's probes and writes and runs at least one hostile test the implementer did not write. **Task 26 gets a second, independent opus review** that is given the code, not the first review; the second reviewer also approves every `relaxed.toml` row (R-M5-26). Tasks 28 (what Run sends) and 29/30 (the formatter must never change semantics) are treated the same way as the M3 Run/preview tasks.
- **ADRs.** New **ADR 0010 "Language intelligence"** (parser, parse pool, salsa, IDE crates, the analysis host; number per cross-plan X-1 and R-M4b-33: M4 0008, M4b 0009, M5 0010, M7 0011, M8 0012). **v3: confirmed free** — `docs/decisions/` at `359d686b` holds 0001 (+ `0001-addendum-m0.md`) to 0009 and `open-product-decisions.md`; 0010 is the next number: sections `## m5-tNN — <topic>`. The classifier switch goes to ADR 0005; editor surfaces and keymap exceptions to ADR 0007; anything touching sessions to ADR 0004. A security choice made in a fix round goes into the same section before re-review.
- **Generated files** (`sql-syntax/src/generated/**`, which includes both visitors `visit.rs`) are produced by `cargo run -p xtask -- gen-syntax` and checked in. **v3:** `sql-dialect/src/generated/keywords_*.rs` already exists and belongs to M3's `gen-sql-tables` (`xtask/src/gen_sql_tables.rs`), not to `gen-syntax`; `sql-safety/src/visit/pg_generated.rs` belongs to `gen-pg-visitor` (`xtask/src/gen_pg_visitor.rs`, the `--check` precedent `gen-syntax` copies). CI fails when they are stale. **They are never hand-merged:** on a merge conflict the controller re-runs the generator over the merged grammar (`grammar/*.ungram`) and commits the output.
- **Grammar sources.** `crates/sql/sql-parser/grammar/core.ungram` is **written complete by Task 1a**: every shared node rule (`SelectStmt`, `InsertStmt`, `UpdateStmt`, `DeleteStmt`, `MergeStmt`, `JoinExpr`, `FromItem`, `ColumnDef`, `TableConstraint`, `ReturningClause`, `LockingClause`, …) with **every dialect's optional children declared up front** (from `alg/11` :136-142: PG `DISTINCT ON`, MySQL `STRAIGHT_JOIN`/`INTO OUTFILE`/index hints, SQLite `INDEXED BY`, PG/MariaDB/SQLite `RETURNING`, …). A grammar task (13–17) adds **only new, dialect-specific nodes** in its own fragment file. A change to a shared rule is a **named exception the controller serialises** (one at a time, regenerated at each merge).
- **Append-only shared files.** As in M3b, with block headers `## m5-tNN-<slug>`: the FTL files (`locales/{en,tr}/{hacivat-ui,hacivat-core,hui}.ftl`), `locales/_schema/literal-allowlist.toml`, the keymaps (Task 1b only), (v3) the `[[accepted_option_chord]]` rows of `keymaps/presets/hacivat.toml` and the `MAC_LAYOUTS` tables of `hacivat-ui/tests/keymap_mac_layouts.rs` (Task 1b only), ADRs 0004/0005/0007/0010, `.github/workflows/ci.yml`, the test `common`/`support` modules, `crates/sql/sql-testkit/corpus/**` (new files only; Task 10 owns the corpus TOML, and feature tasks flip `status = "pending"` rows only as named exceptions, with the exact ids listed in their task), `crates/sql/sql-parser/grammar/<dialect>_*.ungram` (each grammar task owns its own fragment file). **Every cross-file edit is a named exception in the task's Files line.**
- **Docker (v3: as M4/M4b ran it, R-W2-14, R-M4b-36).** The local `hacivat-m2a` stack stays down. Docker tests are `#[ignore = "docker"]`, compiled locally (`cargo test -p <crate> --no-run`) and proven on CI's fresh stack by a `docker-full` dispatch (`ci.yml:780`) on the task's pushed branch; the report lists the exact `--test` targets. Facts the gate quotes are printed as `HV-FACT <task> key=value` lines to stdout. PR-set additions ≤ 5 min wall, full set ≤ 15 min. M5 adds no service. A local run against a container the PO started is allowed read-only, through the repo's runner and never managing containers (the demofix-10 precedent); `docker compose … start` needs the PO's approval (C-4, start only). Task 1d (iii) runs on CI the same way.
- **Full test set** (M3b's lines, plus):
  ```
  cargo test -p sql-parser --features fuzz-props          # lossless + limits properties (no fuzz runner)
  HACIVAT_PERF=1 cargo test --release -p sql-parser -p sql-resolve -p sql-sema -p sql-ide -p sql-lint -p sql-fmt -- --ignored
  HACIVAT_PERF=1 cargo test --release -p sql-safety --test classify --test read_corpus --test own_backend -- --ignored
  cargo test -p sql-safety --test switch_props            # monotone switch vs interim_verdicts.tsv (Task 26)
  cargo run -p xtask -- gen-syntax --check
  cargo run -p xtask -- bench-ide --check-budget          # Task 43; nightly + gate
  cargo test -p sql-testkit --features differential --test pg_accept_differential   # nightly `sql-differential` (ci.yml:1143)
  ```
  **v3:** the merge verification also runs `hacivat-ui`, `hacivat-ui-grid` and `hacivat-ui-editor` with `scene-check,test-support` (M4b refresh-fix lesson: a scene-check failure hid there), and app tests with `scene-check,pseudo`. New parser fuzz targets join the existing `fuzz-sql` job (`ci.yml:965`; `fuzz/Cargo.toml:40-69` holds `lex_lossless`, `relex_equivalence`, `split_items`, `params_rewrite`, `classify_no_panic`) instead of a new workflow, provided `fuzz-sql` runs on a schedule; otherwise Task 19 adds the schedule to it as a `# ## m5-t19` block.
  A crate with Docker tests appears in a perf line only through `--test <target>` (P-M3b-14). Every new test file compiles under plain `cargo test --workspace`. The nightly `m5-fuzz` workflow (schedule + `workflow_dispatch`) runs the parser targets from Task 19's merge and `classify_switch_monotone` from Task 26's merge until the gate.
- **Test values are fixed in the plan** (P18 lesson): where a test writes a value, the code is made to produce it. A value the implementer believes wrong is reported (NEEDS_CONTEXT), never silently changed. **Server facts** (MySQL identifier matching, precedence rows, error positions) are read from a named probe report (M4 Task 17's, Task 1d's, Task 37's), never invented in a test.
- **No silent weakening (F31), M5's list of fail-closed stubs:**
  - `sql_parser::parse_statement` (stub) returns one `UNKNOWN_STMT` node wrapping every token (lossless) with error `NotImplemented`; `validate_strict` returns `Err(NotImplemented)`; `parse_fragment` returns an `ERROR` node with `NotImplemented`; `statement_head` returns `None`.
  - Every `CatalogView` stub (M4's `EmptyCatalog`) answers `Unknown(NotLoaded)`; `sql_resolve::resolve_name` answers `Unknown`; `query_shape` answers `QueryShape::Unknown`; `touched_objects_for_text` answers `Err(TouchedError::NotImplemented)`.
  - `sql_ide::completions` answers an empty list with `is_incomplete = false`; `hover` answers `None`; `sql_fmt::format_range` leaves every statement verbatim with `SkipReason::NotImplemented`; `sql_lint` reports nothing.
  - The own classifier backend answers `Unknown` + `NotImplemented`; the `SecondOpinion` stub answers `parsed = false`, `kind = None`, `effects = EffectSet::ALL_UNKNOWN`, `token_agreement = Err(NotImplemented)` (a caller that reads it denies).
  - `sql_split::recover::refine` returns the items unchanged.
  - **Nothing new is wired into `plan_for` (the classifier) before Task 26**, and nothing new is wired into Run except through Task 28.
- **Threading and stacks** (R-M5-25, controller ruling C1).
  - No parse, resolve, lint, format or completion work on the UI thread. The UI thread only records edits (as the M3 worker does, R-M3-22) and applies results whose `version` matches or can be mapped (UI-EDIT-15 step 4).
  - **Every call that parses or walks a syntax tree runs on a thread with `PARSER_STACK_BYTES = 16 MiB`.** These threads are: the **parse pool** (`sql_parser::pool::ParsePool`, std threads; one per app, owned by the analysis host; `min(4, cores / 2)` threads), the **analysis host** thread (16 MiB), the **classifier pool** (M3, 16 MiB, R-M3-53) and **libpg_query's own thread** (M3, R-M3-3). Each marks itself with `sql_parser::pool::mark_big_stack()` at start.
  - **v3: the same-frame preview is not a parse site.** `hacivat-sql-editor/src/fast.rs` (R-DF-11, a named exception to R-M3-22: a UI-thread copy for documents ≤ `FAST_PREVIEW_CAP` = 6 KiB, `fast.rs:40`, under a 2 ms budget with demotion) lexes and splits only. No M5 code adds parsing, resolution, the `SubqueryOracle` or any salsa read to `FastState`, `preview_with` or `LanguageService::preview_now`; a test pins it (Task 28).
  - Concretely: the M3 worker (spawned on the GPUI background executor, `hacivat-sql-editor/src/service.rs:510`, the preview task `:518`) submits its `DocSyntax` statement parses to the parse pool and awaits the reply (it never parses on a GPUI executor thread); **salsa readers (completion, hover, diagnostics, lint, format) run as jobs on the parse pool, never on the GPUI background executor**; the `SubqueryOracle`, the Probe reparse, `parse_fragment`, `statement_head` and `touched_objects_for_text` hop to the pool (`ParsePool::run_blocking` runs inline when the caller is already on a big stack, so there is no nested wait).
  - Every app-side entry that parses has `debug_assert!(sql_parser::pool::on_big_stack())`. `Limits::EDITOR.max_depth` is derived from frame sizes measured on that stack (Tasks 4a, 4b; ADR 0010).
  - A reader never blocks on catalog I/O: an unloaded namespace is `Unknown` and enqueues a background load (HV-MODEL-02 step 5).
- **libpg_query jobs have priorities** (R-M5-28). The oracle's single thread (`sql-oracle-pg/src/stack.rs`) takes jobs in the order **classify > fix verify > format > diagnostics**. Diagnostics and boundary-refinement jobs are coalesced per statement and dropped when their document version is stale. Format jobs yield between statements.
- **Machine text is locale-free.** Diagnostics, lint messages, completion details and hover text are `(code, args)` rendered by Fluent in the app (spec §3.4). SQL keywords, identifiers and server messages are never translated or re-cased with locale rules. The suite passes under `LANG=LC_ALL=tr_TR.UTF-8` (`turkey-test`).
- **Trust signals are never hidden or clipped** by the new popups (completion, hover, problems): the production hairline, capsule and status segments stay drawn (the shots trust check covers every new surface).
- **Design rules (DESIGN.md).** The completion popup follows DESIGN.md :610 exactly (300 px list + 236 px detail, 23 px items, 6 px radius, popover shadow, footer with key hints). Hue Is Meaning: red only for errors/production/destructive; warnings amber, info blue dotted (UI-EDIT-18 step 5). The Raised Ink Rule and the 11 px floor apply to the hover card and the problems panel.
- **Keymap rules.** **v3:** the keymaps live in `crates/ui/hacivat-ui/keymaps/` (`default-{macos,windows,linux}.toml`, `presets/{hacivat,datagrip}.toml`, `layouts/<id>.toml` overlays, `altgr/<id>.toml` data); every "`keymaps/…`" path in this plan means that directory. Every chord passes the AltGr collision table (`hacivat-ui/tests/keymap_collisions.rs`, Windows/Linux) **and the Mac layout gate** (`hacivat-ui/tests/keymap_mac_layouts.rs:322` `mac_default_chords_are_typable_on_every_mac_layout`, R-DF-10) **including its destructive-neighbour check** (`:113` `DESTRUCTIVE` = `app.quit`, `workspace.close_tab`, `editor.delete_line`, `editor.delete_to_line_start`, `input.delete_to_line_start`; `:105` `SYSTEM` = ⌘H, ⌘M, ⌥⌘H; logic `:228-245`, R-DF-10a: a layout overlay never shares a physical key with one of them). New tests that press a chord look it up with `support::chord_of` (`hacivat-app/tests/support/mod.rs:591`) and `support::press_command` (promoted by Task 0a), never a literal `cmd-`/`ctrl-` (the m4b-ci-fix-2 Linux/Windows lesson). No chord starts with a key that is already a one-press binding in the same context (`Keymap::resolve` returns the exact match first, `hacivat-ui-core/src/keymap/resolve.rs:102-111`, so such a chord never fires). Every new command is an ordinary keymap command that the user can rebind (UI-EDIT-13 model; user files `<config>/keymaps/*.toml`, `shell/keymap_state.rs:63`, a user binding replaces lower bindings of the same command and context, `keymap/parse.rs:250-302`) and that the command palette lists. A macOS chord with bare Option on a printable key is allowed **only** as an `[[accepted_option_chord]]` row of `keymaps/presets/hacivat.toml` (R-M5-18, v3). A chord that a later task needs and finds taken stops the task with NEEDS_CONTEXT; there is no silent swap.
- **Frames, layers and focus (v3; M4b demo rulings).** Every new popup, hover card, problems surface and toolbar follows these:
  - **Frame requests.** Inside a draw (prepaint, paint, a canvas, `render`, a focus listener) a follow-up frame is asked with `hacivat_ui::frame::request_next_frame(window, view)` or `request_next_frame_here` (`hacivat-ui/src/frame.rs:43`, `:58`); outside a draw `cx.notify()`. `Window::refresh` is banned (`clippy.toml:36-37`); tests use `frame::force_frame` (`:70`, `test-support`) and `Window::simulate_next_frame`, and assert a settled, idle frame (refresh-fix I-1). A measuring frame (the popup's first, invisible layout) must be followed by a visible one through `request_next_frame`, never `refresh` (the explorer-2 submenu root cause).
  - **The Still Focus Rule (R-DF-8, DESIGN.md `:595-601`).** A surface resized by typing or navigation grows away from the focus and never moves it. The completion popup and the hover card keep their anchor edge, and their side (below or above the caret) is decided **once at open** (or on a window resize) through `hacivat_ui::settle::AnchorHold` (`settle.rs:131`) or `anchored().attach`; refiltering, the detail pane and a growing hover never flip it. The problems list keeps the focused row's screen position while diagnostics stream in (`hacivat_ui::follow::FollowFocus`, `follow.rs:108`). The two exceptions stand: "truth before stillness" (a stale result goes at once) and the least-amount reveal scroll.
  - **Pointer-opened menus highlight nothing** (`menu.rs:365-373`, `window.last_input_was_keyboard()`). A completion popup opened by a pointer action (none in M5) would follow it; one opened by typing preselects only per UI-EDIT-16 (service `preselect`).
  - **Layers and occlusion.** Every non-modal surface drawn over other content calls `.occlude()` so a press never falls through to the pane below (demofix-9 C1). The completion popup and the hover card are **editor-owned overlays**, not workspace layers: keyboard focus stays in the editor, the editor's key contexts (`CompletionOpen`, `CompletionSelected`) route the keys, and they are never pushed through `Workspace::open_anchored` (`shell/workspace.rs:2033`, which records `restore_focus` and makes `keyboard_in_layer` true, so pane presses would be ignored). A surface that takes focus (the hover card's "focus the card" step, the problems list) returns it to its owner on close (`push_layer`/`closed()` semantics, `workspace.rs:1866-1881`, `:1934`), and wraps removable controls in `focus_home` so the keyboard never rests outside the workspace (demofix-9 pane focus, demofix-11 `route_lost_key` `workspace.rs:2673`, `keyboard_home` `:2767`).
  - **Toolbars** (the problems panel's filter row) use `ButtonKind::Tool` (`hacivat-ui/src/button.rs:48`: 28 px hit area, 16 px full-ink glyph, 0.38 alpha disabled; R-EX-12); toolbar buttons are not Tab stops, their overflow ⋯ is (R-EX-6).
  - **Listbox roles** follow the palette (`hacivat-ui/src/palette.rs:207` `Role::ListBoxOption`, `:245` `Role::ListBox`). No `uniform_list` is used in Hacivat yet; the completion popup is its first user and its review checks the a11y tree.
- **The band truth rule (v3; R-M3-8, R-DF-3, R-DF-11).** The Run preview band draws only what Run would execute for the exact text on screen. Under the cap it is answered in the keystroke's own frame (`LanguageService::preview_now`, `hacivat-ui-editor/src/service.rs:224`; `fast.rs`); over it the carry rules of ADR 0007 `## m4b-demofix-3` apply (`CaretReach`, `service.rs:105`, built from `sql_split::exec_range::caret_statement` `exec_range/mod.rs:501`). M5 must not regress it: diagnostics, L2, parser folds and boundary refinement never change `exec_preview`'s answer, and any M5 change that can make Run send a different range (Task 28 only) keeps `preview_truth` **and** the frame-by-frame band tests (`the_band_is_the_truth_in_every_keystroke_s_frame`, `typing_the_demo_statement_keeps_the_band_in_every_frame`, `shift_arrows_show_the_band_in_every_frame`) green.
- **Rate limits.** As M3b: the controller pauses new dispatches at `seven_day ≥ 98 %` and keeps `~/.claude/ilerleme-hacivat.json` current.

## Review Focus

Six input classes the spec implies that no single feature test exercises. They are the ones most likely to hurt a person using M5. Most likely first; each lists the tests that pin it and their owner.

**One wording for all tasks (and M8):** when a parser fails, or two parsers disagree on the statement kind, the statement's class is **`Unknown`** with reason `ParseError` or `ParserDisagreement`. `policy::reason_rule` maps both to **`DenyAlways`**, so every profile denies them (`sql-safety/src/policy.rs:455-470`). Tests that say "denies" and tests that say "is unknown" check the same thing. The one exception is R-M5-6: on PostgreSQL, **our** parser's gap is not a denial.

1. **SQL built to crash, hang or fool the parser.** Cases: 10,000 nested `(`; `CASE` inside function arguments inside subqueries, nested 10,000 deep; a 100,000-term `a + a + …` chain; a 1 MB string token; `SELECT` with 10,000 `UNION ALL`s; NUL bytes; invalid UTF-8; U+00A0 between tokens; `PG_READ_FİLE` (U+0130); reserved words as identifiers (`SELECT select FROM t`); MySQL `ANSI_QUOTES`/`PIPES_AS_CONCAT`/`HIGH_NOT_PRECEDENCE`; `a: :int`. Expected: always a lossless tree; `TooDeep`/`ParserStuck` instead of a panic or a stack overflow, **on every real thread that parses**; Strict rejects whatever Tolerant had to repair. Tests: `ten_thousand_parens_is_too_deep_not_a_crash`, `long_chain_is_iterative`, `strict_rejects_every_repaired_tree`, `max_depth_fits_half_the_parser_stack` (Tasks 4a, 4b), `deep_nesting_through_the_worker_path_does_not_overflow` (Task 18), `deep_nesting_through_a_reader_does_not_overflow` (Task 36), the parser fuzz targets (Task 4a skeleton, nightly from Task 19), `pg_accept_reject_matches_libpg_query` (Task 19).
2. **The classifier switch makes something less strict.** Cases: every row the interim path saw (the SAFE-06 corpus, `known_gaps.toml`, the M3 T20 mutation seeds, the T20 parse corpora); `/*! … */` and `/*M! … */` bodies; MariaDB `RETURNING`, sequences, `FOR SYSTEM_TIME`; a statement our parser and sqlparser read as different kinds; a statement only one of them accepts; a lexer/tokenizer disagreement; an effect only sqlparser's walk finds; a `Write` that becomes `Read`; a dropped `LexModeChange`, `PrivilegeChange`, executable-comment flag (D-058) or `NoWhere`/`JoinWithoutOn` reason that removes a **production confirmation**. Expected: the new report is **at least as strict as the interim one in class, effects, flags, reasons and the decision of every profile × actor**, unless the case is an admitted `relaxed.toml` row; zero false denials on the read corpus. Tests: `interim_verdicts_unchanged_after_the_move`, `token_disagreement_denies_in_the_own_plan`, `second_opinion_effects_reach_the_union`, `kind_disagreement_denies` (Task 23); `switch_is_monotone_on_the_full_report`, `relaxed_never_lists_a_safe06_or_mutation_row`, `token_disagreement_still_denies_after_switch`, `read_corpus_has_no_false_denial`, SAFE-06 runs A/A′/B in Docker, the nightly `classify_switch_monotone` fuzz target (Task 26); the reason-removal probes of Task 27.
3. **Completion inserts text that runs differently from what the user picked.** Cases: a table that needs quoting (`"MixedCase"`, `"select"`, `user`); the same name in two schemas; a column that two FROM items share; a Turkish identifier (`şehir`, `İşlem`, `ıd`); a prefix typed with an opened quote; an alias that collides with a keyword (`in_stock` → `is`); completion over a stale snapshot. Expected: inserted names are byte-exact catalog spellings, quoted per SQL-RES-02, and **re-resolved to the intended object before insertion** (COMPL-04 step 4); a result computed for an older version is applied only under UI-EDIT-16 step 6. Tests: `insertion_reresolves_to_the_target`, `turkish_identifiers_insert_byte_exact` (Task 33b), `stale_result_only_extends_the_prefix` (Task 7), the corpus families (Tasks 10, 33a, 33b, 34).
4. **The formatter or a lint fix changes what the SQL does.** Cases: `SELECT 1 - -1` (→ `--1` would comment out the rest); a line comment before `;`; PG `'a'\n'b'` continuation; `$$` bodies; MySQL `/*! */` and hints; a statement with an error next to a good one; Turkish `ıd` with keywords upper; CRLF files; a fix verified while libpg_query is busy. Expected: token equivalence, comment multiset equal, PG fingerprint equal, idempotent; a statement that fails verification is left verbatim and reported; a fix is never applied unverified. Tests: `minus_minus_never_becomes_a_comment`, `continuation_newline_is_kept`, `error_statement_is_left_verbatim` (Tasks 29, 30), `pg_regress_formats_idempotently` (Task 30), `fix_loop_passes_fmt02` (Task 31), `fix_waits_for_the_oracle_or_refuses` (Task 40).
5. **A stale or slow analysis reaches the screen or blocks typing.** Cases: a catalog refresh during typing; a connection switch while completion is in flight; a 2 MB file being reformatted while a Run is classified; an edit inside a statement while diagnostics for it are being computed; the analysis host panicking. Expected: results for an older version are mapped or dropped (UI-EDIT-15 step 4); salsa readers are cancelled within one query boundary; a classify job overtakes queued format and diagnostics jobs; typing stays ≤ 16 ms p95; a host panic leaves L1 highlighting and Run working. Tests: `catalog_write_cancels_readers` (Task 25), `classify_job_overtakes_queued_format_jobs` (Task 29), `older_completion_is_dropped_after_a_non_prefix_edit`, `host_panic_keeps_the_editor_usable` (Task 36), B3 with analysis and P8b (Task 43).
6. **Run sends a different range than before.** Cases: the 9 CARET goldens that waited for a CST; a correlated subquery (CHOOSE-01); a CTE body that uses a sibling CTE; a subquery inside a CTE; a selection across a `$$` body; a refined editor boundary. Expected: the subquery candidate is offered only when `is_self_contained` and contiguous; a CTE body that needs a sibling CTE falls back to the statement (R-M5-27); the preview equals what Run sends; selections inside `$$` keep being refused (R-M5-8); execution-mode items never change with refinement. Tests: `caret_goldens_with_cst`, `subquery_needing_a_cte_falls_back_to_the_statement`, `preview_truth_with_the_subquery_oracle`, **(v3)** `fast_preview_never_claims_a_statement_the_oracle_would_narrow` and `fast_path_never_parses` (Task 28), `execution_mode_items_are_unchanged_by_refinement` (Task 46), and the M4b band tests named in GC "The band truth rule".

## Cross-milestone interface: what M5 consumes from M4 and M4b

**v3:** every row is now read from the code at `359d686b` (paths relative to the worktree), not from M4's amendments. The "v3" column says **changed** (v2 assumed something else; the task text follows this table), **confirmed** (as v2 said; the path is added) or **new** (a row v2 did not have). Row ids are kept; new rows are M4b-2 onwards and M4-12 onwards.

| # | M5 needs | What shipped at `359d686b` | v3 | Used by |
|---|---|---|---|---|
| M4-1 | The per-profile catalog: current snapshot, generation, change events | `hacivat_meta::snapshot::Catalog` (`crates/core/hacivat-meta/src/snapshot.rs:609`): `current() -> Arc<CatalogSnapshot>` (`:672`), `subscribe() -> tokio::sync::broadcast::Receiver<CatalogEvent>` (`:688`). The generation is a field of `CatalogSnapshot` (`:243`), not of `Catalog`. Events: `CatalogEvent::{Published { generation, delta: Arc<CatalogDelta> }, NamespaceReplaced { .. }, PendingConfirmation { .. }}` (`:548`); `CatalogDelta` is `hacivat-meta/src/delta.rs:100`. Reached through **`hacivat_introspect::hub::CatalogHub`** (`crates/core/hacivat-introspect/src/hub.rs:137`; `get(profile) -> Option<ProfileCatalog>` `:267`, `ensure(Arc<Profile>)` `:275`; `ProfileCatalog { catalog: Arc<Catalog>, handle, cache }` `:106`) | **changed**: the hub is in `hacivat-introspect`, not `hacivat-meta`; the event is an enum variant; a broadcast receiver can lag | 36: the app hands the host an `Arc<Catalog>` per profile (the SQL editor crate never reaches the hub); the bridge writes the salsa input on `Published` **and** `NamespaceReplaced`, and on `RecvError::Lagged` re-reads `current()` |
| M4-2 | `sql_catalog::CatalogView`, tri-state, non-blocking; `EmptyCatalog` fails closed | `CatalogView: Send + Sync` (`crates/sql/sql-catalog/src/view.rs:14`): `generation, ident_ctx, schemas, relation(schema, name), relations(schema), columns(&RelRef), functions(schema, name), functions_in(schema), types(schema), foreign_keys(&RelRef), virtual_fks(&RelRef) -> Arc<[FkEdge]>, databases, settings, row_estimate(&RelRef) -> Option<u64>`. `Lookup<T> { Found(T), Missing(MissingReason), Unknown(UnknownReason) }` (`lookup.rs:7`); `EmptyCatalog` (`empty.rs:16`). `SnapshotView` (`hacivat-meta/src/view.rs:210`, `new(Arc<CatalogSnapshot>)` `:251`) implements it in `hacivat-meta/src/sql_view.rs:477`; it layers M4's **system-catalog snapshot and stored virtual FKs** (`hacivat-meta/src/overlay.rs`) itself | **changed**: lookups are **schema-qualified only**; there is no unqualified lookup and no search-path accessor in the trait (`SnapshotView` keeps a private `search_path()`, `sql_view.rs:247`); the built-in (system) layer is already inside `SnapshotView` | 5 (the overlay wraps this trait; **no second system layer**, R-M5-33), 21 (search order from the new `search_path()` accessor, R-M5-33), 31 |
| M4-3 | Payloads; `FnSig` "name only" vs "signature known"; collation | `sql-catalog/src/types.rs`: `FnSig { .., args: Option<Vec<FnArg>> }` (`:129`; `None` = name only, `Some(vec![])` = no arguments; constructor `FnSig::name_only(schema, name, kind)`); `ColumnInfo.collation: Option<Name>` (`:72`); FK edges both directions through `foreign_keys` (A-13) | **changed** (M4 review I5 is settled as `args: Option<…>`; v2's "pending" note is closed) | 21, 33a, 34 (fills a `None` from curated rows, never overrides `Some`), 35, 41 |
| M4-4 | Row estimates | `CatalogView::row_estimate(&RelRef) -> Option<u64>` (`view.rs:42`) | confirmed | 34 |
| M4-5 | System-catalog snapshots (PG 14–18, MySQL 8.0/8.4, MariaDB LTS); MySQL/MariaDB built-ins carry names only | `hacivat-meta/src/system/{decode,embedded,normalize}.rs`, layered by `overlay.rs` under `SnapshotView`; no SQLite snapshot | confirmed (path added) | 33a, 34, 35, 38 |
| M4-6 | Stored virtual FKs as layer `Virtual` | `CatalogView::virtual_fks(&RelRef) -> Arc<[FkEdge]>` (`view.rs:36`; empty when none) | confirmed | 34 (tier 2) |
| M4-7 | Identifier keys | `sql_ident::key` (`crates/sql/sql-ident/src/key.rs`): `IdentKey(Arc<str>)` (`:46`), `IdentCtx { dialect, lower_case_table_names: u8, encoding: Option<Arc<str>> }` (`:67`), `NameClass { Database, Schema, Table, Column, Routine, Trigger, Account, Other }` (`:88`), `ServerDependent` (`:198`), `match_key(d: DialectId, ctx: &IdentCtx, text: &str, quoted: bool, class: NameClass) -> Result<IdentKey, ServerDependent>` (`:205`) | **changed**: M4 Task 17's probe **partly pinned** MySQL column matching (`pinned_column_eq`, `key.rs:26-29`: four probed non-ASCII letters plus ASCII case answer Found, never Missing; test `mysql_column_name_matching_is_pinned`, `crates/core/hacivat-introspect/tests/docker_mysql_intro.rs:1013`). Other non-ASCII cased MySQL/MariaDB names stay `ServerDependent` → `Unknown` | 6 (row 7 asserts exactly the pinned pairs and `ServerDependent` for the rest), 21, 33b |
| M4-8 | Refresh after Hacivat-executed DDL publishes a new generation | shipped (`hacivat-app/src/explorer/refresh_prompt.rs`; test `hacivat-app/tests/refresh_after_ddl_ui.rs`) | confirmed (path added; transaction-awareness not re-read) | 36 |
| M4-9 | Explorer reveal | **`hacivat_app::explorer::live::reveal(profile: ProfileId, key: &ObjectKey, window: &mut Window, cx: &mut App) -> RevealOutcome`** (`crates/app/hacivat-app/src/explorer/live.rs:2079`; `reveal_context` `:2232`); the toolbar's **Locate** (`explorer.locate_active`, R-EX-3/R-EX-9) is the same path | **changed**: an app-level free function, not an entity method | 41 ("Reveal in explorer" from the hover card) |
| M4-10 | Identifier quoting | `sql_ident::quote` (`quote.rs`): `QuoteCtx { ansi_quotes, no_backslash_escapes, standard_conforming_strings: Option<bool> }` (`:39`; `Default` = unknown → the fail-safe form), `needs_quoting(d, text, &QuoteCtx) -> bool` (`:100`), `quote(d, text, ctx) -> Result<String, QuoteError>` (`:131`), `quote_qualified(d, parts: &[&str], ctx) -> Result<String, QuoteError>` (`:155`), `string_literal(d, text, ctx) -> Result<String, QuoteError>` (`:206`) | **changed**: quoting is fallible; `QuoteCtx` fields are `Option<bool>` | 6, 32, 33b (a `QuoteError` means "offer nothing", never an unquoted insert) |
| M4-11 | Per-profile user-data file, one writer | `hacivat_settings::profile_data` (`crates/core/hacivat-settings/src/profile_data.rs`): `<config>/profiles/<uuid>.toml`, process-wide lock, atomic 0600 write; `ProfileDataDoc::load` (`:82`), `section<T>(name)` (`:92`), `save_section<T>(name, &T)` (`:108`). **Sections are not registered**: each owner owns one top-level table; the only writer today is `hacivat-app/src/explorer/userdata.rs:383-387` (`[metadata]`) | **changed**: no registration line exists to add | 1c (owns `[completion]` through `save_section`), 34 |
| M4b-1 | Document origin (console vs library file) and the library root | `TabKind::{Console { n, profile }, DdlView, Script { script: ScriptTabId }}` (`hacivat-app/src/shell/tab_content.rs:11`); `ScriptTab { library: LibraryId, rel: RelPath, profile, database }` (`hacivat-app/src/scripts/tabs.rs:61`); `hacivat_scripts::registry::LibraryRoot { id, path, canonical }` (`registry.rs:97`, `RegisteredLibrary::root()` `:245`). The editor's `DocContext { connected, tier }` (`hacivat-ui-editor/src/config.rs:104`) carries **no** origin. **No `.hacivat/sql.toml` exists**; the only file Hacivat writes under `.hacivat/` is `workspace.toml` | **changed** | 1b (an app-side `DocOrigin` handed to `SqlLanguageService`, R-M5-35), 36, 40 (reads `.hacivat/sql.toml` as untrusted data, never writes it, R-M5-35) |
| M3-1 | Session context per console (`search_path`, current database/schema, temp objects) | in **`hacivat-session`**: `SessionHandle::classifier_context` (`session/mod.rs:549`), `run_context()` (`:560`), `SchemaCtx { database, schema, search_path, user, … }` (`session/schema.rs:16`) via `SessionSnapshot.schema` (`mod.rs:147`); temp objects `Tracked { temp_created, .. }` (`session/recovery.rs:204`), `LostState.temp_objects` (`:349`). `hacivat-exec/src/sqlctx.rs` covers only dialect and lex modes | **changed** (crate) | 27 (temp exemption), 36 |
| M4b-2 | The editor seam M5 extends | `hacivat_ui_editor::service::LanguageService: 'static` (`service.rs:173`): `open`, `set_context`, `change(doc, &Snapshot, &ChangeDesc, cx)`, `close`, `on_update(doc, InvalidateFn)` (`:186`; never synchronous), `statements`, `exec_preview(doc, version, &ExecAt, ExecAction) -> Option<ExecPreview>`, `token_oracle`, `decoration_sources`, defaulted `folding_ranges(doc, version) -> Arc<[FoldRange]>` (`:201`), `comment_tokens`, `preview_epoch` (`:214`), **`preview_now(doc) -> bool`** (`:224`). `ExecPreview` (`:77`, with `reach: Option<CaretReach>`), `CaretReach { smart, end: ReachEnd, delimiter }` (`:105`), `ReachEnd` (`:117`). `ChangeLog` is `hacivat-text/src/changelog.rs:29` (reached through `model.rs:547`), not part of the trait. Implemented by `SqlLanguageService` (`hacivat-sql-editor/src/service.rs:300`, impl `:492`) | **new** | 1b (additions with fail-closed defaults), 7, 8, 18, 36 |
| M4b-3 | Folds | `FoldRange { range, kind: FoldKind::{Statement, Block, Comment, Region} }` (`hacivat-text/src/fold.rs:61`, `:48`), **`MIN_FOLD_LINES = 2`** (`:44`, R-DF-9 overrides M3c-43's 3), `map_fold` (`:137`); candidates from `hacivat-sql-editor/src/folds.rs:323` `folding_ranges(&DocSnapshot) -> Vec<FoldRange>` (statements + lexer heuristics) | **new** | 24 |
| M4b-4 | The same-frame Run preview | `hacivat-sql-editor/src/fast.rs`: `FAST_PREVIEW_CAP = 6 * 1024` (`:40`), `FastState` (`:70`; `ready` `:110`, `allowed` `:114`, `change` `:125`, `ensure` `:164`, demotion `:250`); `preview_of` / `preview_with` (`preview.rs:207`, `:234`), `reach` built at `:313` only when the policy is not `SmallestSubqueryOrStatement` (`:310`); band state `hacivat-ui-editor/src/preview.rs` (`BandState` `:118`, `answer` `:972`) | **new** | 18, 24, 28, 39, 46 (GC "The band truth rule") |
| M4b-5 | Results area: Output tab and tab strip (the Problems tab's home) | `results/tabs.rs:74` `ActiveResult::Output`; `results/toolbar.rs:118` `tab_strip(..)`; `results/output_view.rs`; ⌘J / Ctrl+J `console.toggle_results_focus` (`results/focus.rs:50`, R-DF-14) | **new** (v2 put the panel in `console/problems.rs`) | 1b, 39 (`ActiveResult::Problems`, `results/problems.rs`) |
| M4b-6 | Result tab titles; local sort collation | titles `results/tabs.rs:385` `title`, `:392` `title_with_source`, `:403` `titles`; unit titles `hacivat-exec/src/titles.rs`. Sort: `results/sort.rs` `CollationUse::Unknown` → `GRID_SORT_TIP_UNKNOWN` (`:664`), `Fallback { name }` (`:655`); comparator `hacivat-values/src/valfmt/compare.rs:174` | **new** (v2 assumed a new `results/titles.rs`) | 41 |
| M4b-7 | Status bar | `hacivat-app/src/console/status.rs` (editor segment: Ln/Col, Reduced mode); `connections/status.rs` (connection segments) | **new** | 41 (the resolve-mode segment goes in `console/status.rs`) |
| M4b-8 | Settings | typed `hacivat_settings::schema::{Settings (:18), EditorSettings (:130)}`; keys parsed by hand in `store.rs` (`read_key_or` `:80-95`, `save_changes` `:170`); `[editor]` today: `tab_size`, `insert_spaces`, `copy_line_without_selection`, `caret_blink`, `find_turkish_tolerant`; UI rows `hacivat-app/src/settings_ui/rows.rs`, search `settings_ui/search.rs` | **new** | 1c, 42 |
| M4b-9 | History store | `hacivat-exec/src/history/schema.rs`: `SCHEMA_VERSION = 1` (`:25`), one `DDL` const (`:30`), `PRAGMA user_version` (`:157-175`), **no migration list**; history disabled = `settings.history.enabled` (`hacivat-app/src/exec_ui/orchestrator.rs:1370`); `HistoryMeta.private` (`history/mod.rs:71`) is always `false` today (`orchestrator.rs:1452`: "M3b has no private consoles"); `set_do_not_record` (`history/mod.rs:231`); redactor `history/redact.rs:119` | **new** | 1c (first migration v1 → v2), 36 (R-M5-15), 48 |
| M4-12 | sql-split and the PG oracle as M5 extends them | `SubqueryOracle: Send + Sync` (`sql-split/src/exec_range/candidates.rs:102`) with `innermost_runnable_subquery(&self, doc: &DocSnapshot, stmt: &Stmt, caret: TextSize) -> Option<TextRange>` (`:103`); `InsidePolicy` (`exec_range/policy.rs`); `caret_statement` (`exec_range/mod.rs:501`) → `CaretStatement { smart, end: StatementEnd, delimiter }` (`:518`); editor-mode recovery is **one file** `sql-split/src/recover.rs` (`editor()` `:133`, `stability` `:200`, `attach` `:70`, `cut_at` `:114`; **no** `heuristic_boundaries`/`smart_merge`); `Confidence::Heuristic` (`item.rs:34`), `DiagCode::MissingSemicolonSuspected` (`item.rs:194`, emitted `splitter.rs:2217`); `stream::StreamPolicy::{Exact, Eager}` (`stream.rs:132`). `sql-oracle-pg/src/stack.rs` (97 lines): one long-lived 16 MiB thread (`PARSER_STACK_BYTES` `:31`), `MAX_ORACLE_NESTING = 256` (`:27`), a single FIFO `QUEUE` (`:36`), `on_parser_stack` (`:54`); `split_with_parser` (`split.rs:251`), `fingerprint` and `analyse` (`tree.rs:76`, `:104`) | **new** (v2's names partly wrong) | 28, 29, 46 |
| M4-13 | The classifier as M5 switches it | `backend/plan.rs:33` `plan_for(d) -> Plan`, `Plan::{Pg, Interim, Unsupported}` (`:22`); `SafetyReport` (`report.rs:210`) already has `backends: SmallVec<[BackendVersion; 3]>` (`:216`); `data/mysql/known_gaps.toml` exists | **new** | 23, 26 |
| M4-14 | UI building blocks for the new surfaces | `PopupMenu` with submenus (`hacivat-ui/src/menu.rs`); `Tip` (`popover.rs:402`, GPUI's own delay); `AnchorHold` (`settle.rs:131`), `FollowFocus` (`follow.rs:108`); `Workspace::open_anchored` / `AnchoredHost` (`shell/workspace.rs:2033`, `:2423`); `ButtonKind::Tool` (`button.rs:48`); `frame::request_next_frame` (`frame.rs:43`); palette listbox roles (`palette.rs:207`, `:245`) | **new** | 7, 8, 39, 44 (GC "Frames, layers and focus") |

**Where `CatalogView` lives (R-M5-2, closed).** M4 created `sql-catalog` with the trait (`view.rs:14`) and implements it for `SnapshotView` (`sql_view.rs:477`). M5 Task 1a creates no `sql-catalog` stub; it adds only the module lines for M5's files in M4's crate and the one trait method of R-M5-33 (named exceptions). Task 36's `catalog_bridge` is **only** the subscription that writes the salsa input.

**A sequencing note for the controller:** M4's exit criterion "completion resolves built-in functions and system views offline" is proven by M4 at the `CatalogView` layer (R-M4-5, A-22). M5 re-proves it through real completion with `builtins_complete_offline_per_version` (Task 38) and gate row E3.

## Pre-flight (v3): M4/M4b carries routed into M5

The controller runs this before W0 opens. Each row has an owner: a task of this plan (existing, or new in v3: Tasks **0a**, **0b**, **47a**, **47b**, **48**, **49**), the pre-flight itself (a check, no code), or "later" with the reason. Sources: `carries-w1.md` "M5 pre-flight" items (M4b ledger folder), `docs/benchmarks/m4b.md` §9-§10, `plan-m4b.md:273` (M4 carries), `po-bekleyen.md` item 20 (all approved by the PO on 2026-12-01: "hepsine onay").

| # | Carry | Source | Lands in |
|---|---|---|---|
| PF-1 | R-T22-3 ρ1/ρ2: raise the console/results split floor (≈ 180 px) while a Run-as-script strip shows, so a focused notice button and Stop both fit | T22-pre re-review; `m4b.md` §9 | **Task 0a** |
| PF-2 | demofix r3: an ellipsized Output sentence gets a tooltip with the full text | carries-w1 | **Task 0a** |
| PF-3 | demofix r4: the viewport note uses the list's own bounds, not `content_mask ∩ bounds` (the tree too) | carries-w1 | **Task 0a** |
| PF-4 | demofix-4 m1 (stale ⌘F label when focus moves find bar → grid/explorer; add `focused_bar` to `HistoryLabels`) and m2 (Windows/Linux recall hint may name `alt-shift-up/down`) | carries-w1 "PO demo fixes" | **Task 0a** |
| PF-5 | Test portability: promote `press_command` (private today, `hacivat-app/tests/scripts_tabs.rs:2817`, with `press_quit`) into `tests/support/mod.rs` next to `chord_of` (`:591`); replace the local `secondary()` copies (`tests/history_ui.rs:421`, `tests/scripts_goto.rs:213`); a support helper for a platform's secondary modifier | m4b-ci-fix-2 (`71af744e`) | **Task 0a** (append-only block in `support/mod.rs`); GC "Keymap rules" makes it binding |
| PF-6 | Band truth ticket: with `SqlContext::Unknown`, Run refuses when the mode variants disagree, but the band shows Units (R-M3-8) | M4b ledger (demofix-6 re-review) | **Task 0a** (band = Run's refusal; a test through the real service) |
| PF-7 | gatefix-1 r-fr2-1: a gone open file kept as a candidate settles even while a non-git burst holds | `m4b.md` §9 | **Task 0b** |
| PF-8 | gatefix-1 r-fr2-2: `OPENED_TTL` ≈ 2× `MAX_POLL_INTERVAL`, or expire only after a stamp dated after the read | `m4b.md` §9 | **Task 0b** |
| PF-9 | gatefix-1 m-fr1-3: per-tick library scans for generator new-file hints (197 scans in 14 s) | `m4b.md` §9 | **Task 0b** |
| PF-10 | T12 n2 (pass-1 classification context across chunks) and n4 (MariaDB 8-splitter worst-case RSS ≈ 2.3 GB computed: measure, then an up-front refusal) | `m4b.md` §9 | **Task 0b** (n4 measure + refusal; n2 carry the search-path switch across chunks, ADR 0009) |
| PF-11 | History redaction gaps: `EXECUTE IMMEDIATE '…'` / PG `EXECUTE '…'` text; NBSP and other Unicode spaces, a lone CR in a psql meta line, `Bearer`+tab; values assigned to `dbpassword`/`sslpassword`-style columns and settings | PO queue item 20; `m4b.md` §9 | **Task 48** (approved by the PO 2026-12-01). Lexer-based, not parser-based (R-M5-36) |
| PF-12 | HV-EXEC-13 explain-plan model and views (PG JSON, MySQL 8 JSON/tree, SQLite EQP; tree and tree-table views, `alg/20:640-691`) | R-M4b-35, Q20 | **Tasks 47a (model, core) and 47b (views, gpui)** (R-M5-37) |
| PF-13 | SQLite attached databases: pass the session's attachments to the reader (`attach_read_only` with a path check, `docs/benchmarks/m4.md:394`); the explorer shows them "Not loaded" today (`explorer/adapter.rs:31-34`, `:1293`) | M4 R-W4-2 | **Task 49** (catalog + explorer); Scripts nodes under attached databases (R-M4b-32) → later (open point 5) |
| PF-14 | "Save as… into a library" / "Move console to library…" (R-C0-12) | `m4b.md` §9 | **later (M6 pre-flight)**: not language intelligence; `scripts/secret_dialog.rs:10-11` already names the hook. Open point 4 |
| PF-15 | M4 carries routed to M5 by M4b (`plan-m4b.md:273`): T33d r1–r3 (deferred-overlay focusables, a layer closing onto a vanished control, the open-layer fallback rule) and m3 (popover Tab cycling) | M4 → M4b → M5 | **Tasks 7, 8, 39** (each new surface states its focus return and Tab cycle; GC "Frames, layers and focus") + **Task 0a** for the existing layers' fallback rule |
| PF-16 | M4 carries: progress-report minors of the flaky-fix review; the `OpenQuestion` global across profiles; the DDL view's screen-reader order; the no-snapshot package delta (R-T33-CI-2) | `plan-m4b.md:273` | **Task 0a** (DDL view reading order, `OpenQuestion` per profile); progress-report minors and R-T33-CI-2 → later (test-only; open point 6) |
| PF-17 | CI wall time: `pseudo-screens` ≈ 2 h per OS; Windows `build-test` post-job cache-save timeout | M4, R-C0-15 | **pre-flight check** (the controller plans CI rounds around it; no task) |
| PF-18 | `linker_messages` warning (`__eh_frame section too large`) on big app test binaries | `m4b.md` §9 | **later** (accept; M5 adds test binaries per task, which helps) |
| PF-19 | A library inside a large repository pays the 60 s git backstop | `m4b.md` §9 | **later** (design question, no defect) |
| PF-20 | F6: optional look at the active window's GPU texture footprint (~110 MB, atlas/drawables) | carries-w1 | **later** (optional; T43 records the footprint next to P5) |
| PF-21 | A user chord whose first press is already a one-press binding never fires, with no warning (`resolve.rs:102-111`) | m4b-ci-fix-2 note | **Task 1b** (a keymap-load diagnostic, logged as today; GC "Keymap rules") |
| PF-22 | The Windows live root compare is case-sensitive | m4b-ci-fix-2 note | **Task 0b** |
| PF-23 | M4b gate refresh: refresh the M4 baseline from the current render, empty `shot-superseded-m4b.txt` | carries-w1 (demofix r8) | **pre-flight check** (controller, at the M4b sign-off; must be done before Task 44 compares) |
| PF-24 | Manual IME checklist rows (E9 "IME rows 5a/5b signed by the PO") | R-PO-IME-1 (2026-11-28) | **obsolete**: scripted IME traces stay in CI; E9 and Task 11 updated |
| PF-25 | `sql-split` `Eager` policy (MySQL/MariaDB only, R-T8-4) and its doc-hidden `held_items()` | `m4b.md` §10 | **Tasks 9, 46** (refinement and client-command work never change `Eager`; a test pins `Exact`/`Eager` agreement on PG/SQLite) |

**Pre-flight checks (no code):** PF-17, PF-23; confirm the M4b → main merge sha and record the M5 base; the controller re-reads this table at W0 and logs each routing in the ledger.

## Interfaces produced for M6–M8

The M6, M7 and M8 plans run after the M5 gate and name M5 as the producer of the surfaces below (`plan-m6.md` :67-68, `plan-m7.md` :96-97, `plan-m8.md` :159-160, :535). Each row has an owner task. A consumer whose fallback stands is told so explicitly (R-M5-31).

| # | Consumer | M5 interface | Owner | Notes |
|---|---|---|---|---|
| P-1 | M6 HV-RES-09 step 2 (`QueryShape`: range variables, `*` expansion, select-item kind) | `sql_resolve::query_shape(stmt: &ast::Stmt, scopes: &ScopeTree, cat: Option<&dyn CatalogView>) -> QueryShape` with `range_vars: Vec<RangeVar { alias, relation: Lookup<RelRef> }>` and `items: Vec<SelectItem { kind: ColumnRef { range_var, column } \| Expression \| Aggregate \| Star { range_var: Option<usize>, expanded: Lookup<Vec<ColumnRef>> }, output_name }>`; `QueryShape::Unknown` when the statement is not one SELECT | T21 | M6's `QueryShape` adapter maps it; a duplicated table stays M6's `NoOrigin::Ambiguous` |
| P-2 | M6 HV-RES-11 step 1 (`ExprValidator` for WHERE / ORDER BY text) | `sql_parser::parse_fragment(text, Fragment::{Expr, SortList}, ctx, ParseMode::Strict, Limits::STRICT) -> Parse` + `validate_strict` | T4b (entry), T13/T15/T17 (one golden per dialect) | callers hop to the parse pool; M6's depth-0 lexer scan still runs first |
| P-3 | M7 statement-head parsing for source edits | `sql_parser::statement_head(text, ctx) -> Option<StmtHead { kind: StmtKind, or_replace: bool, name: QualifiedName, args: Vec<HeadArg { name, type_text, mode }>, returns: Option<TextRange>, trigger_table: Option<QualifiedName> }>`; `None` unless the text is exactly one `CREATE [OR REPLACE] VIEW/FUNCTION/PROCEDURE/TRIGGER` | T1a (stub), T14b (PG), T16 (MySQL/MariaDB), T17 (SQLite) | M7's token-head scanner fallback is no longer needed for these dialects |
| P-4 | M8 A4 (touched objects for the MCP tools) | `sql_resolve::touched_objects_for_text(text, &DialectCtx, &PinnedSession, Option<&dyn CatalogView>, &ParsePool) -> Result<Vec<TouchedObjects>, TouchedError>` (salsa-free; one entry per statement) | T22 | parses on the pool |
| P-5 | M8 A3 ("any disagreement denies") | After Task 26 no engine stays on the interim path. A disagreement is class `Unknown` + `ReasonCode::ParserDisagreement` (`sql-safety/src/reason.rs:21`), `DenyAlways` in every profile. M8's test `disagreement_between_parsers_is_unknown` reads correctly. PG's own-parser gap (R-M5-6) is not a disagreement | T26 | — |
| P-6 | M7 (`destructive.*` lint on editor text) | `sql_lint::lint_statement` with the `destructive.*` rules | T31, T32 | optional for M7 |
| P-7 | M6 collation note (`progress.md:868-870`) | the grid's collation lookup over `ColumnInfo.collation` | T41 | — |

## Assumptions and rulings (R-M5-1 onwards)

Each ruling has a reason (*why*) and a cost (*cost if wrong*). The rulings marked **PO** also appear in `po-questions-m5.md`. Their recommended defaults stay in force until the PO answers.

- **R-M5-1. Scope of "P1–P3" in M5.** M3 shipped P0 and the P1 classifier (libpg_query for PG, the interim path elsewhere), PARAM-01..03 and RES-02's folding functions (`sql-ident`). M5 ships the rest of P1 (`sql-syntax`, `sql-parser` PG, strict mode, PARSE-04 statement level, the PG oracle in diagnostics and in editor boundary refinement, the own-strict PG cross-check), all of P2 (catalog overlays, resolve, sema, COMPL-01..05, SPLIT-04 subquery policies, SAFE-07 semantic parts, hover, RES-05 on our own tree) and P3 **without** what spec §4 defers: no T-SQL parser (SQL Server is v1.x), no node-level reparse, no LEX-06 dialect detection, and no COMPL-06 signature help (UI-EDIT-17 is v1.x). The function-catalog *data* that COMPL-06 defines is still built (names, kinds, `parens` rules, and signatures for MySQL/MariaDB/SQLite built-ins, R-M4-33). *Why:* spec §4 deferrals. *Cost if wrong:* none; these are the spec's own tags.
- **R-M5-2. `CatalogView` placement: closed.** M4 owns `sql-catalog` and the `SnapshotView` implementation (R-M4-27, A-1, A-22); M5 adds overlay, `DdlDelta` (X-5), built-ins layer and seed fixture modules to it. *Cost if wrong:* none left.
- **R-M5-3. `sql-lint` and `sql-fmt` are salsa-free pure crates** (deviation from `alg/10` §0.4, which lists `sql-lint` → `sql-sema`). Lint rules take a `LintCtx` (parse, scopes, resolution, catalog view) that `sql-sema` builds and wraps as the `lint(file, idx)` query. *Why:* it lets the lint and format streams run in parallel with the salsa stream, keeps their tests fast, and lets Karagöz reuse them later. *Cost if wrong:* none; the salsa query still exists.
- **R-M5-4. Run and its preview never consult the new parser, except through the `SubqueryOracle` (Task 28). The PG oracle stays out of the caret path (R-M3-59 kept).** The carry "Oracle in the preview" closes as *superseded* for Run: libpg_query's first error feeds diagnostics (PARSE-01 step 4), and its split check refines **editor-mode** boundaries only (Task 46, R-M5-30), off the Run path. *Why:* the Run path is safety-relevant and M3 proved it without a parser. *Cost if wrong:* a few ambiguous PG boundaries stay "uncertain" for Run (Run refuses them, which is the safe direction).
- **R-M5-5. Analysis architecture.** One **analysis host** thread per app (16 MiB stack) owns the salsa `SqlDb` (the single writer, spec §5.4). Readers (completion, hover, diagnostics, lint, format) run **on the parse pool** (R-M5-25) over salsa snapshots, and an input write cancels them. The M3 per-document worker stays the source of L1 highlight, statements and the exec preview (its semantics do not change). It also holds the host-side `DocSyntax` (PARSE-04, P-05) for L2 roles and folds, and gets its statement parses from the parse pool. **One shared `GreenCache`** keyed by `(dialect, lex modes, XXH3-128 of the text)` serves both the worker's `DocSyntax` and salsa's `parse(StmtText)`, so a statement is parsed once. The salsa handle model (clone to another thread, cancellation, LRU, panics) is confirmed by Task 1d (i) before Task 1a pins salsa. *Why:* P-05 (highlight must not wait on salsa) without parsing twice. *Cost if wrong:* double parse cost (≈ 50–200 µs per changed statement, `alg/11` PARSE-04); if Task 1d (i) finds that salsa 0.28 cannot hand snapshots to other threads, readers run on the host thread in turn with version checks (recorded in ADR 0010; P1 is then re-measured early in Task 25).
- **R-M5-6 (PO). PG own-strict cross-check in the classifier.** For PostgreSQL, libpg_query stays the authority (P-04). Our strict parse runs as a cross-check:
  - when **both** produce a known statement kind and the kinds differ → class `Unknown` + `ParserDisagreement` (`DenyAlways`, every profile, admin included) plus the audit flag;
  - when **our** parser cannot classify (an `UNKNOWN_STMT`, or a strict failure on a statement libpg_query accepts) → no denial, and the report records `own_parser_gap` (a `SafetyReport` field, so it reaches the M3b audit record and later Karagöz's).

  **Spec conflict, named:** `alg/13` SAFE-02 step 5 (:154) says "PG: libpg_query authoritative + own strict cross-check; *any backend failure* → `Deny(ParseError)`", while `alg/11` PARSE-01's matrix says "Deny if: libpg_query fails; kinds disagree" (our own failure is not listed). This ruling follows PARSE-01 and is recorded in ADR 0005 `## m5-t26` with both citations. *Why:* denying on our own gaps would add false denials on read-only and production PG consoles with no safety gain, because libpg_query is the server's grammar. Because a kind disagreement denies in **every** profile, a `StmtKind` ↔ libpg node mapping error would be a false denial everywhere; Task 19 therefore gates on 100 % kind agreement over **every** agree-accept statement, not only SAFE-06. *Cost if wrong:* if the PO wants "deny on any own gap" (SAFE-02's wording), read-only PG users may meet false denials until our grammar covers every utility statement.
- **R-M5-7. Non-PG combine rule after the switch:** `[OwnStrict, SqlparserRs]` with `MostDangerousOfAll { deny_if_any_fails: true }` (`alg/11` :66), with the M3 pre-scan kept (executable-comment threshold views, the MariaDB pre-scan rows of P-M3b-8). For each statement view the second opinion is a full struct (controller ruling C2):
  ```rust
  pub struct SecondOpinion { pub parsed: bool, pub kind: Option<StmtKind>, pub effects: EffectSet, pub flags: RiskFlags,
                             pub reasons: SmallVec<[Reason; 2]>, pub token_agreement: Result<(), ReasonCode> }
  ```
  Kinds that differ → `ParserDisagreement`; `token_agreement` errors keep M3's reason; class, effects, flags and reasons are the **union** (most dangerous) of both. The sqlparser code is **moved** from `interim.rs` (its `Walk` visitor, `agreement()`, `mysql_dml_as_parsed`, the statement table and `kind_named`, `build_views`), not rewritten (Task 23). The interim orchestration (`classify_interim_here` and its plan arm) leaves `plan_for` in Task 26, stays compiled behind `cfg(any(test, feature = "interim-reference"))`, and is deleted at the gate (Task 45). Its verdicts are frozen first as the golden `interim_verdicts.tsv` (R-M5-26), so the monotonicity property stays a regression test after M5. *Cost if wrong:* binary size stays +6.5 MiB for `sqlparser` (PO question 9).
- **R-M5-8 (PO). Selections inside `$$` bodies stay refused; child documents (SQL-PARSE-05) stay v1.x.** M3 routed "selections inside `$$` bodies (child documents)" to M5. Spec §4 defers SQL-PARSE-05 to v1.x. The spec wins (Decision log rule). Dollar bodies are one string token for every M5 feature; the M3 fold pass (which re-lexes them) stays. *Cost if wrong:* function authors cannot run a statement selected inside a function body until v1.x.
- **R-M5-9. The corpus expectations are Hacivat's.** `datagrip/13` is a fill-in table with no observations, so ALG-TEST-01 step 1 applies with `hacivat_expected` taken from `alg/12`/`alg/13` test cases. **Divergences** (recorded in `sql-testkit/corpus/datagrip/divergences.toml` with reason and sources): COMPL-07 (type-matching "smart" completion needs SEM-03, v1.x), COMPL-10 and -17 (parameter info, UI-EDIT-17 v1.x), COMPL-22 (live templates: not in the spec), COMPL-48 (JSON key completion: not in the spec), JOIN-10 and -11 (the rule debugger and the "Store table relation" intention: v1.x; the rules themselves ship as data, R-M5-11), JOIN-12, -13 (postfix `.join`: v1.x, COMPL-02 step 4), JOIN-15..17 (cardinality inlays: v1.x, UI-EDIT-20), ALIAS-08 (postfix `.afrom`: v1.x), QUAL-06 (drag from the explorer: runs only if M4's explorer offers a drag source, otherwise a divergence). Skips: COMPL-43, -44 (`dialect:mssql`), COMPL-45 (`dialect:oracle`). **Load, shown to the PO now (PO question 14):** COMPL runs 42 of 50 (3 skipped, 5 divergent), JOIN 10 of 17 (7 divergent), ALIAS 7 of 8, QUAL 5 or 6 of 6. *Why:* §4 deferrals. *Cost if wrong:* each divergence is one row the PO can promote.
- **R-M5-10. "Supported statement kinds" for the 98 % differential (PO)** = statements whose libpg_query top-level node is in Task 14b's `pg_supported_kinds.toml`: `SelectStmt` (incl. VALUES/TABLE/set operations), `InsertStmt`, `UpdateStmt`, `DeleteStmt`, `MergeStmt`, `CreateStmt`, `CreateTableAsStmt`, `ViewStmt`, `IndexStmt`, `CreateSchemaStmt`, `CreateSeqStmt`, `AlterSeqStmt`, `CreateEnumStmt`, `CompositeTypeStmt`, `CreateDomainStmt`, `CreateFunctionStmt` (header; body is a string), `CreateTrigStmt`, `CreateExtensionStmt`, `CreatePolicyStmt`, `AlterTableStmt` (common subcommands), `RenameStmt`, `DropStmt`, `TruncateStmt`, `CommentStmt`, `GrantStmt`, `GrantRoleStmt`, `VariableSetStmt`, `VariableShowStmt`, `TransactionStmt`, `ExplainStmt`, `CopyStmt`, `CallStmt`, `DoStmt`, `LockStmt`, `VacuumStmt`, `PrepareStmt`, `ExecuteStmt`, `DeallocateStmt`, `DeclareCursorStmt`, `FetchStmt`, `ClosePortalStmt`, `ListenStmt`, `UnlistenStmt`, `NotifyStmt`, `DiscardStmt`, `RefreshMatViewStmt`. Everything else is `UNKNOWN_STMT` (Tolerant) and is excluded from the 98 % denominator. **The list is frozen at Task 14b's review (controller-approved); any later change is a ruling.** **The all-statements rate and the size of the supported denominator are reported next to it, never hidden.** The corpus is the PG regression suite at `REL_17_2` (M3's pinned tag) **plus** a PG 18 tag that matches libpg_query's 18.6 grammar [Unknown: exact tag name; Task 19 pins it]. *Cost if wrong:* the 98 % covers fewer statements than the PO assumed; both rates are shown.
- **R-M5-11. Virtual-FK rules (JOIN tier 3) are data in the per-profile user-data file**: section `[completion]` of `<config>/profiles/<uuid>.toml` (`vfk_rules = [{ column = "(.*)_id", target = "$1s.id" }]`), written only through M4's single writer `hacivat_settings::profile_data` (A-19), with no editor UI in v1. **Stored** virtual FKs (tier 2) come from M4's overlay (M4-6). Name heuristics (tier 4) are on by default with English plural rules only. *Why:* `alg/12` COMPL-02, D-057 (local only), spec §5.6. *Cost if wrong:* Turkish schemas need a hand-written rule (PO question 7).
- **R-M5-12 (PO). One-click Safe fixes from the hover card are in v1.** `alg/25` UI-EDIT-18 step 5 says "quick fixes (v1.x)". SQL-LINT-01 (v1) already computes Safe fixes, and SQL-FMT-02 verifies them. M5 shows **Apply fix** for `Safe` fixes in the hover card and the problems panel. The Alt+Enter intentions menu and "fix all" stay v1.x. *Cost if wrong:* about half a task (Task 40).
- **R-M5-13. Diagnostics timing** follows UI-EDIT-18 step 2: parse errors in the statement that holds the main caret are deferred until the caret leaves it or 1,000 ms of idle pass; elsewhere they show at once; semantic and lint results are debounced 150 ms. Only `Missing` lookups produce "unknown X" (R-02); `Unknown` is silent.
- **R-M5-14. Hover opens after the pointer rests 500 ms** [Unknown: no source gives a value; this is a decision] or on the keyboard command `editor.show_info`. It closes on pointer exit, Escape or typing. It is reachable by keyboard and AccessKit (UI-EDIT-24).
- **R-M5-15 (PO). Usage-based ranking is local.** **v3:** private consoles (D-061) do not exist yet (`HistoryMeta.private` is always `false`, `hacivat-app/src/exec_ui/orchestrator.rs:1452`); the rule is wired to `settings.history.enabled` (`orchestrator.rs:1370`), `HistoryMeta.private` and `set_do_not_record` (`history/mod.rs:231`), so it holds the day private consoles land. The `completion_usage` table is the history file's **first migration** (`SCHEMA_VERSION` 1 → 2; today there is no migration list, `history/schema.rs:25-30`, `:157-175`). Accepted completion items are counted per connection profile in a new `completion_usage` table in `<data>/history.sqlite` (names and kinds only, never values; COMPL-05 step 3 "usage"), with a 14-day half-life. On by default; there is a Settings toggle and "Clear". **Nothing is recorded when history is disabled or the console is private (D-061).** Nothing leaves the machine. **T1a follow-up (N6):** `hacivat-sql-editor` never depends on `hacivat-exec` (check-deps `SqlEditorReachesExec`): it declares a `UsageSink` trait (`hacivat-sql-editor/src/usage.rs`, Task 1b's stub file) that `hacivat-app` implements over the history store's `completion_usage` table and hands to `SqlLanguageService`; the "nothing when history is disabled or private" check lives in the app's implementation.
- **R-M5-16. Large files.** Semantic features (completion beyond keywords, hover, semantic diagnostics, lint) are computed only for the statement at the caret and the viewport once a document is in the D-071 **tier 2 (≥ 4 MB)** or has more than 50,000 statements. This merges `alg/11`'s "5 MB" with D-071's 4 MB tier into one rule. Soft wrap is off in tier ≥ 1. A status-bar badge explains the reduced features (UI-EDIT-23). *Cost if wrong:* a 4–5 MB file gets fewer features than `alg/11` intended.
- **R-M5-17. Inferred dialect facts get Docker tests before the gate** (Task 37): the precedence rows (C-P1) for MySQL, MariaDB and SQLite; select-alias visibility per clause (C-R1); PG `search_path` with `pg_temp`/`pg_catalog` (C-R2); MariaDB name comparison (C-R4); PG transactional DDL rollback (C-P2); PG utility statements rejecting protocol parameters (C-P3, unless M3 already pinned it); PG `ErrorResponse` `P` counting characters, not bytes (`alg/25` §7.2).
- **R-M5-18 (PO; PO input M3c-09 applied; controller ruling C4). Keyboard chords follow VS Code habits in the default ("hacivat") keymap; the "datagrip" preset keeps JetBrains chords; every chord is remappable.**

  | Command | macOS (default) | Windows (default) | Linux (default) | datagrip preset |
  |---|---|---|---|---|
  | `editor.complete` | `ctrl-space`, `cmd-i` | `ctrl-space`, `ctrl-i` | `ctrl-space`, `ctrl-i` | same as default |
  | `editor.reformat` | **`alt-shift-f`** (⇧⌥F, named Option exception, below) | `shift-alt-f` | `shift-alt-f`, **`ctrl-shift-i`** | `cmd-alt-l` (macOS), `ctrl-alt-l` (Windows/Linux; accepted AltGr shadowing of PL `ł`) |
  | `editor.next_problem` / `prev_problem` | `f8` / `shift-f8` | `f8` / `shift-f8` | `f8` / `shift-f8` | `f2` / `shift-f2` |
  | `editor.show_info` (hover by keyboard) | `ctrl-j` (Control+J; ⌘J is `console.toggle_results_focus`, R-DF-14) | **`shift-f1`** (v3: free; `ctrl-j` is `console.toggle_results_focus` here) | `shift-f1` | macOS `ctrl-j`; Windows `ctrl-q` (free at `359d686b`; never on Linux: `ctrl-q` is `app.quit`, `default-linux.toml:57`); Linux `shift-f1` |
  | `editor.replace` | `cmd-alt-f` (context `Editor`; the same chord is `explorer.focus_filter` in context `ExplorerTree`, `default-macos.toml:762`, a different context) | `ctrl-h` | `ctrl-h` | same as default |
  | `editor.replace_all` (find bar, new context `FindBar`) | `cmd-alt-enter` | `ctrl-alt-enter` | `ctrl-alt-enter` | same |
  | `editor.toggle_soft_wrap` | `cmd-alt-z` | `alt-z` | `alt-z` | same |
  | `console.show_problems` | `cmd-shift-m` | `ctrl-shift-m` | `ctrl-shift-m` | same |
  | `editor.keyword_case`, `console.toggle_resolve_mode`, `editor.show_problem` | palette only (and the status segment for the resolve mode) | | | |
  | `editor.complete_accept` / `_accept_replace` / `_dismiss` / `_select_next` / `_select_prev` | `enter` / `tab` (context `CompletionSelected`), `escape`, `down` / `up` (context `CompletionOpen`) | same | same | same |

  - **v3 chord check at `359d686b`** (all three default files and both presets): `ctrl-space`, `cmd-i`, `ctrl-i`, `alt-shift-f`/`shift-alt-f`, `ctrl-shift-i`, `cmd-alt-l`, `ctrl-alt-l`, `f8`, `shift-f8`, `shift-f2`, `shift-f1`, `ctrl-shift-f1`, `cmd-alt-enter`, `ctrl-alt-enter`, `cmd-alt-z`, `alt-z`, `cmd-shift-m`, `ctrl-shift-m` are **unbound everywhere**. Bound but in another context only: `f2` (`scripts.rename`, `ExplorerTree`; the datagrip `f2` is `Editor`), macOS `cmd-alt-f` (`explorer.focus_filter`, `ExplorerTree`), macOS `ctrl-h` (`input.delete_backward`, `TextInput`). Taken in the same scope, so **not** used: Windows/Linux `ctrl-j` and macOS `cmd-j` (`console.toggle_results_focus`, `Workspace`, R-DF-14), `ctrl-shift-l` on Windows/Linux (`editor.select_all_occurrences`), macOS `cmd-shift-l` (`console.new_for_selection`, R-EX-8), `ctrl-shift-pageup/pagedown` (tab move, R-TD), macOS `ctrl-cmd-up/down` and Windows/Linux `alt-up/down` (history recall, R-DF-6), `cmd-k`/`ctrl-k` (palette), `f6` (`workspace.focus_notification`). The completion keys (`enter`, `tab`, `escape`, `up`, `down`) are bound in `Editor` today; the new contexts `CompletionOpen`/`CompletionSelected` sit inside `Editor`, and `Keymap::resolve` takes the innermost context first (`resolve.rs:102-111`). ⇧⌘M shares its key with ⌘M (Minimize, the gate's `SYSTEM` list); it is a default, not a layout overlay, so the R-DF-10a overlay gate does not apply, and VS Code uses it; recorded, not changed.
  - **The ⇧⌥F exception.** On macOS, a chord with bare Option on a printable key types a character, and CI forbids it (`option_only_printables`, `hacivat-ui-core/src/keymap/altgr.rs:157`; `mac_defaults_never_use_bare_option_on_printable`, `hacivat-ui/tests/keymap_collisions.rs:57`). **v3 data source:** the Mac layout tables now exist (R-DF-10, demofix-8): `MAC_LAYOUTS` embedded in `hacivat-ui/tests/keymap_mac_layouts.rs:43`, read with `UCKeyTranslate` on macOS 26.6 (`:14-18`), seven layouts (TR-Q, TR-F, DE, FR, Polish Pro, and the two Turkish legacy layouts), four levels (`base`, `shift`, `cmd`, `cmd_shift`) over 48 keys. **There is no Option level.** Task 1b adds `option` and `shift_option` levels to the same tables, read the same way (a throwaway reader, as R-DF-10 did; nothing `unsafe` is committed), so v2's `platform/macos/option_probe.rs` and `keymaps/option/*.toml` are dropped. The PO asked for ⇧⌥F (VS Code habit), so it becomes the **only** accepted Option-chord row (v3: in `presets/hacivat.toml`): chord `alt-shift-f`, context `Editor`, command `editor.reformat`, ruling `PO M3c-09 / C4`, and **what it types on each supported Mac layout** (US, Turkish Q, Turkish F, German, French, Polish Pro; US types `Ï`, the rest come from Task 1b's Option-level tables and are never guessed). CI compares the computed Option-only chords with this list, exactly as `every_preset_has_exactly_its_accepted_altgr_collisions` does for AltGr.
  - **Fallback.** If a layout needs the character that ⇧⌥F types (a letter of that language, or any ASCII printable), the row lists that layout under `yield_on`: on that layout the binding does not fire (the character types), and the layout overlay `layouts/<id>.toml` binds `cmd-alt-l` (written `alt-cmd-l`, `platforms = ["macos"]`, as the R-DF-10 fold overlays are) to `editor.reformat` instead. **v3:** no loader change is needed: an overlay binding replaces the lower bindings of the same command and context (`keymap/parse.rs:250-302`), exactly as `layouts/tr-q.toml` replaces ⌥⌘[ with ⌥⌘Ğ today. The overlay passes the destructive-neighbour gate (R-DF-10a). The accepted row itself lives in `presets/hacivat.toml` (today two comment lines) as an `[[accepted_option_chord]]` table, the way `accepted_altgr_shadowing` rows live in `presets/datagrip.toml` (loader `hacivat-ui/src/keymaps.rs:120`); v2's separate `keymaps/accepted-option-chords.toml` is dropped. On the other layouts the character stays reachable through Edit > Emoji & Symbols. The binding never fires during IME composition (F15).
  - **Not taken from VS Code, with reasons:** soft wrap is `cmd-alt-z`, not VS Code's ⌥Z, because ⌥Z types `ż` on the Polish Pro layout [Inferred; Task 1b's probe confirms] and a second Option exception would steal a Polish letter. VS Code's hover chord ⌘K ⌘I / Ctrl+K Ctrl+I is not possible because `cmd-k`/`ctrl-k` is Hacivat's command palette (an accepted divergence). Windows/Linux `ctrl-shift-i` stays **reformat** on Linux (VS Code's Format Document there) and is never hover.
  - *Why:* PO input (VS Code habits, ⇧⌥F, remappable); `ctrl-space` is eaten by the macOS input-source switch and by CJK IMEs on every platform (P25), so completion always has a second chord; F2 is VS Code's Rename. *Cost if wrong:* one keymap row each; the per-layout data makes the ⇧⌥F cost visible before it ships.
- **R-M5-19. Default formatter preset (PO):** "Default": keywords UPPER, identifiers preserved (the only v1 option), 4-space indent, width 100, trailing commas, `AND`/`OR` at the start of the line, one blank line between statements, VALUES matrix alignment on (≤ 1,000 rows), format-on-save **off** (D-060). Presets: Default, Compact (DBeaver-like flat keywords, `alg/13` FMT-01), Aligned (aliases and column definitions aligned). [Unknown: D-060 asks for UX research; nobody has done it.]
- **R-M5-20 (PO). MySQL/MariaDB and SQLite parsers meet the same bar as PG, against real servers:** ≥ 98 % accept/reject agreement on supported statement kinds (Task 20). The oracle method is fixed by **Task 1d**:
  - MySQL/MariaDB: protocol-level `COM_STMT_PREPARE` (`mysql_async` `prep`, then close; never executed) or `SET @s = …; PREPARE p FROM @s`, whichever the spike shows is faithful; `ER_PARSE_ERROR` (1064) means "rejects", compared by code, never by message; kinds that answer `ER_UNSUPPORTED_PS` (1295) are **not comparable**, listed per server version, and their denominator is reported. (`PREPARE s FROM ?`, as v1 wrote, is not valid SQL.)
  - SQLite: `prepare` over the seed schema, with syntax errors told apart from name errors by the discriminator Task 1d (ii) proves (30 syntax + 30 name errors, no message text matched). **If the spike finds none, the SQLite oracle is sqlparser-rs plus a hand-checked list, and gate row E7 says "SQLite: vs sqlparser + hand list", not "vs the server".**

  *Why:* after the switch, our parser decides what read-only MySQL/SQLite users may run; a weak grammar means false denials.
- **R-M5-21. Classifier speed (PO).** The spec budget is 1 ms per 10 KB (R-M3-53). M3 measured 1.5–3.0 ms (p95) and accepted 2 ms as interim (`m3b.md` §4.3). Adding our strict parse as a cross-check (R-M5-6) adds parse time (target 50–100 MB/s, so ≈ 0.1–0.2 ms per 10 KB, `alg/11` PARSE-02). Task 26 measures; Task 43 reports, also while a 2 MB PG file is being reformatted (P8b). **Default if 1 ms is still missed:** keep the 2 ms interim assertion, because classification runs on the pool, never on the UI thread.
- **R-M5-22. Turkish copy.** Every new FTL id ships EN + TR in the same commit; the PO reviews TR (L1). M5 uses whichever of "deyim"/"ifade" the PO picks for "statement" (an open M3 gate item); until then, M3's current term.
- **R-M5-23 (PO). Problems panel placement:** a **Problems** tab next to the Output log in the console's bottom area, with a count badge; F8/Shift+F8 (datagrip preset F2/Shift+F2) also work without it open. *Cost if wrong:* a layout change in Task 39. **v3 (R-M5-38):** the bottom area is the results tile; the tab is a new `ActiveResult::Problems` beside `ActiveResult::Output` (`results/tabs.rs:74`), drawn by `results/toolbar.rs:118` `tab_strip`, in `results/problems.rs` (not `console/problems.rs`). ⌘J / Ctrl+J (R-DF-14) reaches it with the rest of the results; F8/⇧F8 move the editor caret and never move keyboard focus out of the editor.
- **R-M5-24 (PO). Auto-alias on table completion:** completing a relation in `FROM`/`JOIN` inserts the generated alias in Plain mode (`customers c`); a Settings toggle turns it off. JOIN items always carry an alias when the relation is already in scope (self-join). *Why:* COMPL-04/ALIAS-01..03 assume it; later column completion qualifies with the short alias. [Unknown: DataGrip's default for this setting; `datagrip/13` SET family not observed.]
- **R-M5-25. The parse pool and parser stack depth** (controller ruling C1). See GC "Threading and stacks". `PARSER_STACK_BYTES = 16 MiB` is the smallest stack any parse ever runs on. `Limits::EDITOR.max_depth = 1000` (`alg/11` :109) stays only if `max_depth_fits_half_the_parser_stack` passes in debug and release with every recursion shape (parens; `CASE` in function arguments in subqueries); otherwise the implementer reports the measured frame sizes (NEEDS_CONTEXT) and the controller lowers the value in ADR 0010. Task 1d (iv) records the GPUI executor's thread stacks on macOS, Windows and Linux so the ADR says why the executor is not used. *Why:* the M3 worker runs on `cx.background_executor()` (`hacivat-sql-editor/src/service.rs:441`), whose stack Hacivat does not control; a stack overflow aborts the process and `catch_unwind` cannot catch it. M3 already moved libpg_query and the classifier to 16 MiB threads for the same reason. *Cost if wrong:* one more thread hop per parse (microseconds) and `min(4, cores / 2)` × 16 MiB of reserved (not committed) stack.
- **R-M5-26. The switch is monotone on the full report; `relaxed.toml` has an admission rule** (controller rulings C2, C3).
  - **Property** `switch_is_monotone_on_the_full_report`, for every case of SAFE-06 runs A/A′, the read corpus, `known_gaps.toml`, the M3 T20 mutation seeds and Task 20's parse corpora, interim vs new: `class_new ⊒ class_old` in `CoarseClass` order (`Read < Session < Write < Ddl < Admin < Unknown`, `sql-safety/src/effects.rs:57`); `effects_new ⊇ effects_old`; `flags_new ⊇ flags_old`; `reasons_new ⊇ reasons_old` (destructive SAFE-07 reasons included); and `policy::decide` is non-decreasing (`Allow < Confirm(r) < Deny`, with `Confirm` reasons ⊇) for **every `Profile` × `Actor`** (5 × 3 = 15 cells: `ReadOnly`, `ReadOnlyPlusExplain`, `ReadWriteDml`, `Ddl`, `Admin` × `Human`, `AiAgent`, `Automation`; this covers read-only connections, the production confirmations and the AI profile). Every exception is a `relaxed.toml` row.
  - **Golden.** Before Task 23 moves any code, the interim verdicts on every corpus are frozen as `crates/sql/sql-safety/tests/data/interim_verdicts.tsv` (id, FNV-1a hash of the text, class, effects bits, flags, reasons, the 15 decisions; no corpus text). Task 26 adds Task 20's corpora computed by the still-compiled interim path. After the gate deletes the interim path, the property compares against the golden.
  - **`relaxed.toml` admission:** never a SAFE-06 or mutation-seed id (test `relaxed_never_lists_a_safe06_or_mutation_row`); each row has a `kind`: `false_denial` (Docker evidence that the server executes it read-only and changes nothing, `docker_m5_bypass.rs` leg `relaxed_rows_execute_read_only_on_the_server`) or `reason_refined` (a SAFE-07 reason removed by resolution: a test with a fresh catalog plus the stale-catalog probe of Task 27); each row is approved by Task 26's second independent reviewer and listed on the gate's PO list.
  - **Fuzz.** A nightly (`schedule` + `workflow_dispatch`) target `classify_switch_monotone` runs interim vs new over the dialect fuzz dictionaries from Task 26's merge until the gate.
  - *Why:* production consoles confirm by class and SAFE-07 reasons, not by `Deny` (M3b T26); "run the wrong thing on production once and trust is gone" (spec :107). *Cost if wrong:* each legitimate fix of a false denial costs one admitted row.
- **R-M5-27. The subquery candidate stays one contiguous range** (review I8, option a). A CTE body is offered only when it references no sibling CTE; otherwise the caret falls through to the statement. `SubqueryOracle::innermost_runnable_subquery(&self, doc: &DocSnapshot, stmt: &Stmt, caret: TextSize) -> Option<TextRange>` (`sql-split/src/exec_range/candidates.rs:102-103`, checked at `359d686b`) is unchanged. The SPLIT-04 step 4 rule "else include the needed `WITH` items" becomes a `divergences.toml` row. *Why:* a composed text is not a substring of the document; it would change the Run payload, the preview contract and a seam, for a rare case. *Cost if wrong:* a user who wants to run one CTE body that uses another CTE runs the whole statement (PO question 15).
- **R-M5-28. libpg_query job priorities** (review I11). See GC. *Why:* `sql-oracle-pg/src/stack.rs:1-31` runs every job on one thread, one at a time, through a single FIFO `QUEUE` (`:36`; no priority at `359d686b`); reformatting a large file (two fingerprints per statement) and per-edit diagnostics must not queue ahead of the classification a Run waits for. *Cost if wrong:* format and diagnostics on PG may lag by one classification.
- **R-M5-29. Formatter coverage floor** (review I10, E4). On the PG regression corpus, **≥ 95 % of the statements our Strict parser accepts are formatted, not skipped** (a no-op result counts as formatted). Skips come only from the enumerated `SkipReason` list, with counts per reason in `m5.md`. *Why:* "0 verify failures" alone passes a formatter that skips everything. [Decision: 95 % is the planner's number; no source gives one.] *Cost if wrong:* a fix round on the builders, or the PO lowers the floor.
- **R-M5-30. Editor boundary refinement (SPLIT-03 steps 4–5) is in M5, editor mode only** (review I14). PG fragments go to libpg_query's split check at diagnostics priority; MySQL/MariaDB/SQLite fragments go to our Strict parser on the pool ("the whole fails and every piece parses" keeps the split; otherwise merge back). Results replace the provisional split only if the document version is unchanged. Execution mode never uses it (SPLIT-03 step 6), so Run, the preview and D-011 are unchanged. *Why:* SPLIT-03 step 4 is a v1 (P1) item and its "whole parses" case (`WITH …` / `INSERT INTO t` / `EXPLAIN` followed by a blank line and `SELECT`) breaks completion, lint and folds today. *Cost if wrong:* one task (Task 46).
- **R-M5-31. M5 produces the M6–M8 surfaces listed in "Interfaces produced for M6–M8"** (review I2). *Cost if wrong:* small entry points; each is a thin layer over work M5 does anyway.
- **R-M5-32. Crate direction: `sql-safety → sql-resolve`, never the reverse; the own-tree visitors live in `sql-syntax`** (review I6). Task 3's generator emits `sql_syntax::visit::{Visit, VisitExhaustive}`: `Visit` has default walk-through bodies (for resolve, lint, IDE); `VisitExhaustive` has **no** default bodies, so a new node kind breaks the build of every exhaustive visitor until it is handled (the CVE lesson); `sql-safety` implements `VisitExhaustive`. *Cost if wrong:* none; it removes a crate cycle cargo would refuse.
- **R-M5-33 (v3). Search order and built-ins come from M4, not from a second model.** M4's `CatalogView` is schema-qualified only (`view.rs:14`), and `SnapshotView` already layers the system snapshots and stored virtual FKs (`hacivat-meta/src/overlay.rs`) and holds the session search path privately (`sql_view.rs:247`, built by `hacivat_meta::search_path` from `hacivat_session::SchemaCtx`, with PG `pg_temp`/`pg_catalog` placement). Task 1a adds **one** trait method, `fn search_path(&self) -> Lookup<Arc<[IdentKey]>>` with the default `Unknown(NotLoaded)` (a named exception in M4's crate), and `SnapshotView` implements it from what it already has (named exception in `hacivat-meta/src/sql_view.rs`). `sql-resolve` reads it for unqualified names and overrides it only with in-file effects (`SET search_path`, `USE`, `ATTACH`, R-M5-5 Script mode). Task 5's `builtin` module holds only what M4 has no snapshot for: Task 34's curated function rows and SQLite's built-ins; it never re-layers `pg_catalog`. *Why:* two search-path models would disagree exactly where completion must not (`pg_temp`, `$user`). *Cost if wrong:* one trait method; M4's tests cover the order already.
- **R-M5-34 (v3). The subquery oracle never reaches the same-frame preview.** The fast path (`fast.rs`, R-DF-11) never parses (GC "Threading and stacks"). Under `InsidePolicy::SmallestSubqueryOrStatement` or `Ask` (the policies that consult the oracle, `exec_range/mod.rs:623`), for a caret inside a statement whose lexed tokens contain a parenthesised `SELECT`/`WITH`/`VALUES`/`TABLE` (a candidate the oracle could name), the fast copy does **not** answer: `preview_now` reports false for that ask and the band takes the worker path, whose preview resolves with the same oracle as Run (Task 28). Everywhere else the fast path answers as today. The carry already names no reach under that policy (`preview.rs:310`), so a carried band never claims a statement the oracle would narrow. *Why:* truth before stillness (R-DF-11's own rule); the only cost is the old 50 ms gap for carets inside subquery-bearing statements under those two policies. *Cost if wrong:* a short blink there; the PO sees it in the M5 demo.
- **R-M5-35 (v3). Document origin and the project lint file.** The editor's `DocContext` stays generic (`config.rs:104`, no origin). The app hands `SqlLanguageService` an app-side `DocOrigin { Console, LibraryFile { library: LibraryId, rel: RelPath } }` from `TabKind` (`shell/tab_content.rs:11`) and `ScriptTab` (`scripts/tabs.rs:61`) when it opens the document (Task 1b seam, Task 36 wiring). `.hacivat/sql.toml` is **read only**, as untrusted library content (ADR 0009, GC M4b "Untrusted input"): through `hacivat-scripts`' `fileio`/`pathsafe` with the tab's env (`ScriptContentOutsideFileio`, `check_deps.rs:176`), size-capped, unknown keys and values ignored with a diagnostic, never a path, never a safety, read-only or connection setting, and Hacivat never writes it (M4b's "Credentials never reach a library": the only file Hacivat writes under `.hacivat/` stays `workspace.toml`). *Cost if wrong:* a lint-only file is read with the same care as a script.
- **R-M5-36 (v3). The history redaction pass is lexer-based and lives in `hacivat-exec`.** The PO approved "one redaction pass in M5" (item 20). The redactor is `hacivat-exec/src/history/redact.rs:119`; `secret_spans` (`:1932`, `SecretSpanKind { Value, ConnectionValue, Armed }` `:1911`) shares its scan with M4b's secret marks (mapped in `hacivat-app/src/scripts/secret_marks.rs:184-192`). Task 48 extends the scan with `sql-lexer` tokens (dynamic-SQL string bodies re-scanned, Unicode spaces as separators, lone CR, `Bearer`+tab, assignment to secret-named columns and settings), not with the new parser: `hacivat-exec` must not depend on `sql-parser`/`sql-sema` (Karagöz links without them, D-10), and the gaps are token-level. *Cost if wrong:* a dynamic SQL shape the lexer cannot see stays a residual, listed in ADR 0009.
- **R-M5-37 (v3). HV-EXEC-13 (explain plan) is in M5, off the critical path.** It has moved M3 → M4 → M4b → M5 pre-flight and is a v1 item (spec §4 "Explain and history", `:192`). Task 47a (the plan model and the three normalizers, core, no parser) runs in W1; Task 47b (tree and tree-table views, gpui) in W3, where gpui slots are free. Neither feeds the gate's language criteria; if W6 slips, 47b may move to the M6 pre-flight by a controller ruling (open point 3). *Why:* it has nowhere else to go, and it is independent of the parser.
- **R-M5-38 (v3). The Problems tab lives in the results tile** (refines R-M5-23; see there).

## Carried items (every M5 routing found in the M3 ledger, plans, ADRs and gate records, with its owner)

| Item | Source | Owner |
|---|---|---|
| L2 syntactic highlighting (keywords as identifiers, function/type/alias/CTE roles, `ERROR` style) | M3a Deferred; `alg/25` UI-EDIT-11 L2 | **T24** |
| Parser folds; INSERT … VALUES rows; MySQL `BEGIN … END` under `DELIMITER` | M3a Deferred; ADR 0007 folds; ledger :828 (T32 M6) | **T24** (+ T9 for the lexer half) |
| `SmallestSubqueryOrStatement` (`SubqueryOracle`); the 9 CARET cases run "without a CST"; CHOOSE-01 divergence | ADR 0005 :355, :466-472; `divergences.toml` | **T28** |
| Oracle in the preview (R-M3-59) | `m3b.md` :480 | **R-M5-4** (closed for Run); editor boundaries: **T46** (R-M5-30) |
| Selections inside `$$` bodies (child documents) | M3b Deferred | **R-M5-8** (v1.x per spec) |
| Replace (UI-EDIT-22's replace half); soft wrap (D-071, default off) | M3a Deferred | **T12a**; **T12b** |
| Completion, diagnostics, hover | M3a Deferred; spec §6 M5 | **T7, T8, T33a–T39** |
| Inactive-window IME blur (M0 gap 2, UI-EDIT-12) | `m0-ime-checklist.md` :64, `m1.md` O-IME1, `m3a-ime-checklist.md` :107 | **T11** |
| Result-tab titles from the source table | M3a Deferred | **T41** |
| Own MySQL/SQLite parsers replacing the interim classifier; MariaDB/MySQL false denials | spec :231; M3b risks | **T15–T17, T23, T26** |
| Classifier 1 ms / 10 KB | `m3b.md` :477, ledger :811 | **T26, T43** (R-M5-21) |
| `sqlparser` binary size (+6.5 MiB): slim it or replace it in M5? | `m3b.md` :209 | **PO question 9**; T43 records the size |
| `DELIMITER`/`source`/`.cmd` argument lexing; BOM after a client command | `m3b.md` :479, ledger :568 | **v3: the EOL half is done** (`sql-split/src/splitter.rs:896-917`, `client.rs:20` `line_end`, `:210` `delimiter_arg`, test `:326`); **T9** keeps the BOM case and the re-runs |
| CALL/EXEC fragments in the params proptest; fuzz the generic dialect | ledger :881 | **done** in M3 (`cfbec23`, branch `m3b-params-proptest` `240f8c7`); T9 only re-runs it |
| Catalog-based column collation for the grid's local sort (T36 R1: code-point fallback + "collation unknown") | ledger :868, :870 | **T41** (needs M4-3 collation) |
| Typing on very long lines (worst keystroke 16.5 ms at 120 Hz) | ADR 0001 addendum :83 | **T43** re-measures (P9, and P11 with wrap on); T12b owns the long-line path if it fails |
| `T16-5` Find binds ⌘F in Editor/Grid | `m1.md` :150 | done in M3c T33; **T45** verifies only |
| `T5-m` keymap Shift+AltGr layer not pinned exhaustively | `m1.md` :158 | **v3:** the macOS half is done by R-DF-10/10a (`keymap_mac_layouts.rs:322`, fold overlays in `layouts/{tr-q,tr-f,de,fr}.toml`); **T1b** keeps the Windows/Linux AltGr-level reachability (`reach.rs:11` checks the Shift level only and returns empty on macOS, `:20-22`; e.g. `ctrl-shift-[` fold on TR-Q, `default-windows.toml:654`) and adds the Option level for ⇧⌥F |
| Function allowlist UI for read-only sessions ("no UI until M4/M5", Q13) | M3b plan Q13 | **M4** Settings, unless the M4 plan leaves it; M5 takes it in T42 only if the pre-flight finds it unowned |
| `known_gaps.toml` (interim gaps) | M3b T10 | **T23** re-triages; **T26** closes each row |
| The "deyim"/"ifade" Turkish term | ledger :809 | PO (R-M5-22) |
| Built-in MySQL/MariaDB function **signatures** | M4 R-M4-33, reconciliation S-2 | **T34** (curated data), T35 (hover) |
| Statement heads, `QueryShape`, `ExprValidator`, touched-objects facade | `plan-m6.md` :67-68, `plan-m7.md` :96, `plan-m8.md` :160 | **T4b, T14b, T16, T17, T21, T22** (R-M5-31) |
| (v3) Every M4/M4b carry routed to M5 | `carries-w1.md`, `m4b.md` §9, `plan-m4b.md:273`, `po-bekleyen.md` item 20 | **"Pre-flight (v3)"** table (PF-1..PF-25) |

## Deferred work (explicit; beyond M5)

| Item | To | Why |
|---|---|---|
| Signature help (UI-EDIT-17, COMPL-06 UI), inlay hints (UI-EDIT-20) incl. JOIN cardinality, semantic tokens (L3), light typing (SEM-03) and type-matching completion, the server parse probe (D-054) | v1.x | spec §4 deferrals |
| Child documents (`$$` bodies, PARSE-05), PL/pgSQL grammar, selections inside bodies | v1.x | R-M5-8 |
| Node-level / token-level reparse | v1.x | P-06 |
| T-SQL, ClickHouse, Oracle parsers; SQL Server formatter; SQLite tree formatter | v1.x / later | spec §4; `alg/10` §0.5 P3/P4 |
| Postfix templates (`.join`, `.afrom`), intentions menu, "fix all", virtual-FK rule editor and "Store table relation" | v1.x | R-M5-9, R-M5-11, R-M5-12 |
| A subquery candidate composed from several ranges (SPLIT-04 "include the needed `WITH` items") | v1.x | R-M5-27 |
| Dialect auto-detection (LEX-06) | v1.x | spec §4 |
| More lint rules (the `alg/13` v1.x backlog: PG migration safety, `limit-without-order-by`, …) | v1.x | SQL-LINT-02 |
| Rename/refactors; "expand `*`" code action | v1.x | spec §4 ("rename/refactors v1.x or later"); COMPL-04 step 7 is a code action |

## New UI surfaces (need mocks; Task 2)

1. Completion popup: list + detail pane (DESIGN.md :610), the "Loading…" row (explicit invoke after 200 ms), "No suggestions" (1.5 s), the tolerant tier row style, a JOIN item, a quoted-identifier item, the footer with key hints and the count.
2. Hover card: table, column, function (≤ 5 signatures, "1 of 34"; a MySQL built-in with its curated signature), alias/CTE, unresolved (`Missing` vs `Unknown` wording), the **source-layer label** ("from file DDL above", "from session", "from live schema", "built-in catalog (PostgreSQL 17)"), a PG server syntax error (our headline + the server's English detail, untranslated), **Apply fix** for a Safe fix.
3. Diagnostics: squiggles (error wavy red, warning wavy amber, info dotted blue, hint faded), the gutter diagnostics column left of the line numbers, scrollbar markers, a stale execution error (dimmed, "edited since execution"), the folded-header error badge, the "missing semicolon?" hint at a refined boundary.
4. Problems panel (R-M5-23): list grouped by statement, severity filter, "N more" row, empty state.
5. Status bar: the resolve-mode segment ("Playground"/"Script", D-055) as a button, the reduced-features badge (R-M5-16), catalog freshness when completion is `Unknown` for an unloaded schema.
6. Replace bar (extends the M3c find bar) and the soft-wrap toggle (View menu + status bar).
7. Settings: Completion (auto-popup after `FROM`/`JOIN`, aliases, qualification Always/On collisions/Never per level, keyword case, JOIN operand order, name heuristics, usage ranking + Clear), Formatter (preset, the ~30 options, live preview), Lint (rule list with severities, project file note).
8. Format feedback: "N statements formatted · 1 skipped (syntax error)" toast; nothing changes when a statement fails verification.
9. (v3, Task 47b) Explain plan: the plan tree and the tree-table view for PG, MySQL 8 and SQLite, opened from a Results tab; a plan that cannot be normalised shows the raw text.

**v3 rules for every surface above** (GC "Frames, layers and focus"): the popup and the hover card pick their side once at open (Still Focus); pointer-opened menus highlight nothing; toolbars use `ButtonKind::Tool`; each surface's NOTES state where focus goes when it closes and its Tab cycle (PF-15); the problems tab sits in the results tab strip next to Output (R-M5-38).

Every surface in dark and light, EN and TR, at 1440 × 900 and the 960 px narrow pane, with the TR strings for PO review. NOTES list every chord with its macOS glyphs (⇧⌥F, ⌘I, F8, …) as the keymap defines them.

## Waves

| Wave | Tasks (agent model; **gpui** marked) | Unblocked by |
|---|---|---|
| W0-pre (v3) | **T0a** M4b UI residuals + test helpers (opus, **gpui**) · **T0b** scripts/splitter residuals (opus) | the pre-flight table read; M5 base sha recorded |
| W0 | **T1d** M5 spikes (opus, Docker for (iii)) · **T2** mocks (opus, no build) · **T1a** manifests and SQL seams (opus; its manifest commit waits for T1d (i), (ii)) → on T1a's first commit, in parallel: **T1b** UI and app seams (opus, **gpui**) · **T1c** core seams (opus) | W0-pre merged; M4/M4b shipped at `359d686b` (interface rows checked in v3) |
| W1 | **T3** `sql-syntax` + codegen + visitors (opus) · **T4a** parser engine, limits, modes, parse pool (opus) → **T4b** Pratt + ANSI core grammar + fragment entry (opus; after T3 and T4a) · **T5** `sql-catalog` overlays + seed fixture (opus) · **T6** `sql-ident` extensions (opus) · **T9** lexer carries (opus) · **T10** corpus conversion (opus) · **T47a** explain-plan model (opus) · **T48** history redaction pass (opus) · **T7** completion popup (opus, **gpui**) · **T11** inactive-window IME blur (opus, **gpui**) | T1a, T1b, T1c merged; T1d report (T47a and T48 need only T0a/T0b merged) |
| W2 | **T13** PG queries/expressions · **T14a** PG DML · **T14b** PG DDL/utility + supported kinds + heads · **T15** MySQL/MariaDB queries/DML · **T16** MySQL/MariaDB DDL/utility/compound + heads · **T17** SQLite + heads · **T29** formatter core + oracle priorities (all opus) · **T18** incremental reparse + green cache + worker on the pool (opus, **gpui**) · **T8** diagnostics field, gutter, hover card (opus, **gpui**) · **T12a** replace (opus, **gpui**) | T3, T4b (grammars, T18, T29); T2 approved (T8, T12a) |
| W3 | **T19** PG differential (opus) · **T20** MySQL/MariaDB/SQLite differential vs servers (opus, Docker) · **T21** scopes, resolver, `QueryShape` (opus) · **T22** effects, resolve modes, touched objects + facade (opus) · **T23** interim golden, code move, own strict backend (opus) · **T46** editor boundary refinement (opus) · **T24** L2 highlight + parser folds (opus, **gpui**) · **T12b** soft wrap (opus, **gpui**; after T8) · **T47b** explain-plan views (opus, **gpui**; after T47a and T2) · **T49** SQLite attached databases in the catalog (opus, **gpui**) | T13, T14a, T14b (T19); T15–T17 (T20); T5, T6, T13–T17 (T21); T3, T5, T13–T17 (T22); T3, T13–T17 (T23); T13–T17 (T46); T18 (T24); T8 (T12b); T47a, T2 (T47b); none beyond W0 (T49) |
| W4 | **T25** salsa `sql-sema` (opus) · **T26** classifier switch + SAFE-06 Docker (opus; 2 reviews) → **T27** SAFE-07 semantic parts (opus; after T26) · **T28** subquery policies (opus, **gpui**) · **T30** formatter builders, presets (opus) · **T31** lint engine + rules 1–10 (opus) | T18, T21, T22 (T25); T19 (100 % kind agreement), T20, T23 (T26); T21, T26 (T27); T21, T18 (T28); T13–T16, T29 (T30); T21, T22 (T31) |
| W5 | **T32** lint rules 11–20 + docs (opus) · **T33a** completion context + providers (opus) · **T33b** aliases, qualification, verified insertion (opus) · **T34** JOIN/ON, ranking, function catalog + signatures (opus) · **T35** hover + diagnostics aggregation (opus) · **T37** Docker conformance (opus) · **T36** analysis host + `LanguageService` (opus, **gpui**) | T27, T31 (T32); T25 (T33a, T33b, T34, T35, T36); T21 (T37) |
| W6 | **T38** completion wiring (opus, **gpui**) · **T39** diagnostics, hover, problems, execution errors, refinement wiring (opus, **gpui**) · **T40** format and lint wiring + fixes (opus, **gpui**) · **T41** status bar, tab titles, grid collation (sonnet, **gpui**) · **T42** Settings rows (sonnet, **gpui**) | T33a, T33b, T34, T36, T7 (T38); T35, T36, T37, T8, T46 (T39); T30, T32, T36 (T40); T22, T36 (T41); T36 (T42) |
| W7 | **T43** perf + B3 in the real app (opus, **gpui**) · **T44** shots, cross-surface, DESIGN.md (opus, **gpui**) | W6 merged |
| W8 | **T45** M5 gate (opus, with the controller) | everything; fuzz day 7 reached (E12) |

**Counts (v3):** 59 tasks (v2's 53 plus T0a, T0b, T47a, T47b, T48, T49) in 10 waves (W0-pre, W0–W8): 39 non-gpui tasks (T0b, T47a and T48 added) and 20 gpui tasks (T0a, T47b and T49 added: T0a, T1b, T7, T8, T11, T12a, T12b, T18, T24, T28, T36, T38–T44, T47b, T49).

**Task numbers are stable IDs, not the run order** (T8 and T29 run in W2, T9–T11 in W1, T46 in W3); the Waves table is the order. v1's T4, T12, T14 and T33 are split into a/b; T1d and T46 are new.

**Same-wave stubs** (review M9). A task that consumes another task of the same wave builds against Task 1a/1b's stubs and its fakes; the real behaviour is proven by a later task: T36 consumes T33a–T35 through stubs (proven in W6: T38, T39); T35 aggregates lint while T32 is pending (proven in T39); T33b builds `CompletionContext` values directly until T33a merges (the controller merges T33a first, then T33b; corpus rows that need both flip in T33b).

**gpui schedule (v3).** With the external disk attached, gpui tasks build in `ext-1..3` plus the internal `slot-ui-2` (never `slot-ui-1`, the PO demo slot); without it, R-C0-16 allows only one gpui build at a time below 30 GiB internal free, and the waves below stretch accordingly. W0-pre: T0a. W1 adds no gpui task over v2's T7 · T11. W3 adds T47b · T49 beside T24 · T12b (4 gpui: Docker down for that half-wave, or T47b waits for T24). **v2's text, kept:** The GC admission rule gives 3 gpui slots with Docker up, 4 with Docker down. W0: T1b. W1: T7 · T11. W2: T18 · T8 · T12a (Docker down, 3 of 4 slots). W3: T24 · T12b (Docker up for T20: 2 of 3). W4: T28 alone. W5: T36 alone (the critical path). **W6 is the crunch:** five gpui tasks. 3-slot order T38 · T39 · T40 → T41 · T42; 2-slot order T38 · T39 → T40 → T41 · T42 (+½ wave). W7: T43 · T44. **Non-gpui batches** (≤ 6 cold builds): W1 T3 · T4a · T5 · T6 · T9 · T10, then T4b; W2 T13 · T14a · T14b · T15 · T16 · T17, then T29.

- **Critical paths:**
  - parser: T1d (i, ii) → T1a → T4a → T4b → T13 → T21 → T25 → T36 → T38 → T43 → T45 (11 steps; T3 runs beside T4a and must merge before T4b);
  - classifier: T4b → T15–T17 → T20/T23 (and T19 for the kind gate) → T26 → T27 → T45;
  - formatter: T4b → T29 → T30 → T40.
- **Docker:** up for T1d (iii) (W0), T20 (W3), T26 (W4), T37 (W5), T39's PG `P` check (W6) and the gate.
- **Same-wave shared files** (checked; none unnamed).
  - W1: T3 owns `xtask/src/gen_syntax.rs` and the generated files; T4a and T4b are sequenced, T4b after T3. (v3) T47a owns `hacivat-exec/src/explain/**` (new) and T48 owns named items in `hacivat-exec/src/history/redact.rs` (+ `redact/` tests): disjoint from each other and from the SQL stack.
  - W0-pre: T0a (app/ui files named in its task) vs T0b (`hacivat-scripts`, `sql-split/src/stream.rs` named items) are disjoint.
  - W2: the six grammar tasks touch disjoint `grammar/<dialect>_<part>.ungram`, `sql-parser/src/grammar/<dialect>/<part>.rs` and `head.rs` files. Each one replaces only its own rows of its dialect's dispatch table (`grammar/<dialect>/mod.rs`, created by T1a with one row per statement head pointing at `unknown_stmt`; named lines). Shared rules in `core.ungram` are not edited (GC "Grammar sources"). The generated `sql-syntax/src/generated/**` is regenerated at each merge. T18 owns `worker.rs`'s parse lines; T29 owns `sql-oracle-pg/src/stack.rs`'s queue (named).
  - W3: T21 (`sql-resolve/src/{scope,resolve,lookup,shape}.rs`) vs T22 (`{effects,context,touched,facade}.rs`) are disjoint; T23 (`sql-safety`) vs T46 (`sql-split/src/refine.rs`, `sql-oracle-pg/src/split_check.rs`, `sql-parser/src/split_check.rs`) are disjoint; T24 (`highlight`, `folds`) vs T12b (`wrap`, display files) are disjoint; (v3) T47b (`hacivat-app/src/results/explain_view.rs`, its tab variant, named) vs T49 (`hacivat-introspect` SQLite attach lines, `hacivat-app/src/explorer/adapter.rs` named lines) are disjoint from each other and from T24/T12b.
  - W4: T26 (`backend/plan.rs`, `classify.rs` named lines, `tests/{bypass_*,switch_props}`) runs before T27 (`destructive.rs`); T28 owns its named lines in `worker.rs` and `preview.rs`.
  - W5: T33a (`sql-ide/src/completion/{mod,context,keywords,providers}.rs`) vs T33b (`completion/{alias,insert}.rs`) vs T34 (`completion/{joins,rank,functions}.rs`, `sql-catalog/data/functions/**`) vs T35 (`sql-ide/src/{hover,diagnostics}.rs`) are disjoint; corpus rows are flipped by exact id per task and merged in the order T33a → T33b → T34.
  - W6: T38 (`hacivat-ui-editor` completion hooks in `view.rs`, named lines; `hacivat-sql-editor/src/completion.rs`) vs T39 (`diagnostics.rs`, `exec_diagnostics.rs`, `worker.rs` refinement lines (named), `hacivat-app/src/results/problems.rs` and the `ActiveResult::Problems` lines of `results/tabs.rs`) vs T40 (`format.rs`, `lint_config.rs`, `format_toast.rs`) vs T41 (`status_lang.rs`, `console/status.rs` segment, the title lines of `results/tabs.rs` `:385-403` and `hacivat-exec/src/titles.rs`, `results/sort.rs` named) vs T42 (`settings_ui/**` named rows). (v3) T39 and T41 both touch `results/tabs.rs`, at named, disjoint lines; the controller merges T39 first.

**File ownership.** "Owns" means creates or modifies. Anything not listed belongs to Tasks 1a/1b/1c (every new crate and module line, every stub, every manifest). A task that edits another task's file lists it as a named exception with the lines.
- **T1a:** new crates `crates/sql/{sql-syntax,sql-parser,sql-resolve,sql-sema,sql-ide,sql-lint,sql-fmt}/**` (stubs, types, the complete `grammar/core.ungram`, a hand-written `SyntaxKind` and `StmtKind` for the complete core and every dialect statement head of Tasks 13–17, the per-dialect dispatch tables with `unknown_stmt` rows, `sql-parser/src/{pool,fragment,head,split_check}.rs` stubs); module lines and stubs in M4's crates (named exceptions): `sql-catalog/src/{overlay,delta,builtin,fixture}.rs`, and `sql-ident/src/lib.rs` only if Task 6 needs a new module; `sql-dialect/src/prec/mod.rs` (stub; Task 4b owns the directory) and `src/purpose.rs`; `sql-safety/src/{backend/own,second_opinion,views}.rs` (stubs), `sql-safety/src/lib.rs` module lines; `sql-split/src/refine.rs` (v3: `recover` is one file, `recover.rs`, so refinement is a sibling module; module line next to `lib.rs:28`) (stub, module line); `sql-resolve/src/subquery.rs` (R-M5-43, stub); `sql-catalog/src/view.rs` (v3, R-M5-33: the one `search_path` method with its default, named) and `hacivat-meta/src/sql_view.rs` (its `SnapshotView` impl, named); `sql-oracle-pg/src/split_check.rs` (stub) and the `OraclePriority` type in `stack.rs` (named); manifests, `Cargo.lock`, `deny.toml`, `xtask/src/{check_deps,gen_syntax,bench_ide,main}.rs` (v3: `bench_ide` may instead extend the existing `bench_sql.rs`/`bench_report.rs`; T1a decides and names it), `fuzz/Cargo.toml` + `fuzz/fuzz_targets/**` (new bins `parse_pg`, `parse_mysql`, `parse_sqlite`, `format_roundtrip` beside the five M3 bins, `fuzz/Cargo.toml:40-69`); ADR 0010 `## m5-t01a`, ADR 0005 `## m5-t01a` (the salsa exemptions taken, by name).
- **T1b (v3):** `crates/ui/hacivat-ui-editor/src/{completion,hover,diagnostics,replace,wrap}.rs` (stubs), `service.rs` (trait additions with fail-closed defaults), `commands/mod.rs` rows; `crates/ui/hacivat-text/src/display/wrap.rs` (stub); keymap rows in `crates/ui/hacivat-ui/keymaps/` (all M5 chords, all three platform files, both presets), the `[[accepted_option_chord]]` row in `keymaps/presets/hacivat.toml`, `keymaps/presets/datagrip.toml` (accepted AltGr row for `ctrl-alt-l`), `keymaps/layouts/*.toml` (the `alt-cmd-l` overlays only where the Option-level data requires one); `crates/ui/hacivat-ui/src/keymaps.rs` (named: the accepted-Option-chord loader next to `:120`); `crates/ui/hacivat-ui-core/src/keymap/{altgr,reach}.rs` (named items: the Option-chord allowlist check, `yield_on`, the Windows/Linux AltGr-level reachability) and `resolve.rs`/`parse.rs` (named: the PF-21 shadowed-chord diagnostic); `crates/ui/hacivat-ui/tests/keymap_mac_layouts.rs` (the `option`/`shift_option` levels added to `MAC_LAYOUTS`, block) and `keymap_collisions.rs` (block); the key contexts `Problems`, `CompletionOpen`, `CompletionSelected`, `FindBar`; FTL stub blocks; `crates/app/hacivat-sql-editor/src/{host,catalog_bridge,exec_diagnostics,diagnostics,lint_config,completion,format,usage,status_lang,origin}.rs` (stubs, module lines; `origin` holds `DocOrigin`, R-M5-35); `crates/app/hacivat-app/src/results/problems.rs` and the `ActiveResult::Problems` variant (stub, never shown), `crates/app/hacivat-app/src/console/format_toast.rs` (stub, renders nothing). Dropped from v2: `option_probe.rs`, `keymaps/option/*.toml`, `keymaps/accepted-option-chords.toml`, `console/problems.rs`, `results/titles.rs`.
- **T1c (v3):** `crates/core/hacivat-settings/src/schema.rs` (typed `CompletionSettings`, `FormatSettings`, `LintSettings` and `EditorSettings` fields `soft_wrap`, `resolve_mode`, with `Default`s) and `store.rs` (named: the `read_key_or` lines and `save_changes` arms for the new keys); `crates/core/hacivat-settings/src/completion_data.rs` (new: the `[completion]` section type, saved only through `profile_data::ProfileDataDoc::save_section("completion", …)`; no registration exists to edit); `crates/core/hacivat-exec/src/history/usage.rs` (new, stub) and `schema.rs` (named: `SCHEMA_VERSION` 1 → 2 with the first migration step, the `completion_usage` table). The session context is `hacivat_session::SessionHandle::{classifier_context, run_context}` already (M3-1); no re-export.
- **T1d:** no product files. `spike-m5-report.md` in the SDD folder; throwaway branches `m5-spike-{salsa,sqlite-oracle,mysql-oracle,stacks}` in worktrees, removed after the report.
- **T2:** `design/m5-language/{index.html,NOTES.md}`.
- **T3:** `crates/sql/sql-syntax/**` (bodies, incl. `generated/visit.rs`), `xtask/src/gen_syntax.rs`; `ci.yml` block `# ## m5-t03-gen-syntax`.
- **T4a:** `crates/sql/sql-parser/src/{event,parser,marker,token_set,limits,build,strict,probe,pool}.rs`; tests `{engine,limits,strict,probe,lossless_props,pool}.rs`, `tests/support/toy_grammar.rs`.
- **T4b:** `crates/sql/sql-parser/src/{expr,fragment}.rs`, `src/grammar/core/**`; `crates/sql/sql-dialect/src/prec/{mod,pg,mysql,sqlite}.rs` (+ `data/prec/*.toml`); tests `{recovery,expr_prec,core_grammar,fragment,stack_depth}.rs`.
- **T5:** `crates/sql/sql-catalog/src/{overlay,delta,builtin,fixture}.rs` (bodies; M4's crate, named files); `crates/sql/sql-testkit/corpus/catalog/seed.json`.
- **T6:** named exceptions in M4's `crates/sql/sql-ident/src/{key,quote}.rs` (keyword-position tables for `needs_quoting`, completion-side tests); no new table generator.
- **T7:** `crates/ui/hacivat-ui-editor/src/completion.rs`, `completion/{matcher,popup,state}.rs`; tests `completion_popup.rs`.
- **T8:** `crates/ui/hacivat-ui-editor/src/{diagnostics,hover}.rs`, named lines in `gutter.rs` (the diagnostics column), `scrollbar.rs` (markers), `fold_gutter.rs` (error badge); tests `diagnostics_view.rs`, `hover_card.rs`.
- **T9 (v3):** named items in `crates/sql/sql-lexer/src/{incremental,relex}.rs` (BOM after a client command only) and `crates/sql/sql-split/src/client.rs` (named); tests `sql-lexer/tests/client_args.rs`, `sql-split/tests/client.rs` (block). The EOL half already shipped (`splitter.rs:896-917`, `client.rs:20`, `:210`).
- **T10:** `crates/sql/sql-testkit/corpus/datagrip/{compl,join,alias,qual,insp,fmt}.toml`, `corpus/datagrip/divergences.toml` (append), `corpus/fixtures/FX-FMT-01.sql` (if missing), `sql-testkit/src/golden/ide.rs` (runner: completion/insertion/diagnostic/format case kinds; text-dump goldens), `crates/sql/sql-ide/tests/corpus.rs`, `crates/sql/sql-lint/tests/corpus.rs`, `crates/sql/sql-fmt/tests/corpus.rs`.
- **T11:** the fork patch (on `berkaygkc/zed` `hacivat/912159c`), `crates/ui/hacivat-ui-core/patches/README.md`, the GPUI rev bump in `Cargo.toml`/`Cargo.lock` (**named exception** to "no later task edits a manifest", the M3a F4 precedent), `crates/ui/hacivat-ui-editor/src/ime.rs` (named).
- **T12a:** `crates/ui/hacivat-ui-editor/src/replace.rs`, `crates/app/hacivat-app/src/console/find_bar.rs` (replace row, named).
- **T12b:** `crates/ui/hacivat-ui-editor/src/wrap.rs`, `crates/ui/hacivat-text/src/display/wrap.rs`; named lines in `crates/ui/hacivat-text/src/display/{height,compose,scroll}.rs`, the selection module that holds vertical moves (`move_up`/`move_down`), and `crates/ui/hacivat-ui-editor/src/{element,layout_cache,mouse,gutter,scrollbar,fold_gutter}.rs`.
- **T13:** `grammar/pg_query.ungram`, `sql-parser/src/grammar/pg/{select,expr,types}.rs`, the PG dispatch rows for `SELECT`/`WITH`/`VALUES`/`TABLE`/`(`.
- **T14a:** `grammar/pg_dml.ungram`, `sql-parser/src/grammar/pg/dml.rs`, the PG dispatch rows for `INSERT`/`UPDATE`/`DELETE`/`MERGE`.
- **T14b:** `grammar/pg_stmt.ungram`, `sql-parser/src/grammar/pg/{ddl,utility,head}.rs`, the other PG dispatch rows, `sql-testkit/corpus/differential/pg_supported_kinds.toml`.
- **T15:** `grammar/mysql_query.ungram`, `sql-parser/src/grammar/mysql/{select,expr,dml}.rs`, its dispatch rows.
- **T16:** `grammar/mysql_stmt.ungram`, `sql-parser/src/grammar/mysql/{ddl,utility,compound,head}.rs`, its dispatch rows.
- **T17:** `grammar/sqlite.ungram`, `sql-parser/src/grammar/sqlite/**` (incl. `head.rs`).
- **T18:** `sql-parser/src/{incremental,green_cache}.rs`; `crates/app/hacivat-sql-editor/src/worker.rs` (named lines: hold `DocSyntax`, submit parses to the pool); tests `sql-parser/tests/incremental.rs`, `hacivat-sql-editor/tests/worker.rs` (block).
- **T19:** `crates/sql/sql-testkit/src/differential/accept.rs`, `tests/pg_accept_differential.rs`, `corpus/differential/<tag>-accept-*.tsv`, `xtask/src/fetch_pg_regress.rs` (second tag, named); `ci.yml` blocks (`sql-differential`, `m5-fuzz` parser targets).
- **T20:** `crates/core/hacivat-exec/tests/docker_m5_parse_oracle.rs` and its block in `tests/common/mod.rs`; `sql-testkit/corpus/parse/{mysql,mariadb,sqlite}/*.sql`.
- **T21:** `crates/sql/sql-resolve/src/{scope,resolve,lookup,shape}.rs`.
- **T22:** `crates/sql/sql-resolve/src/{effects,context,touched,facade}.rs`.
- **T23:** (v3: interim lines re-based, see Task 23) `sql-safety/src/{backend/own,second_opinion,views}.rs`, `src/backend/interim.rs` (moved-out blocks removed and calls re-pointed, named), `data/{mysql,mariadb,sqlite,pg}/own_kinds.toml`, `data/mysql/known_gaps.toml` (re-triage); tests `{own_backend,own_coverage,second_opinion}.rs`, `tests/data/interim_verdicts.tsv`.
- **T24:** `crates/app/hacivat-sql-editor/src/{highlight,folds}.rs` (named items), `crates/sql/sql-ide/src/{syntax_roles,folding}.rs`.
- **T25:** `crates/sql/sql-sema/**`.
- **T26:** `sql-safety/src/backend/plan.rs`, named lines in `classify.rs`, `report.rs` (`own_parser_gap`, `ParserDisagreement` source), `backend/interim.rs` (the `cfg` gate, named), `tests/{bypass_run_a,switch_props}.rs`, `tests/data/{interim_verdicts.tsv (T20 rows appended),relaxed.toml}`, `crates/core/hacivat-exec/tests/docker_m5_bypass.rs`, `fuzz/fuzz_targets/classify_switch_monotone.rs` + its `fuzz/Cargo.toml` bin (named exception), `ci.yml` block `m5-fuzz` (switch target); ADR 0005 `## m5-t26`.
- **T27:** `sql-safety/src/destructive.rs` (catalog refinement), `tests/destructive_semantic.rs`.
- **T28:** `crates/sql/sql-split/src/exec_range/candidates.rs`, `crates/sql/sql-resolve/src/subquery.rs` (R-M5-43: the `TreeSubqueryOracle`; `sql-split` cannot reach the parser or the resolver), `crates/app/hacivat-sql-editor/src/{preview,worker,fast}.rs` (named lines; `fast.rs` only for R-M5-34's "do not answer" check), `sql-testkit/corpus/datagrip/{caret,choose}.toml` (`requires = ["cst"]` rows, named), `divergences.toml` (CHOOSE-01 and the SPLIT-04 CTE row, named).
- **T29:** `crates/sql/sql-fmt/src/{doc,print,verify,token_case,edits}.rs`; `crates/sql/sql-oracle-pg/src/stack.rs` (the priority queue, named exception) and `sql-oracle-pg/tests/priority.rs`.
- **T30:** `crates/sql/sql-fmt/src/{build/{mod,pg,mysql},align,comments,options,presets}.rs`.
- **T31:** `crates/sql/sql-lint/src/{engine,config,suppress,fix}.rs`, `rules/correctness.rs` (rules 1–10).
- **T32:** `crates/sql/sql-lint/src/rules/{correctness_more,destructive,suspicious,style}.rs` (rules 11–20), `locales/{en,tr}/docs/lints/*.md`, FTL block `## m5-t32-lint`.
- **T33a:** `crates/sql/sql-ide/src/completion/{mod,context,keywords,providers}.rs`.
- **T33b:** `crates/sql/sql-ide/src/completion/{alias,insert}.rs`.
- **T34:** `crates/sql/sql-ide/src/completion/{joins,rank,functions}.rs`, `crates/sql/sql-catalog/data/functions/{pg,mysql,mariadb,sqlite}.toml` (new files in M4's crate, named).
- **T35:** `crates/sql/sql-ide/src/{hover,diagnostics}.rs`.
- **T36:** `crates/app/hacivat-sql-editor/src/{host,catalog_bridge,service}.rs` (`service.rs` named items), `usage.rs`.
- **T37:** `crates/core/hacivat-exec/tests/docker_m5_conformance.rs`.
- **T38:** `crates/app/hacivat-sql-editor/src/completion.rs`, named lines in `crates/ui/hacivat-ui-editor/src/view.rs` (post-insert hook) and `crates/app/hacivat-app/src/console/view.rs`.
- **T39:** `crates/app/hacivat-sql-editor/src/{exec_diagnostics,diagnostics}.rs`, `worker.rs` (named lines: apply refinement results), `crates/app/hacivat-app/src/results/problems.rs` and named lines of `results/{tabs,toolbar}.rs` (the Problems tab, R-M5-38), `exec_ui` named lines (unit anchors for errors).
- **T40:** `crates/app/hacivat-sql-editor/src/{format,lint_config}.rs`, `crates/app/hacivat-app/src/console/format_toast.rs`.
- **T41:** `crates/app/hacivat-sql-editor/src/status_lang.rs`, `crates/app/hacivat-app/src/console/status.rs` (the resolve-mode segment, named; v2 said `connections/status.rs`), the title lines of `results/tabs.rs` (`:385-403`) and `crates/core/hacivat-exec/src/titles.rs` (named), `results/sort.rs` (collation lookup, named, around `:655-664`).
- **T42:** `crates/app/hacivat-app/src/settings_ui/**` (named rows).
- **T43:** `crates/app/hacivat-app/src/bench/**` (named modes added to `b3.rs` `Mode` `:151` and `bench/mod.rs`), `xtask/src/bench_ide.rs` (or the T1a-named extension of `bench_sql.rs`), `docs/benchmarks/m5-bench-notes.md`.
- **T44:** `crates/app/hacivat-app/tests/shots/m5.rs`, `tests/cross_surface_m5.rs`, `DESIGN.md` (new section).
- **T45:** `docs/benchmarks/{m5.md,po-demo-m5.md}`; `design/baselines/m5/**` after PO sign-off; the deletion of `classify_interim_here` and the interim plan arm.
- **T0a, T0b, T47a, T47b, T48, T49 (v3):** see their task sections under "Tasks added in v3".
- **T46:** `crates/sql/sql-split/src/refine.rs` (v3; `recover.rs` is a single file: named items only), `crates/sql/sql-oracle-pg/src/split_check.rs`, `crates/sql/sql-parser/src/split_check.rs`; tests `sql-split/tests/refine.rs`, `sql-testkit/tests/split03_goldens.rs`.

---

**How to read the test blocks** (as in M3). Each task's Step 1 lists its tests by name, with the assertion written out where the spec or a ruling fixes a value. A test shown with an empty body (`{}`) or a comment carries its assertion in its name and in the case it cites. The implementer writes the body with real asserts (F9), and the reviewer rejects a tautological or comment-only body. Steps 2–5 are the same for every task unless the task says otherwise: **Step 2** run the named tests, expect FAIL (record the output); **Step 3** implement; **Step 4** run the crate's tests (also under `LANG=LC_ALL=tr_TR.UTF-8`), `clippy -D warnings`, `l10n-check` when FTL changed, `gen-syntax --check` when grammar changed; expect PASS; **Step 5** commit with the message given.

## Tasks added in v3 (pre-flight routings)

### Task 0a: M4b UI residuals and the cross-platform test helpers (W0-pre, gpui)

**Files:** `crates/app/hacivat-app/tests/support/mod.rs` (block `## m5-t00a-helpers`); the console/results split floor lines (named; the split model the F7 grip uses), `results/output_view.rs` (tooltip), the list/tree viewport-note lines (named), the `HistoryLabels` lines (demofix-4 m1) and the recall-hint FTL (m2), `hacivat-sql-editor/src/preview.rs` (PF-6, named), the DDL view's a11y order (named), the `OpenQuestion` global (named); ADR 0007 `## m5-t00a`. Tests: `hacivat-app/tests/m5_preflight_ui.rs`.

**Scope:** PF-1 to PF-6, PF-15 (the existing layers' open-layer fallback rule only), PF-16 (DDL view reading order; `OpenQuestion` per profile). Promote `press_command`/`press_quit` from `tests/scripts_tabs.rs:2817` into support next to `chord_of` (`:591`); add `support::secondary(key)`; switch `tests/history_ui.rs:421` and `tests/scripts_goto.rs:213` to it.
- [ ] **Step 1: Write the failing tests.**
```rust
#[gpui::test] fn split_floor_rises_while_a_run_as_script_strip_shows(cx: &mut TestAppContext) { /* 120 px tile: a focused notice button and Stop both visible (R-T22-3) */ }
#[gpui::test] fn ellipsized_output_sentence_has_a_full_text_tooltip(cx: &mut TestAppContext) {}
#[gpui::test] fn viewport_note_uses_the_lists_own_bounds(cx: &mut TestAppContext) {}
#[gpui::test] fn find_label_follows_the_focused_bar(cx: &mut TestAppContext) { /* demofix-4 m1 */ }
#[gpui::test] fn band_draws_nothing_where_run_refuses_on_unknown_context(cx: &mut TestAppContext) { /* PF-6, R-M3-8: SqlContext::Unknown, mode variants disagree */ }
#[gpui::test] fn press_command_uses_the_active_keymap_on_every_platform(cx: &mut TestAppContext) {}
#[gpui::test] fn ddl_view_reading_order_matches_the_visual_order(cx: &mut TestAppContext) {}
```
- [ ] **Step 5: Commit** `fix(app): M4b residuals before M5; shared chord helpers for cross-platform tests`.

**Review:** standard (opus); PF-6 is band truth, so the reviewer re-runs the M4b band tests.

### Task 0b: Scripts and splitter residuals (W0-pre)

**Files:** named items in `crates/core/hacivat-scripts` (the reconciler's candidate settle, `OPENED_TTL`, the per-tick scan, the live root compare) and `crates/sql/sql-split/src/stream.rs` (the MariaDB bound); ADR 0009 `## m5-t00b`. Tests: `hacivat-scripts/tests/m5_preflight.rs`, `sql-split/tests/stream_bounds.rs`.

**Scope:** PF-7, PF-8, PF-9, PF-10, PF-22. For T12 n4, measure the MariaDB 8-splitter worst case first (`HV-FACT` line), then refuse up front above a bound stated in ADR 0009; for n2, carry the pass-1 classification context (the search-path switch) across chunks.
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn gone_open_file_settles_during_a_non_git_burst() {}
#[test] fn opened_ttl_outlives_two_poll_intervals() {}
#[test] fn generator_hints_do_not_rescan_every_tick() {}
#[test] fn windows_live_root_compare_ignores_case() { /* cfg(windows) row + a simulated-path unit test */ }
#[test] fn mariadb_worst_case_is_refused_up_front_above_the_bound() {}
#[test] fn pass_one_context_crosses_chunk_boundaries() {}
```
- [ ] **Step 5: Commit** `fix(scripts): watcher residuals; fix(sql-split): MariaDB splitter bound and pass-one context`.

**Review:** security-sensitive (Run as script refusals); opus.

### Task 47a: Explain-plan model and normalizers (HV-EXEC-13 model; R-M5-37) (W1)

**Files:** `crates/core/hacivat-exec/src/explain/**` (new module: `model.rs`, `pg.rs`, `mysql.rs`, `sqlite.rs`), the module line in `hacivat-exec/src/lib.rs` (named), Docker test `crates/core/hacivat-exec/tests/docker_explain.rs`. Spec: `alg/20` HV-EXEC-13 (`:640-691`).

**Interfaces:** `PlanTree { nodes: Vec<PlanNode>, root: NodeId, raw: Arc<str>, dialect }`, `PlanNode { op, relation: Option<ObjectName>, est_rows, est_cost, actual: Option<Actual>, children, extra: Vec<(Key, Value)> }`; `normalize_pg_json`, `normalize_mysql(json | tree)`, `normalize_sqlite_eqp` → `Result<PlanTree, PlanError>`; a plan that cannot be normalised keeps `raw` (shown verbatim). EXPLAIN runs through the existing classifier and `Profile::ReadOnlyPlusExplain` (`sql-safety/src/policy.rs:48`); `EXPLAIN ANALYZE` of a write is never sent by this feature.
- [ ] **Step 1: Write the failing tests** (`alg/20` HV-EXEC-13 cases; fixtures written by us).
- [ ] **Step 5: Commit** `feat(exec): explain-plan model and PG/MySQL/SQLite normalizers`.

**Review:** security-sensitive (it sends `EXPLAIN`; `ANALYZE` of a write must never be sent). Docker legs on CI.

### Task 47b: Explain-plan views (HV-EXEC-13 views) (W3, gpui, after T47a and T2)

**Files:** `crates/app/hacivat-app/src/results/explain_view.rs` (new), named lines in `results/tabs.rs` (an `ActiveResult` variant) and `results/toolbar.rs`; the command row (palette only unless the PO asks for a chord); FTL block `## m5-t47b`. Tests: `hacivat-app/tests/explain_view.rs`, shots in Task 44.

**Interfaces:** the plan tree and the tree-table view of surface 9; keyboard per the tree widget (M4 `## m4-t08`); Still Focus for expanding nodes; `FollowFocus` on the table.
- [ ] **Step 5: Commit** `feat(app): explain-plan tree and tree-table views`.

**Review:** standard (opus).

### Task 48: History redaction pass (PF-11; R-M5-36) (W1)

**Files:** named items in `crates/core/hacivat-exec/src/history/redact.rs` (`redact` `:119`, `redact_at` `:144`, the scan under `secret_spans` `:1932`), tests in `history/redact` test modules and `hacivat-exec/tests/history_redact_m5.rs`; ADR 0009 `## m5-t48` (residuals); the M4b secret-mark shots re-rendered if spans change.

**Scope:** (1) dynamic SQL: the string body after `EXECUTE IMMEDIATE`, PG `EXECUTE` and MySQL `PREPARE … FROM '…'` is re-scanned by the same rules, nested once, with the quote style unescaped first; (2) Unicode spaces (NBSP, U+2000–U+200A, U+3000, …), a lone CR in a psql meta line and `Bearer` followed by a tab separate a secret word from its value; (3) assignment to a secret-named column or setting (`UPDATE t SET dbpassword = 's3cret'`, `SET sslpassword = …`; the name rule exists at `redact.rs:1155-1160`, the assignment form is the gap) is masked and arms the warning. Fixture secrets are built from split parts (R-C0-4).
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn execute_immediate_identified_by_is_redacted() {}
#[test] fn pg_execute_with_doubled_quotes_is_redacted() {}
#[test] fn nbsp_between_password_and_value_is_redacted() {}
#[test] fn lone_cr_in_a_psql_meta_line_is_redacted() {}
#[test] fn bearer_then_tab_is_redacted() {}
#[test] fn update_set_dbpassword_value_is_redacted_and_warns() {}
#[test] fn secret_spans_and_redaction_agree() { /* the scripts' marks and history use one scan */ }
#[test] fn vertical_tab_still_terminates() { /* R-T6-1 regression */ }
```
- [ ] **Step 5: Commit** `fix(history): redact dynamic SQL, Unicode-space separators and secret-column assignments`.

**Review:** security-sensitive, opus, with a hostile corpus the implementer did not write.

### Task 49: SQLite attached databases in the catalog (PF-13; M4 R-W4-2) (W3, gpui)

**Files:** named lines in `crates/core/hacivat-introspect/src/sqlite/mod.rs` (`ATTACH_ALIAS` `:92`) and `hub.rs` (the per-attached-schema readers `:336`, `:613`), `crates/app/hacivat-app/src/explorer/adapter.rs` (`:25`, `:31-34`, `:518-520`, `:1293`); tests `hacivat-introspect/tests/sqlite_attach.rs`, `hacivat-app/tests/explorer_sqlite_attach.rs`.

**Scope:** the session's attachments (from `hacivat-session`) are passed to the reader with `attach_read_only` and a path check (`docs/benchmarks/m4.md:394`), so attached schemas load instead of answering "Not loaded"; resolution's SQLite order `temp → main → attached` (Task 21) then sees them. Paths follow M2's untrusted-path rules (B26). Scripts nodes under attached databases stay out (R-M4b-32; open point 5).
- [ ] **Step 5: Commit** `feat(introspect): read SQLite attached databases read-only into the catalog`.

**Review:** security-sensitive (a path from the session opens a file).

## W0: spikes, seams and mocks

### Task 1d: M5 spikes for the critical-path unknowns (W0; report only, no product code)

> **v3 (359d686b):** the four throwaway worktrees build in pool slots (GC "Targets and disk"), not in their own `CARGO_TARGET_DIR`. (iii) runs on CI's Docker stack or, with the PO's approval, a locally started container through the repo's runner (GC "Docker"). (iv) is unchanged: the worker still runs on the GPUI background executor (`hacivat-sql-editor/src/service.rs:510`, `:518`). (ii): `rusqlite` already has `bundled, column_metadata` (`Cargo.toml:147`).

**Files:** see "File ownership" T1d. Report: `<main>/.superpowers/sdd/2026-11-17-m5-language-intelligence/spike-m5-report.md`.

**Why first:** four facts that the v1 plan left `[Unknown]` sit on critical paths: the salsa handle model carries R-M5-5 (path T25 → T36 → T38 → T43); the SQLite and MySQL oracles carry R-M5-20 and the classifier path T20 → T26; the executor stacks explain R-M5-25. About one day, four throwaway worktrees in parallel, each with its own `CARGO_TARGET_DIR` deleted afterwards.

- **(i) salsa 0.28** (the version Task 1a will pin). Build a toy database (one input, two tracked queries, one interned type) and record, with the code snippets that prove each point:
  - how a reader handle (snapshot/clone) is obtained and moved to **another thread**; whether it is `Send`, `Sync` or neither;
  - that a writer `set` with `Durability::HIGH` cancels a reader that is inside a long query **within one query boundary**, and how the reader observes it (`Cancelled` unwinding, `Cancelled::catch`, or a returned error);
  - LRU on a tracked function (the attribute and how eviction shows in the event log);
  - what a panic inside a query does to the database and to other readers (poisoned or recoverable);
  - backdating of a projection query after an input change that does not change its result.
  - **Verdict:** "R-M5-5 as written" or "fallback: readers run on the host thread in turn, with version checks" (R-M5-5's cost line), plus the exact API names Task 25 uses.
- **(ii) SQLite syntax vs name errors** (workspace `rusqlite` 0.42, `bundled`). Prepare 30 statements with syntax errors and 30 with unknown table/column names against the seed schema, and find a discriminator that **matches no message text**. Candidates, in order: an authorizer callback (`sqlite3_set_authorizer`) that is reached only after the parser succeeded; `rusqlite::Error::SqlInputError { offset, .. }` presence/offset behaviour; preparing against a schema that contains every referenced name. **Verdict:** the discriminator and its 60/60 table, or "none" (then R-M5-20's SQLite fallback applies and E7 says so). Also: whether any rusqlite feature must be added (Task 1a's manifest row).
- **(iii) MySQL/MariaDB parse oracle** (Docker: mysql80, mysql84, mariadb 10.6, 10.11, 11.4, through the wrapper). Compare protocol-level `COM_STMT_PREPARE` (`mysql_async` `prep`, then close) with `SET @s = …; PREPARE p FROM @s; DEALLOCATE PREPARE p` on 40 statements (DQL, DML, DDL, utility, compound). Record per server version: which kinds answer `ER_UNSUPPORTED_PS` (1295) instead of 1064; whether either method ever executes anything (side channel: no table, row, variable or session change); whether the session is left with a prepared statement. **Verdict:** the method Task 20 uses and the list of "not comparable" kinds.
- **(iv) Thread stacks.** The stack size of GPUI background-executor threads on macOS, Windows and Linux (from the platform executor code in `crates/gpui/**` only, then confirmed by a probe that measures the remaining stack), and the default std thread stack. **Output:** a table for ADR 0010 `## m5-t01a` (R-M5-25 explains why the executor is not used for parsing).

- [ ] **Steps:** (i) and (ii) first (Task 1a's manifest commit waits for them); (iii) when Docker is up; (iv) in parallel. Each finding cites the code line or the probe output; nothing is inferred without saying so.
- [ ] **Commit** (on the SDD folder only) `docs(m5): spike report: salsa handles, SQLite and MySQL parse oracles, executor stacks`.

**Review:** controller (the verdicts change R-M5-5, R-M5-20 and E7 if they fail; each change is logged as a ruling).

### Task 1a: Manifests, SQL seams, check-deps, xtask and fuzz skeletons (W0)

> **v3 (359d686b):**
> - **check-deps:** implement the `salsa` exemption for `sql-sema`/`sql-ide` by name in `SQL_FORBIDDEN` (`xtask/src/check_deps.rs:240-243`, `:816`; today no exemption exists despite the `:239` doc comment); new rules go into the `Rule` enum (`:46`) beside M4's and M4b's.
> - **sql-catalog:** add `CatalogView::search_path()` with the `Unknown(NotLoaded)` default and its `SnapshotView` implementation (R-M5-33). `sql-catalog` has `empty, lookup, types, view` only; the four M5 modules are new as v2 said.
> - **sql-split:** the refinement seam is `sql_split::refine` (a sibling of `recover.rs`), not `recover::refine`; `FragmentOracle`/`FragmentVerdict`/`refine` move there. Its input is the editor-mode items `recover::editor` (`recover.rs:133`) produces.
> - **sql-oracle-pg:** `OraclePriority` is added beside the FIFO `QUEUE` (`stack.rs:36`), which Task 29 turns into the priority queue; existing callers are `Classify`.
> - **Manifests:** new crates `rowan`, `salsa`, `rpds`, `ungrammar` (all absent at `359d686b`); existing edges `unicode-width` 0.2, `lru` 0.18, `twox-hash` 2.1.5 (`xxhash3_128` already enabled), `rusqlite` 0.42; fuzz bins join `fuzz/Cargo.toml` (`:40-69`).
> - **Test `plan_for_is_unchanged_by_the_seams`** reads `sql-safety/src/backend/plan.rs:33` (`Plan::Interim` for MySQL, MariaDB, SQLite; `Plan::Pg` for Postgres and PgWire).

**Files:** see "File ownership" T1a. Tests: `crates/sql/*/tests/seams.rs` per new crate, `xtask/tests/check_deps_m5.rs`.

**Interfaces (Produces; every later SQL task consumes these names unchanged):**
```rust
// sql-syntax
pub enum SyntaxKind { /* token kinds mirroring sql_lexer::TokenKind, then node kinds of the complete core.ungram; #[non_exhaustive]; u16 repr */ }
pub enum SqlLanguage {}  impl rowan::Language for SqlLanguage { … }
pub type SyntaxNode = rowan::SyntaxNode<SqlLanguage>; pub type SyntaxToken = …; pub type SyntaxElement = …;
pub mod ast { pub trait AstNode { fn cast(n: SyntaxNode) -> Option<Self> where Self: Sized; fn syntax(&self) -> &SyntaxNode; }
              pub struct SourceFile; pub enum Stmt { Select(SelectStmt), Insert(InsertStmt), /* … */ Unknown(UnknownStmt) } }
pub enum StmtKind { Select, Insert, Update, Delete, Merge, CreateTable, /* … every head of R-M5-10 and of Tasks 15–17's scopes, listed here up front … */ Unknown }   // shared with sql-safety's own_kinds.toml; an extra kind later is a named exception
pub mod visit { pub trait Visit { /* one method per node kind, default = walk children */ }
                pub trait VisitExhaustive { /* one method per node kind, NO default bodies */ } }   // generated by Task 3 (R-M5-32)
// sql-parser
pub enum ParseMode { Tolerant, Strict, Probe { marker: TextSize } }
pub struct Limits { pub max_depth: u32, pub max_steps: u32, pub max_tokens: u32, pub max_bytes: u32 }
impl Limits { pub const EDITOR: Limits /* 1000, 15_000_000, u32::MAX, u32::MAX; max_depth subject to R-M5-25 */; pub const STRICT: Limits /* 256, 2_000_000, 200_000, 1 << 20 */; }   // alg/11 :109
pub struct Parse { pub green: rowan::GreenNode, pub errors: Vec<SyntaxError>, pub limits_hit: Option<LimitKind>, pub expected_at_marker: Option<ExpectedSet> }
pub struct SyntaxError { pub range: TextRange, pub code: ParseErrorCode, pub args: SmallVec<[DiagArg; 2]> }
pub fn parse_statement(text: &str, ctx: &DialectCtx, mode: ParseMode, limits: Limits) -> Parse;
pub fn validate_strict(p: &Parse, ctx: &DialectCtx) -> Result<StmtKind, StrictParseError>;
pub enum Fragment { Expr, SortList }
pub fn parse_fragment(text: &str, frag: Fragment, ctx: &DialectCtx, mode: ParseMode, limits: Limits) -> Parse;   // M6 ExprValidator (P-2)
pub struct StmtHead { pub kind: StmtKind, pub or_replace: bool, pub name: QualifiedName, pub args: Vec<HeadArg>, pub returns: Option<TextRange>, pub trigger_table: Option<QualifiedName> }
pub fn statement_head(text: &str, ctx: &DialectCtx) -> Option<StmtHead>;                                            // M7 (P-3)
pub mod incremental { pub struct DocSyntax; pub struct GreenCache; pub struct GreenKey { dialect: DialectId, modes: LexModes, hash: u128 /* XXH3-128 */ } }
pub mod pool { pub const PARSER_STACK_BYTES: usize = 16 << 20;
               pub struct ParsePool; impl ParsePool { pub fn new(threads: usize) -> Self;
                   pub fn spawn(&self, job: Box<dyn FnOnce() + Send>);                          // fire and forget; the caller replies through its own channel
                   pub fn run_blocking<R: Send>(&self, job: impl FnOnce() -> R + Send) -> R; }  // inline when on_big_stack(), so no nested wait
               pub fn on_big_stack() -> bool; pub fn mark_big_stack(); }                       // R-M5-25
pub mod split_check { pub struct OwnStrictOracle; }                                           // impl sql_split::recover::FragmentOracle (Task 46)
// sql-catalog (M4's crate, A-1; M5 adds these modules, named exception)
pub struct DdlDelta(pub Vec<CatOp>);   // X-5; M4 keeps CatalogDelta
pub enum CatOp { Create(ObjDef), Drop { obj: ObjRef, if_exists: bool }, Rename { obj: ObjRef, new_name: Ident }, AlterAddColumn { rel: ObjRef, col: ColumnInfo }, AlterDropColumn { rel: ObjRef, col: Ident }, AlterColumnType { … }, Replace(ObjDef), Comment { … } }
pub struct OverlayView; pub struct MemCatalog;   // Task 5
// sql-resolve
pub fn build_scopes(stmt: &ast::Stmt, d: &DialectCtx, look: &dyn RelationLookup) -> ScopeTree;
pub fn resolve_name(path: &[NamePart], kind: NameKind, at: SyntaxNodePtr, scopes: &ScopeTree, ctx: &StmtContext) -> Lookup<Resolved>;
pub fn query_shape(stmt: &ast::Stmt, scopes: &ScopeTree, cat: Option<&dyn CatalogView>) -> QueryShape;            // M6 (P-1)
pub fn stmt_effects(stmt: &ast::Stmt, d: &DialectCtx) -> StmtEffects;
pub fn fold_effects(start: &StmtContext, before: &[Arc<StmtEffects>], mode: ResolveMode) -> StmtContext;
pub fn touched_objects(stmt: &ast::Stmt, d: &DialectCtx, pinned: &PinnedSession, cat: Option<&dyn CatalogView>) -> TouchedObjects;
pub fn touched_objects_for_text(text: &str, d: &DialectCtx, pinned: &PinnedSession, cat: Option<&dyn CatalogView>, pool: &ParsePool) -> Result<Vec<TouchedObjects>, TouchedError>;   // M8 (P-4)
pub fn is_self_contained(level: LevelId, scopes: &ScopeTree) -> SelfContained;
pub enum ResolveMode { Playground, Script }
// sql-sema (salsa; the only crate with #[salsa::*] besides sql-ide)
pub struct SqlDb; pub struct Analysis /* a cancellable snapshot; shape per Task 1d (i) */; pub struct Cancelled;
// sql-ide
pub fn completions(a: &Analysis, file: FileId, at: TextSize, trigger: Trigger, cfg: &CompletionConfig) -> Result<CompletionList, Cancelled>;
pub fn hover(a: &Analysis, file: FileId, at: TextSize) -> Result<Option<HoverInfo>, Cancelled>;
pub fn diagnostics(a: &Analysis, file: FileId, range: TextRange) -> Result<Vec<Diag>, Cancelled>;
pub fn syntax_roles(p: &Parse, range: TextRange) -> Vec<(TextRange, SyntaxRole)>; pub fn folding_ranges(p: &Parse) -> Vec<FoldCandidate>;
pub struct CompletionList { pub items: Vec<CompletionItem>, pub replace_range: TextRange, pub valid_for: ValidFor, pub is_incomplete: bool }
pub struct CompletionItem { pub label: Arc<str>, pub kind: ItemKind, pub detail: Option<Msg>, pub insert: InsertText /* text + caret */, pub sort_score: i32, pub tier: MatchTier, pub preselect: bool, pub filter_key: Arc<str> }
pub struct CompletionContext { /* role, clause, qualifier path, replace range, scope ref; Task 33a fills, Task 33b consumes */ }
// sql-lint (salsa-free, R-M5-3)
pub fn lint_statement(stmt: &ast::Stmt, cx: &LintCtx<'_>, cfg: &LintConfig) -> Vec<Diag>;
pub fn apply_fixes(text: &str, diags: &[Diag], pick: FixPick, ctx: &DialectCtx) -> Result<String, FixError>;
// sql-fmt (salsa-free)
pub fn format_range(text: &str, stmts: &[ParsedStmt<'_>], range: TextRange, opts: &FormatOptions, ctx: &DialectCtx) -> FormatResult; // { edits: Vec<TextEdit>, skipped: Vec<(TextRange, SkipReason)> }
pub mod verify { pub fn check(original: &str, formatted: &str, ctx: &DialectCtx, allowed: AllowedChanges) -> Result<(), VerifyError>; }
pub fn normalize_keywords(stmt_tokens: …, case: KeywordCase, ctx: &DialectCtx) -> Vec<TextEdit>;   // FMT-03
// sql-safety (additions)
pub mod views { pub fn build_views(…) -> …; }   // moved from interim.rs by Task 23 (C2)
pub mod second_opinion {                         // the only way other crates reach sqlparser
    pub struct SecondOpinion { pub parsed: bool, pub kind: Option<StmtKind>, pub effects: EffectSet, pub flags: RiskFlags,
                               pub reasons: SmallVec<[Reason; 2]>, pub token_agreement: Result<(), ReasonCode> }
    pub fn opinion(d: &DialectCtx, view: &str, lexed: &Lexed) -> SecondOpinion; }   // one per statement view (R-M5-7)
// sql-split (additions)
pub mod recover { pub trait FragmentOracle { fn check(&self, fragment: &str, pieces: &[TextRange]) -> FragmentVerdict; }
                  pub enum FragmentVerdict { WholeParses, WholeFailsPiecesParse, Neither, Unavailable }
                  pub fn refine(items: &[EditorItem], text: &str, oracle: &dyn FragmentOracle) -> Refined; }   // Task 46
// sql-oracle-pg (additions, named)
pub enum OraclePriority { Classify, FixVerify, Format, Diagnostics }   // existing calls = Classify (R-M5-28)
pub mod split_check { pub struct PgSplitOracle; }                       // impl FragmentOracle (Task 46)
```
- Every stub fails closed per GC "No silent weakening".
- **Manifest table (exhaustive for M5):** new: `rowan`, `salsa` (version and API per Task 1d (i)), `rpds`, `unicode-width` (if absent) in the SQL crates as listed in §0.4 of `alg/10`; `ungrammar` in `xtask`; `smallvec`, `text-size` (via `sql-text`) where a new crate needs them; **existing** (new edges only): `lru` 0.18.5 in `sql-parser`, the XXH3-128 crate M4's Task 1a picks in `sql-parser`, `rusqlite` 0.42 (`bundled`) in `hacivat-exec` dev-deps for the SQLite oracle (features per Task 1d (ii)); `sql-split` and `sql-safety` gain `sql-resolve`/`sql-syntax` edges as listed in the layering rules; nothing new in `crates/ui`. Salsa's transitive crates get the same Windows `build-test` proof as the rest.
- **check-deps:** the `salsa` exemption for `sql-sema` and `sql-ide` (by name); `SemaOutsideApp`; `ResolveBelowSafety`; `sql-lint`/`sql-fmt` salsa-free; `rowan` allowed only in `crates/sql`; `BackendOutsideOwner` unchanged; M4's A-24 rules untouched.
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn stub_parse_is_lossless_unknown() { let p = parse_statement("SELECT 1", &pg(), ParseMode::Tolerant, Limits::EDITOR); assert_eq!(SyntaxNode::new_root(p.green.clone()).text().to_string(), "SELECT 1"); assert!(p.errors.iter().any(|e| e.code == ParseErrorCode::NotImplemented)); }
#[test] fn stub_strict_rejects() { assert!(validate_strict(&parse_statement("SELECT 1", &pg(), ParseMode::Strict, Limits::STRICT), &pg()).is_err()); }
#[test] fn stub_statement_head_is_none() { assert!(statement_head("CREATE VIEW v AS SELECT 1", &mysql()).is_none()); }
#[test] fn stub_query_shape_is_unknown() {}
#[test] fn stub_touched_facade_is_not_implemented() {}
#[test] fn stub_completion_is_empty_and_complete() {}
#[test] fn stub_format_leaves_everything_verbatim() {}
#[test] fn stub_own_backend_is_unknown() { assert_eq!(own_backend_classify("SELECT 1", &mysql()).request_class, CoarseClass::Unknown); }
#[test] fn stub_second_opinion_fails_closed() { let o = second_opinion::opinion(&mysql(), "SELECT 1", &lex("SELECT 1")); assert!(!o.parsed && o.kind.is_none() && o.token_agreement.is_err()); }
#[test] fn stub_refine_returns_the_items_unchanged() {}
#[test] fn parse_pool_threads_have_the_big_stack() { let pool = ParsePool::new(2); assert!(pool.run_blocking(pool::on_big_stack)); assert!(!pool::on_big_stack()); /* test thread */ }
#[test] fn run_blocking_on_a_pool_thread_runs_inline() { /* nested run_blocking from inside a job completes; no deadlock with 1 thread */ }
#[test] fn plan_for_is_unchanged_by_the_seams() { assert_eq!(plan_for(DialectId::MySql), Plan::Interim); }   // the switch is Task 26 only
#[test] fn salsa_outside_sema_and_ide_is_flagged() { assert_eq!(rule_of(&fx_at(&[("sql-resolve", "crates/sql", &["salsa"])]), "sql-resolve"), Rule::SqlNotRuntimeFree); }
#[test] fn salsa_in_sema_is_allowed() {}
#[test] fn sema_in_a_core_crate_is_flagged() { /* SemaOutsideApp */ }
#[test] fn resolve_depending_on_safety_is_flagged() { /* ResolveBelowSafety, dev edges included */ }
#[test] fn sqlparser_still_only_in_safety() {}
#[test] fn new_licences_pass_deny() { /* runs cargo deny check licenses on the lockfile in a test-only xtask mode */ }
#[test] fn no_sqlparser_or_salsa_type_in_sql_safety_public_api() {}
#[test] fn core_ungram_declares_every_dialects_optional_children() { /* DISTINCT ON, STRAIGHT_JOIN, INTO OUTFILE, INDEXED BY, RETURNING … present in the shared rules (alg/11 :136-142) */ }
```
- [ ] **Steps 2–4** as the template; also `cargo xtask check-deps`, `cargo deny check`, `cargo test --workspace --no-run`, and `build-test` ×3 in CI before merge (rowan/salsa compile on Windows first).
- [ ] **Step 5: Commit** (first commit manifests only, after Task 1d (i)/(ii); then the seams) `chore(m5): manifests, SQL seams with fail-closed stubs, parse pool, check-deps salsa exemptions by name`. ADR 0010 `## m5-t01a` records R-M5-25 with Task 1d (iv)'s table.

**Review:** security-sensitive (it sets the layering that keeps Karagöz small and the classifier untouched). Probes: a stub that answers anything but the fail-closed value; a `pub use` that leaks `salsa`, `rowan` or `sqlparser` types out of the crates that may hold them; `plan_for` changed; a manifest row missing for a later task (cross-check against every Files line of this plan); a shared rule in `core.ungram` missing a dialect child that a grammar task will need (cross-check against Tasks 13–17's scopes).

### Task 1b: UI and app seams; M5 keymap rows and the Option-chord exception (W0, gpui)

> **v3 (359d686b):** the keymap work changes shape (R-M5-18 v3 notes):
> - No `option_probe.rs` and no `keymaps/option/*.toml`: add `option` and `shift_option` levels to `MAC_LAYOUTS` in `hacivat-ui/tests/keymap_mac_layouts.rs:43` (seven layouts, read with `UCKeyTranslate` by a throwaway reader as R-DF-10 did; the method and the macOS version go in ADR 0007 `## m5-t01b`). The US row (`Ï`) is the only hand value and is checked on the PO's Mac.
> - The accepted row lives in `presets/hacivat.toml` (`[[accepted_option_chord]]`), loaded next to `accepted_altgr_shadowing` (`hacivat-ui/src/keymaps.rs:120`). A `yield_on` overlay is an ordinary `layouts/<id>.toml` binding of `alt-cmd-l` (no loader change; `keymap/parse.rs:250-302`) and passes the destructive-neighbour gate (`keymap_mac_layouts.rs:228-245`).
> - Reachability: the macOS half (fold chords on TR-Q/TR-F/DE/FR) is done (`keymap_mac_layouts.rs:322`, R-DF-10/10a). Task 1b adds only the Windows/Linux AltGr level to `reach.rs` (`:11`, Shift level only today) and the Option level for ⇧⌥F.
> - Chords: re-check with the v3 list in R-M5-18; Windows/Linux `editor.show_info` is `shift-f1`. New key context `FindBar` (none exists; the find bar is `hacivat-app/src/console/find_bar.rs`).
> - PF-21: a keymap-load diagnostic when a binding's first press is already a one-press binding of the same context (`resolve.rs:102-111`), logged through `keymap_state.rs:89` as other diagnostics are.
> - Seams: `LanguageService` additions go after `preview_now` (`hacivat-ui-editor/src/service.rs:224`), each with a fail-closed default; none may be called from `change` synchronously (the `on_update` rule, `:186`). `DocOrigin` is app-side (`hacivat-sql-editor/src/origin.rs`, R-M5-35). The Problems stub is `ActiveResult::Problems` in `results/tabs.rs`, never shown (R-M5-38).
> - Tests press chords through `support::chord_of`/`press_command` (Task 0a), never a literal platform modifier.
> - Extra tests: `cmd_j_and_ctrl_j_stay_results_focus` (R-DF-14 unchanged by M5 rows), `show_info_is_shift_f1_off_macos`, `option_level_tables_cover_every_mac_layout`, `yield_overlay_passes_the_destructive_neighbour_gate`, `shadowed_chord_is_diagnosed`.

**Files:** see "File ownership" T1b. Tests: `crates/ui/hacivat-ui-editor/tests/seams_m5.rs`, `crates/app/hacivat-app/tests/seams_m5.rs`, `crates/ui/hacivat-ui/tests/keymap_collisions.rs` (block `## m5-t01b`).

**Interfaces (Produces):**
```rust
// hacivat-ui-editor::service — additions to `LanguageService` (all with fail-closed default bodies; the M3 methods are unchanged)
pub struct CompletionRequest { pub doc: DocId, pub version: u64, pub offset: usize, pub trigger: CompletionTrigger /* Invoked | Typed(char) | TriggerChar(char) */ }
pub type CompletionReply = Box<dyn FnOnce(CompletionResponse, &mut App)>;       // called on the UI thread from a later task (on_update's reentrancy rule)
fn request_completion(&self, req: CompletionRequest, reply: CompletionReply, cx: &mut App) -> RequestId { reply-never-called default }
fn cancel(&self, doc: DocId, id: RequestId) {}
fn hover(&self, doc: DocId, version: u64, offset: usize, reply: Box<dyn FnOnce(Option<HoverContent>, &mut App)>, cx: &mut App) -> RequestId;
fn diagnostics(&self, doc: DocId, version: u64, range: Range<usize>) -> Arc<[EditorDiagnostic]> { Arc::from([]) }   // latest pushed set; on_update notifies
fn format(&self, doc: DocId, version: u64, scope: FormatScope, reply: Box<dyn FnOnce(FormatOutcome, &mut App)>, cx: &mut App) -> RequestId;
fn apply_fix(&self, doc: DocId, version: u64, fix: FixId, reply: …, cx: &mut App) -> RequestId;
fn status(&self, doc: DocId) -> LanguageStatus { LanguageStatus::default() }   // resolve mode, reduced features, catalog freshness
// hacivat-ui-editor: generic types only (no SQL knowledge, ADR 0001 §4)
pub struct CompletionResponse { pub version: u64, pub items: Arc<[PopupItem]>, pub replace: Range<usize>, pub valid_for: ValidFor, pub is_incomplete: bool }
pub struct PopupItem { pub label: SharedString, pub kind: ItemKind, pub detail: Option<SharedString>, pub insert: ItemEdit, pub sort_score: i32, pub preselect: bool, pub filter_key: SharedString, pub tolerant_key: SharedString }
pub struct EditorDiagnostic { pub range: Range<usize>, pub severity: Severity, pub source: DiagSource /* Parse | Semantic | Safety | Lint | Execution */, pub message: SharedString, pub code: Option<SharedString>, pub fixes: SmallVec<[FixId; 1]>, pub stale: bool }
// hacivat-ui-core::keymap (named items)
pub struct AcceptedOptionChord { pub chord: String, pub context: String, pub command: String, pub ruling: String, pub produces: BTreeMap<LayoutId, char>, pub yield_on: Vec<LayoutId> }
pub fn accepted_option_chords(preset: &str) -> Vec<AcceptedOptionChord>;
pub fn unreachable_chords_at_level(km: &Keymap, layout: &KeyboardLayoutId, level: &LayerTable) -> Vec<String>;   // AltGr (KLC) and macOS Option (probe) levels
```
- **Commands and keymap rows:** exactly the table of R-M5-18, in all three platform files and both presets, plus the key contexts `Problems`, `CompletionOpen` (popup visible) and `CompletionSelected` (popup visible with a selected item). Enter and Tab are bound to `editor.complete_accept`/`_accept_replace` **only** in `CompletionSelected`, so with no selection they keep `editor.newline`/`editor.tab` (UI-EDIT-16 step 4). Before writing a row, T1b re-checks every chord against the three default files and both presets at the M4b gate tip (and the M3c fold chords ⌥⌘[ / ⌥⌘] and Ctrl+Shift+[ / ] if present). A taken chord stops the task with NEEDS_CONTEXT, except `editor.show_info` on Windows/Linux, which takes the first free candidate of R-M5-18's list.
- **The Option-chord exception (C4).**
  - *(v2 text, superseded by the v3 note above: no probe file, no `keymaps/option/`.)* Probe: `hacivat-ui-core/src/platform/macos/option_probe.rs` (`#[ignore = "macos-probe"]`, `UCKeyTranslate`) records the full Option and Shift+Option layers of the six Mac layouts (US, Turkish Q, Turkish F, German, French, Polish Pro; the report records the input-source ids it used) into `keymaps/option/<layout>.toml`. It runs once on the PO's Mac or a macOS CI runner; the data is committed. CI tests only read the data.
  - *(v2 text; v3: the row is in `presets/hacivat.toml`.)* `keymaps/accepted-option-chords.toml` gets one row: `alt-shift-f` → `editor.reformat`, context `Editor`, ruling `PO M3c-09 / C4`, `produces` per layout from the probe data, `yield_on` = every layout where the produced character is **needed** (a letter of the layout's language: TR `ç ğ ı İ ö ş ü`, DE `ä ö ü ß`, FR the accented letters and `œ æ`, PL `ą ć ę ł ń ó ś ź ż`; or an ASCII printable). For each `yield_on` layout, `layouts/<id>.toml` binds `cmd-alt-l` to `editor.reformat`, and the loader drops the Option binding on that layout.
  - `option_only_printables` minus the accepted rows must be empty; every accepted row's `produces` must equal the probe data. ADR 0007 `## m5-t01b` records the row and the per-layout table.
- **Reachability (carry T5-m, review I4.6):** `unreachable_chords` checks only the Shift level today (`hacivat-ui-core/src/keymap/reach.rs:8-21`). T1b adds the AltGr level (Windows/Linux, from the KLC tables) and the Option level (macOS, from the probe data) over **all** default chords, so `[`/`]` in the fold chords and `/` are checked on TR-Q, TR-F, DE, FR and PL. A failing chord gets a per-layout overlay, as `layouts/tr-q.toml` already does for `/`.
- **App stubs:** `SqlLanguageService` keeps M3 behaviour and answers the new methods with the defaults; `console/problems.rs` and `format_toast.rs` render nothing (so the M3 shots hold).
- [ ] **Step 1: Write the failing tests.**
```rust
#[gpui::test] fn default_service_never_replies_to_completion(cx: &mut TestAppContext) {}
#[gpui::test] fn every_m5_command_is_registered_and_bound_as_listed(cx: &mut TestAppContext) { /* the R-M5-18 table, per platform and preset */ }
#[gpui::test] fn new_slots_render_nothing_so_m3_shots_hold(cx: &mut TestAppContext) {}
#[gpui::test] fn enter_without_selection_is_a_newline_through_the_real_keymap(cx: &mut TestAppContext) { /* popup open, no selection: Enter inserts "\n" via editor.newline */ }
#[gpui::test] fn tab_without_selection_keeps_its_editor_meaning(cx: &mut TestAppContext) {}
#[gpui::test] fn option_chord_never_fires_during_ime_composition(cx: &mut TestAppContext) { /* ⇧⌥F during a Kotoeri composition goes to the IME */ }
#[gpui::test] fn user_override_replaces_editor_reformat(cx: &mut TestAppContext) { /* a user keymap row binds editor.reformat to cmd-shift-l; alt-shift-f no longer reformats */ }
#[test] fn m5_chords_pass_the_altgr_collision_table() { /* TR-Q, TR-F, DE, FR, PL incl. the Shift+AltGr layer */ }
#[test] fn datagrip_accepts_ctrl_alt_l_on_polish() { assert!(accepted_altgr_shadowing("datagrip").contains(&Collision { chord: "ctrl-alt-l".into(), layout: "pl".into(), produces: 'ł' })); }
#[test] fn option_only_printables_equal_the_accepted_option_chords() { for preset in PRESETS { assert_eq!(option_only_printables(&load(MacOs, preset, None).0), accepted_option_chords(preset).iter().map(|r| r.chord.clone()).collect::<Vec<_>>()); } }
#[test] fn accepted_option_rows_match_the_probed_layers() { /* produces[layout] == option/<layout>.toml at Shift+Option+F; US == 'Ï' */ }
#[test] fn accepted_option_chord_never_takes_a_needed_character() { /* needed char ⇒ layout ∈ yield_on and the overlay binds cmd-alt-l */ }
#[test] fn yielding_layout_falls_back_to_cmd_alt_l() { /* synthetic row with yield_on = ["pl"]: on pl, alt-shift-f is unbound and cmd-alt-l reformats */ }
#[test] fn completion_has_a_second_chord_on_every_platform() { /* not ctrl-space alone: cmd-i on macOS, ctrl-i on Windows/Linux */ }
#[test] fn linux_ctrl_shift_i_is_reformat_not_show_info() {}
#[test] fn default_chords_are_reachable_at_the_altgr_and_option_level() { /* every default chord on every layout, fold chords included */ }
```
- [ ] **Step 5: Commit** `chore(m5): editor and app seams for completion, hover, diagnostics, format; M5 keymap rows; accepted Option chord ⇧⌥F with per-layout data`.

**Review:** standard (opus). Probes: a default that calls a reply (it must never); a chord that fires during IME composition; a UI type that names a SQL concept; a `produces` value typed by hand instead of read from the probe data; Enter accepting with no selection.

### Task 1c: Core seams (W0)

> **v3 (359d686b):** settings are typed structs with hand-parsed keys (`hacivat-settings/src/schema.rs:18`, `:130`; `store.rs:80-95`, `:170`), so each new key is a struct field, a `read_key_or` line and a `save_changes` arm. `profile_data` has no registration (`profile_data.rs:82-108`): `[completion]` is a section type saved through `save_section`, and `completion_section_save_keeps_metadata_section_byte_for_byte` uses the real `[metadata]` writer (`hacivat-app/src/explorer/userdata.rs:383-387`) as the neighbour. The history file has no migration list (`history/schema.rs:25-30`, `:157-175`): T1c adds the first one (v1 → v2), and `usage_migration_adds_the_table_to_an_m4b_history_file` opens a real v1 file; a v3 file still errors as "newer than this build" (`:159`).

**Files:** see "File ownership" T1c. Tests: `crates/core/hacivat-settings/tests/m5_keys.rs`, `crates/core/hacivat-exec/tests/usage_stub.rs`.

**Interfaces (Produces):** settings keys with register defaults: `completion.auto_popup = true`, `completion.after_relation_keyword = true` (D-071), `completion.aliases = "plain"` (R-M5-24), `completion.qualify.{database,schema,table} = "on_collisions"`, `completion.keyword_case = "as_typed"`, `completion.join_operand_order = "existing_first"` (D-056), `completion.name_heuristics = true`, `completion.usage_ranking = true` (R-M5-15), `format.preset = "default"` + the ~30 options (R-M5-19), `format.on_save = false` (D-060), `lint.rules.<id> = "default"|"off"|severity`, `editor.soft_wrap = false` (D-071), `editor.resolve_mode.console = "playground"`, `editor.resolve_mode.file = "script"` (D-055). `history::usage::{record, top, clear}` stub (records nothing) with the `completion_usage` migration in `history/schema.rs` (named item). The `[completion]` section of the per-profile data file (`vfk_rules`, default empty), registered through M4's single writer `hacivat_settings::profile_data` (A-19).
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn m4b_settings_file_loads_with_m5_defaults_and_no_diagnostic() {}
#[test] fn d071_defaults() { let s = defaults(); assert!(!s.editor.soft_wrap); assert!(s.completion.after_relation_keyword); }
#[test] fn d055_defaults() { assert_eq!(defaults().editor.resolve_mode.console, ResolveModeSetting::Playground); assert_eq!(defaults().editor.resolve_mode.file, ResolveModeSetting::Script); }
#[test] fn d060_format_on_save_is_off() {}
#[test] fn unknown_lint_rule_id_is_a_settings_diagnostic_not_an_error() {}
#[tokio::test] async fn usage_stub_records_nothing() {}
#[tokio::test] async fn usage_migration_adds_the_table_to_an_m4b_history_file() {}
#[test] fn vfk_rules_round_trip_through_the_profile_data_writer() {}
#[test] fn completion_section_save_keeps_metadata_section_byte_for_byte() { /* A-19: M4's [metadata] untouched */ }
```
- [ ] **Step 5: Commit** `chore(m5): settings keys, usage table seam, [completion] profile-data section`.

**Review:** standard (opus).

### Task 2: Mocks for the M5 surfaces (W0, no build)

> **v3:** add surface 9 (explain plan, for Task 47b). NOTES record, per surface, the side chosen at open (Still Focus), where focus goes on close and the Tab cycle (PF-15), that pointer-opened menus highlight nothing, and `ButtonKind::Tool` for the problems filter row. The problems surface is drawn as a tab in the results strip beside Output (R-M5-38). Chords per R-M5-18 v3 (`shift-f1` off macOS). The ⇧⌥F per-layout table comes from Task 1b's Option-level data.

**Files:** `design/m5-language/{index.html,NOTES.md}`. Surfaces 1–8 of "New UI surfaces", harman-style, dark + light, EN + TR, 1440 × 900 and 960 px. NOTES list every Fluent id with EN/TR text, the AccessKit roles (popup = listbox with active descendant; hover = tooltip reachable by `editor.show_info`; problems = list), the keyboard behaviour (UI-EDIT-16 steps 2–10), and every M5 chord per platform and preset exactly as R-M5-18 lists it (⇧⌥F, ⌘I, F8, …), with the ⇧⌥F per-layout table once Task 1b has probed it.
- [ ] **Steps:** draft → self-check against DESIGN.md (Raised Ink, one Filled Badge, Hue Is Meaning, 11 px floor, popover shadow only on popovers) → PO review → approved.
- [ ] **Commit** `design(m5): completion, hover, diagnostics, problems, status segment, replace, settings mocks`.

**Review:** PO (design review) + controller check of the Fluent id list.

## W1: foundations

### Task 3: `sql-syntax`, the grammar codegen and the own-tree visitors (SQL-PARSE-02 data; P-01; R-M5-32) (W1)

> **v3:** follow `xtask/src/gen_pg_visitor.rs` (`--check`, no external tool, fail on anything the reader does not understand) for `gen-syntax`. `sql-dialect/src/generated/**` stays `gen-sql-tables`'s.

**Files:** see T3. Tests: `crates/sql/sql-syntax/tests/{kinds,ast,codegen,visit}.rs`.

**Interfaces:** Consumes T1a's `SyntaxKind`/`StmtKind` names and the complete `core.ungram` (kept). Produces `xtask gen-syntax` reading `crates/sql/sql-parser/grammar/*.ungram` (core + per-dialect fragments) → `sql-syntax/src/generated/{kinds,nodes,visit}.rs`: typed accessors returning `Option<…>` for missing children (RA `ungrammar` style); the **required-child metadata** that `validate_strict` reads; and both visitors of R-M5-32 (`Visit` with walk-through defaults, `VisitExhaustive` with none). `--check` mode for CI. The generated kind names equal T1a's hand-written ones (T1a's file is then replaced by the generated one).
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn every_ungram_node_has_a_kind_and_a_typed_node() {}
#[test] fn generated_kinds_equal_the_t1a_names() {}
#[test] fn select_accessors_tolerate_missing_clauses() { /* SelectStmt::from_clause() is None for "SELECT 1" */ }
#[test] fn required_children_are_listed_for_strict() { assert!(required_children(SyntaxKind::WHERE_CLAUSE).contains(&SyntaxKind::EXPR)); }
#[test] fn token_kinds_mirror_the_lexer() { for k in sql_lexer::TokenKind::all() { assert!(SyntaxKind::from_token(k).is_some(), "{k:?}"); } }
#[test] fn generated_code_is_fresh() { /* runs the generator into a temp dir and diffs */ }
#[test] fn kinds_fit_the_token_set_width() { assert!(SyntaxKind::LAST_TOKEN as u16 <= 255); }   // TokenSet([u64; 4]), alg/11 :116
#[test] fn exhaustive_visitor_has_one_required_method_per_node_kind() { /* the generator's method list == node kinds; no default bodies (checked on the generated source) */ }
#[test] fn walk_visitor_reaches_every_child() { /* a counting Visit over a generated tree with one node of each kind */ }
```
- [ ] **Step 5: Commit** `feat(sql-syntax): ungrammar codegen for kinds, typed AST, strict metadata and own-tree visitors`.

**Review:** standard (opus). Probe: a node kind added to a fragment without regenerating (the `--check` must fail); a default body in `VisitExhaustive`.

### Task 4a: Parser engine, limits, modes and the parse pool (SQL-PARSE-02 engine; R-M5-25) (W1)

> **T1a carry (N1):** `max_depth_fits_half_the_parser_stack` measures the stack directly: record the address of a local at the pool job's entry and at the deepest frame of the `Limits::EDITOR.max_depth` parse (and of the `CASE`-in-arguments-in-subqueries shape), and assert the difference is ≤ `PARSER_STACK_BYTES / 2`, in debug and release. That half is the inline-nesting headroom ADR 0010 `m5-t01a` promises a caller that nests `ParsePool::run`/`run_blocking` inline. **N9:** `sql-parser/tests/seams.rs` already has the release-only ~12 MiB recursion on a pool thread (`twelve_mib_of_frames_fit_a_pool_thread_in_release`).

**Files:** see T4a. Tests: `crates/sql/sql-parser/tests/{engine,limits,strict,probe,lossless_props,pool}.rs`, `tests/support/toy_grammar.rs` (a small test grammar that exercises markers, `precede`, recovery and nested parentheses without depending on Task 4b).

**Interfaces:** Consumes T1a. Produces the event parser (`Event::{Start{kind, forward_parent}, Finish, Token{remap, n_raw}, Error{code}}`, markers with a debug drop-bomb, `precede`), significant-token input with the `joint` bitset, recovery-set plumbing, the guards (`steps` reset on bump, `depth` only on prefix recursion), the build phase with the trivia rules (comments directly above a statement attach inside it; a blank line keeps them outside; a same-line trailing comment after `;` attaches to the statement), `validate_strict` (any `ERROR*`/`UNKNOWN_STMT`, lexer error flag, missing required child, limit hit, `classifier_unsupported` feature → `Err`), Probe mode (`expected_at_marker`), the statement dispatch (`unknown_stmt` rows), and **`pool::ParsePool`** (std threads with `PARSER_STACK_BYTES`, `mark_big_stack` at thread start, `run_blocking` inline on a big stack, a panic in a job is caught and reported as an error result, never kills the pool thread).
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn unknown_head_becomes_unknown_stmt() { /* "SELEC a FROM t; SELECT 1;" → UNKNOWN_STMT + (stub) statement */ }
#[test] fn comments_keep_exact_offsets() {}
#[test] fn header_comment_attaches_unless_blank_line() {}
#[test] fn steps_guard_never_panics() { /* adversarial token soup through the toy grammar, release-mode limits */ }
#[test] fn depth_guard_reports_too_deep() { /* toy grammar, "(" × 10_000 → LimitKind::TooDeep */ }
#[test] fn strict_rejects_error_and_unknown_nodes() {}
#[test] fn probe_records_expected_keywords_at_the_marker() { /* toy grammar */ }
#[test] fn lossless_property() { /* proptest: concat(green) == input for any byte string, every dialect, every mode */ }
#[test] fn pool_job_panic_is_an_error_not_a_dead_thread() {}
#[test] fn pool_survives_a_too_deep_input_on_every_thread() {}
```
- [ ] **Step 3 note:** the parser itself never spawns threads; only `pool` does. Record in ADR 0010 `## m5-t04a` the measured frame size per depth level of the toy grammar (debug and release) as the first input to R-M5-25.
- [ ] **Step 5: Commit** `feat(sql-parser): event parser with recovery plumbing, limits, strict and probe modes; big-stack parse pool`.

**Review:** security-sensitive. Probes: a token sequence that loops without bumping (`ParserStuck` must trigger); recursion that does not count depth; a Strict parse that passes with an `ERROR` node nested in a list; trivia lost at EOF; a pool thread created without `mark_big_stack`.

### Task 4b: Pratt tables, the ANSI core grammar and the fragment entry (SQL-PARSE-02 core, -03; P-2) (W1, after T3 and T4a)

**Files:** see T4b. Tests: `crates/sql/sql-parser/tests/{recovery,expr_prec,core_grammar,fragment,stack_depth}.rs`.

**Interfaces:** Consumes T3 (generated kinds), T4a. Produces the recovery sets (statement, SELECT-clause, expression, list, DDL column-def: `alg/11` :128), iterative left-assoc and `UNION` chains, `expr_bp` with `PrecTable` per dialect and mode overrides (`PIPES_AS_CONCAT`, `HIGH_NOT_PRECEDENCE`), the **ANSI core grammar** shared by the three dialects: the SELECT core (target list, FROM with joins and derived tables, WHERE, GROUP BY, HAVING, ORDER BY, set operations), expressions core (literals, names, calls, CASE, CAST, IN/BETWEEN/LIKE/IS, subqueries, EXISTS), and the INSERT/UPDATE/DELETE core; `sql-dialect::prec::{pg, mysql, sqlite}` as data files with one test per row (`alg/11` :170-190); and `parse_fragment` (`Fragment::Expr` → the dialect's expression rule; `Fragment::SortList` → the ORDER BY item list; anything left over is an error).
- [ ] **Step 1: Write the failing tests** (values from `alg/11` PARSE-02 and -03 test cases).
```rust
#[test] fn missing_expression_keeps_the_tree() { /* "SELECT a, FROM t;" → targets [a, <missing>], FROM t, ExpectedExpression at FROM; text round-trips */ }
#[test] fn where_without_expression_does_not_eat_the_next_statement() { /* "SELECT a FROM t WHERE ; SELECT 1;" */ }
#[test] fn open_paren_closed_at_semicolon() { /* "SELECT (1 + ;" → ExpectedExpression + MissingRParen */ }
#[test] fn long_chain_is_iterative() { let s = format!("SELECT {}1", "a + ".repeat(100_000)); let p = parse_statement(&s, &pg(), ParseMode::Tolerant, Limits::EDITOR); assert!(p.limits_hit.is_none()); }
#[test] fn ten_thousand_parens_is_too_deep_not_a_crash() { let s = format!("SELECT {}1", "(".repeat(10_000)); let p = parse_statement(&s, &pg(), ParseMode::Tolerant, Limits::EDITOR); assert_eq!(p.limits_hit, Some(LimitKind::TooDeep)); assert!(validate_strict(&parse_statement(&s, &pg(), ParseMode::Strict, Limits::STRICT), &pg()).is_err()); }
#[test] fn max_depth_fits_half_the_parser_stack() { /* on a std thread with PARSER_STACK_BYTES / 2: nesting at exactly Limits::EDITOR.max_depth with parens, and with CASE inside function args inside subqueries, completes (debug and release, CI runs both) */ }
#[test] fn strict_rejects_every_repaired_tree() { /* property: Tolerant tree with ≥ 1 error ⇒ Strict Err, over 10k generated statements */ }
#[test] fn pg_precedence_rows() { /* 1 + 2 * 3 ^ 2 → +(1,*(2,^(3,2))); -2 ^ 2 → ^(-2,2); NOT a = b AND c → AND(NOT(=(a,b)),c); a < b < c → NonAssocChain; x::int + 1 → +(CAST(x,int),1) */ }
#[test] fn mysql_pipes_as_concat_mode() { /* off: a || b && c → OR(a, AND(b,c)); on: AND(CONCAT(a,b), c) */ }
#[test] fn sqlite_concat_binds_tighter_than_times() { /* a || b * c → *(||(a,b), c) */ }
#[test] fn between_owns_its_and() { /* a BETWEEN 1 AND 2 AND b → AND(BETWEEN(a,1,2), b) */ }
#[test] fn reserved_keyword_as_identifier_is_error_but_remapped_in_tolerant() { /* "SELECT select FROM t" */ }
#[test] fn trailing_comma_before_from_is_trailing_comma() {}
#[test] fn fragment_expr_accepts_one_expression_only() { /* "a = 1 AND b > 2" Ok; "a = 1; DROP TABLE t" Err; "a = 1) OR (1 = 1" Err */ }
#[test] fn fragment_sort_list() { /* "a DESC, b NULLS LAST" Ok on PG */ }
```
- [ ] **Step 3 note:** `Limits::EDITOR.max_depth` stays 1000 only if `max_depth_fits_half_the_parser_stack` passes in debug **and** release; otherwise report NEEDS_CONTEXT with the measured frame sizes (R-M5-25). Record the measurement in ADR 0010 `## m5-t04b`.
- [ ] **Step 5: Commit** `feat(sql-parser): Pratt tables, ANSI core grammar, fragment entry; depth limit measured on the parser stack`.

**Review:** security-sensitive. Probes: recursion that does not count depth (CASE inside function args inside subqueries); a fragment that smuggles a second statement; a precedence row without a test.

### Task 5: `sql-catalog` overlays, `DdlDelta`, built-ins layer and the seed fixture (SQL-RES-03 data, SEM-02 apply) (W1)

> **v3 (R-M5-33):** `OverlayView` wraps M4's `CatalogView` (in the app: `SnapshotView`, which already layers the system snapshots and stored virtual FKs, `hacivat-meta/src/overlay.rs`). The overlay order becomes `snapshot (incl. M4's system layer) ⊕ session_delta ⊕ file_deltas[0..i]`, with `builtin` only as a fallback layer for Task 34's curated rows and SQLite built-ins (M4 ships no SQLite snapshot). Unqualified names resolve through `search_path()` (R-M5-33), not through an order `sql-catalog` invents. `CatalogDelta` (`hacivat-meta/src/delta.rs:100`) is M4's and unrelated to `DdlDelta` (X-5 holds). The seed fixture is new; M4's `hacivat-meta/src/fixture.rs` (`large_pg_catalog`, 160k columns) is the perf catalog Task 43 reuses.

**Files:** see T5. Tests: `crates/sql/sql-catalog/tests/{overlay,delta,fixture}.rs`.

**Interfaces:** Consumes M4's `sql-catalog` (`CatalogView`, `Lookup`, payloads, `EmptyCatalog`; A-1) and `sql_ident::key` (A-21). Produces, in the four new modules only: `OverlayView` = `builtins ⊕ snapshot ⊕ session_delta ⊕ file_deltas[0..i]` over `rpds` maps keyed by `IdentKey` (persistent: O(log n) per op, structural sharing so salsa can memoise per statement), implementing `CatalogView`; `DdlDelta` + `apply(delta)`; tombstones for drops; an `Unknown` namespace marker (from SEM-02 `UnknownScope`); `MemCatalog::from_json(seed.json)`, the `datagrip/13` §3.1 seed schema (customers, orders, order_items, products, warehouses, visits, audit_log; FKs incl. the composite and the self-FK `customers.referred_by`; a `GENERATED ALWAYS` identity; an enum; plus `şehir`, `"MixedCase"`, `"select"`, `in_stock`, `"Order Details"`, `şube_kayıtları` for the Turkish/quoting cases), written by us from the corpus text.
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn delta_create_then_lookup_is_found() {}
#[test] fn drop_tombstones_the_snapshot_object() { /* DROP TABLE app.users over a snapshot with app.users and public.users; search_path app, public → users = public.users (alg/12 RES-03 test) */ }
#[test] fn unknown_namespace_turns_a_miss_into_unknown() {}
#[test] fn server_dependent_key_is_unknown_not_missing() { /* match_key Err(ServerDependent) (MySQL non-ASCII, until M4's probe pins it) → Lookup::Unknown */ }
#[test] fn overlays_share_structure() { /* two views differing by one delta share every untouched map node (Arc::ptr_eq) */ }
#[test] fn view_filter_never_hides_from_lookup() { /* HV-MODEL-02 edge 6 */ }
#[test] fn seed_fixture_has_the_corpus_objects() {}
#[test] fn lookups_allocate_nothing_on_hits() { /* counting allocator */ }
```
- [ ] **Step 5: Commit** `feat(sql-catalog): persistent overlay view, DDL deltas, built-ins layer, seed fixture`.

**Review:** standard (opus).

### Task 6: `sql-ident` extensions for completion (SQL-RES-02 completion) (W1)

> **v3:** row 7 asserts M4's pinned rule exactly: the four probed letters and ASCII case through `pinned_column_eq` (`sql-ident/src/key.rs:26-29`; pairs from `hacivat-introspect/tests/docker_mysql_intro.rs:1013`) answer equal; any other non-ASCII cased MySQL/MariaDB name answers `Err(ServerDependent)`. `needs_quoting_at` wraps `needs_quoting(d, text, &QuoteCtx)` (`quote.rs:100`) with the position; a `QuoteError` from `quote`/`quote_qualified` (`:131`, `:155`) is surfaced, never swallowed.

**Files:** see T6 (named exceptions in M4's `key.rs`/`quote.rs`). Tests: `crates/sql/sql-ident/tests/{key_m5,quote_m5}.rs`.

**Interfaces:** Consumes M4's `sql_ident::key::match_key(d, &IdentCtx, text, quoted, NameClass) -> Result<IdentKey, ServerDependent>` and `sql_ident::quote::{QuoteCtx, needs_quoting, quote, quote_qualified}` (A-21, N-3). Adds, as named items: the **position** argument that completion needs (`needs_quoting_at(d, name, Position::{Relation, Column, Alias, ColumnLabel, Function}, &QuoteCtx)`: PG keywords allowed as bare column labels, MySQL/SQLite reserved lists per position) over the keyword tables of `sql-dialect`, and the completion-side tests. No lowercase table is generated: PG folding is M3's `fold`, SQLite is ASCII, and MySQL/MariaDB non-ASCII matching is M4's pinned rule (A-21).
- [ ] **Step 1: Write the failing tests** — the 15 rows of `alg/12` RES-02 test table for PG, MySQL and SQLite (SQL Server/Oracle rows are data-only, `#[ignore = "v1.x dialect"]`), with **row 7's values read from M4 Task 17's probe report** (`mysql_column_name_matching_is_pinned`), never fixed here:
```rust
#[test] fn rows_1_to_6_pg() { assert_eq!(fold_unquoted_pg("MÜŞTERİ"), "mÜŞterİ"); assert_eq!(quote_pg("a\"b"), "\"a\"\"b\""); /* needs_quoting items/Items/müşteri/user/select/2fa → false/true/false/true/true/true */ }
#[test] fn row_7_mysql_columns_follow_the_pinned_rule() { /* until pinned: "İD", "Äb" → Err(ServerDependent); ASCII "ID" ≡ "id". After M4 T17: the pairs of its report, one assert each */ }
#[test] fn row_8_mysql_tables_lctn0_exact() {}
#[test] fn row_9_sqlite_ascii_only() { assert_eq!(ik_sqlite("Müşteri"), ik_sqlite("müşteri")); assert_ne!(ik_sqlite("MÜŞTERİ"), ik_sqlite("müşteri")); }   // ver/01 #sqlite-case (M4 review I7)
#[test] fn row_13_rust_to_lowercase_is_never_used() { /* clippy disallowed-methods covers it; this asserts İd keeps 2 chars through match_key */ }
#[test] fn row_14_pg_truncates_at_a_char_boundary() {}
#[test] fn needs_quoting_depends_on_position() { /* PG: "type" bare as a column label, quoted as … where the grammar requires */ }
#[test] fn same_results_under_tr_tr_and_c_locale() {}
#[test] fn bidi_and_invisible_characters_always_quote() {}
```
- [ ] **Step 5: Commit** `feat(sql-ident): position-aware needs-quoting and completion-side key tests`.

**Review:** standard (opus). Probe: a MySQL non-ASCII expectation typed in the test instead of taken from M4's report.

### Task 7: Completion popup lifecycle and filtering (UI-EDIT-16) (W1, gpui)

> **v3 (GC "Frames, layers and focus"):** `EditorConfig.read_only` is `hacivat-ui-editor/src/config.rs:62`. The popup is an editor-owned overlay: the editor keeps keyboard focus, the popup never goes through `Workspace::open_anchored`, it calls `.occlude()`, and it closes when the editor loses focus or its pane stops being the focused pane (demofix-9). Its side (below/above) is chosen once at open through `AnchorHold`/`anchored().attach` (DESIGN.md `:597`), and refiltering or the detail pane never flips it; the first measuring frame is followed through `frame::request_next_frame`. Roles follow the palette's listbox (`palette.rs:207`, `:245`); this is Hacivat's first `uniform_list`. Up/Down/Escape/Enter/Tab bind in `CompletionOpen`/`CompletionSelected`, inner to `Editor` (`resolve.rs:102-111`). New tests: `popup_side_is_chosen_once_at_open`, `popup_occludes_the_pane_below`, `popup_closes_when_its_pane_loses_focus`, `popup_requests_a_visible_frame_after_measuring` (settled-frame assertion, no `Window::refresh`).

**Files:** see T7. Tests: `crates/ui/hacivat-ui-editor/tests/completion_popup.rs` (against a fake `LanguageService`).

**Interfaces:** Consumes T1b. Produces the state machine `Idle → Armed{timer} → Requested{version, id} → Open{…} → Idle`, activation rules (explicit, typed identifier char with 100 ms, `.` immediate, space after `FROM`/`JOIN`/`INTO`/`UPDATE`/`TABLE` → 100 ms when the setting is on; never in comments/strings unless the service says enum context, never during IME composition, never with diverging multi-cursor prefixes, never in a read-only **editor** (`EditorConfig.read_only`, `hacivat-ui-editor/src/config.rs:51`); the connection's read-only or production state never disables completion), local refilter with the tiered matcher (Exact > Prefix > WordPrefix > Substring > Fuzzy, then the **tolerant** lower tier treating `ı İ I i` as one class and ignoring diacritics), conditional preselection (service `preselect` only; otherwise no selection, so Enter inserts a newline); the popup sets the key contexts `CompletionOpen` and `CompletionSelected` (Task 1b), so Enter and Tab keep their editor meaning without a selection, stale-result rule (step 6), the popup per DESIGN.md :610 (`uniform_list`, ≤ 12 visible rows, ≤ 200 items, detail pane after 75 ms rest, accept keys ignored 75 ms after a content change), accept (Enter replaces `replace`, Tab replaces the whole identifier) as one `input.complete` undo group applied at every cursor sharing the prefix, re-trigger after an inserted `.`, dismissal rules (step 10), AccessKit: listbox + active descendant + polite announcement "n suggestions".
- [ ] **Step 1: Write the failing tests** (UI-EDIT-16 test cases 1–7 plus):
```rust
#[gpui::test] fn prefix_match_is_preselected_and_enter_inserts(cx: &mut TestAppContext) { /* "SELECT * FROM us|" + fake [users, user_settings] preselect users → "SELECT * FROM users" */ }
#[gpui::test] fn weak_match_opens_without_selection_and_enter_is_a_newline(cx: &mut TestAppContext) {}
#[gpui::test] fn typing_refilters_without_a_new_request(cx: &mut TestAppContext) { /* request counter unchanged after "use" */ }
#[gpui::test] fn tolerant_tier_finds_musteri(cx: &mut TestAppContext) { /* "musteri" shows müşteri_id below exact-script matches; "müş" puts it in the exact tier */ }
#[gpui::test] fn stale_result_only_extends_the_prefix(cx: &mut TestAppContext) { /* result for v5 applied at v7 after "s","e"; dropped after a non-identifier char */ }
#[gpui::test] fn composition_start_closes_the_popup(cx: &mut TestAppContext) {}
#[gpui::test] fn dot_retriggers_after_accepting_a_schema(cx: &mut TestAppContext) {}
#[gpui::test] fn accept_is_one_undo_group_at_every_matching_cursor(cx: &mut TestAppContext) {}
#[gpui::test] fn accept_keys_ignored_75ms_after_content_changes(cx: &mut TestAppContext) {}
#[gpui::test] fn popup_flips_above_near_the_bottom_edge(cx: &mut TestAppContext) {}
#[gpui::test] fn popup_never_covers_the_production_hairline_or_capsule(cx: &mut TestAppContext) {}
#[gpui::test] fn listbox_announces_the_active_item(cx: &mut TestAppContext) {}
#[gpui::test] fn read_only_editor_never_opens_but_read_only_connection_does(cx: &mut TestAppContext) { /* EditorConfig.read_only → no popup; editable console on a read-only production connection → popup */ }
#[gpui::test] fn popup_sets_completion_key_contexts(cx: &mut TestAppContext) {}
```
- [ ] **Step 5: Commit** `feat(ui-editor): completion popup lifecycle, tiered local refilter with a Turkish-tolerant tier`.

**Review:** standard (opus). Probes: a reply landing after the editor closed; Enter stolen by a fuzzy-only match; the tolerant tier outranking an exact match; a key binding firing during composition.

### Task 9: Lexer carries (W1)

> **v3:** the EOL half has shipped (`sql-split/src/splitter.rs:896-917`: DELIMITER `delimiter_arg` to `line_end`, line commands such as `source` and dot commands to `line_end`; `client.rs:20`, `:210`, test `:326`). Record those lines, keep `delimiter_argument_ends_at_eol` and `sqlite_dot_command_argument_ends_at_eol` as regression tests (they should pass at once; say so in the report), and implement only `bom_after_client_command_is_trivia` and `mysql_procedure_begin_end_under_delimiter_is_one_statement` if it fails. `StreamPolicy::Eager` (`stream.rs:132`) is not changed (PF-25).

**Files:** see T9. Tests: `crates/sql/sql-lexer/tests/client_args.rs`, `crates/sql/sql-split/tests/client.rs` (block).

**Interfaces:** First, check the m3c tip: if M3c already ends the arguments of `DELIMITER`/`source` at EOL (ledger :274), record the commit and keep only the missing cases. Produces: the arguments of `DELIMITER`, `source`/`\.` and SQLite `.cmd` lines end at the end of their line (ledger :274, :568), lexed in `sql-lexer/src/{token,relex,incremental}.rs` and split in `sql-split/src/client.rs`; a BOM after a client command lexes as whitespace-class trivia, never `Unknown`. The params carry (CALL/EXEC fragments in the proptest; the generic dialect in `params_rewrite`) is **already merged** (`cfbec23`); T9 only re-runs those tests and records the result.
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn delimiter_argument_ends_at_eol() { /* "DELIMITER $$\nSELECT 1$$" → delimiter "$$", the SELECT is one statement */ }
#[test] fn mysql_procedure_begin_end_under_delimiter_is_one_statement() {}
#[test] fn bom_after_client_command_is_trivia() {}
#[test] fn sqlite_dot_command_argument_ends_at_eol() {}
```
- [ ] **Step 5: Commit** `fix(sql-lexer): client-command arguments end at EOL; BOM after a client command`.

**Review:** standard (opus) — the splitter feeds Run; the reviewer re-runs `preview_truth`, the D-011 goldens and the M3 params proptests.

### Task 10: Corpus conversion: COMPL, JOIN, ALIAS, QUAL, INSP, FMT goldens (ALG-TEST-01) (W1)

**Files:** see T10. Tests: the three corpus runners (they fail until the features land; each row carries `status = "pending"` until its feature task flips it).

**Interfaces:** Produces one TOML row per corpus ID: `id`, `dialect`, `input` (with `┃` for the caret), `settings` overrides (e.g. JOIN-02 operand order, QUAL-02 Schema=Always), `mode` (`playground`/`script`), and `expect` written from Hacivat's specs: completion cases record the **top-3 labels in order and the preselected item** (ALG-TEST-01 edge case: order beyond 3 is ranking-tuning territory) plus the **inserted text after accepting the first item**; INSP cases the rule id, range and severity; FMT cases the spec-fixed properties now and the full output per preset as goldens Task 30 blesses, each checked line by line against SQL-FMT-01 step 3 and R-M5-19 in T30's review (R-M5-55, v3.1). Skips and divergences per R-M5-9. The rows each feature task flips are listed by id in that task (T33a, T33b, T34 for COMPL/JOIN/ALIAS/QUAL; T31, T32 for INSP; T29, T30 for FMT); the controller merges the flips in task order. A meta-test pins the counts: COMPL 50 (3 skipped; of the other 47, 5 are divergences, so 42 must pass), JOIN 17 (7 divergences, 10 must pass), ALIAS 8 (1 divergence), QUAL 6 (QUAL-06 conditional, R-M5-9), INSP 30 (the rows for the 20 v1 rules run; the rest are `v1.x-rule` skips), FMT 15 (FMT-15 skipped `dialect:mssql`).
- **Expected values fixed here** (from `alg/12`, `alg/13`; implementers make the code produce them): COMPL-05/JOIN-01 → first item `customers c ON o.customer_id = c.id` (existing first, D-056); JOIN-03 → `customers ON o.customer_id = customers.id`; JOIN-07 → `order_items oi ON s.order_id = oi.order_id AND s.line_no = oi.line_no`; JOIN-09 → `customers c ON v.customer_id = c.id`, JOIN-08 → no `customers` join item; ALIAS-03 → `c2`; COMPL-39 → `c` (R-M5-56: its input aliases the first `customers` as `c1`, so `c` is free); ALIAS-01 `oi`, -02 `c`, -04 `is2`, -05 `cu`, -06 `od`, -07 `şk`; COMPL-25 → `"MixedCase"`; COMPL-27 → `row_number() OVER (┃)`; COMPL-28 → `order_items` first; COMPL-32 → no `şehir` relation item at a FROM-less SELECT list (R-M5-58; the Turkish prefix tier is pinned in T34's `rank` unit test); COMPL-49 offers `a`, COMPL-50 does not; QUAL-01 → `public.customers`, -02 `public.customers`, -03 `customers`, -04 `c.id`, -05 `c.full_name`; FMT-09 → `SELECT ıd FROM customers`; FMT-11 idempotent; FMT-12 → only the good statement changes; FMT-13 → matrix alignment off (1,200 rows).
- [ ] **Step 1: Write the tests.**
```rust
#[test] fn corpus_meta_counts_ids_skips_and_divergences() {}
#[test] fn every_divergence_names_a_reason_and_sources() {}
#[test] fn compl_join_alias_qual_cases() { /* runs every non-skipped, non-pending row; the gate requires 0 pending */ }
#[test] fn insp_cases_for_the_twenty_rules() {}
#[test] fn fmt_cases() {}
```
- [ ] **Step 5: Commit** `test(sql-testkit): COMPL/JOIN/ALIAS/QUAL/INSP/FMT corpus as Hacivat goldens with skips and divergences`.

**Review:** standard (opus) — the reviewer checks every expectation against its cited spec line, not against "what seems reasonable".

### Task 11: Inactive-window IME blur (UI-EDIT-12; M0 gap 2) (W1, gpui)

> **v3 (R-PO-IME-1, 2026-11-28):** the manual IME checklist is no longer a gate item. Step 4's PO re-run of rows 5a/5b is dropped; the scripted IME traces in CI are the evidence. The fork patch and the local fallback stay as written (GPUI rev `e9dd32a4`, `Cargo.toml:30-31`; the named manifest exception stands).

**Files:** see T11. Tests: `crates/ui/hacivat-ui-editor/tests/ime_view.rs` (block), `docs/benchmarks/m0-ime-checklist.md` row update.

**Interfaces:** A fork patch so that moving focus while the window is inactive ends the composition (GPUI delivers no blur there, `crates/gpui/src/window.rs:3773-3777` at the research pin). If the fork patch cannot be made safely, the editor ends the composition locally on the next `window_activated` and records the limit (M3a T27 "platform-dropped composition ended locally" precedent).
- [ ] **Step 1: Write the failing tests.**
```rust
#[gpui::test] fn focus_move_in_an_inactive_window_ends_the_composition(cx: &mut TestAppContext) {}
#[gpui::test] fn no_text_is_doubled_when_the_window_reactivates(cx: &mut TestAppContext) {}
```
- [ ] **Step 4 extra:** the PO re-runs rows 5a/5b of the IME checklist (Kotoeri, Pinyin, Korean 2-Set) on the build (the M3 F4 precedent).
- [ ] **Step 5: Commit** `fix(ime): end a composition when focus moves while the window is inactive`.

**Review:** standard (opus) + PO manual row.

## W2: grammars, incremental reparse, formatter core, editor surfaces

**Common to Tasks 13–17 (the grammars; 14 is split into 14a and 14b).** Each task owns its `.ungram` fragment, its grammar modules and its rows of the dialect dispatch table. Each one: (a) writes **Tolerant** rules with recovery sets, (b) marks required children for **Strict**, (c) maps every statement head it parses to a `StmtKind`, (d) adds ≥ 1 golden CST (a text dump through `sql-testkit`'s golden runner; no `insta` crate) per construct in the per-dialect matrix of `alg/11` :136-142, (e) adds its constructs to the dialect's fuzz dictionary, (f) passes `lossless_property` and `strict_rejects_every_repaired_tree` for its dialect, (g) adds **only dialect-specific nodes** in its own fragment (a change to a shared rule of `core.ungram` is a named exception the controller serialises, GC "Grammar sources"), (h) fills its dialect's `parse_fragment` golden (T13, T15, T17) and `statement_head` rows (T14b, T16, T17) where its task says so. Anything outside its list stays `UNKNOWN_STMT` (Tolerant) and fails Strict. Grammar facts come from vendor documentation (Inferred, `alg/11` :193); the dialect differentials (Tasks 19, 20) are the check.

### Task 13: PostgreSQL grammar: queries, expressions, types (SQL-PARSE-02 PG, P1) (W2)

**Files:** see T13. Tests: `crates/sql/sql-parser/tests/pg_query.rs`, goldens `tests/golden/pg/query/*.txt`.

**Scope:** full SELECT (DISTINCT ON, LATERAL, WINDOW, FETCH FIRST … WITH TIES, FOR UPDATE/NO KEY UPDATE/SHARE/KEY SHARE with NOWAIT/SKIP LOCKED, TABLESAMPLE, VALUES, TABLE, set operations, ORDER BY … USING, GROUPING SETS/ROLLUP/CUBE), WITH [RECURSIVE] incl. data-modifying CTE bodies (delegating to T14a's DML entries through the dispatch table), PG expressions (`::`, `[ ]` subscripts and slices, `ARRAY[`/`ARRAY(`, `ROW(`, `OPERATOR(schema.op)`, custom operators at the "other operator" level, JSON operators, `IS [NOT] DISTINCT FROM`, `AT TIME ZONE`, `COLLATE`, `ANY/ALL/SOME`, `FILTER`, `WITHIN GROUP`, `OVER`, string continuation `'a'\n'b'` as one literal with an error for same-line continuation, typed literals `DATE '…'`, `$n` params), special forms (`EXTRACT`, `SUBSTRING … FROM … FOR`, `TRIM`, `POSITION`, `OVERLAY`, `CAST`), type names (`double precision`, `timestamp with time zone`, arrays, `%TYPE` is UNKNOWN).
- [ ] **Step 1: Write the failing tests** (cases from `alg/11` PARSE-02/-03 PG rows and `alg/12` RES-01 tests, as parse goldens):
```rust
#[test] fn string_continuation_needs_a_newline() { /* 'a'\n'b' → one LITERAL, two tokens, no error; 'a' 'b' → StringContinuationNeedsNewline */ }
#[test] fn select_with_no_target_list_is_valid_pg() { /* "SELECT FROM t" */ }
#[test] fn select_star_from_nothing_leaves_an_empty_slot() { /* "SELECT * FROM " → FROM_ITEM missing + error (completion relies on it) */ }
#[test] fn colon_space_colon_is_not_a_cast() { /* "a: :int" */ }
#[test] fn operator_syntax_and_custom_operators() {}
#[test] fn lateral_derived_and_function_items() {}
#[test] fn every_alg11_pg_dql_construct_has_a_golden() {}
#[test] fn locking_clause_variants() {}
#[test] fn fragment_golden_pg() { /* parse_fragment("a::int > 1 AND b IS DISTINCT FROM c", Expr) Ok; "x" ORDER BY list with USING Ok (P-2) */ }
```
- [ ] **Step 5: Commit** `feat(sql-parser): PostgreSQL queries, expressions and type names`.

**Review:** security-sensitive (Strict feeds the PG cross-check). Probes: a construct accepted by Strict that libpg_query rejects (feed the T19 harness early with the probes); `::` after a subscript; deeply nested `ARRAY[`.

### Task 14a: PostgreSQL grammar: DML (W2)

**Files:** see T14a. Tests: `crates/sql/sql-parser/tests/pg_dml.rs`, goldens.

**Scope:** INSERT (… OVERRIDING, ON CONFLICT DO NOTHING/UPDATE with `excluded`, RETURNING incl. PG 18 `OLD`/`NEW` gated by server version), UPDATE (… FROM, WHERE CURRENT OF, RETURNING), DELETE (… USING), MERGE (WHEN [NOT] MATCHED [BY SOURCE|TARGET], THEN DELETE/INSERT/UPDATE/DO NOTHING). These are the entries that T13's data-modifying CTE bodies call through the dispatch table.
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn returning_old_new_only_from_pg18() { /* server 17 → error; 18 → ok */ }
#[test] fn merge_branches_each_parse() {}
#[test] fn on_conflict_do_update_sees_excluded() {}
#[test] fn delete_using_and_update_from() {}
#[test] fn every_alg11_pg_dml_construct_has_a_golden() {}
```
- [ ] **Step 5: Commit** `feat(sql-parser): PostgreSQL INSERT, UPDATE, DELETE and MERGE`.

**Review:** security-sensitive (Strict feeds the PG cross-check). Probe: a writing CTE body that Strict accepts with a different `StmtKind` than libpg_query's.

### Task 14b: PostgreSQL grammar: DDL, utility statements, supported kinds, statement heads (W2)

**Files:** see T14b. Tests: `crates/sql/sql-parser/tests/{pg_ddl,pg_utility,pg_head}.rs`, goldens.

**Scope:** the DDL heads of R-M5-10's list (CREATE TABLE with column constraints, table constraints, PARTITION BY, INHERITS, LIKE, AS query; CREATE VIEW/MATVIEW, INDEX [CONCURRENTLY], SCHEMA (with elements), SEQUENCE, TYPE (enum/composite), DOMAIN, FUNCTION/PROCEDURE header with the body as one string token (D-04), TRIGGER, EXTENSION, POLICY; ALTER TABLE common subcommands: ADD/DROP/ALTER COLUMN (TYPE … USING), ADD/DROP CONSTRAINT, RENAME, SET SCHEMA, OWNER; DROP … [IF EXISTS] [CASCADE]; TRUNCATE; COMMENT); utilities (SET/RESET/SHOW, BEGIN/START/COMMIT/ROLLBACK/SAVEPOINT/RELEASE, EXPLAIN with option lists, COPY incl. `(query)`, CALL, DO, LOCK, VACUUM/ANALYZE, GRANT/REVOKE, PREPARE/EXECUTE/DEALLOCATE, DECLARE/FETCH/CLOSE, LISTEN/UNLISTEN/NOTIFY, DISCARD, REFRESH MATERIALIZED VIEW). Produces `corpus/differential/pg_supported_kinds.toml` (R-M5-10's list ↔ `StmtKind`), **frozen at this task's review** (controller-approved; E5), and the PG rows of `statement_head` (P-3).
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn function_body_is_one_string_token() { /* FX-SPLIT-PG-02 */ }
#[test] fn explain_analyze_option_spellings_parse() { /* ANALYZE, ANALYZE true|on|1|yes inside a list */ }
#[test] fn unsupported_utility_is_unknown_stmt_and_strict_fails() { /* "CREATE SUBSCRIPTION …" */ }
#[test] fn supported_kinds_table_matches_stmt_kinds() {}
#[test] fn pg_statement_head_reads_name_args_returns() { /* "CREATE OR REPLACE FUNCTION app.f(a int, OUT b text) RETURNS SETOF t AS $$…$$" → kind Function, or_replace, app.f, 2 args, returns range */ }
#[test] fn pg_trigger_head_has_its_table() {}
#[test] fn head_of_two_statements_is_none() {}
```
- [ ] **Step 5: Commit** `feat(sql-parser): PostgreSQL common DDL and utility statements; supported kinds; statement heads`.

**Review:** security-sensitive (as T13). Probes: a supported kind whose `StmtKind` mapping differs from libpg_query's node (feed the T19 harness early); `pg_supported_kinds.toml` changed after the review without a ruling.

### Task 15: MySQL/MariaDB grammar: queries and DML (SQL-PARSE-02 MySQL, P3) (W2)

**Files:** see T15. Tests: `crates/sql/sql-parser/tests/mysql_query.rs`, goldens.

**Scope:** SELECT (`STRAIGHT_JOIN`, index hints `USE/FORCE/IGNORE INDEX`, optimizer hints `/*+ … */` as hint trivia attached to their keyword, `INTO @v`/`OUTFILE`/`DUMPFILE`, `FOR UPDATE`/`FOR SHARE`/`LOCK IN SHARE MODE`, `WITH ROLLUP`, `LIMIT a, b`), comma-join precedence lower than JOIN (`alg/12` RES-01 matrix), MySQL expressions per the T4b table incl. `:=`, `<=>`, `DIV`, `MOD`, `XOR`, `SOUNDS LIKE`, `MEMBER OF`, `REGEXP`, `BINARY`, `INTERVAL`, `_utf8mb4'…'` introducers, `COLLATE`, `@`/`@@` variables, `sql_mode` overrides (`ANSI_QUOTES` decides `"…"`); DML: INSERT/REPLACE (… SET, … SELECT, … VALUES ROW(), `ON DUPLICATE KEY UPDATE` with `VALUES(col)` and row alias `AS new` ≥ 8.0.19), INSERT IGNORE, multi-table UPDATE/DELETE (`DELETE a FROM a JOIN b`, `DELETE FROM a USING a JOIN b`), `UPDATE … ORDER BY … LIMIT`; MariaDB: `RETURNING` on INSERT/DELETE/REPLACE, `NEXT VALUE FOR`, `FOR SYSTEM_TIME` (parsed, Strict marks it `classifier_unsupported` so the classifier denies, P-M3b-8), `/*M!` executable comments (lexer views as M3).
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn comma_join_binds_looser_than_join() { /* "a, b JOIN c ON a.x" → ON cannot see a (error) */ }
#[test] fn ansi_quotes_switches_double_quote_meaning() {}
#[test] fn on_duplicate_key_row_alias_from_8_0_19() {}
#[test] fn mariadb_returning_only_on_mariadb() {}
#[test] fn system_time_is_classifier_unsupported() {}
#[test] fn hints_stay_attached_to_their_keyword() {}
#[test] fn fragment_golden_mysql() { /* parse_fragment with ANSI_QUOTES on and off (P-2) */ }
```
- [ ] **Step 5: Commit** `feat(sql-parser): MySQL and MariaDB queries and DML`.

**Review:** security-sensitive (this grammar becomes the MySQL classifier's primary parser).

### Task 16: MySQL/MariaDB grammar: DDL, utility, compound statements (W2)

**Files:** see T16. Tests: `crates/sql/sql-parser/tests/{mysql_stmt,mysql_head}.rs`, goldens.

**Scope:** CREATE/ALTER/DROP TABLE (column options, `AUTO_INCREMENT`, `GENERATED ALWAYS AS`, table options, partitions as one opaque clause), VIEW, INDEX, DATABASE/SCHEMA, TRIGGER/PROCEDURE/FUNCTION/EVENT with bodies **inline** (compound statements `BEGIN … END`, `DECLARE`, `IF/CASE/LOOP/WHILE/REPEAT`, handlers, labels) under a client `DELIMITER` (T9) or as a single statement; RENAME, TRUNCATE; SHOW (all forms as one node with a kind), DESCRIBE/DESC/EXPLAIN [FORMAT=…] [ANALYZE], USE, SET (SESSION/GLOBAL/PERSIST/`@`/`@@`/NAMES/CHARACTER SET/TRANSACTION), START TRANSACTION [READ ONLY]/BEGIN/COMMIT/ROLLBACK/SAVEPOINT/XA, LOCK/UNLOCK TABLES, HANDLER, PREPARE/EXECUTE/DEALLOCATE, CALL, DO, LOAD DATA, GRANT/REVOKE/CREATE USER/ROLE, KILL/FLUSH/RESET/PURGE/INSTALL (admin heads parsed for kind only); MariaDB `BEGIN NOT ATOMIC` (kind `ProceduralCode`), `CREATE SEQUENCE`, `sql_mode=ORACLE` → every statement `UNKNOWN_STMT` (unsupported, deny). Also the MySQL/MariaDB rows of `statement_head` (P-3, `grammar/mysql/head.rs`): `CREATE [OR REPLACE] [ALGORITHM=…] [DEFINER=…] VIEW`, `FUNCTION`/`PROCEDURE` (name, parameters with `IN/OUT/INOUT`, `RETURNS`), `TRIGGER … ON <table>`.
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn procedure_body_under_delimiter_parses_inline() {}
#[test] fn show_forms_have_kinds() { /* SHOW TABLES, SHOW FULL COLUMNS FROM t LIKE 'a%', SHOW PROCESSLIST */ }
#[test] fn admin_heads_are_kind_only_and_strict_accepts_them() {}
#[test] fn oracle_mode_is_unsupported() {}
#[test] fn mysql_statement_head_reads_view_function_trigger() { /* "CREATE DEFINER=`a`@`%` TRIGGER tr BEFORE INSERT ON app.t FOR EACH ROW …" → Trigger, tr, trigger_table app.t */ }
```
- [ ] **Step 5: Commit** `feat(sql-parser): MySQL and MariaDB DDL, utility and compound statements`.

**Review:** security-sensitive.

### Task 17: SQLite grammar (SQL-PARSE-02 SQLite, P3) (W2)

**Files:** see T17. Tests: `crates/sql/sql-parser/tests/{sqlite,sqlite_head}.rs`, goldens.

**Scope:** SELECT (window, `INDEXED BY`/`NOT INDEXED`, VALUES, set operations, WITH [RECURSIVE]); INSERT [OR REPLACE|IGNORE|…], UPSERT (`ON CONFLICT … DO UPDATE` with `excluded`), REPLACE, UPDATE [OR …] … FROM (≥ 3.33), DELETE, RETURNING (≥ 3.35, version-gated); CREATE TABLE (… WITHOUT ROWID, STRICT, generated columns), VIEW, INDEX, TRIGGER (body inline), VIRTUAL TABLE (module args opaque); ALTER TABLE (RENAME, ADD/DROP/RENAME COLUMN); DROP; PRAGMA (read and assignment forms), ATTACH/DETACH, VACUUM [INTO], REINDEX, ANALYZE, BEGIN [DEFERRED|IMMEDIATE|EXCLUSIVE]/COMMIT/END/ROLLBACK/SAVEPOINT/RELEASE; SQLite expressions (`||` above `*`, `GLOB`, `MATCH`, `REGEXP`, `IS [NOT]`, `IS [NOT] DISTINCT FROM`, `==`, `->`, `->>`, `COLLATE`), select alias visible in WHERE (resolver delta, T21); the SQLite rows of `statement_head` (P-3: `CREATE [TEMP] VIEW`, `CREATE TRIGGER … ON <table>`) and the SQLite `parse_fragment` golden (P-2).
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn returning_gated_by_version() {}
#[test] fn pragma_read_and_assign_forms() {}
#[test] fn trigger_body_statements_are_children() {}
#[test] fn update_from_gated_by_3_33() {}
#[test] fn sqlite_statement_head_reads_view_and_trigger() {}
#[test] fn fragment_golden_sqlite() {}
```
- [ ] **Step 5: Commit** `feat(sql-parser): SQLite grammar`.

**Review:** security-sensitive.

### Task 18: Incremental per-statement reparse, the shared green cache, the worker on the parse pool (SQL-PARSE-04 statement level; R-M5-5, R-M5-25) (W2, gpui)

> **T1a carry (N8):** Probe-mode parses (completion, one marker per request) never use the `GreenCache`: their key holds the marker, so they would only evict useful entries. A hit compares the entry's text byte for byte (`GreenCache::get(&key, text)`, N2), so the cache must be given the statement text, not only its key.

> **v3:** the real spawn path is `SqlLanguageService::open` (`hacivat-sql-editor/src/service.rs:493`) → `cx.background_executor().spawn(worker::run(…))` (`:510`; `worker.rs:290`); the preview task (`:518`, `worker.rs:327`) never parses. Parsing must not delay the analysis the band and Run read: the worker publishes the M3 analysis first and the `DocSyntax` after it (a test: `parsing_never_delays_the_preview_landing`). `fast.rs` is untouched (GC).

**Files:** see T18. Tests: `crates/sql/sql-parser/tests/incremental.rs`, `crates/app/hacivat-sql-editor/tests/worker.rs` (block).

**Interfaces:** Consumes M3's `SqlDocument::apply` resplit (`changed`, `moved` items keyed by `StmtKey`, SPLIT-05), T4a's `ParsePool`. Produces `DocSyntax { items: Vec<StmtSyntax{ key, range, green: Option<GreenNode>, errors }> }`, `reparse_document(&mut DocSyntax, &ResplitResult, &DialectCtx, &GreenCache)` (moved items keep their green node; changed items: cache hit → reuse, else statement-level reparse; error merge), `GreenCache` (`Arc`-shared, `lru` 2,048, key `(dialect, lex modes, XXH3-128 of the text)` with the crate M4 picked), scheduling hooks (viewport statements first; the worker publishes trees progressively), and the large-file rule (R-M5-16: tier ≥ 2 → viewport-only parse). The M3 worker (named lines in `worker.rs`) holds the `DocSyntax` and **submits its parses to the parse pool and awaits the reply**; it never parses on a GPUI executor thread or on the UI thread. Until Task 36 creates the app's pool, the worker owns a pool of its own (one thread), handed over in Task 36.
- [ ] **Step 1: Write the failing tests** (`alg/11` PARSE-04 cases):
```rust
#[test] fn typing_inside_one_statement_reparses_one() {}
#[test] fn inserting_a_semicolon_splits_into_two() {}
#[test] fn deleting_a_semicolon_merges() {}
#[test] fn inserting_a_line_above_moves_without_reparsing() { /* parse counter unchanged */ }
#[test] fn identical_statements_share_one_green_node() {}
#[test] fn undo_hits_the_cache() {}
#[test] fn tier_two_documents_parse_only_the_viewport() {}
#[gpui::test] fn worker_never_parses_on_the_ui_thread(cx: &mut TestAppContext) { /* thread-id assertion */ }
#[gpui::test] fn worker_parses_only_on_a_big_stack(cx: &mut TestAppContext) { /* on_big_stack() recorded true for every parse */ }
#[gpui::test] fn deep_nesting_through_the_worker_path_does_not_overflow(cx: &mut TestAppContext) { /* the real path: SqlLanguageService::open → service.rs:441 spawn → worker → pool; "(" × 10_000 and CASE-in-args-in-subquery × 10_000 → TooDeep error item; the test process is alive and L1 highlight still answers */ }
```
- [ ] **Step 5: Commit** `feat(sql-parser): per-statement incremental reparse with a shared green cache; worker parses on the big-stack pool`.

**Review:** standard (opus). Probe: a parse call reachable from the worker that does not go through the pool.

### Task 29: Formatter core: Doc IR, printer, safety verification, keyword-case normaliser; libpg_query job priorities (SQL-FMT-01 steps 2, 6–9; FMT-02; FMT-03; R-M5-28) (W2)

> **T1a carry (N11):** libpg_query calls always run on its own thread (`sql-oracle-pg/src/stack.rs`, stderr redirection serialises them), even when the caller is already on a big stack (a pool job): `on_parser_stack` runs inline only when called from inside a libpg_query job. The priority queue keeps that: a pool job that needs libpg_query waits on the oracle's queue, so a formatting or diagnostics job must never hold the pool thread a classification needs.

> **v3:** the queue to replace is the single FIFO `QUEUE: Mutex<Option<Sender<Job>>>` (`sql-oracle-pg/src/stack.rs:36`); keep `on_parser_stack` (`:54`) and `MAX_ORACLE_NESTING = 256` (`:27`). `fingerprint` and `analyse` are `tree.rs:76`, `:104`; `split_with_parser` is `split.rs:251`.

**Files:** see T29. Tests: `crates/sql/sql-fmt/tests/{doc,print,verify,token_case}.rs`, `crates/sql/sql-oracle-pg/tests/priority.rs`.

**Interfaces:** Produces the Doc primitives (`Text`, `Space`, `Line`, `SoftLine`, `HardLine`, `Group`, `Indent`, `Align`, `IfBreak`, `Fill`, `LineSuffix`, `BreakParent`, `AlignGroup`/`AlignCell`), the Wadler/Leijen printer (bounded `fits`, `LineSuffix` flushed before newlines, trailing whitespace trimmed, the file's dominant EOL kept), `needs_space`/`needs_newline` tables per dialect, minimal-edit diffing (whitespace runs and keyword tokens only), `verify::check` (re-lex; non-trivia token kinds and texts equal except ASCII case of keywords; comment multiset; line comments followed by a newline; PG adjacent strings separated by a newline; client-command lines intact; **PG libpg_query fingerprint equal** via `sql-oracle-pg`; idempotency up to 6 passes), and `normalize_keywords` (FMT-03: reserved words only; not after `AS`/`.`, not before `.`/`(` where the dialect allows reserved function names; never inside executable comments/hints; ClickHouse whitespace only). Also the **libpg_query job queue** of R-M5-28 (named exception in `sql-oracle-pg/src/stack.rs`): `OraclePriority` classify > fix verify > format > diagnostics; diagnostics and refinement jobs coalesced per statement and dropped when their version is stale; format jobs yield between statements; existing M3 callers are `Classify`.
- [ ] **Step 1: Write the failing tests** (`alg/13` FMT-02/-03 cases):
```rust
#[test] fn minus_minus_never_becomes_a_comment() { assert!(matches!(check("SELECT 1 - -1", "SELECT 1 --1", &pg(), AllowedChanges::KeywordCaseOnly), Err(VerifyError::NotTokenEquivalent { .. }))); }
#[test] fn joined_line_comment_is_caught() {}
#[test] fn dropped_block_comment_is_comment_lost() {}
#[test] fn continuation_newline_is_kept() { /* joining 'a'\n'b' → FingerprintChanged */ }
#[test] fn dollar_dollar_glued_to_a_word_is_caught() { /* "a $1" → "a$1" */ }
#[test] fn token_case_leaves_nonreserved_words() { /* "select name, type from t" → "SELECT name, type FROM t" */ }
#[test] fn token_case_after_as_is_untouched() { /* "select 1 as select" → "SELECT 1 AS select" */ }
#[test] fn token_case_is_ascii_under_tr_tr() { /* FMT-10 */ }
#[test] fn printer_is_deterministic_and_keeps_crlf() {}
#[test] fn alignment_uses_display_width() { /* ğ ş ı İ ç ö ü, East Asian wide = 2, combining = 0 */ }
#[test] fn classify_job_overtakes_queued_format_jobs() { /* sql-oracle-pg/tests/priority.rs: 200 queued format jobs, then a classify job → it runs next */ }
#[test] fn stale_diagnostics_jobs_are_dropped() {}
```
- [ ] **Step 5: Commit** `feat(sql-fmt): Doc IR, Wadler printer, token-equivalence verification, keyword-case normaliser`.

**Review:** security-sensitive (a formatter that changes semantics changes what Run sends). Probes: every `needs_space` pair removed one at a time must make a verify test fail; a fingerprint check skipped when libpg_query is unavailable (must fail closed: no format); a classify job that waits behind format jobs.

### Task 8: Diagnostics field, gutter column, scrollbar markers and the hover card (UI-EDIT-18 editor half) (W2, gpui)

> **v3 (GC "Frames, layers and focus"):** the gutter already draws M4b's host line marks (the secret-key glyph, `line_marks.rs`, `marks.rs`; ADR 0007 `## m4b-t17`, `## m4b-t21` for the ▶ over a key) and the fold chevrons (`fold_gutter.rs`); the diagnostics column is laid out beside them, never over them (test `diagnostics_column_never_covers_a_secret_mark_or_the_run_glyph`). The hover card is an editor-owned overlay like the completion popup: side chosen once, `.occlude()`, keyboard stays in the editor on `editor.show_info`; a second `editor.show_info` moves focus into the card (its **Apply fix** button), and Escape or closing returns focus to the editor (`focus_home`, never the window root). It uses its own delay (R-M5-14), not `Tip` (`popover.rs:402`, GPUI's delay). Tests add `hover_focus_returns_to_the_editor_on_escape_and_on_close` and `hover_side_is_chosen_once`.

**Files:** see T8. Tests: `crates/ui/hacivat-ui-editor/tests/{diagnostics_view,hover_card}.rs` (fake service).

**Interfaces:** Consumes T1b, T2 (approved mocks). Produces `DiagnosticsField { by_source: [AnchorSet<DiagId>; DiagSource::COUNT] /* indexed by DiagSource as usize; no enum-map crate */, items: SlotMap<DiagId, EditorDiagnostic> }` with content anchors (TrackDel), replace-per-source-per-statement pushes, the typing deferral (R-M5-13), presentation (wavy/dotted/faded per severity; highest severity per row in a narrow gutter column left of the line numbers; scrollbar markers; folded-header error badge), next/previous problem (`editor.next_problem`/`prev_problem`: F8/Shift+F8, datagrip preset F2/Shift+F2; unfold, centre), "Show problem" (keyboard), limits (1,000 per document, 20 squiggle runs per line), the stale state (dimmed, "edited since execution"), and a generic **hover card** (title, rows of label/code spans, a source line, one action button, max 3-line verbatim user text; opens per R-M5-14; AccessKit tooltip; keyboard-reachable).
- [ ] **Step 1: Write the failing tests** (UI-EDIT-18 cases 1, 3, 5 plus):
```rust
#[gpui::test] fn parse_error_waits_while_the_caret_is_in_the_statement(cx: &mut TestAppContext) { /* "SELECT * FRM t": none while inside; on moving to the next line the squiggle appears within one frame */ }
#[gpui::test] fn edit_marks_an_execution_error_stale(cx: &mut TestAppContext) {}
#[gpui::test] fn five_thousand_warnings_render_one_thousand(cx: &mut TestAppContext) {}
#[gpui::test] fn next_problem_unfolds_and_centres(cx: &mut TestAppContext) {}
#[gpui::test] fn zero_length_error_at_eof_draws_one_cell(cx: &mut TestAppContext) {}
#[gpui::test] fn hover_opens_after_500ms_and_closes_on_typing(cx: &mut TestAppContext) {}
#[gpui::test] fn hover_is_reachable_by_keyboard_and_accesskit(cx: &mut TestAppContext) {}
#[gpui::test] fn no_red_except_errors(cx: &mut TestAppContext) { /* Hue Is Meaning */ }
```
- [ ] **Step 5: Commit** `feat(ui-editor): diagnostics field with deferral and stale state, problem gutter, scrollbar markers, hover card`.

**Review:** standard (opus).

### Task 12a: Replace (UI-EDIT-22 replace half) (W2, gpui)

> **v3:** the find bar is `hacivat-app/src/console/find_bar.rs` (find only today). The replace row lives there; `editor.replace_all` binds in the new `FindBar` context (Task 1b). The find bar keeps the R-DF-8 rule: adding the replace row grows the bar away from the focused field.

**Files:** see T12a. Tests: `crates/ui/hacivat-ui-editor/tests/replace.rs`, `crates/app/hacivat-app/tests/find_bar.rs` (block).

**Interfaces:** Replace extends M3c's find (`FindMatcher`, off-thread steps): replace next, replace all as **one undo group**, regex groups `$1` in regex mode only, Turkish-tolerant matching per D-074 (the find's own rule), preserve-case off by default; refuses in read-only **editors** (`EditorConfig.read_only`). Chords per R-M5-18 (`editor.replace`, `editor.replace_all`).
- [ ] **Step 1: Write the failing tests.**
```rust
#[gpui::test] fn replace_all_is_one_undo_group(cx: &mut TestAppContext) {}
#[gpui::test] fn replace_all_runs_off_the_ui_thread_on_20mb(cx: &mut TestAppContext) { /* UI share ≤ 2 ms per keystroke, as T33 measured find */ }
#[gpui::test] fn tolerant_replace_only_for_tr(cx: &mut TestAppContext) {}
#[gpui::test] fn regex_groups_only_in_regex_mode(cx: &mut TestAppContext) {}
#[gpui::test] fn replace_refused_in_a_read_only_editor(cx: &mut TestAppContext) {}
```
- [ ] **Step 5: Commit** `feat(ui-editor): replace and replace all`.

**Review:** standard (opus).

## W3: differentials, resolution, the own classifier backend, L2 and folds, soft wrap, boundary refinement

### Task 19: PostgreSQL accept/reject and kind differential vs libpg_query (P1 exit; spec §6 M5 exit 4) (W3)

**Files:** see T19. Tests: `crates/sql/sql-testkit/tests/pg_accept_differential.rs` (feature `differential`, nightly `sql-differential`).

**Interfaces:** Consumes T13, T14a, T14b, M3's differential harness (`sql-testkit/src/differential/mod.rs`, the psql-segment logic), `sql_oracle_pg::{split_with_parser, analyse}`. Produces: for every statement of the corpus (REL_17_2 and the PG 18 tag, R-M5-10): libpg_query's verdict (parses or not; top-level node kind) vs ours (Strict `validate_strict` Ok/Err; `StmtKind`), bucketed into **agree-accept**, **agree-reject**, **we-accept-they-reject** (the dangerous bucket), **we-reject-they-accept**, **unsupported kind** (excluded from the 98 %), **not comparable** (psql meta segments, as M3). Reported: `rate_supported = (agree-accept + agree-reject) / supported` (gate ≥ 980 ‰) with the **size of the supported denominator**, `rate_all`, and the **kind-agreement rate over every agree-accept statement of both tags**, which must be **100 %** before Task 26 starts (R-M5-6: a kind mismatch denies in every profile). Every disagreeing statement is listed in a pinned TSV (file, byte range, FNV-1a hash; no corpus text committed, as M3); a statement moving buckets fails the test. The SAFE-06 corpus is run too: **100 %** agreement there (`alg/11` PARSE-02 test 10). Also: the nightly `m5-fuzz` workflow (schedule + `workflow_dispatch`) starts running `parse_pg`, `parse_mysql`, `parse_sqlite` and `format_roundtrip` when this task merges (E12 counts 7 days from here).
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] #[cfg(feature = "differential")] fn pg_accept_reject_matches_libpg_query() { let r = run(TAG_17); assert!(r.rate_supported_permille() >= 980, "{}", r.summary()); }
#[test] #[cfg(feature = "differential")] fn pg18_corpus_too() {}
#[test] #[cfg(feature = "differential")] fn we_never_accept_what_libpg_rejects_on_safe06() {}
#[test] #[cfg(feature = "differential")] fn kinds_agree_on_every_agree_accept_statement() { /* both tags; each exception fixed or mapped in own_kinds.toml before T26; the listing must be empty */ }
#[test] #[cfg(feature = "differential")] fn disagreement_listings_are_pinned() {}
#[test] #[cfg(feature = "differential")] fn report_shows_the_supported_denominator_and_rate_all() {}
#[test] fn rate_definition_excludes_only_unsupported_and_not_comparable() { /* unit test of the bucket arithmetic */ }
```
- [ ] **Step 5: Commit** `test(sql-testkit): PostgreSQL accept/reject and kind differential vs libpg_query; nightly parser fuzz`.

**Review:** security-sensitive. Probes: a statement counted "unsupported" that our parser actually accepts (it must count); the dangerous bucket non-empty on SAFE-06; a kind exception "fixed" by widening the mapping instead of the grammar.

### Task 20: MySQL, MariaDB and SQLite parse differential vs the real servers (R-M5-20) (W3, Docker)

**Files:** see T20. Tests: `crates/core/hacivat-exec/tests/docker_m5_parse_oracle.rs` (P-M3b-13: Docker tests of SQL behaviour live here).

**Interfaces:** Consumes T15–T17, `sql_safety::second_opinion::opinion` (T23's seam; until T23 merges it is the fail-closed stub, so the run compares with the server only and adds the sqlparser column later), Task 1d's oracle verdicts. Produces: per engine (mysql80, mysql84, mariadb 10.6/10.11/11.4, SQLite bundled), over `sql-testkit/corpus/parse/<engine>/*.sql` (Hacivat-authored statements per construct of T15–T17, the M3 read corpus, the SAFE-06 rows, the `known_gaps.toml` rows), three verdicts — ours (Strict), the server's (MySQL/MariaDB by the method Task 1d (iii) chose: 1064 means "rejects", any other answer "accepts", **the kinds that answer 1295 are "not comparable" and counted separately**; SQLite by the discriminator of Task 1d (ii), or sqlparser + the hand-checked list if the spike found none), sqlparser's — with the same buckets and pinned listings as T19. Gate bar: ≥ 980 ‰ agreement with the server on supported kinds per engine, with the comparable denominator reported; 0 statements where we accept and the server rejects on the SAFE-06 rows. The C-P4 conformance item (sqlparser acceptance gaps) is reported from the same run. The corpora also feed `interim_verdicts.tsv` (Task 26).
- [ ] **Step 1: Write the failing tests.**
```rust
#[tokio::test] #[ignore = "docker"] async fn mysql_parse_agrees_with_the_server() {}
#[tokio::test] #[ignore = "docker"] async fn mariadb_parse_agrees_with_the_server() {}
#[tokio::test] #[ignore = "docker"] async fn sqlite_parse_agrees_with_prepare() { /* or with sqlparser + hand list, per Task 1d (ii); the test name and E7 say which */ }
#[tokio::test] #[ignore = "docker"] async fn prepare_is_never_executed() { /* side channel: no table, row or variable changes after the corpus */ }
#[tokio::test] #[ignore = "docker"] async fn unsupported_ps_kinds_are_not_comparable_and_listed_per_version() {}
#[tokio::test] #[ignore = "docker"] async fn no_prepared_statement_is_left_in_the_session() {}
#[tokio::test] #[ignore = "docker"] async fn sqlparser_gaps_are_listed() { /* C-P4 */ }
```
- [ ] **Step 5: Commit** `test(exec): MySQL, MariaDB and SQLite parser differential against the servers' own parsers`.

**Review:** security-sensitive. Probes: a statement the server cannot prepare counted as "accept"; the session left with a prepared statement; an SQLite name error counted as a syntax reject.

### Task 21: Scopes, tri-state resolution and `QueryShape` (SQL-RES-01, -03; P-1) (W3)

> **v3 (R-M5-33):** relation search order for unqualified names comes from `CatalogView::search_path()` (M4's PG `pg_temp`/`pg_catalog`/`$user` placement, `hacivat-meta/src/search_path.rs`), overridden only by in-file effects from Task 22 in Script mode. `sql-resolve` does not re-implement the PG matrix; `search_path_picks_app_users_then_public_after_drop` runs over a `MemCatalog` that answers `search_path()`. SQLite `temp → main → attached` needs attached schemas loaded (Task 49); until then they are `Unknown`, never `Missing`.

**Files:** see T21. Tests: `crates/sql/sql-resolve/tests/{scope,resolve,dialect_deltas,shape}.rs`.

**Interfaces:** Consumes T5, T6, T13–T17. Produces `build_scopes` (`QueryLevel`, `FromItem`, CTE visibility incl. RECURSIVE, LATERAL and implicit-lateral functions, USING/NATURAL merged columns, parenthesised joins hiding their items, per-clause output-name visibility tables for PG/MySQL/SQLite, DML/MERGE branch views, DDL contexts, name-only pseudo rows `excluded`/`old`/`new`/`NEW`/`OLD`), `resolve_name` (layers 1–6 of RES-03: local scope → statement context → session → file DDL → snapshot → built-ins; first `Found` wins; an `Unknown` on the path makes a later miss `Unknown`; ambiguity recorded), relation search order per dialect (PG `pg_temp` → `search_path` with `$user` and implicit `pg_catalog`; MySQL current database; SQLite `temp` → `main` → attached), functions with all overloads, `is_self_contained`, each resolution's **source layer** for hover, and **`query_shape`** for M6 (P-1: range variables with their resolved relation, select items as column reference / expression / aggregate / `*` with its expansion, output names; `QueryShape::Unknown` for anything but one SELECT).
- [ ] **Step 1: Write the failing tests** (`alg/12` RES-01 and RES-03 test cases, plus the dialect matrix):
```rust
#[test] fn using_column_is_merged() { /* SELECT a.x FROM t a JOIN u b USING (id) WHERE id = 1 */ }
#[test] fn lateral_sees_left_items_only() { /* with LATERAL resolves; without → MissingFromEntry (certain) */ }
#[test] fn recursive_cte_resolves() {}
#[test] fn select_alias_in_where_pg_error_sqlite_ok() {}
#[test] fn merge_not_matched_hides_the_target() {}
#[test] fn insert_select_cannot_see_the_target() {}
#[test] fn update_from_resolves() {}
#[test] fn correlated_reference_resolves_outward() {}
#[test] fn first_on_sees_only_its_join_subtree() { /* the DBeaver xx.xx1 case */ }
#[test] fn search_path_picks_app_users_then_public_after_drop() {}
#[test] fn quoted_users_is_missing_when_only_users_exists() {}
#[test] fn after_do_block_relations_are_unknown_not_missing() {}
#[test] fn ambiguous_id_is_found_with_ambiguity() { /* INSP-02 */ }
#[test] fn record_function_columns_are_unknown() {}
#[test] fn self_contained_matches_fx_caret_01() { /* innermost subquery false (refs c.id and CTE recent); CTE body true */ }
#[test] fn resolution_records_its_source_layer() {}
#[test] fn query_shape_lists_range_variables_and_expands_star() { /* SELECT o.*, c.full_name FROM orders o JOIN customers c ON … → 2 range vars; o.* expanded in ordinal order */ }
#[test] fn query_shape_marks_aggregates_and_expressions() {}
#[test] fn query_shape_of_a_non_select_is_unknown() {}
```
- [ ] **Step 5: Commit** `feat(sql-resolve): scope builder and layered tri-state resolution`.

**Review:** standard (opus).

### Task 22: Statement effects, resolve modes, touched objects and the M8 facade (SQL-SEM-02, SQL-RES-04, SQL-RES-05 own tree; P-4) (W3)

**Files:** see T22. Tests: `crates/sql/sql-resolve/tests/{effects,context,touched,facade}.rs`.

**Interfaces:** Consumes T3 (`sql_syntax::visit::Visit`), T5 (`DdlDelta`), T13–T17. It does **not** need Task 21: CTE names in touched objects are scoped lexically by the walk, and relation names are qualified through `CatalogView` and the pinned session, so T21 and T22 run in parallel. Produces `stmt_effects` (DDL creates/drops/renames/alters as `DdlDelta`, CREATE … AS/VIEW columns from output names, temp objects, session deltas `SET search_path`/`USE`/`ATTACH`/psql `\c`, unmodelled statements → `UnknownScope`, transactions: PG/SQLite ROLLBACK invalidates deltas since BEGIN, **MySQL DDL implicit commit** keeps them), `fold_effects` (Playground ignores file DDL; Script folds `0..i`), `touched_objects` over **our** tree (reads/writes/calls/columns with roles; CTE names scoped; pinned session; `unknown` on dynamic SQL and 4-part names; `reads_other_tables_in_write`), and the salsa-free facade **`touched_objects_for_text`** (split → parse on the pool → `touched_objects` per statement; a statement that does not parse is `TouchedObjects::unknown()`, never empty). A cross-check test compares the own-tree path with the PG libpg_query path of M3 on the SAFE-06 and read corpora: the own-tree path must find a superset of the PG path's objects.
- [ ] **Step 1: Write the failing tests** (`alg/11` SEM-02, `alg/12` RES-04/-05 cases):
```rust
#[test] fn script_mode_sees_file_ddl() { /* COMPL-49 shape: CREATE TABLE tmp_x(a int); SELECT a FROM tmp_x → Found */ }
#[test] fn playground_ignores_file_ddl() { /* COMPL-50 */ }
#[test] fn set_search_path_differs_by_mode() { /* Playground: actor → public; Script: information_schema.actor → Missing */ }
#[test] fn pg_rollback_unknowns_the_created_table() {}
#[test] fn mysql_ddl_survives_rollback() {}
#[test] fn do_block_unknowns_everything_after() {}
#[test] fn touched_writing_cte() { /* WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d → writes {t} */ }
#[test] fn touched_insert_select_reads_other() {}
#[test] fn touched_lateral_function_is_a_call() { /* pg_catalog.pg_ls_dir */ }
#[test] fn own_tree_touched_is_a_superset_of_the_pg_path() {}
#[test] fn facade_parses_on_the_pool_and_matches_touched_objects() { /* called from a plain test thread; the parse ran with on_big_stack() */ }
#[test] fn facade_unparseable_statement_is_unknown_not_empty() {}
```
- [ ] **Step 5: Commit** `feat(sql-resolve): statement effects, Script/Playground folding, touched objects over the own tree, salsa-free facade`.

**Review:** security-sensitive (touched objects feed MCP masking and Karagöz later). Probes: a nested function in a FROM inside a LATERAL inside a CTE (CVE-2026-85620 shapes); a write target hidden in `COPY (DELETE … RETURNING *)`; the facade returning an empty set for a statement it could not parse.

### Task 23: Interim golden, the sqlparser code move, the own strict safety backend (SQL-SAFE-02 step 5 "from P3"; SQL-PARSE-01; R-M5-7, R-M5-26) (W3)

> **v3 (359d686b) line re-base of the moved items in `sql-safety/src/backend/interim.rs` (2,942 lines):** `classify_interim_here` `:127`; `build_views` `:467`; `mysql_dml_as_parsed` `:806`; `agreement()` `:1010` (returns `ParserDisagreement` at `:1046`, called at `:622`); the statement table `Row` `:1118`, `Table` `:1125`, the `include_str!` of `data/{mysql,sqlite}/statements.toml` `:1127-1128`, `kind_named` `:1130`, `load_table` `:1179`; `struct Walk` `:1270`, `impl Visitor for Walk` `:1683`. `plan_for` is `backend/plan.rs:33`.

**Files:** see T23. Tests: `crates/sql/sql-safety/tests/{own_backend,own_coverage,second_opinion}.rs`, `tests/data/interim_verdicts.tsv`.

**Interfaces:** Consumes T3 (`sql_syntax::visit::VisitExhaustive`), T13–T17, M3's report/policy/functions/destructive model and the pre-scan. Steps in this order:
1. **Freeze the golden first.** Before any code moves, run the **unchanged** interim path over every corpus that exists at this point (SAFE-06 runs A/A′, the read corpus, `known_gaps.toml`, the M3 T20 mutation seeds) and commit `interim_verdicts.tsv`: id, FNV-1a hash, class, effects bits, flags, reasons (destructive ones included), and `policy::decide` for all 15 `Profile` × `Actor` cells. No corpus text.
2. **Move, do not rewrite.** Move from `backend/interim.rs` into `second_opinion.rs`: the sqlparser `Walk` and its `impl Visitor` (`interim.rs:1258`, `:1638`), the token-class agreement check `agreement()` (`:1000`), `mysql_dml_as_parsed` (`:796`), the statement table and `kind_named` (`:1120`); into `views.rs`: `build_views` (`:465`). The interim orchestration (`classify_interim_here`, `:127`) calls the moved functions. The diff is reviewed with `git diff --color-moved=zebra`; a changed line inside a moved block needs a reason in the report. Test `interim_verdicts_unchanged_after_the_move` (byte-equal TSV).
3. **Second opinion.** `second_opinion::opinion` returns the full `SecondOpinion` per statement view (R-M5-7): `parsed`, `kind` (from the statement table), `effects` and `flags` (from the moved `Walk`), `reasons`, `token_agreement` (from `agreement()`).
4. **Own backend.** `OwnBackend` for MySQL/MariaDB/SQLite: Strict parse of **every executable-comment threshold view** (`views::build_views`: M3's ≤ 16 views and the `AmbiguousCommentEnd` both-ways rule), statement tables from `own_kinds.toml` (`StmtKind` → base effects; same effect vocabulary as `statements.toml`), the deep walk as a `VisitExhaustive` implementation (functions via SAFE-03, locking clauses, `INTO OUTFILE`, user variables, executable comments) ∪ the M3 pre-scan inventory. The combiner applies R-M5-7: kinds differ → `ParserDisagreement`; `token_agreement` errors keep M3's reason; class, effects, flags and reasons are the union.
5. A PG **own-strict cross-check** function (R-M5-6) that the PG backend will call from Task 26.

**`plan_for` is not changed here.** `known_gaps.toml` is re-triaged: each interim gap gets a verdict under the own backend.
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn interim_verdicts_unchanged_after_the_move() {}
#[test] fn own_visitor_reaches_every_node_kind_in_the_corpus() { /* independent generic walk counts kinds; every kind seen is visited and classified */ }
#[test] fn safe02_cases_22_to_27_and_31_own() {}
#[test] fn executable_comment_views_all_classified_own() { assert_eq!(classify_own_mysql("SELECT 1 /*!80000 , (SELECT 1 FROM t FOR UPDATE) */").request_class, CoarseClass::Write); }
#[test] fn mariadb_sequence_and_returning_not_read_own() {}
#[test] fn read_corpus_has_no_false_denial_own() { /* M3's ≥ 300 read queries per engine: Read under own + second opinion */ }
#[test] fn second_opinion_failure_is_unknown() { /* class Unknown + ParseError; decide = Deny in all 15 cells */ }
#[test] fn kind_disagreement_denies() { /* our kind Select vs sqlparser kind Insert → class Unknown + ParserDisagreement */ }
#[test] fn token_disagreement_denies_in_the_own_plan() { /* a case from M3's agreement() tests */ }
#[test] fn second_opinion_effects_reach_the_union() { /* own visitor stubbed to miss an effect sqlparser's Walk finds → request is not Read */ }
#[test] fn pg_cross_check_denies_only_on_two_known_kinds() { /* R-M5-6: libpg Select vs own Delete → ParserDisagreement; own UNKNOWN_STMT → own_parser_gap, no deny */ }
#[test] fn known_gaps_each_have_an_own_verdict() {}
#[test] fn no_sqlparser_type_in_the_public_api() {}
```
- [ ] **Step 5: Commit** `feat(sql-safety): freeze interim verdicts; move sqlparser second opinion out of interim; own strict backend (not yet planned)`.

**Review:** security-sensitive. Probes: a line changed inside a "moved" block; the golden regenerated after the move instead of before; a threshold view skipped; effects taken from one parser only; a node kind with an empty `VisitExhaustive` arm.

### Task 24: L2 syntactic highlighting and parser folds (UI-EDIT-11 L2, UI-EDIT-10 candidates; carries) (W3, gpui)

> **v3 (M4b-3):** parser folds replace the lexer heuristics inside `hacivat-sql-editor/src/folds.rs:323` `folding_ranges(&DocSnapshot) -> Vec<FoldRange>` and are served through `LanguageService::folding_ranges(doc, version) -> Arc<[FoldRange]>` (`hacivat-ui-editor/src/service.rs:201`). They keep `FoldKind::{Statement, Block, Comment, Region}` (`hacivat-text/src/fold.rs:48`), **`MIN_FOLD_LINES = 2`** (R-DF-9, `fold.rs:44`) and its rule that a block whose closing `)` or `END` starts the second line hides nothing and is no range; `map_fold`/`prune` (`fold.rs:137`; ADR 0007 `## m3b-t32`) are unchanged, so a parser answer that lands late never re-adds a fold the user's edit dropped. The R-DF-10/10a fold chords and the `fold-folded` shots' Run-band check (m4b-ci-fix `36bfef27`) must stay green. L2 roles come through `decoration_sources` and map through `ChangeLog` (`hacivat-text/src/changelog.rs:29`), as `highlight.rs:336` does. New tests: `parser_folds_keep_two_line_folds` (the two-line statement and the two-line `--` comment of R-DF-9), `late_parser_answer_never_restores_a_dropped_fold`.

**Files:** see T24. Tests: `crates/sql/sql-ide/tests/{syntax_roles,folding}.rs`, `crates/app/hacivat-sql-editor/tests/{highlight,folds}.rs` (blocks).

**Interfaces:** Consumes T18 (`DocSyntax` in the worker). Produces `syntax_roles` (keywords used as identifiers, function-call names, type names after `::`/`CAST … AS`, alias definitions, CTE names, labels, `ERROR` nodes with the subtle error-token style) applied as a `DecorationSource` (synchronous when ≤ 2 ms for the visible statements, else next frame), and CST fold candidates replacing the token heuristics where a tree exists: statements, parenthesised groups, `CASE`, compound blocks, **`INSERT … VALUES` rows** (fold the rows list) and **MySQL `BEGIN … END` under `DELIMITER`** (ADR 0007 carry). Statements without a tree keep M3's token candidates. Fold mapping through edits (`map_fold`) is unchanged.
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn name_and_type_columns_are_identifiers_not_keywords() { /* SELECT name, type, value FROM settings */ }
#[test] fn cast_target_is_a_type_role() {}
#[test] fn values_rows_fold() {}
#[test] fn delimiter_procedure_folds() {}
#[gpui::test] fn l2_never_blocks_typing(cx: &mut TestAppContext) { /* budget test: keystroke frame ≤ 16 ms on the 1.2 MB fixture with L2 on */ }
#[gpui::test] fn statement_without_tree_keeps_token_folds(cx: &mut TestAppContext) {}
```
- [ ] **Step 5: Commit** `feat(sql-editor): syntactic highlighting roles and parser-based folds`.

**Review:** standard (opus).

### Task 12b: Soft wrap (UI-EDIT-07; UI-EDIT-05 step 7; UI-EDIT-08 step 2; D-071) (W3, gpui, after T8)

> **v3:** `hacivat-text/src/display/` holds `compose, height, mod, rangeset, scroll`; `mod.rs:1-3` states the uniform height map; `HeightMap::{Uniform, Chunked}` (`height.rs:20`, chunks from folds) gains the estimated per-line mode; `ScrollAnchor.wrap_index` (`scroll.rs:12`, always 0 today) is the placeholder wrap fills.

**Files:** see T12b. Tests: `crates/ui/hacivat-ui-editor/tests/wrap.rs`, `crates/ui/hacivat-text/tests/wrap_map.rs`.

**Why a task of its own:** Hacivat's height map is uniform today (`hacivat-text/src/display/mod.rs:1`, "-08 uniform") and nothing wraps. Wrap touches the height map, vertical motion, hit-testing, layout and paint, long-line windowing, the gutter, the scrollbar and folds, which Task 8 also edits; so it runs after Task 8.

**Interfaces:** A display-layer wrap map in `hacivat-text` (`display/wrap.rs`): wrap at word boundaries by display width (East Asian wide = 2, combining = 0); **per-line estimated heights** when wrap is on (UI-EDIT-08 step 2: estimate from line length, correct on layout; bounded error), uniform heights when off; **vertical moves by visual rows** (UI-EDIT-05 step 7) with the goal column kept; hit-testing of continuation rows (`mouse.rs`); layout and paint (`element.rs`, `layout_cache.rs`); gutter numbering (continuation rows show no number); scrollbar mapping over estimated heights; folds hide whole logical lines, wrapped or not; carets and IME positions map through the wrap map. Off by default (D-071), toggled per editor (`editor.toggle_soft_wrap`, R-M5-18) and in Settings; **disabled in large-file tier ≥ 1** (status badge says why).
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn wrap_map_round_trips_offsets() {}
#[test] fn ui_edit_07_test_4_breaks_after_the_comma() { /* the long SELECT breaks after "customer_id," at width N (alg/25 UI-EDIT-07 test 4) */ }
#[test] fn height_estimate_error_is_bounded() { /* estimated vs laid-out total height within the alg/25 bound after scrolling the whole file */ }
#[gpui::test] fn vertical_move_goes_by_visual_rows(cx: &mut TestAppContext) {}
#[gpui::test] fn click_on_a_continuation_row_hits_the_right_offset(cx: &mut TestAppContext) {}
#[gpui::test] fn continuation_rows_have_no_line_number(cx: &mut TestAppContext) {}
#[gpui::test] fn fold_over_wrapped_lines_hides_every_row(cx: &mut TestAppContext) {}
#[gpui::test] fn wrapped_ime_candidate_window_follows_the_caret(cx: &mut TestAppContext) {}
#[gpui::test] fn soft_wrap_is_off_by_default(cx: &mut TestAppContext) {}
#[gpui::test] fn wrap_is_disabled_in_large_file_tier_one(cx: &mut TestAppContext) {}
```
- [ ] **Step 5: Commit** `feat(ui-editor): soft wrap with estimated heights and visual-row motion (off by default)`.

**Review:** standard (opus). Probes: a keystroke on a 100k-character line with wrap on (P11, T43); a diagnostic squiggle spanning a wrap point.

### Task 46: Editor statement-boundary refinement (SQL-SPLIT-03 steps 4–5; R-M5-30) (W3)

> **v3 (M4-12):** there is no `recover::{heuristic_boundaries, smart_merge}`. The editor-mode items come from `sql_split::recover::editor` (`recover.rs:133`, with `stability` `:200`, `attach` `:70`, `cut_at` `:114`); `Confidence::Heuristic` is `item.rs:34` and `DiagCode::MissingSemicolonSuspected` `item.rs:194` (emitted `splitter.rs:2217`). `refine` lives in the new sibling module `sql_split::refine`. Refined items never reach `exec_preview`, the fast copy or `caret_statement` (test `refined_items_never_reach_the_preview_or_the_fast_copy`); `StreamPolicy::Eager` is untouched (PF-25).

**Files:** see T46. Tests: `crates/sql/sql-split/tests/refine.rs`, `crates/sql/sql-testkit/tests/split03_goldens.rs`.

**Interfaces:** Consumes M3's editor-mode items (`sql_split::recover::{heuristic_boundaries, smart_merge}`, confidence `Heuristic`, `MissingSemicolonSuspected`), T13–T17 (Strict), T4a's pool, R-M5-28's priorities. Produces `recover::refine(items, text, oracle)`: for each editor item that contains a blank line or a heuristic boundary, normalise client/named params to `$n` (libpg_query reads `$name` as an unterminated dollar quote), ask the oracle, **keep the heuristic split only if the whole fragment fails to parse and every piece parses alone**; otherwise merge back. Oracles: `sql_oracle_pg::split_check::PgSplitOracle` (libpg_query `split_with_parser`, `OraclePriority::Diagnostics`, coalesced per item, dropped when stale) and `sql_parser::split_check::OwnStrictOracle` (MySQL/MariaDB/SQLite Strict, on the pool). `Unavailable` (oracle busy or failed) keeps the provisional heuristic split. Results carry the document version; the worker applies them only if the version is unchanged (wiring: Task 39). **Execution mode never calls `refine`** (SPLIT-03 step 6).
- [ ] **Step 1: Write the failing tests** (`alg/10` SPLIT-03 test cases as goldens):
```rust
#[test] fn dbeaver_34731_is_one_statement() { /* "select *\nfrom (values(random())\n   \n) as s(v)\nwhere s.v is not null\n" → 1 */ }
#[test] fn dbeaver_34815_is_two() { /* "select *\nfrom film_actor\n\nshow search_path;" → 2 */ }
#[test] fn dbeaver_26843_caret_in_first_part() { /* "SELECT *\nFROM foo\nWHERE 1=1;\n\nAND bar=1" */ }
#[test] fn pg_missing_semicolon_is_confirmed_by_the_oracle() { /* "select * from t\n\nselect 1" → 2 Heuristic */ }
#[test] fn pg_whole_parses_merges_back() { /* "select a,\n\n b from t" → 1; and "WITH x AS (SELECT 1)\n\nSELECT * FROM x" → 1 */ }
#[test] fn split_pg_10_editor_two_execution_ambiguous() { /* DataGrip SPLIT-PG-10 */ }
#[test] fn mysql_insert_then_blank_line_select_merges_with_own_strict() { /* "INSERT INTO t\n\nSELECT * FROM s" → 1 */ }
#[test] fn named_params_are_normalised_before_libpg_query() { /* ":id" / "$name" → "$1" */ }
#[test] fn unavailable_oracle_keeps_the_heuristic_split() {}
#[test] fn execution_mode_items_are_unchanged_by_refinement() { /* split in execution mode before/after: identical; Heuristic items still Ambiguous */ }
```
- [ ] **Step 5: Commit** `feat(sql-split): editor boundary refinement with the PG split oracle and own strict parsing`.

**Review:** security-sensitive (boundaries are what the user sees as "the statement"). Probes: a refined boundary that reaches execution mode or the Run preview; a refinement applied to a newer document version; a named parameter that makes libpg_query read a dollar quote.

## W4: salsa, the switch, subquery policies, formatter builders, lint engine

### Task 25: The salsa query graph (SQL-SEM-01) (W4)

**Files:** see T25. Tests: `crates/sql/sql-sema/tests/{graph,backdating,cancel,memory}.rs`.

**Interfaces:** Consumes T18 (`GreenCache`), T21, T22, T31 (lint wrapper; until T31 merges, `lint` answers the stub's empty list). Produces `SqlDb` with the inputs of `alg/11` :259-266 (`SourceFile` LOW, `CatalogSnapshot` HIGH, `SessionState` MEDIUM, `FileSettings` MEDIUM; `StmtText` interned by dialect + modes + text) and the tracked queries `split`, `split_shape`, `parse` (LRU 512, **reads the shared `GreenCache` first**, R-M5-5), `ast_shape` (trivia-free → backdates on comment/whitespace edits), `stmt_effects`, `context_before` (explicit `StmtContext` argument), `scopes`, `resolve` (LRU 512), `diagnostics`, `lint`, `safety` (advisory, syntax-only variant), **no** `types`/`child_docs` (v1.x); `Analysis` snapshots (handle and cancellation API exactly as Task 1d (i) recorded; used by readers on the parse pool); `Cancelled` mapped to `Err(Cancelled)`; the large-file thresholds (R-M5-16); file close drops inputs. salsa stays wrapped: no salsa type leaves `sql-sema`'s public API except through `Analysis`.
- [ ] **Step 1: Write the failing tests** (`alg/11` SEM-01 cases; assert via the salsa event log):
```rust
#[test] fn edit_in_statement_50_of_100_reruns_only_it() {}
#[test] fn adding_a_column_in_script_mode_reruns_dependents_only() {}
#[test] fn comment_edit_does_not_rerun_resolve() {}
#[test] fn unchanged_catalog_refresh_backdates_resolve() {}
#[test] fn catalog_write_cancels_readers() { /* a reader in a long diagnostics pass returns Err(Cancelled) within one query boundary */ }
#[test] fn same_text_two_dialects_never_share_context() {}
#[test] fn parse_reuses_the_workers_green_node() { /* the shared cache hit counter rises; no second parse */ }
#[test] fn analysis_snapshot_moves_to_another_thread() { /* a reader on a ParsePool thread; the writer on the host thread */ }
#[test] fn query_panic_does_not_poison_other_readers() { /* per Task 1d (i)'s finding */ }
#[test] fn memory_for_a_2mb_file_is_under_64mb() { /* #[ignore = "perf"], alg/25 §2.1 */ }
```
- [ ] **Step 5: Commit** `feat(sql-sema): salsa query graph with durability tiers, backdating projections and cancellation`.

**Review:** standard (opus). Probe: a context-dependent query keyed only by statement text (must take `StmtContext`).

### Task 26: The classifier switch: own parser primary, sqlparser second opinion; PG cross-check; monotone on the full report; SAFE-06 after the switch (W4; second independent review)

> **v3:** `SafetyReport.backends` already exists (`report.rs:216`, `SmallVec<[BackendVersion; 3]>`); the switch adds the `sql-parser` entry, so PG carries three. `own_parser_gap` is a new field. The nightly fuzz target joins the `fuzz-sql` job (GC "Full test set"). Docker legs run on CI `docker-full` (GC "Docker").

**Files:** see T26. Tests: `crates/sql/sql-safety/tests/{bypass_run_a,switch_props}.rs`, `tests/data/relaxed.toml`, `crates/core/hacivat-exec/tests/docker_m5_bypass.rs`, `fuzz/fuzz_targets/classify_switch_monotone.rs`; ADR 0005 `## m5-t26`.

**Starts only when:** T23 and T20 are merged, and T19's `kinds_agree_on_every_agree_accept_statement` is green (R-M5-6).

**Interfaces:** Consumes T19, T20, T23. Produces:
- `plan_for`: PG → `[LibPgQuery (authority), OwnStrict (cross-check, R-M5-6)]`; MySQL/MariaDB/SQLite → `[OwnStrict, SqlparserRs]` `MostDangerousOfAll { deny_if_any_fails: true }` + pre-scan (R-M5-7); everything else unchanged (`UnsupportedDialect`). No engine stays on the interim path (P-5).
- `SafetyReport.backends` records `sql-parser <git sha>`, `sqlparser 0.64.0`, `pg_query 18.1.0 / PG 18.6`; the `own_parser_gap` field (it reaches the M3b audit record).
- **Before the switch commit:** `interim_verdicts.tsv` gains the rows of Task 20's parse corpora, computed by the still-live interim path (a separate commit, so the golden never contains a post-switch verdict).
- The interim orchestration (`classify_interim_here` and its plan arm) moves behind `#[cfg(any(test, feature = "interim-reference"))]`; the moved second-opinion code is untouched. Task 45 deletes the gated orchestration only.
- **`switch_props`:** `switch_is_monotone_on_the_full_report` as R-M5-26 defines it, comparing live interim vs new **and** the golden vs new.
- **`relaxed.toml`** with the admission rule of R-M5-26 (kinds `false_denial` / `reason_refined`, evidence, second-reviewer approval, PO list).
- The nightly **`classify_switch_monotone`** fuzz target (interim vs new over the dialect fuzz dictionaries; `fuzz/Cargo.toml` bin and `ci.yml` `m5-fuzz` block, named exceptions), running from this merge until the gate.
- ADR 0005 `## m5-t26` records R-M5-6 with **both** citations (`alg/13` SAFE-02 step 5 :154 vs `alg/11` PARSE-01) and R-M5-26.
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn plan_for_after_the_switch() { assert_eq!(plan_for(DialectId::MySql), Plan::OwnPlusSecondOpinion); assert_eq!(plan_for(DialectId::Postgres), Plan::PgWithCrossCheck); }
#[test] fn switch_is_monotone_on_the_full_report() { /* every case of SAFE-06 A/A′, read corpus, known_gaps, mutation seeds, T20 corpora: class ⊒, effects ⊇, flags ⊇, reasons ⊇, decide non-decreasing in all 15 Profile × Actor cells; exceptions only via admitted relaxed.toml rows */ }
#[test] fn golden_still_equals_the_live_interim_path() {}
#[test] fn relaxed_never_lists_a_safe06_or_mutation_row() {}
#[test] fn relaxed_rows_have_a_kind_evidence_and_an_approval() {}
#[test] fn token_disagreement_still_denies_after_switch() { /* the same M3 agreement() case as Task 23, through plan_for */ }
#[test] fn safe06_run_a_offline_all_denied() {}
#[test] fn read_corpus_has_no_false_denial() { /* per engine, PG included with the cross-check on */ }
#[test] fn mutation_props_hold_after_the_switch() { /* M3 T20 mutation_props, re-pointed */ }
#[tokio::test] #[ignore = "docker"] async fn safe06_runs_a_a_prime_b_after_the_switch() { /* pg14–18, mysql80/84, mariadb10.6/10.11/11.4, sqlite: run A denied before execution with the expected reason; run B unchanged from M3 */ }
#[tokio::test] #[ignore = "docker"] async fn relaxed_rows_execute_read_only_on_the_server() { /* each false_denial row in a read-only transaction (PG SET TRANSACTION READ ONLY, MySQL START TRANSACTION READ ONLY, SQLite PRAGMA query_only): succeeds, no state change */ }
#[test] #[ignore = "perf"] fn classify_10kb_per_dialect() { /* R-M5-21: record best/p95; assert ≤ 2 ms best (interim); report against 1 ms */ }
```
- [ ] **Step 3 note:** a `known_gaps.toml` row closes only with a test showing the new verdict; a row whose verdict is still "false denial" stays open and goes to the gate's PO list.
- [ ] **Step 5: Commit** (two commits: golden rows, then the switch) `test(sql-safety): interim verdicts for the T20 corpora` and `feat(sql-safety): switch MySQL/MariaDB/SQLite to the own strict parser with sqlparser second opinion; PG own-strict cross-check; monotone switch property`.

**Review:** security-sensitive, **two independent opus reviews** (the second is given the code, not the first review, and approves each `relaxed.toml` row). Probes: a statement both parsers accept with different effects (the union must hold); `/*M!` and `/*!` bodies; a MariaDB-only construct sqlparser reads as MySQL; a PG statement where our kind is `Select` and libpg's is `ExplainStmt` over a DELETE; a `Write → Read` or a dropped `LexModeChange` that no `Deny` would show; a golden row computed after the switch; perf regression on the classifier pool.

### Task 27: SAFE-07 semantic parts (SQL-SAFE-07 P2) (W4, after T26)

**Files:** see T27. Tests: `crates/sql/sql-safety/tests/destructive_semantic.rs`.

**Interfaces:** Consumes T21, T23, T26 (runs after the switch, so its baseline is the post-switch report; `switch_is_monotone_on_the_full_report` must stay green). Produces catalog-aware refinements (optional `CatalogView`): `x = x` on a NOT NULL column → `AlwaysTrue`; **temp-table exemption by resolution**, granted only when the temp object is known from the session's tracked temp objects (M3-1) or from same-script DDL, never from the catalog snapshot alone, and never when the session context is unknown; `JoinWithoutOn` over the own tree for MySQL multi-table DELETE/UPDATE and PG `USING`/`FROM`; parameters-only WHERE evaluated after binding (M3's rule kept). Destructive reasons computed from the own tree share codes with lint rules 13–16 (Task 32 reuses them). **A refinement that removes a reason M3 gave** is a relaxation: it needs a `relaxed.toml` row of kind `reason_refined` with its evidence (R-M5-26).
- [ ] **Step 1: Write the failing tests** (UNSAFE-01..10 as written in `alg/13` SAFE-07, plus):
```rust
#[test] fn x_equals_x_on_not_null_is_always_true_with_a_catalog() {}
#[test] fn x_equals_x_without_a_catalog_is_not_flagged() {}
#[test] fn temp_table_exemption_needs_resolution() {}
#[test] fn stale_catalog_never_marks_a_real_table_temp() { /* snapshot says temp, session context does not → reason kept */ }
#[test] fn unknown_session_context_keeps_the_reason() {}
#[test] fn delete_inside_a_function_body_is_not_flagged() { /* UNSAFE-10 */ }
#[test] fn every_removed_m3_reason_has_a_reason_refined_row() {}
```
- [ ] **Step 5: Commit** `feat(sql-safety): catalog-aware destructive reasons over the own tree`.

**Review:** security-sensitive. Probes: "a resolution-based temp exemption removes a reason M3 gave"; "a stale catalog marks a real table as temp"; a `relaxed.toml` row without evidence.

### Task 28: Statement-at-caret subquery policies and the `SubqueryOracle` (SQL-SPLIT-04 P2; R-M5-27) (W4, gpui)

> **v3 (R-M5-34; M4b-4):** the preview resolves today **with no subquery oracle** and names no reach under `SmallestSubqueryOrStatement` (`hacivat-sql-editor/src/preview.rs:300-313`); `InsidePolicy::Ask` also passes the oracle to the chooser (`exec_range/mod.rs:621-633`). This task wires the oracle into the worker's preview **and** Run identically, and adds R-M5-34's "the fast copy does not answer" check to `fast.rs` (named lines). `caret.toml` has **10** `requires = ["cst"]` rows at `359d686b` (v2 counted 9 CARET cases; `choose.toml` has none); `caret_goldens_with_cst` runs all 10. New tests: `fast_preview_never_claims_a_statement_the_oracle_would_narrow` (property: under both oracle policies, for every caret, a fast answer is either absent or equal to the worker's oracle-backed answer), `fast_path_never_parses` (a parse counter stays 0 through `FastState::change`/`ensure`/`preview_with`), and the M4b band tests of GC "The band truth rule" with the oracle on.

**Files:** see T28. Tests: `crates/sql/sql-split/tests/{exec_range,d011_goldens}.rs` (blocks), `crates/app/hacivat-sql-editor/tests/preview_truth.rs` (block).

**Interfaces:** Consumes T21 (`is_self_contained`), T13–T17, T18 (the worker's `DocSyntax`). Produces a `SubqueryOracle` implementation over the statement's Tolerant tree (**syntax-only**: no catalog, no salsa; computed in the worker on the parse pool, never on the UI thread; named lines in `worker.rs` and `preview.rs`) that names the smallest enclosing self-contained subquery at the caret as **one contiguous range** (the seam `innermost_runnable_subquery(…) -> Option<TextRange>` is unchanged). A CTE body is a candidate only when it references **no sibling CTE**; otherwise the caret falls through to the statement (R-M5-27; `divergences.toml` row for SPLIT-04's "include the needed `WITH` items"); recursive CTE bodies never. The chooser offers it per D-011 (`SmallestSubqueryOrStatement`); a correlated subquery is never offered (CHOOSE-01 stays a divergence with its reason updated); a statement with parse errors falls back to "statement". The 9 CARET cases (03, 05, 06, 25–30) run **with** the CST and their `expect` (not `expect_without_cst`). `preview_truth` is extended: the preview equals what Run sends with the oracle on.
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn caret_goldens_with_cst() { /* the 9 cases; the meta-test's "run without a CST" count becomes 0 */ }
#[test] fn correlated_subquery_is_never_a_candidate() {}
#[test] fn subquery_needing_a_cte_falls_back_to_the_statement() { /* WITH a AS (…), b AS (SELECT * FROM a) …: caret in b's body → the whole statement */ }
#[test] fn independent_cte_body_is_a_candidate() {}
#[test] fn parse_errors_fall_back_to_the_statement() {}
#[gpui::test] fn oracle_never_runs_on_the_ui_thread(cx: &mut TestAppContext) {}
#[gpui::test] fn preview_truth_with_the_subquery_oracle(cx: &mut TestAppContext) { /* M3 property, oracle on */ }
```
- [ ] **Step 5: Commit** `feat(sql-split): smallest-subquery candidate through a syntax-only SubqueryOracle`.

**Review:** security-sensitive (what Run sends). Probes: a subquery inside a string or a `$$` body; a candidate whose range differs from the preview; an oracle answer for an older version; a CTE body that uses a sibling CTE offered as a candidate.

### Task 30: Formatter builders for PostgreSQL and MySQL/MariaDB, presets and alignment (SQL-FMT-01 steps 1–5) (W4)

**Files:** see T30. Tests: `crates/sql/sql-fmt/tests/{pg,mysql,presets,regress_idempotent}.rs`.

**Interfaces:** Consumes T29, T13–T16. Produces `FormatOptions` with the ~30 options and the three presets (R-M5-19), comment attachment (`Leading`/`Trailing`/`Dangling`, deepest adjacent node; unplaceable → `Err(CommentUnplaceable)`, statement verbatim), per-node builders for every PG and MySQL construct of T13–T16 (clauses, select lists, boolean chains, subqueries, JOIN … ON, CASE, IN lists as `Fill`, function args, CREATE TABLE columns, set operators), the alignment pre-pass (`max_align_width = 40`, VALUES matrix ≤ 1,000 rows), statements with `ERROR`/`UNKNOWN_STMT`, client commands and `-- hacivat-format: off/on` regions left verbatim with `format.skipped-has-errors`, dollar bodies, executable comments and hints verbatim, semicolons never added where they change meaning. SQLite uses FMT-03 only (v1).
- [ ] **Step 1: Write the failing tests** (`alg/13` FMT-01 cases + the corpus):
```rust
#[test] fn short_select_stays_on_one_line() { /* width 100 → "SELECT a, b FROM t WHERE x = 1 AND y = 2" */ }
#[test] fn narrow_width_breaks_per_clause() { /* width 20 */ }
#[test] fn trailing_line_comment_stays_on_its_line() {}
#[test] fn aligned_column_defs() {}
#[test] fn error_statement_is_left_verbatim() { /* FMT-12 */ }
#[test] fn turkish_identifier_untouched() { /* FMT-09 */ }
#[test] fn values_matrix_off_above_1000_rows() { /* FMT-13, linear time */ }
#[test] fn compact_preset_matches_dbeaver_like_goldens() {}
#[test] #[cfg(feature = "differential")] fn pg_regress_formats_idempotently() { /* every statement our Strict parser accepts: format twice equal, verify Ok, fingerprint equal; failures listed and pinned, gate bar 0 verify failures that are not "verbatim by design"; ≥ 95 % of Strict-accepted statements formatted, not skipped (R-M5-29); skips counted per SkipReason */ }
#[test] fn mysql_corpus_formats_idempotently() { /* the T20 corpus + read corpus */ }
```
- [ ] **Step 5: Commit** `feat(sql-fmt): PostgreSQL and MySQL builders, presets, alignment; idempotent on the corpora`.

**Review:** security-sensitive (semantics). Probes: comments between every token (`SELECT/*a*/1/*b*/FROM/*c*/t`); a line comment right before `;`; MySQL `1 - -1`; a hint moved off its keyword.

### Task 31: Lint engine and rules 1–10 (SQL-LINT-01; SQL-LINT-02 rows 1–10) (W4)

**Files:** see T31. Tests: `crates/sql/sql-lint/tests/{engine,suppress,fix_loop,rules_correctness}.rs`, goldens per rule per dialect.

**Interfaces:** Consumes T21, T22 (via `LintCtx`), T29 (`verify` for fixes). Produces the engine (R-M5-3: salsa-free): active rule set (defaults < user settings < `.hacivat/sql.toml` < file-level `-- hacivat-ignore-all`), analysis levels (Syntax, Semantic, Catalog: off without a snapshot), suppressions (`-- hacivat-ignore <rule>[, …] [: reason]` for the next statement or the same line; `-start`/`-end` ranges; `used` flags → `meta.unused-suppression`, `meta.unknown-rule`), node-kind subscriptions, the 5 ms per-rule-per-statement budget, only `Missing` lookups for "unknown X", Safe/Unsafe fixes, the bounded fix loop (≤ 10 rounds, revert on new parse errors, verified with `sql-fmt::verify` modulo the rule's declared token changes); rules 1–10: `correctness.unknown-relation`, `.unknown-column`, `.ambiguous-column` (fix: qualify), `.null-comparison` (fix: `IS [NOT] NULL`), `.insert-values-count`, `.null-into-not-null`, `.insert-into-generated`, `.missing-group-by` (MySQL only with `ONLY_FULL_GROUP_BY`), `.derived-table-alias` (MySQL, PG < 16; fix: add an alias, Safe, `alg/13` LINT-02 row 9), `.set-op-column-count`. Messages are `(code, args)`.
- [ ] **Step 1: Write the failing tests** (`alg/13` LINT-01 cases; INSP-01, -02, -03, -05, -06, -07, -12, -13 parity rows from T10):
```rust
#[test] fn suppression_comment_silences_the_next_statement() {}
#[test] fn unused_suppression_warns() {}
#[test] fn unknown_rule_in_suppression_warns() {}
#[test] fn null_comparison_fix_is_safe_and_verified() { /* "SELECT a FROM t WHERE b = NULL" → "… b IS NULL" */ }
#[test] fn fix_loop_converges_in_two_rounds_and_passes_fmt02() {}
#[test] fn unknown_lookup_never_reports() { /* catalog Unknown → no unknown-relation */ }
#[test] fn derived_alias_rule_respects_pg16() {}
#[test] fn derived_alias_fix_adds_an_alias_and_verifies() {}
#[test] fn rule_budget_is_enforced() {}
```
- [ ] **Step 5: Commit** `feat(sql-lint): lint engine with suppressions and verified fixes; correctness rules 1–10`.

**Review:** standard (opus).

## W5: completion, hover, diagnostics, the rest of lint, the analysis host

### Task 32: Lint rules 11–20 and the rule documentation (SQL-LINT-02 rows 11–20) (W5)

**Files:** see T32. Tests: `crates/sql/sql-lint/tests/rules_rest.rs`, goldens; `l10n-check` on the docs.

**Interfaces:** Consumes T31, T27 (destructive reasons), M3's classifier (rule 17). Produces `correctness.alias-in-where` (dialect-aware; allowed in SQLite), `correctness.identifier-too-long` (PG > 63 bytes), `destructive.delete-without-where`, `.update-without-where`, `.always-true-where`, `.join-without-on` (same reason codes as SAFE-07), `suspicious.read-only-side-effect` (class > Read on a read-only connection; INSP-26), `suspicious.unused-cte` (fix: remove, Unsafe), `suspicious.implicit-cross-join` (weak warning), `style.identifier-needs-quoting` (fix: quote via `sql-ident`, Safe); EN + TR Fluent ids `lint-<rule-id>` and long docs `locales/{en,tr}/docs/lints/<rule-id>.md` (SQL examples untranslated; TR for PO review).
- [ ] **Step 1: Write the failing tests** (INSP-04, -08, -14, -26, UNSAFE-02, -04 parity rows; one positive and one negative golden per rule per dialect):
```rust
#[test] fn delete_without_where_matches_safe07_code() {}
#[test] fn unused_cte_fix_is_unsafe_and_never_auto_applied() {}
#[test] fn read_only_side_effect_uses_the_classifier() {}
#[test] fn select_quoted_table_needs_quoting() { /* INSP-14: CREATE TABLE "select"(id int); SELECT * FROM select; */ }
#[test] fn every_rule_has_en_and_tr_docs_and_fluent_ids() {}
#[test] fn twenty_rules_exactly() { assert_eq!(registry().len(), 20); }
```
- [ ] **Step 5: Commit** `feat(sql-lint): destructive, suspicious and style rules; EN/TR rule docs`.

**Review:** standard (opus).

### Task 33a: Completion: context detection and providers (SQL-COMPL-01, -03) (W5)

**Files:** see T33a. Tests: `crates/sql/sql-ide/tests/completion_context.rs`; T10 corpus rows flipped (named exception): **COMPL-01..04, -08, -09, -11..16, -18..21, -23, -24, -26, -29..31, -33..38, -40, -41, -42, -46, -49, -50** (34 rows).

**Interfaces:** Consumes T25 (`Analysis`), T4a Probe mode, T21. Produces `detect` → `CompletionContext` (statement at offset; comment/string/dollar-body rules; identifier part via the dialect's `ident_continue`; opened-quote replace range; qualifier path; the marker `hacivat_c0mpl3t10n_mark` reparse in Probe mode, on the pool; roles from the marker's ancestors; clause kind; expected keywords with noisy ones dropped unless a prefix is typed; the last-keyword fallback; scope from the better of the original and marker trees), and providers for every role (relations incl. CTEs and set-returning functions in FROM, columns per scope incl. outer levels marked "outer", `INSERT INTO t (` minus listed and generated-always columns, `USING (` common columns, types, schemas, databases, settings, roles, enum labels inside a string compared to an enum column, keywords). Unloaded namespaces are `Unknown` (never an empty "no tables").
- [ ] **Step 1: Write the failing tests** (`alg/12` COMPL-01 cases 1–15, COMPL-03):
```rust
#[test] fn select_list_offers_columns_of_from_first() {}
#[test] fn qualified_star_column_only_from_that_alias() { /* SELECT u.| FROM users u JOIN posts p … */ }
#[test] fn insert_column_list_excludes_listed_and_generated() {}
#[test] fn opened_quote_keeps_the_quote_in_the_replace_range() { /* SELECT "Us| */ }
#[test] fn merge_not_matched_insert_values_sees_only_source() {}
#[test] fn outer_column_is_marked_outer() { /* COMPL-15 */ }
#[test] fn no_completion_inside_a_plain_string_or_comment() { /* COMPL-29 */ }
#[test] fn no_connection_offers_keywords_ctes_and_file_ddl() {}
#[test] fn probe_reparse_runs_on_the_pool() {}
```
- [ ] **Step 5: Commit** `feat(sql-ide): completion context detection and providers`.

**Review:** standard (opus) with the Review Focus 3 probes.

### Task 33b: Completion: aliases, qualification and verified insertion (SQL-COMPL-04) (W5)

**Files:** see T33b. Tests: `crates/sql/sql-ide/tests/{insertion,alias}.rs`; T10 corpus rows flipped (named exception): **COMPL-25, -27, -39, ALIAS-01..07, QUAL-01..05** (15 rows).

**Interfaces:** Consumes T25, T21, T6, M4's `sql_ident::{key, quote}`, the `CompletionContext` type (T1a; until T33a merges, tests build contexts directly; the controller merges T33a first). Produces `generate_alias` (custom table → initials → dialect validity → keyword/collision suffix 2..499 → none if equal to the name; Turkish initials kept where valid) and `render_insertion` (qualification Always/OnCollisions/Never per level; quoting per `needs_quoting_at`; exact catalog spelling; **verify by re-resolution on a scratch copy, escalate ≤ 3 times**; keyword case AsTyped/Upper/Lower ASCII-only; `name(┃)`, `name()┃`, window-only `OVER (┃)`). A MySQL name whose key is `ServerDependent` is inserted fully qualified and quoted exactly as the catalog spells it.
- [ ] **Step 1: Write the failing tests** (`alg/12` COMPL-04 cases):
```rust
#[test] fn insertion_reresolves_to_the_target() { /* audit.users and public.users, search_path public: inserting the audit one escalates to "audit.users" */ }
#[test] fn turkish_identifiers_insert_byte_exact() { /* şehir; İşlem; ıd never becomes id */ }
#[test] fn in_stock_alias_is_is2() {}
#[test] fn row_number_gets_over() { /* COMPL-27 */ }
#[test] fn mixed_case_table_is_quoted() { /* COMPL-25 → "MixedCase" */ }
#[test] fn self_join_alias_is_c2() { /* ALIAS-03 (COMPL-39 → `c`, R-M5-56) */ }
#[test] fn server_dependent_mysql_name_is_inserted_qualified_and_exact() {}
```
- [ ] **Step 5: Commit** `feat(sql-ide): aliases, qualification and verified insertion`.

**Review:** standard (opus) with the Review Focus 3 probes.

### Task 34: Completion: JOIN and ON inference, ranking, the function catalog core (SQL-COMPL-02, -05; COMPL-06 data) (W5)

**Files:** see T34. Tests: `crates/sql/sql-ide/tests/{joins,rank,functions}.rs`; T10 rows **JOIN-01..09, -14, COMPL-05, -06, -28, -32, -47** flipped (named exception; 15 rows).

**Interfaces:** Consumes T25, T33a (context types; T1a stubs until it merges), T5/M4-3/M4-6 (FK graph incl. reverse edges, virtual FKs), T1c (usage, the `[completion]` VFK rules). Produces `join_candidates` (after JOIN: in-scope items by distance; tier 1 real FKs both directions incl. composite with `AND` in FK column order; tier 2 stored virtual FKs; tier 3 rule-based virtual FKs (R-M5-11); tier 4 name heuristics `<x>_id`/`<x>Id`/`id_<x>` ↔ `x`, `xs`, `xes`, `x→ies` with PK `id` or `<x>_id`, when the setting is on; alias for the new relation, mandatory when it is already in scope; `existing.col = new.col` by default, D-056), `on_candidates` (after ON: the just-joined item vs items left of it in the same join tree; typed qualifier restricts; existing conditions excluded; `USING (` common names), `rank` (hard filters; match tiers on folded labels incl. WordPrefix initials and the lowest **Folded** Turkish-tolerant tier; the additive integer scores of COMPL-05 step 3 as written; the deterministic sort key; preselect only at tier ≥ Prefix with a ≥ 50 lead; ≤ 200 items; prefix indices above 10k candidates), and `data/functions/<dialect>.toml` (our own curated core from vendor documentation: name, kind scalar/aggregate/window/setof/procedure, `parens`, window-only flag; never DataGrip data, R-07) merged with M4's introspected `FnSig`s. The curated rows carry **args and returns for the MySQL/MariaDB/SQLite built-ins** (M4's snapshots carry their names only, R-M4-33), enough for hover's signature rows; the merge fills a name-only `FnSig` from the curated row and never overrides a known introspected signature (PG built-ins come from `pg_proc` snapshots).
- [ ] **Step 1: Write the failing tests** (`alg/12` COMPL-02 and COMPL-05 cases):
```rust
#[test] fn users_join_offers_posts_existing_first() { /* SELECT * FROM users u JOIN | → "posts p ON u.id = p.user_id" first */ }
#[test] fn posts_join_offers_users() {}
#[test] fn on_offers_fk_condition_before_name_join() {}
#[test] fn self_join_alias_m_or_e2() {}
#[test] fn composite_fk_joins_with_and() { /* JOIN-07 */ }
#[test] fn name_heuristic_on_off() { /* JOIN-09 / JOIN-08 */ }
#[test] fn second_join_first_on_offers_only_its_pair() {}
#[test] fn rank_us_puts_users_first_and_pg_user_last() {}
#[test] fn rank_ui_prefix_beats_word_prefix() { /* uid_legacy before user_id; email dropped */ }
#[test] fn rank_id_matches_ID_under_tr_tr() {}
#[test] fn rank_mus_only_in_folded_tier() {}
#[test] fn count_paren_offers_star_first() {}
#[test] fn usage_raises_a_picked_item_and_decays() {}
#[test] fn huge_catalog_prefilters() { /* 160k columns, empty prefix after FROM: ≤ 200 items, < 5 ms */ }
#[test] fn function_data_has_no_datagrip_source() { /* every row cites a vendor doc URL */ }
#[test] fn mysql_builtin_signature_fills_a_name_only_fnsig() { /* NOW, DATE_FORMAT(date, format), GROUP_CONCAT … */ }
#[test] fn introspected_signature_wins_over_curated() {}
```
- [ ] **Step 5: Commit** `feat(sql-ide): JOIN/ON inference with FK tiers, deterministic ranking, curated function core`.

**Review:** standard (opus).

### Task 35: Hover and diagnostics aggregation (W5)

**Files:** see T35. Tests: `crates/sql/sql-ide/tests/{hover,diagnostics}.rs`.

**Interfaces:** Consumes T25, T21, T31/T32 via `sql-sema::lint` (T32 through stubs, proven in T39), `sql_oracle_pg` (first error), T34's curated signatures. Produces `hover` → `HoverInfo { title, kind, rows: Vec<(MsgId, Arg)>, source_layer, signatures (≤ 5 + "1 of N"; from `FnSig`, or T34's curated rows for name-only built-ins), comment (verbatim, ≤ 3 lines), fixes }` for relations, columns, functions, aliases/CTEs, unresolved names (`Missing` → certain wording; `Unknown` → "not loaded/unknown" wording with the reason); `diagnostics(file, range)` = our syntax errors ∪ **PG libpg_query's first error per statement, authoritative within that statement** (an `OraclePriority::Diagnostics` job on the oracle's own thread, coalesced per statement and dropped when stale, R-M5-28; off the Run path, R-M5-4) ∪ semantic `Missing` ∪ lint; dedup by (range, code); `(code, args)` only, server text as a verbatim `detail` arg.
- [ ] **Step 1: Write the failing tests.**
```rust
#[test] fn hover_on_column_shows_type_nullability_and_source_table() {}
#[test] fn hover_shows_the_source_layer() { /* "from file DDL above" in Script mode for COMPL-49's table */ }
#[test] fn pg_first_error_supersedes_ours_in_that_statement() {}
#[test] fn server_text_is_a_verbatim_detail_never_a_message() {}
#[test] fn unknown_is_silent_missing_reports() {}
#[test] fn mysql_builtin_hover_has_a_signature_offline() { /* hover on DATE_FORMAT with a MySQL 8.4 snapshot and no connection */ }
#[test] fn diagnostics_are_codes_and_args_only() { /* no English in sql-ide output: grep test over Msg values */ }
```
- [ ] **Step 5: Commit** `feat(sql-ide): hover with source layers; diagnostics aggregation with the PG oracle's first error`.

**Review:** standard (opus).

### Task 36: The analysis host and the `LanguageService` implementation (UI-EDIT-15; R-M5-5, R-M5-25) (W5, gpui)

> **T1a carry (N10):** hot paths (completion, hover, per-statement diagnostics, the worker's statement parses) send owned jobs with `ParsePool::run` (the pool's threads); `run_blocking` starts a fresh 16 MiB scoped thread per call and is for rare borrowed work only. The analysis host thread starts with `sql_text::stack::spawn_big_stack`.

> **v3 (M4-1):** the app resolves each console's profile through `CatalogHub` (`hacivat-introspect/src/hub.rs:137`, `get`/`ensure`) and hands the host an `Arc<Catalog>`; the bridge holds `Catalog::subscribe()` (a `tokio::sync::broadcast::Receiver<CatalogEvent>`, `snapshot.rs:688`), writes `CatalogSnapshot` (HIGH) on `Published` and `NamespaceReplaced`, ignores `PendingConfirmation`, and on `RecvError::Lagged` re-reads `current()` (`:672`) and writes that (test `lagged_subscription_rereads_the_current_snapshot`). The analysis reads `SnapshotView::new(current)` (`view.rs:251`). `SqlLanguageService` (`service.rs:300`) is one per app; the host and the parse pool hang off it. The document origin arrives as `DocOrigin` (R-M5-35). Usage recording follows R-M5-15 v3 (no private consoles yet). The M3 methods' behaviour, the fast path and every M4b band test stay unchanged.

**Files:** see T36. Tests: `crates/app/hacivat-sql-editor/tests/{host,bridge,service_m5}.rs`.

**Interfaces:** Consumes T25, T33a–T35 (through `sql-ide`; same-wave stubs, proven in W6), M4-1..12, M4b-1, M3-1. Produces:
- the **host thread** (16 MiB stack, marked big) owning `SqlDb`, fed by the worker's committed snapshots (text, version) and context changes (dialect, lex modes, connection, resolve mode default by document origin per D-055, `FileSettings`);
- the app's **`ParsePool`** (`min(4, cores / 2)` threads; the worker's interim pool from Task 18 is handed over);
- `catalog_bridge`: **only** the subscription to M4's `Catalog::subscribe()` (through `CatalogHub`, A-10) that writes `CatalogSnapshot` with HIGH durability on `Published`, cancelling readers; it never blocks on I/O (no adapter: `SnapshotView` already implements `sql_catalog::CatalogView`, A-22);
- **readers as jobs on the parse pool** (never on the GPUI background executor) per UI-EDIT-15 step 3 priorities (completion immediate; diagnostics: parse immediate per statement, semantic 150 ms; folding 300 ms), one in-flight request per kind per document, newer cancels older, timeouts (completion 2 s → "No suggestions (timed out)", others 5 s silent), **`catch_unwind` at the bridge** (a panicking request yields an empty result, logged once), result acceptance by version (equal → apply; older position-based → map through the `ChangeLog` or drop and re-request; completion per UI-EDIT-16 step 6);
- `Refresh` on context changes, `status()` (resolve mode, reduced features, catalog freshness), usage recording (R-M5-15: **nothing when history is disabled or the console is private**, D-061) through the `UsageSink` trait the editor crate declares and `hacivat-app` implements (no `hacivat-exec` edge, `SqlEditorReachesExec`).
- The M3 methods' behaviour is unchanged (the M3 `worker`, `preview_truth` and D-011 goldens stay green).
- [ ] **Step 1: Write the failing tests** (UI-EDIT-15 cases 1–5 plus):
```rust
#[gpui::test] fn semantic_result_is_mapped_through_later_edits(cx: &mut TestAppContext) {}
#[gpui::test] fn token_edited_inside_drops_that_item_only(cx: &mut TestAppContext) {}
#[gpui::test] fn older_completion_is_dropped_after_a_non_prefix_edit(cx: &mut TestAppContext) {}
#[gpui::test] fn connection_switch_refreshes_within_200ms(cx: &mut TestAppContext) {}
#[gpui::test] fn host_panic_keeps_the_editor_usable(cx: &mut TestAppContext) { /* L1 highlight, statements and Run keep working */ }
#[gpui::test] fn deep_nesting_through_a_reader_does_not_overflow(cx: &mut TestAppContext) { /* the real request path: request_completion/hover/diagnostics on "(" × 10_000 and CASE-in-args-in-subquery × 10_000 → empty or TooDeep diagnostics; process alive */ }
#[gpui::test] fn readers_run_on_the_parse_pool(cx: &mut TestAppContext) { /* on_big_stack() true inside every sql-ide entry under test-support */ }
#[gpui::test] fn catalog_publish_cancels_and_recomputes(cx: &mut TestAppContext) {}
#[gpui::test] fn unloaded_schema_is_unknown_and_enqueues_one_load(cx: &mut TestAppContext) { /* HV-MODEL-02 test 2 through the bridge */ }
#[gpui::test] fn console_defaults_to_playground_file_to_script(cx: &mut TestAppContext) {}
#[gpui::test] fn private_console_records_no_usage(cx: &mut TestAppContext) {}
#[gpui::test] fn no_analysis_work_on_the_ui_thread(cx: &mut TestAppContext) { /* thread-id probes in sql-ide entry points under test-support */ }
#[gpui::test] fn m3_preview_truth_and_d011_unchanged(cx: &mut TestAppContext) {}
```
- [ ] **Step 5: Commit** `feat(sql-editor): salsa analysis host, parse pool, catalog subscription and the versioned, cancellable language service`.

**Review:** security-sensitive (the UI-thread rule and Run unchanged). Probes: a reply delivered synchronously inside `change` (reentrancy rule); a catalog lookup that awaits; a request for a closed document; two consoles on different connections sharing a statement text; a reader spawned on `cx.background_executor()`.

### Task 37: Docker conformance for M5's inferred facts (R-M5-17) (W5, Docker)

**Files:** see T37. Tests: `crates/core/hacivat-exec/tests/docker_m5_conformance.rs`.

**Interfaces:** Consumes T4b (precedence tables), T21 (visibility matrix). Produces one Docker test per inferred row: C-P1 precedence (`SELECT <expr>` pairs whose result differs by grouping) for MySQL 8.0/8.4, MariaDB, SQLite, asserting our parse tree's grouping equals the server's result; C-R1 select-alias visibility in WHERE/GROUP BY/HAVING/ORDER BY for PG, MySQL, MariaDB, SQLite against our matrix; C-R2 PG `search_path` with `pg_temp`/`pg_catalog`; C-R4 MariaDB identifier comparison (repeat #mysql-turkish on MariaDB); C-P2 PG transactional DDL rollback; **PG error position `P` counts characters** (a statement with a preceding `ü`) for T39; C-P3 PG utility statements reject protocol parameters (`alg/11` §3; spec §8 item 15) — first check the M3 ledger: if M3 already pinned it, cite that test instead of adding one. A failing row changes the table (data) or the matrix, never the test.
- [ ] **Step 1: Write the failing tests.**
```rust
#[tokio::test] #[ignore = "docker"] async fn precedence_rows_match_servers() {}
#[tokio::test] #[ignore = "docker"] async fn select_alias_visibility_matrix() {}
#[tokio::test] #[ignore = "docker"] async fn pg_search_path_pg_temp_and_catalog() {}
#[tokio::test] #[ignore = "docker"] async fn mariadb_identifier_comparison() {}
#[tokio::test] #[ignore = "docker"] async fn pg_transactional_ddl_rollback() {}
#[tokio::test] #[ignore = "docker"] async fn pg_error_position_is_in_characters() {}
#[tokio::test] #[ignore = "docker"] async fn pg_utility_statements_reject_protocol_parameters() {}   // C-P3, unless M3 covered it
```
- [ ] **Step 5: Commit** `test(exec): Docker conformance for precedence, alias visibility, search_path, MariaDB names, PG error positions`.

**Review:** standard (opus).

## W6: app wiring

### Task 38: Completion wiring end to end (UI-EDIT-16 with the real service) (W6, gpui)

> **v3:** UI-thread work in the popup path stays inside the frame rule (GC); `production_console_completion_never_hides_trust_signals` also covers the M4b script tab on `@production` (same capsule and hairline, M4b GC "The tab's connection is the one it was opened under").

**Files:** see T38. Tests: `crates/app/hacivat-app/tests/completion_m5.rs`.

**Interfaces:** Consumes T7, T33a, T33b, T34, T36, M4's `SnapshotView` and system snapshots. Produces: `PopupItem`s from `CompletionItem`s (kind icons, detail via Fluent with ICU4X-formatted row estimates "table · public · ~12k rows", tolerant keys), the auto-popup after `FROM`/`JOIN` + space (D-071), the post-insert hook in `view.rs` (named lines) for re-trigger on `.`, keyword case from settings, alias mode, usage recording on accept through `UsageSink` (declared in `hacivat-sql-editor`, implemented in `hacivat-app`, R-M5-15), "Loading…"/"No suggestions" rows. Reduced mode (tier ≥ 2): explicit invoke shows lexer keywords only.
- [ ] **Step 1: Write the failing tests.**
```rust
#[gpui::test] fn corpus_compl_rows_through_the_real_popup(cx: &mut TestAppContext) { /* COMPL-04, -25, -27, JOIN-01 end to end: type, wait, Enter, assert the buffer text */ }
#[gpui::test] fn space_after_from_opens_after_100ms(cx: &mut TestAppContext) {}
#[gpui::test] fn production_console_completion_never_hides_trust_signals(cx: &mut TestAppContext) {}
#[gpui::test] fn reduced_mode_offers_keywords_only(cx: &mut TestAppContext) {}
#[gpui::test] fn completion_works_on_a_read_only_production_console(cx: &mut TestAppContext) {}
#[gpui::test] fn builtins_complete_offline_per_version(cx: &mut TestAppContext) { /* every PG/MySQL/MariaDB version with a snapshot, no connection: a built-in function and a system view complete */ }
#[gpui::test] fn detail_numbers_follow_the_region_locale(cx: &mut TestAppContext) { /* L15(d): tr region → "~12.345 satır" */ }
```
- [ ] **Step 5: Commit** `feat(app): completion end to end with the SQL language service`.

**Review:** standard (opus).

### Task 39: Diagnostics, hover, problems panel and execution-error positions (UI-EDIT-18 app half) (W6, gpui)

> **v3 (R-M5-38):** the panel is `ActiveResult::Problems` in the results tile (`results/tabs.rs:74` beside Output, strip `results/toolbar.rs:118`), file `results/problems.rs`. Its list keeps the focused row still while diagnostics stream in (`FollowFocus`, R-DF-8), its filter row uses `ButtonKind::Tool`, and closing or emptying it while focused sends focus to the results tile's home, then the editor (demofix-9/11). ⌘J / Ctrl+J reach it; F8 never moves focus. Execution-error anchoring reads the sent text through `exec_ui` as v2 says. New tests: `problems_list_keeps_the_focused_row_still_while_updating`, `problems_tab_sits_next_to_output`, `f8_keeps_focus_in_the_editor`.

**Files:** see T39. Tests: `crates/app/hacivat-app/tests/{diagnostics_m5,problems}.rs`, `crates/core/hacivat-exec/tests/docker_m5_conformance.rs` (the `P` row is T37's).

**Interfaces:** Consumes T8, T35, T36, T37, T46. Produces: `EditorDiagnostic`s from `Diag` (Fluent rendering; server text verbatim with the translated wrapper "Server error {sqlstate}: {message}"), the problems panel (R-M5-23; grouped by statement, severity filter, "N more", F8 navigation, AccessKit list), hover content rendering, **execution errors** mapped to the editor: PG `P` (1-based **characters** in the sent text, converted through the unit's sent-text → editor offset map, clamped to the unit), MySQL `near '…'` (unique match inside the unit, else the whole unit), SQLite → the whole unit; anchored to the unit, stale on edit, removed on re-execution; semantic items cleared on catalog refresh; and the **boundary refinement** of Task 46: the worker (named lines) applies `refine` results only when the document version is unchanged, updates the editor-mode items, and shows `MissingSemicolonSuspected` as a hint at a confirmed boundary.
- [ ] **Step 1: Write the failing tests** (UI-EDIT-18 cases 2–4):
```rust
#[gpui::test] fn pg_position_is_character_based(cx: &mut TestAppContext) { /* "SELECT 'ü', * FROM t WHERE x = 'a` + 1" error P = 30 → squiggle at the 30th character */ }
#[gpui::test] fn mysql_near_fragment_is_underlined_when_unique(cx: &mut TestAppContext) {}
#[gpui::test] fn rerun_success_removes_the_execution_error(cx: &mut TestAppContext) {}
#[gpui::test] fn problems_panel_counts_and_navigates(cx: &mut TestAppContext) {}
#[gpui::test] fn turkish_server_message_is_shown_verbatim(cx: &mut TestAppContext) { /* lc_messages=tr_TR on pg17-tr */ }
#[gpui::test] fn refinement_applies_only_to_an_unchanged_version(cx: &mut TestAppContext) {}
#[gpui::test] fn refined_boundary_never_changes_the_run_preview(cx: &mut TestAppContext) {}
```
- [ ] **Step 5: Commit** `feat(app): diagnostics, hover, problems panel and execution-error positions`.

**Review:** standard (opus).

### Task 40: Format and lint wiring; one-click Safe fixes (SQL-FMT in the editor; R-M5-12) (W6, gpui)

> **v3 (R-M5-35):** `.hacivat/sql.toml` is read only, through `hacivat-scripts`' `fileio`/`pathsafe` with the tab's env, as untrusted data; Hacivat never writes it. Library files reach the format/lint commands as `DocOrigin::LibraryFile`. New tests: `project_lint_file_is_never_written`, `project_lint_file_with_unknown_keys_is_a_diagnostic`, `project_lint_file_cannot_change_safety_or_connection_settings`, `project_lint_file_symlink_outside_the_library_is_refused`.

**Files:** see T40. Tests: `crates/app/hacivat-app/tests/{format_m5,lint_m5}.rs`.

**Interfaces:** Consumes T30, T32, T36, M4b-1. Produces `editor.reformat` (⇧⌥F / Shift+Alt+F, Linux also Ctrl+Shift+I, R-M5-18; selection → statements intersecting it; no selection → the statement at the caret; "Reformat file" in the palette), `editor.keyword_case` (FMT-03 on any dialect), edits applied as **one undo group** with carets kept by anchors, the "N formatted · M skipped" toast, nothing applied when verification fails; lint configuration from Settings and the library's `.hacivat/sql.toml` (M4b-1), suppression comments honoured, **Apply fix** in hover and the problems panel for `Safe` fixes only (verified, one undo group).
- [ ] **Step 1: Write the failing tests.**
```rust
#[gpui::test] fn reformat_is_one_undo_group_and_keeps_the_caret(cx: &mut TestAppContext) {}
#[gpui::test] fn failed_verification_changes_nothing(cx: &mut TestAppContext) {}
#[gpui::test] fn format_never_runs_on_save_by_default(cx: &mut TestAppContext) {}
#[gpui::test] fn project_lint_file_overrides_user_settings(cx: &mut TestAppContext) {}
#[gpui::test] fn unsafe_fix_has_no_apply_button(cx: &mut TestAppContext) {}
#[gpui::test] fn sqlite_reformat_is_keyword_case_only(cx: &mut TestAppContext) {}
#[gpui::test] fn fix_waits_for_the_oracle_or_refuses(cx: &mut TestAppContext) { /* oracle busy with 200 diagnostics jobs: the fix verify job (FixVerify priority) runs first or the fix is refused; never applied unverified */ }
```
- [ ] **Step 5: Commit** `feat(app): reformat and keyword-case commands; lint configuration; one-click Safe fixes`.

**Review:** security-sensitive (text the user will run). Probe: a fix whose verification is skipped when the PG oracle is busy (must wait or refuse, never apply unverified).

### Task 41: Status-bar resolve mode, result-tab titles from the source table, catalog collation for the grid sort (carries) (W6, gpui)

> **v3 (M4b-6, M4b-7):** titles come from `results/tabs.rs:385` `title` / `:392` `title_with_source` / `:403` `titles` and `hacivat-exec/src/titles.rs` (no new `results/titles.rs`); the collation lookup replaces `CollationUse::Unknown` (`results/sort.rs:664`) / `Fallback { name }` (`:655`) where the catalog knows the column's collation (`ColumnInfo.collation`); the resolve-mode segment goes into `console/status.rs` (the editor segment), not `connections/status.rs`. "Reveal in explorer" calls `explorer::live::reveal` (`live.rs:2079`).

**Files:** see T41. Tests: `crates/app/hacivat-app/tests/{status_lang,result_titles,sort_collation}.rs`.

**Interfaces:** Consumes T22 (touched objects), T36, M4-3 (column collation), M4-9 (`reveal`, A-17). Produces: the status segment "Playground"/"Script" as a button (toggles per document, D-055), the reduced-features badge (R-M5-16), catalog freshness text when completion meets `Unknown`; result-tab titles from the single read relation when exactly one (`orders`, else M3's comment/ordinal titles); the grid's local sort uses the column's catalog collation when known (Turkish `tr-x-icu`, MySQL `utf8mb4_tr_0900_ai_ci`), keeping the code-point fallback and "collation unknown" tooltip otherwise (T36 R1); "Reveal in explorer" in the hover card (M4-9, A-17).
- [ ] **Step 1: Write the failing tests.**
```rust
#[gpui::test] fn status_segment_toggles_mode_and_recomputes(cx: &mut TestAppContext) {}
#[gpui::test] fn single_table_select_titles_the_tab(cx: &mut TestAppContext) {}
#[gpui::test] fn turkish_collation_column_sorts_ilik_irmak_istek_izmir(cx: &mut TestAppContext) {}
#[gpui::test] fn unknown_collation_keeps_the_m3_fallback(cx: &mut TestAppContext) {}
```
- [ ] **Step 5: Commit** `feat(app): resolve-mode segment, result titles from the source table, catalog collation for local sort`.

**Review:** standard (sonnet + controller check).

### Task 42: Settings rows for completion, formatter and lint (W6, gpui)

> **v3 (M4b-8):** rows go into `settings_ui/rows.rs` and the search index `settings_ui/search.rs` (Turkish-tolerant per D-074, as M4's rows do).

**Files:** see T42. Tests: `crates/app/hacivat-app/tests/settings_m5.rs`.

**Interfaces:** Consumes T1c keys, T30 (preview), T32 (rule list). Produces the three Settings pages of surface 7 (search-indexed; Turkish-tolerant search per D-074), the formatter live preview (formats a fixed sample with the current options), the lint rule table (severity per rule; "set in project file" note when `.hacivat/sql.toml` overrides), "Clear completion history" (R-M5-15).
- [ ] **Step 1: Write the failing tests.**
```rust
#[gpui::test] fn every_m5_key_has_a_row_and_a_search_hit(cx: &mut TestAppContext) {}
#[gpui::test] fn formatter_preview_updates_on_option_change(cx: &mut TestAppContext) {}
#[gpui::test] fn clear_completion_history_empties_the_table(cx: &mut TestAppContext) {}
```
- [ ] **Step 5: Commit** `feat(settings): completion, formatter and lint pages`.

**Review:** standard (sonnet + controller check).

## W7–W8: measurement, shots, gate

### Task 43: Performance gates and B3 in the real app (W7, gpui)

> **v3:** add the M5 modes to `bench/b3.rs` `Mode` (`:151`: today Typing, TypingLongLine, TypingWithResults, Scroll, Open, ImeBounds, TypingMultiCaret, TypingWithFolds) and `bench/mod.rs`; P1's 160k-column catalog is M4's `hacivat-meta/src/fixture.rs` `large_pg_catalog` and the G1 bench `bench/catalog.rs`. **P14 (new): the same-frame preview stays under its 2 ms budget with M5's analysis running** (the `fast.rs` `same_frame_cost` shapes, `preview_with` included; worst ≤ 2 ms, no demotion in the typing run). The PO deferred all manual measurements to a planned quiet window (2026-12-01): the gate's manual rows wait for it. Record the active-window GPU footprint next to P5 (PF-20).

**Files:** see T43. Tests: perf tests in `sql-ide`, `sql-sema`, `sql-parser`, `sql-fmt`; `crates/app/hacivat-app/src/bench/**` (modes `completion_popup`, `typing_with_analysis`, `open_2mb`, `completion_snapshot_view`, `classify_while_formatting`); `xtask bench-ide`.

**Measured, with the budget and the source:**

| # | Measure | Budget | Source |
|---|---|---|---|
| P1 | Completion engine request (keystroke → `CompletionList`), p95 over 1,000 requests at random identifier positions in a **1 MB** file (≈ 2,500 statements: the seed-schema statement generator, mixed DQL/DML/DDL), PG / MySQL / SQLite, Playground and Script, against a **160k-column** catalog: once over `MemCatalog`, once **over M4's `SnapshotView`** (app bench, A-22) | **< 20 ms** | spec §3.3; `alg/10` P2 exit |
| P2 | Explicit invoke → popup painted, real app, on **UI-EDIT-16 test 6's 50k-line file**, PO's Mac (and rented Windows/Linux, L2) | **≤ 50 ms p95** | ADR B3; spec §3.3 |
| P3 | Typing latency on the 50k-line (~2 MB) file with analysis on (L2, diagnostics, completion armed) | ≤ 16 ms p95 | ADR B3 |
| P4 | Open 2 MB: first paint / full tree + folds in background | ≤ 150 ms / ≤ 600 ms | `alg/25` §2.1 |
| P5 | Memory for a 2 MB file (rope + trees + salsa + caches) | ≤ 64 MB | `alg/25` §2.1 |
| P6 | Warm completion after a cold start with a cached 160k-column catalog | < 1 s | HV-MODEL-03 |
| P7 | Parser throughput | 50–100 MB/s target (report) | `alg/11` PARSE-02 |
| P8 | Classifier per 10 KB after the switch, per dialect | 1 ms spec; 2 ms interim (R-M5-21) | R-M3-53 |
| P8b | Classifier p95 per 10 KB on PG **while a 2 MB PG file is being reformatted** (R-M5-28) | same as P8 | R-M5-28 |
| P9 | Very long line (100k chars) worst keystroke at 120 Hz | ≤ 16 ms (carry) | ADR 0001 addendum |
| P10 | Release binary size vs the M4b gate | report (PO question 9) | `m3b.md` §4.3 |
| P11 | Typing p95 and the long-line worst keystroke **with soft wrap on** | ≤ 16 ms | UI-EDIT-07; T12b |
| P12 | Popup refilter: keystroke → frame | ≤ 16 ms | UI-EDIT-16 |
| P13 | Whole-file reformat time, 2 MB PG | report | R-M5-29 |

- [ ] **Step 1: Write the failing tests** (`#[ignore = "perf"]`, `HACIVAT_PERF=1`): `completion_p95_under_20ms_on_1mb_{pg,mysql,sqlite}_{playground,script}`, `completion_p95_over_snapshot_view`, `typing_p95_with_analysis`, `typing_p95_with_wrap`, `refilter_frame_16ms`, `open_2mb_full_tree_600ms`, `memory_2mb_under_64mb`, `warm_completion_after_cold_start`, `classify_10kb_per_dialect`, `classify_while_reformatting_2mb_pg`, `long_line_keystroke`, `long_line_keystroke_with_wrap`, `reformat_2mb_pg_report`.
- [ ] **Step 4 extra:** the manual gate runs on the PO's Mac (and rented Windows/Linux machines) recorded in `docs/benchmarks/m5.md` with machine, build hash and raw captures (spec §3.3 "How they are measured"). Hosted CI runs `bench-ide` as a relative regression signal only.
- [ ] **Step 5: Commit** `perf(m5): completion, typing, wrap, open, memory and classifier gates`.

**Review:** standard (opus).

### Task 44: Shots, cross-surface tests, DESIGN.md (W7, gpui)

> **v3:** the shots harness now also checks escaped bidi isolates (check (h), demofix-7) and focus-ring room (check (n), inputnav-1); every M5 surface passes both and the trust check. The baseline is the M4b-refreshed one (PF-23). Cross-surface adds: the completion popup over a script tab bound to `@production`; the hover card while the tab-drag skeleton preview is up (the drag cancels it); the problems tab while a Run-as-script strip shows (PF-1's floor).

**Files:** see T44. Tests: `crates/app/hacivat-app/tests/shots/m5.rs` (surfaces 1–8 × dark/light × en/tr/en-XA/tr-XT × 1440/960), `tests/cross_surface_m5.rs`.

- **Cross-surface:** completion popup over a production console (trust signals drawn), hover over a stale execution error, problems panel with the error bar open, replace bar with find matches, soft wrap with folds and diagnostics, a reformat while completion is open (closes it), IME composition while hover is open (hover closes), a refined-boundary hint next to a squiggle, ⇧⌥F reformat while the find bar is open.
- [ ] **Steps:** shots self-checks; shot-diff vs the M3/M4 baselines at zero tolerance (only listed, intended changes); DESIGN.md "Language intelligence" section (completion, hover, diagnostics, problems, status segment) for PO approval.
- [ ] **Commit** `test(app): M5 shots and cross-surface checks; DESIGN.md language section`.

**Review:** standard (opus) + PO design review.

### Task 45: M5 gate (W8, with the controller)

> **v3:** E9 drops "IME rows 5a/5b signed by the PO" (R-PO-IME-1). E10 also checks the "Pre-flight (v3)" table: every PF row closed or routed as written. E2's manual runs happen in the PO's planned quiet window. `po-demo-m5.md` names modifier keys in words ("Control", "Option", "Command"), not only glyphs (M4b demo lesson, ledger "F16 re-check"), and steps one stage at a time.

**Files:** `docs/benchmarks/{m5.md,po-demo-m5.md}`; `design/baselines/m5/**` after PO sign-off; deletion of `classify_interim_here` and the interim plan arm (R-M5-7) after E6 is green. The moved second-opinion code and `interim_verdicts.tsv` stay.

**Opens no earlier than day 7 of the nightly `m5-fuzz` run** (counted from Task 19's merge; `classify_switch_monotone` from Task 26's merge).

| # | Criterion (spec §6 M5 exit first) | Evidence |
|---|---|---|
| E1 | **Completion p95 < 20 ms on a 1 MB file** (P1, every dialect and mode, `MemCatalog` and `SnapshotView`) | T43; `bench-ide` output in `m5.md` |
| E2 | **B3 popup ≤ 50 ms in the real app** (P2) and typing ≤ 16 ms p95 with analysis on (P3, P11), PO's Mac + rented Windows/Linux | T43 manual runs |
| E3 | **COMPL/JOIN/ALIAS/QUAL families green:** 0 pending, every non-skipped non-divergent row passes (COMPL 42, JOIN 10, ALIAS 7, QUAL 5 or 6); divergences listed for the PO; `builtins_complete_offline_per_version` green (M4's offline exit through real completion) | T10 runner, T33a, T33b, T34, T38 |
| E4 | **Formatter idempotency and token equivalence on the corpora:** FMT family; every PG regression statement our Strict parser accepts; the MySQL/SQLite corpora; 0 verify failures outside "verbatim by design"; **≥ 95 % of Strict-accepted PG regression statements formatted, not skipped** (R-M5-29), skips only from the enumerated `SkipReason` list with counts per reason | T29, T30 |
| E5 | **Differential accept/reject vs libpg_query ≥ 98 %** on supported kinds (both tags) with the supported denominator size shown, `pg_supported_kinds.toml` unchanged since T14b's review (or each change a logged ruling); 100 % on SAFE-06; **kind agreement 100 % on every agree-accept statement**; all-statements rate shown | T19, T14b |
| E6 | **SAFE-06 still green after the switch:** runs A/A′/B on the Docker matrix; read corpus 0 false denials (PG with the cross-check on); `switch_is_monotone_on_the_full_report` against the live interim path and then, after the deletion, against `interim_verdicts.tsv`; every `relaxed.toml` row admitted and on the PO list; mutation properties; no `classify_switch_monotone` crash | T23, T26, T27 |
| E7 | MySQL/MariaDB parse agreement with the servers ≥ 98 % on comparable kinds (comparable denominator and 1295 kinds listed per version); SQLite ≥ 98 % **vs the server's prepare if Task 1d (ii) found a discriminator, otherwise "vs sqlparser + hand list", stated as such** (R-M5-20) | T20, T1d |
| E8 | Lint: 20 rules, goldens per dialect, INSP parity rows green; EN/TR docs | T31, T32 |
| E9 | Named tests green: UI-EDIT-18 cases 1–5 (`parse_error_waits_while_the_caret_is_in_the_statement`, `pg_position_is_character_based`, `mysql_near_fragment_is_underlined_when_unique`, `rerun_success_removes_the_execution_error`, `edit_marks_an_execution_error_stale`), `pg_error_position_is_in_characters` (T37), `replace_all_is_one_undo_group`, `ui_edit_07_test_4_breaks_after_the_comma`, the T46 SPLIT-03 goldens; IME rows 5a/5b signed by the PO | T8, T11, T12a, T12b, T35, T37, T39, T46 |
| E10 | Carries closed or explicitly routed (table "Carried items"); every row of "Interfaces produced for M6–M8" has its test green | ledger; T4b, T14b, T16, T17, T21, T22, T26 |
| E11 | Shots 0 violations; only listed changes; DESIGN.md section approved; TR strings reviewed | T44; PO |
| E12 | Gates green: full test set incl. `turkey-test`, `gen-syntax --check`, nightly fuzz with no crash for 7 days, `sql-differential`, `docker-full` | CI |
| E13 | **UI-EDIT-15, -16 and -18 complete** (spec :540): every numbered test case of the three algorithms maps to a named test (a table in `m5.md`: case → test → task) and passes | T7, T8, T36, T38, T39 |
| E14 | Keymap: the R-M5-18 table bound as listed; the `[[accepted_option_chord]]` row matches the Option-level `MAC_LAYOUTS` data and the PO saw the per-layout table for ⇧⌥F | T1b; PO |

- [ ] **Steps:** clean; run the full set; shot-diffs; CI record; the PO's Mac runs; `po-demo-m5.md` (completion on PG/MySQL/SQLite including JOIN and Turkish identifiers, hover with a MySQL built-in signature, diagnostics, a format round-trip with ⇧⌥F, a classifier denial still in place on a read-only MySQL connection, a production confirmation still asked after the switch); `m5.md` with every ruling for PO confirmation, the `relaxed.toml` rows, the divergence counts and the Deferred table; delete the gated interim orchestration and re-run `switch_props` against the golden; **Commit** `docs(m5): gate record, PO demo checklist, approved baselines`.

---

## Open questions for the PO

Batched in `po-questions-m5.md` (same folder), each with a recommended default that is in force until the PO answers. Top five: the keyboard chords that remain open after the PO's VS Code input (the ⇧⌥F per-layout cost, completion on macOS, hover by keyboard on Windows/Linux, soft wrap) (R-M5-18); the formatter default style (R-M5-19); what counts toward the 98 % (R-M5-10); the MySQL/SQLite parser bar (R-M5-20); the PG cross-check rule, now with the spec conflict named (R-M5-6). Others: one-click fixes in v1 (R-M5-12), `$$` selections stay refused (R-M5-8), Turkish JOIN rules (R-M5-11), `sqlparser` size (R-M5-7), classifier speed (R-M5-21), local usage ranking (R-M5-15), problems panel placement (R-M5-23), auto-alias (R-M5-24), the divergence counts (R-M5-9), running one CTE body (R-M5-27).

**v3:** see "PO questions: v3 status" at the end.

## Self-review notes

- **Spec coverage (§6 M5).**

  | Spec item | Tasks |
  |---|---|
  | PG parser and the PG oracle | T3, T4a, T4b, T13, T14a, T14b, T18, T19 (oracle as differential), T23/T26 (oracle + own cross-check), T29 (fingerprint, job priorities), T35 (oracle first error), T46 (oracle split check) |
  | MySQL/MariaDB and SQLite parsers | T15, T16, T17, T20 (methods from T1d) |
  | salsa, resolution | T1d (i), T5, T6, T21, T22, T25, T36 |
  | completion, hover, diagnostics | T7, T8, T10, T33a, T33b, T34, T35, T38, T39 |
  | lint (20 rules) | T31, T32, T40 |
  | formatter (PG/MySQL), FMT-03 | T29, T30, T40 |
  | non-PG classifier switch + sqlparser second opinion | T23, T26, T27 |
  | UI-EDIT-15, -16, -18 | T1b, T7, T8, T36, T38, T39; E13 maps every numbered case |
  | Exit: p95 < 20 ms; B3; corpus; formatter; ≥ 98 %; SAFE-06 | T43, T10/T33a/T33b/T34, T29/T30, T19, T26 → T45 E1–E6 |
  | `alg/10` §0.5 P1/P2 extras: SPLIT-03 oracle, SPLIT-04 subquery policies, SAFE-07 semantic, RES-05 own tree | T46, T28, T27, T22 |
  | M3 carries routed to M5 | "Carried items" table |
  | What M6–M8 take from M5 | "Interfaces produced for M6–M8" (T4b, T14b, T16, T17, T21, T22, T26) |
- **Not in M5 on purpose:** see "Deferred work"; every row cites the spec deferral or a ruling.
- **[Unknown]s that need a check before or during the task that owns them:** the salsa 0.28 handle model (T1d (i), before T1a pins it); the SQLite syntax/name discriminator (T1d (ii)); the MySQL/MariaDB oracle method and the 1295 kinds (T1d (iii)); the executor stacks (T1d (iv)); the `rowan` crates.io version and the `ungrammar` licence (T1a); what ⇧⌥F and ⌥Z type on the six Mac layouts (T1b's probe; ⌥Z = `ż` on Polish Pro is Inferred); the free `editor.show_info` chord on Windows/Linux (T1b, from the listed candidates); the PG 18 regression tag name (T19); the PG `P` unit (T37); the hover delay (R-M5-14, a decision); DataGrip's defaults for auto-alias and formatter (no observations exist); M4 v2's final names, the `FnSig` "name only" flag and the MySQL non-ASCII fold rule (pre-flight; M4 Task 17's probe); the MySQL/SQLite precedence rows (T37); whether M3 already pinned C-P3 (T37).
- **Known risks** (also in the gate report):
  - **The parser is the long pole.** Three dialect grammars (six tasks) feed the classifier, the resolver and the formatter at once. A weak MySQL grammar shows up as **false denials** on read-only MySQL/MariaDB/SQLite connections after the switch (the safe direction, but users feel it). Mitigations: T20's server differential before T26, the read corpus at 0, and the `relaxed.toml`/`known_gaps.toml` discipline.
  - **Two parsers that must agree** (own vs libpg_query for PG, own vs sqlparser elsewhere) make every grammar gap a denial or a pinned listing. On PG a kind mismatch denies in **every** profile, so T19's 100 % kind gate is hard. The 98 % bar may need several fix rounds. Both rates are always shown, so the PO sees the real coverage.
  - **M4 is being revised in parallel.** The interface table is read from M4's amendments, but two items are still pending in M4 v2 (the `FnSig` "name only" flag; MySQL non-ASCII matching as `ServerDependent` until M4 Task 17's probe). The pre-flight re-checks by amendment id.
  - **Performance with a 160k-column catalog** (completion < 20 ms) depends on prefix indices and salsa backdating, now also over M4's `SnapshotView`. T34's `huge_catalog_prefilters` and T25's backdating tests are early warnings before T43.
  - **Classifier time** may grow with the PG cross-check and with format/diagnostics load on the libpg_query thread (R-M5-21, R-M5-28; P8b measures it), and **binary size** stays +6.5 MiB for `sqlparser` (R-M5-7, PO question 9).
  - **The ⇧⌥F exception** costs one character per Mac layout that does not yield; the PO sees the per-layout table at T1b's review (E14).
  - **W6 is five gpui tasks** that all touch the console's editor surfaces; 17 gpui tasks overall. Disk and slots make W6 the wall-time bottleneck (+½ wave on the 2-slot schedule).
  - **Generated code** across six parallel grammar tasks: conflicts are resolved by regeneration only (GC "Generated files"); a hand-merged generated file is a review failure. Shared `core.ungram` rules are written once by T1a, so parallel grammar tasks should not need to touch them.

## Changelog (v1 → v2)

Every finding of `plan-m5-review.md` is listed with what changed. "Accepted" means the amendment is folded into the task text as the review asked. "Accepted, other branch" or "accepted with correction" says where v2 differs from the review's wording and why. No finding is rejected outright.

| # | Finding | Decision | What changed in v2 (where) |
|---|---|---|---|
| CL-1 | **C1** parser on executor threads without the 16 MiB stack | Accepted (controller ruling C1: option a, a dedicated big-stack parse pool) | GC "Threading and stacks"; R-M5-5 (readers on the pool), new R-M5-25; T1a `pool` seam + tests; T4a builds `ParsePool`; T4b `max_depth_fits_half_the_parser_stack` (debug and release) and the NEEDS_CONTEXT rule for `max_depth`; T18 worker parses on the pool + `deep_nesting_through_the_worker_path_does_not_overflow` (real spawn path); T36 readers on the pool + `deep_nesting_through_a_reader_does_not_overflow`; T1d (iv) records executor stacks; no `stacker` dependency |
| CL-2 | **C2** second-opinion seam too thin; T45 deletes the code it needs | Accepted (controller ruling C2), with `flags` added to the struct | R-M5-7 `SecondOpinion { parsed, kind, effects, flags, reasons, token_agreement }`; T1a seam (`second_opinion::opinion`, `views`); T23 moves `Walk`, `agreement()`, `mysql_dml_as_parsed`, the statement table/`kind_named`, `build_views` (reviewed with `--color-moved`); T26/T45 delete only `classify_interim_here` and the plan arm; tests `token_disagreement_denies_in_the_own_plan`, `token_disagreement_still_denies_after_switch`, `second_opinion_effects_reach_the_union`; golden `interim_verdicts.tsv` frozen **before** the move (T23 step 1) and kept after the gate |
| CL-3 | **C3** "never relaxes" checked only for `Deny` | Accepted with correction (controller ruling C3): the review's profile list "read-only, production, default, AI" is replaced by the real `Profile` × `Actor` matrix (5 × 3 = 15 cells, `sql-safety/src/policy.rs:46-66`), which covers all four | New R-M5-26; T26 `switch_is_monotone_on_the_full_report` (class, effects, flags, reasons, 15 decisions; live interim and golden); `relaxed.toml` admission (kinds `false_denial`/`reason_refined`, Docker read-only evidence leg, second-reviewer approval, PO list, `relaxed_never_lists_a_safe06_or_mutation_row`); nightly `classify_switch_monotone` fuzz (`schedule` + `workflow_dispatch`) until the gate; T27 moved after T26 with the two probes and stale-catalog/unknown-context tests; Review Focus 2 rewritten |
| CL-4 | **C4** ⇧⌥F vs R-M5-18 and the Option CI rule | Accepted (controller ruling C4) | R-M5-18 rewritten as a full chord table (VS Code habits in the default keymap; JetBrains in the datagrip preset; all remappable); `keymaps/accepted-option-chords.toml` (one row, data-listed, per-layout `produces`, `yield_on` + `cmd-alt-l` overlay fallback); the macOS Option-layer probe and `keymaps/option/<layout>.toml` for US, TR-Q, TR-F, DE, FR, Polish Pro; T1b tests `option_only_printables_equal_the_accepted_option_chords`, `accepted_option_rows_match_the_probed_layers`, `accepted_option_chord_never_takes_a_needed_character`, `yielding_layout_falls_back_to_cmd_alt_l`, `option_chord_never_fires_during_ime_composition`; ADR 0007 `## m5-t01b`; E14; PO Q1 marked answered |
| CL-5 | **I1** M4 reconciliation not absorbed | Accepted | ADR **0010** (X-1); T1a creates no `sql-catalog` stub (X-4, A-1); `CatalogDelta` → `DdlDelta` (X-5); T5 only adds `overlay`/`delta`/`builtin`/`fixture`; T6 is named exceptions in M4's `key.rs`/`quote.rs`, row 7 read from M4 Task 17's report (and `ServerDependent` → `Unknown` until pinned, per M4 review I6); `vfk_rules` → `[completion]` of A-19's profile-data file (R-M5-11, T1c); T34 curated args/returns for MySQL/MariaDB/SQLite built-ins (R-M4-33); T36's fallback adapter dropped (catalog bridge = subscription only); "Cross-milestone interface" rewritten with amendment ids; code references re-based on `5feaa94` |
| CL-6 | **I2** no producer for M6–M8 | Accepted | New section "Interfaces produced for M6–M8" (P-1..P-7) and R-M5-31; `parse_fragment` (T4b + dialect goldens), `statement_head` (T14b, T16, T17), `query_shape` (T21), `touched_objects_for_text` (T22), the disagreement wording for M8 (P-5); E10 checks them |
| CL-7 | **I3** PG cross-check vs SAFE-02 step 5; PG false denials gated only on SAFE-06 | Accepted | R-M5-6 names the conflict with both citations and notes that a kind mismatch denies in every profile; ADR 0005 `## m5-t26`; T19 `kinds_agree_on_every_agree_accept_statement` (both tags) gates T26's start; T26 `read_corpus_has_no_false_denial` covers PG with the cross-check; `own_parser_gap` is a `SafetyReport` field (reaches the M3b audit record, later Karagöz); PO Q5 updated |
| CL-8 | **I4** keymap vs VS Code habits, missing chords, popup contexts, reachability | Accepted; item 4 (soft wrap) takes the review's second branch | F8/⇧F8 (datagrip F2/⇧F2); hover by keyboard on Windows/Linux never `ctrl-shift-i` (candidates `shift-f1`, `ctrl-shift-f1`), Linux `ctrl-shift-i` = reformat; `ctrl-i` completion on Windows/Linux and the all-platform second-chord test; replace `cmd-alt-f`/`ctrl-h`, replace all `cmd-alt-enter`/`ctrl-alt-enter`; soft wrap **`cmd-alt-z`** (not ⌥Z: it types `ż` on Polish Pro) / `alt-z`; problems `cmd-shift-m`/`ctrl-shift-m`; palette-only commands stated; contexts `CompletionOpen`/`CompletionSelected` + `enter_without_selection_is_a_newline_through_the_real_keymap`; AltGr and Option-level reachability over all default chords (fold chords included); datagrip `ctrl-alt-l` accepted for PL `ł`; `user_override_replaces_editor_reformat`; GC "Keymap rules" |
| CL-9 | **I5** parallel grammar tasks collide on shared rules; T4 needs T3 | Accepted (T1a writes the complete core superset, and T4b runs after T3) | GC "Grammar sources"; T1a owns the complete `core.ungram` and `StmtKind` up front + `core_ungram_declares_every_dialects_optional_children`; W2 common rule (g); shared-rule changes serialised by the controller; Waves W1 `T3 · T4a → T4b`; critical path `T1a → T4a → T4b → T13 → …` |
| CL-10 | **I6** `sql-resolve` ↔ `sql-safety` cycle; T22 uses T23's visitor | Accepted | R-M5-32; visitors `Visit`/`VisitExhaustive` generated into `sql_syntax::visit` by T3; check-deps `ResolveBelowSafety`; T22 depends on T3 (not T23); T23 implements `VisitExhaustive` |
| CL-11 | **I7** soft wrap underestimated; collides with T8 | Accepted | T12 split: **T12a** Replace (W2), **T12b** Soft wrap (W3, after T8) with the named display/editor files and UI-EDIT-07 test 4, height-estimate bound, visual-row motion, IME on a wrapped row, tier-1 off; P11 in T43 |
| CL-12 | **I8** T28's CTE composition vs the `SubqueryOracle` seam | Accepted, option (a) | R-M5-27; T28 `subquery_needing_a_cte_falls_back_to_the_statement`, `independent_cte_body_is_a_candidate`; `divergences.toml` row; Deferred row for the composed candidate; PO Q15 |
| CL-13 | **I9** [Unknown]s on critical paths without a spike | Accepted; scheduling adjusted | New **T1d** (salsa handles, SQLite discriminator, MySQL prepare method and 1295 kinds, executor stacks). It starts when W0 opens, in parallel with T1a and T2 (not with T1b/T1c as the review wrote: T1a's manifest commit waits for (i)/(ii), and T1b/T1c start from that commit). R-M5-20 rewritten (no `PREPARE s FROM ?`) |
| CL-14 | **I10** gates not measurable or gameable | Accepted | E4 ≥ 95 % formatted floor (new R-M5-29) + `SkipReason` counts; E5 frozen `pg_supported_kinds.toml` + denominator size; E7 conditional wording for SQLite; E9 names the tests; new E13 (UI-EDIT-15/-16/-18 case → test table); `builtins_complete_offline_per_version` (T38) in E3; E12 fuzz scheduled from T19's merge, gate not before day 7 |
| CL-15 | **I11** libpg_query single thread, new loads without priorities | Accepted | GC rule and R-M5-28; T1a `OraclePriority`; T29 implements the queue in `sql-oracle-pg/src/stack.rs` (+ `classify_job_overtakes_queued_format_jobs`, `stale_diagnostics_jobs_are_dropped`); T35 and T46 use `Diagnostics`; T40 `fix_waits_for_the_oracle_or_refuses`; P8b in T43 |
| CL-16 | **I12** tasks too big | Accepted, including the optional T33 split | T4 → **T4a**/**T4b**; T14 → **T14a**/**T14b**; T33 → **T33a**/**T33b** with exact corpus ids (34 + 15 rows; T34 15 rows) |
| CL-17 | **I13** "read-only editors" misreadable | Accepted | T7 wording (`EditorConfig.read_only`, never the connection state) + `read_only_editor_never_opens_but_read_only_connection_does`; T38 `completion_works_on_a_read_only_production_console`; T12a uses the same wording |
| CL-18 | **I14** SPLIT-03 PG oracle refinement dropped | Accepted, option "own it" | New **T46** (W3) and R-M5-30: `sql_split::recover::refine` with the PG split oracle (diagnostics priority) and own Strict for MySQL/MariaDB/SQLite; SPLIT-03's test cases as goldens; `execution_mode_items_are_unchanged_by_refinement`; T39 wires it (version check, `MissingSemicolonSuspected` hint); R-M5-4 and the carried-items row updated |
| CL-19 | **M1** paths and module owners | Accepted | T9 files (`sql-lexer/src/{token,relex,incremental}.rs`, `sql-split/src/client.rs`); `sql-testkit/corpus/datagrip/divergences.toml`; module lines for `exec_range/subquery.rs` (T1a), `results/titles.rs`, `hacivat-sql-editor/src/{diagnostics,lint_config}.rs`, `console/format_toast.rs` (T1b); `sql-dialect/src/prec/mod.rs` (T1a stub, T4b owns the directory); T28 named lines in `worker.rs`; tip `5feaa94` |
| CL-20 | **M2** a T9 carry already done | Accepted | T9 drops the CALL/EXEC proptest and generic-dialect fuzz work (`cfbec23`), only re-runs them, and first checks whether M3c already ended `DELIMITER`/`source` arguments at EOL |
| CL-21 | **M3** dependency additions not flagged | Accepted | Tech Stack and T1a manifest table: no `enum-map` (array in T8); XXH3-128 = the crate M4 picks (`twox-hash` 2.1.5 in the lock); no `insta` (text-dump goldens); no UnicodeData table (T6 rewritten, so no data licence row); `lru` 0.18.5 marked existing; salsa's transitive crates in the Windows `build-test` proof |
| CL-22 | **M4** perf measurement gaps | Accepted | T43: P1 also over `SnapshotView` (app bench), P2 names UI-EDIT-16 test 6's 50k-line file, P12 refilter → frame ≤ 16 ms, P13 whole-file 2 MB PG reformat (report) |
| CL-23 | **M5** wave width vs the machine | Accepted | GC non-gpui cap: ≤ 6 concurrent cold builds of the SQL stack; W1/W2 dispatched in two batches (Waves "gpui schedule") |
| CL-24 | **M6** lint rule 9's Safe fix missing | Accepted | T31 `.derived-table-alias` fix "add an alias" + `derived_alias_fix_adds_an_alias_and_verifies` |
| CL-25 | **M7** C-P3 not routed | Accepted | R-M5-17 and T37 `pg_utility_statements_reject_protocol_parameters` (after checking whether M3 pinned it) |
| CL-26 | **M8** usage ranking with history off / private console | Accepted | R-M5-15 "record nothing" (D-061); T1c `history/schema.rs` migration as a named item + `usage_migration_adds_the_table_to_an_m4b_history_file`; T36 `private_console_records_no_usage`; PO Q11 |
| CL-27 | **M9** same-wave stubs | Accepted | Waves "Same-wave stubs" paragraph; T35, T36, T33b say so in their text |
| CL-28 | **M10** corpus rows flipped by two tasks | Accepted | Exact ids per task (T33a 34 rows, T33b 15, T34 15); merge order T33a → T33b → T34; T10 lists who flips what |
| CL-29 | **M11** PO Q1's CI claim untrue for macOS | Accepted | PO Q1 rewritten; macOS is now covered by the Option-layer probe data (T1b) |
| CL-30 | **M12** divergence load shown late | Accepted | R-M5-9 states the counts (COMPL 42/50, JOIN 10/17, ALIAS 7/8, QUAL 5–6/6); new PO question 14 |
| CL-31 | **M13** "Unknown" vs "deny" wording | Accepted | One wording paragraph at the top of Review Focus (class `Unknown` + `ParseError`/`ParserDisagreement` = `DenyAlways`); P-5 for M8; T23 test comments |
| CL-32 | Controller ruling C4 (VS Code habits beyond ⇧⌥F) | Applied | F8/⇧F8, `ctrl-i`, Linux `ctrl-shift-i` kept as reformat (all in R-M5-18 and T1b tests) |
| CL-33 | Self-review: gpui marking | New | T18 and T28 build and test `hacivat-sql-editor` (GPUI's executor), so they are **gpui** tasks; gpui count 14 → 17 |
| CL-34 | Self-review: intra-wave dependency in v1 W3 | New | v1 had T22 consume T21 in the same wave; T22 now scopes CTE names lexically and depends on T3/T5/grammars only |
| CL-35 | Self-review: M4 review items that change M5 | New | M4 review I5 (`FnSig` "name only" flag) and I6 (`ServerDependent` until pinned) are in the interface table, T5 (`server_dependent_key_is_unknown_not_missing`), T6, T33b and T34 |
| CL-36 | Self-review: SQLite key fact | New | T6 row 9 uses ver/01's observed `Müşteri ≡ müşteri`, `MÜŞTERİ ≠ müşteri` (M4 review I7), not a guessed value |
| CL-37 | Self-review: Review Focus | New | Items 1, 2, 4, 5, 6 list the new cases and tests (deep nesting on real threads; full-report monotonicity; fix verification under oracle load; job priorities; CTE fallback and refinement) |
| CL-38 | PO questions file | Updated | `po-questions-m5.md`: Q1 rewritten (PO input applied, open sub-questions), Q5 names the spec conflict, Q11 adds the private-console rule, Q12 uses F8; new Q14 (divergence counts) and Q15 (running one CTE body) |

**Counts:** 38 changelog entries: 31 review findings (4 Critical, 14 Important, 13 Minor), all accepted (3 with another branch or a corrected fact: C3's profile list, I4.4's soft-wrap chord, I9's scheduling), 1 controller ruling applied beyond the review (CL-32), 5 self-review changes (CL-33..37) and the PO-file update (CL-38). **Tasks:** 47 → 53 (new T1d, T46; splits T4a/b, T12a/b, T14a/b, T33a/b); **waves:** 9 (W0–W8), unchanged.

## PO questions: v3 status

The recommended defaults in `po-questions-m5.md` stay the working assumptions; the PO is being asked to approve them (M4b ledger, 2026-12-01). What the reconciliation changes:

| Q | v3 status |
|---|---|
| 1 (shortcuts) | **Partly obsolete, partly changed.** "The folding keys are checked on the Turkish, German, French and Polish layouts" is **done** (R-DF-10/10a, demofix-8: ⌥⌘Ğ/⌥⌘Ü on Turkish, ⌥⌘Ü/⌥⌘+ on German, ⌥⌘^/⌥⌘$ on French). Windows/Linux "show info" is **Shift+F1** (decided: free; Ctrl+J is now "focus results", R-DF-14). On Mac it stays Control+J, next to ⌘J "focus results"; the PO should know the two differ only by the modifier. ⇧⌥F's per-layout table now comes from the Mac layout tables R-DF-10 started. Default kept. |
| 2–10, 13–15 | Unchanged; defaults kept. |
| 11 (learn from picks) | Default kept. The clause "nothing is recorded when … the console is private" is **moot for now**: Hacivat has no private consoles yet (`orchestrator.rs:1452`); the rule is wired so it holds when they land. |
| 12 (problems list) | Default kept; v3 places it as a tab beside Output in the results area, reachable with ⌘J / Ctrl+J (R-M5-38). |
| New items the PO already approved | The history redaction pass (Task 48) and HV-EXEC-13 in M5 (Tasks 47a/47b): approved with the item-20 list on 2026-12-01; no question needed. |

## Changelog (v2 → v3)

Each change, with its cause at `359d686b` (file:line) or the ruling that caused it.

| # | Change | Cause |
|---|---|---|
| V3-1 | Status, base tip and override rule (v3 notes under task headings) | M4/M4b shipped; reconciliation against `359d686b` |
| V3-2 | Targets: v2's per-task `/Volumes/external/hacivat-build/m5-tNN` replaced by the slot pool (`ext-1..3`, `slot-core-1..3`, `slot-ui-2`, `merge`; `slot-ui-1` = PO demo), `<slot>.lock/owner`, `cargo clean -p` on path switch, internal admission 25/8 GiB, R-C0-16 one gpui build below 30 GiB, external ≥ 50 GiB / internal ≥ 10 GiB, E0463 rerun | `global-constraints-m4b.md`; M4b ledger (R-C0-16, ext slots, stale-path failures); memories `external-disk-optional`, `shared-target-stale-paths` |
| V3-3 | Docker: local stack down, CI `docker-full` proof, HV-FACT lines | R-W2-14, R-M4b-36; `ci.yml:780` |
| V3-4 | ADR 0010 confirmed as the next free number | `docs/decisions/` holds 0001–0009; R-M4b-33 |
| V3-5 | Tech stack facts: `twox-hash` 2.1.5 `xxhash3_128` is the XXH3; `unicode-width` existing; `rusqlite` features; GPUI rev | `Cargo.toml:30,147,167,172,194`; `hacivat-meta/src/ids.rs:206` |
| V3-6 | check-deps: the salsa exemption must be written (none exists) | `xtask/src/check_deps.rs:187,239-243,816`; `Rule` `:46`, M4b rules `:139-176` |
| V3-7 | Generated files: `sql-dialect/src/generated/**` is `gen-sql-tables`', not `gen-syntax`'s; `gen-pg-visitor` is the precedent | `xtask/src/{gen_sql_tables,gen_pg_visitor}.rs` |
| V3-8 | Interface table rewritten: 9 of 13 rows changed (M4-1, M4-2, M4-3, M4-7, M4-9, M4-10, M4-11, M4b-1, M3-1), 4 confirmed with paths (M4-4, M4-5, M4-6, M4-8), 11 rows new (M4b-2..9, M4-12..14) | see the table's file:line column |
| V3-9 | New R-M5-33: search order from `CatalogView::search_path()` (one added method), no second system layer in Task 5 | `sql-catalog/src/view.rs:14` (schema-qualified only); `hacivat-meta/src/{overlay,search_path}.rs`, `sql_view.rs:247` |
| V3-10 | `FnSig` name-only question closed (`args: Option<Vec<FnArg>>`) | `sql-catalog/src/types.rs:129` |
| V3-11 | MySQL column matching partly pinned; Task 6 row 7 asserts the pinned pairs | `sql-ident/src/key.rs:26-29`; `hacivat-introspect/tests/docker_mysql_intro.rs:1013` |
| V3-12 | Quoting is fallible (`Result<String, QuoteError>`, `QuoteCtx` of `Option<bool>`) | `sql-ident/src/quote.rs:39,100,131,155,206` |
| V3-13 | Catalog subscription via `CatalogHub` in `hacivat-introspect`, broadcast receiver with lag handling, `CatalogEvent::Published` | `hacivat-meta/src/snapshot.rs:548,609,672,688`; `hacivat-introspect/src/hub.rs:106,137,267,275` |
| V3-14 | `profile_data` has no section registration; `[completion]` saved via `save_section` | `hacivat-settings/src/profile_data.rs:82-108`; `explorer/userdata.rs:383-387` |
| V3-15 | Session context is `hacivat-session`, not `hacivat-exec` | `hacivat-session/src/{mod.rs:147,549,560; schema.rs:16; recovery.rs:204,349}` |
| V3-16 | New R-M5-35: app-side `DocOrigin`; `.hacivat/sql.toml` read-only and untrusted | `shell/tab_content.rs:11`, `scripts/tabs.rs:61`, `hacivat-ui-editor/src/config.rs:104`; M4b GC; `check_deps.rs:176` |
| V3-17 | History: first migration (v1 → v2); private consoles do not exist (R-M5-15 v3, Q11 clause moot) | `hacivat-exec/src/history/schema.rs:25-30,157-175`; `orchestrator.rs:1370,1452` |
| V3-18 | GC "Threading": the same-frame preview is not a parse site; worker spawn lines re-based | `hacivat-sql-editor/src/fast.rs:40,70`; `service.rs:510,518`; R-DF-11 |
| V3-19 | New GC "The band truth rule" and R-M5-34: the subquery oracle never reaches the fast copy; Task 28 wires the oracle into the worker preview and Run alike, with two new tests | `hacivat-sql-editor/src/preview.rs:300-313`; `exec_range/mod.rs:501,518,621-633`; R-M3-8, R-DF-3, R-DF-11 |
| V3-20 | New GC "Frames, layers and focus": frame requests, Still Focus (side chosen once), pointer-opened menus, occlusion, editor-owned overlays, focus return, `ButtonKind::Tool`, listbox roles | `hacivat-ui/src/{frame.rs:43-70, settle.rs:131, follow.rs:108, menu.rs:365-373, button.rs:48, palette.rs:207,245}`; `shell/workspace.rs:1866-1934,2033,2423,2673,2767`; `clippy.toml:36-37`; R-DF-8/8a, demofix-9/-11, refresh-fix, R-EX-12 |
| V3-21 | Keymap path is `crates/ui/hacivat-ui/keymaps/`; Mac layout gate and destructive-neighbour gate added to the rules; `chord_of`/`press_command` binding | `keymap_mac_layouts.rs:43,105,113,228-245,322`; R-DF-10/10a; m4b-ci-fix-2 |
| V3-22 | R-M5-18 re-checked: `editor.show_info` off macOS = `shift-f1` (Ctrl+J taken); `cmd-alt-f`/`f2` share chords with `ExplorerTree` commands in another context; Linux `ctrl-q` at `:57`; new `FindBar` context; datagrip Windows `ctrl-q` confirmed free | `default-windows.toml:931`, `default-linux.toml:928,57`, `default-macos.toml:762,1087`; R-DF-14 |
| V3-23 | ⇧⌥F data: Option levels added to `MAC_LAYOUTS` instead of an `unsafe` probe and `keymaps/option/*.toml`; accepted row in `presets/hacivat.toml`; overlays need no loader change | `keymap_mac_layouts.rs:14-18,43`; `hacivat-ui/src/keymaps.rs:120`; `keymap/parse.rs:250-302`; `layouts/tr-q.toml` |
| V3-24 | AltGr reachability: macOS half done; Task 1b keeps Windows/Linux only | `reach.rs:11,20-22`; `keymap_mac_layouts.rs:322`; `default-windows.toml:654` |
| V3-25 | PF-21: diagnose a chord shadowed by a one-press binding | `keymap/resolve.rs:102-111`; m4b-ci-fix-2 note |
| V3-26 | Problems panel moved to the results tile as `ActiveResult::Problems` (R-M5-38) | `results/tabs.rs:74`, `results/toolbar.rs:118`, `results/focus.rs:50`; R-DF-14 |
| V3-27 | Task 41: titles in `results/tabs.rs` + `hacivat-exec/src/titles.rs`; sort at `results/sort.rs:655-664`; segment in `console/status.rs`; reveal is `explorer::live::reveal` | as cited |
| V3-28 | Task 24: parser folds keep `MIN_FOLD_LINES = 2`, `FoldKind`, `map_fold`/`prune`; late answers never restore a dropped fold | `hacivat-text/src/fold.rs:44,48,61,137`; `hacivat-sql-editor/src/folds.rs:323`; R-DF-9 |
| V3-29 | Task 9 shrinks: DELIMITER/`source`/dot-command arguments already end at EOL | `sql-split/src/splitter.rs:896-917`; `client.rs:20,210,326` |
| V3-30 | Task 46: `recover` is one file with `editor()`; refinement becomes the sibling module `sql_split::refine` | `sql-split/src/recover.rs:70,114,133,200`; `item.rs:34,194`; `lib.rs:28` |
| V3-31 | Task 23 line re-base of every moved interim item | `sql-safety/src/backend/interim.rs:127,467,806,1010,1118-1179,1270,1683`; `backend/plan.rs:22,33` |
| V3-32 | Task 29 replaces the single FIFO `QUEUE` | `sql-oracle-pg/src/stack.rs:27,31,36,54` |
| V3-33 | Task 28: `caret.toml` has 10 `requires = ["cst"]` rows (v2: 9) | `sql-testkit/corpus/datagrip/caret.toml` |
| V3-34 | Task 26: `SafetyReport.backends` exists | `sql-safety/src/report.rs:210,216` |
| V3-35 | Task 8: diagnostics column beside the secret marks and the ▶; hover focus return | `hacivat-ui-editor/src/{line_marks,marks,fold_gutter}.rs`; ADR 0007 `## m4b-t17`, `## m4b-t21` |
| V3-36 | Task 12b display file facts | `hacivat-text/src/display/{mod.rs:1-3, height.rs:20, scroll.rs:12}` |
| V3-37 | Task 7: `EditorConfig.read_only` line; popup host rules | `config.rs:62`; GC V3-20 |
| V3-38 | Task 11 and E9: the PO's manual IME rows dropped | R-PO-IME-1 |
| V3-39 | New pre-flight section PF-1..PF-25 and Tasks 0a, 0b, 47a, 47b, 48, 49; counts 53 → 59, gpui 17 → 20, waves 9 → 10 | `carries-w1.md`; `m4b.md` §9-§10; `plan-m4b.md:273`; `po-bekleyen.md` item 20; PO approval 2026-12-01 |
| V3-40 | New R-M5-36: redaction pass lexer-based in `hacivat-exec` | `history/redact.rs:119,1155-1160,1911,1932`; `scripts/secret_marks.rs:184-192`; D-10 |
| V3-41 | New R-M5-37: HV-EXEC-13 in M5 off the critical path | R-M4b-35, Q20; spec §4 `:192` |
| V3-42 | Fuzz targets join `fuzz-sql`; merge verification adds ui scene-check | `ci.yml:965,1143`; `fuzz/Cargo.toml:40-69`; refresh-fix lesson |
| V3-43 | Task 43: modes in `b3.rs`; M4's `large_pg_catalog`; new P14 (same-frame preview budget under M5 load); quiet-window rule | `bench/b3.rs:151`, `hacivat-meta/src/fixture.rs`, `fast.rs` `same_frame_cost`; PO 2026-12-01 |
| V3-44 | Task 44: shots checks (h) and (n); baseline refresh first | demofix-7, inputnav-1; PF-23 |
| V3-45 | Task 45: PO demo wording (modifiers in words) | M4b ledger F16 re-check |
| V3-46 | Branch base: `main` after the approved m4b merge, else `m4b` ≥ `359d686b` | PO 2026-12-01 |

**Counts:** 46 v3 changelog entries; interface rows: 9 changed, 4 confirmed, 11 new; 6 new rulings (R-M5-33..38); 6 new tasks.

## Open points for the controller

1. **Branch base.** Cut `m5` from `main` once the m4b → main merge lands (CI green), or from `m4b` ≥ `359d686b` now; record the sha.
2. **`CatalogView::search_path()` (R-M5-33)** edits M4's crate and `hacivat-meta`. Approve the named exception, or choose instead to pass the search path into `StmtContext` from the session (then `sql-resolve` re-implements M4's PG placement rules, which v3 advises against).
3. **HV-EXEC-13 (R-M5-37).** Approve Tasks 47a/47b in M5, or send them to the M6 pre-flight; 47b is the one to cut if W6 slips.
4. **"Save as into a library" / "Move console to library" (PF-14)** routed to the M6 pre-flight; confirm, or add a small M5 task after W6.
5. **Scripts nodes under SQLite attached databases** (R-M4b-32) stay out of Task 49; confirm "later".
6. **M4 test-only carries** (progress-report minors, R-T33-CI-2) routed "later"; confirm.
7. **R-M5-34's blink.** Under `SmallestSubqueryOrStatement`/`Ask`, a caret inside a subquery-bearing statement gets the old 50 ms band gap (truth first). The PO sees it at the M5 demo; the alternative (publishing per-statement candidate sets keyed by text hash for the fast path) is more code on the UI path.
8. **Mac Control+J vs ⌘J.** `editor.show_info` (⌃J) sits beside `console.toggle_results_focus` (⌘J). Keep (VS Code-like, both free), or pick another Mac chord before Task 1b writes rows.
9. **PO approval of the M5 question defaults** is pending (asked 2026-12-01); v3 assumes them.
10. **Performance gates** (E1, E2, P-rows) wait for the PO's planned quiet window; the controller schedules it before Task 45.
