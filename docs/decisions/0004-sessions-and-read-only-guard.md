# ADR 0004 — Sessions and the read-only guard

- Status: Accepted
- Date: 2026-11-13
- Scope: M2b (HV-SESS-01 to -08, HV-CONN-04, -05, SQL-SAFE-05, MCP-09 step 1, D-035)

## Context

M2a holds one connection per profile and labels read-only connections without enforcing them
(R10). M2b turns connections into sessions:

- a session actor per connection, with a request queue, transaction state, a cancel ladder,
  environment replay and schema tracking;
- a `SessionManager` per profile that routes requests to the default session, client
  sessions, pools and jobs;
- liveness and reconnect with an honest account of the state a reconnect loses;
- a read-only guard in layers per engine (`hacivat-guard`, sans I/O), a role probe and an
  access label that never claims more than the server enforces.

These choices decide what a user's statement can do to their database, so every one is
recorded here by the task that makes it.

## Rule

Each M2b task that makes a choice in this area appends one section headed
`## m2b-tNN — <topic>` (append-only; a choice made in a fix round goes into the same task's
section before re-review). A section states the choice, the alternatives it rejected, how it
fails closed, and the tests (or bypass-suite results) that hold it. Topics, in the order of the
plan: the actor model, transaction state, the cancel ladder, the reconnect policy, the guard
layers per engine, the labels, the role probe and the bypass-suite results.

## m2b-t07 — session actor

**Actor model (HV-SESS-01).** One Tokio task per connection owns the `LiveConnection`. Requests
run one at a time from a FIFO `VecDeque`; while one runs the actor still reads commands (new
requests queue, cancels climb the ladder, a close waits for the request). The request future is
polled first (`biased` select), so its statement has started before any cancel is read. The
state is a `watch` of `SessionSnapshot` whose generation bumps on every change; events go out
on a `broadcast`.

- A panic in a driver call is caught (`AssertUnwindSafe` + `catch_unwind` on the request
  future): the session becomes `Broken(Internal)`, the connection is closed and discarded, and
  the panic message is logged, never the request's SQL. A second guard around the whole actor
  marks the snapshot `Broken(Internal)` if the actor itself panics. Each session has its own
  task, so other sessions are unaffected.
- A lost connection (`Io`, `Protocol`, `Timeout`, `Tls` during a request) breaks the session
  (`ConnectionLost { outcome_unknown }`); a broken session is never reused: every later request
  is `NotConnected` until Task 17's reconnect replaces it.
- A session is read-only when its spec **or** its profile says so (fail safe). Read-only
  statements go only through `readonly::run_guarded(.., replay)` with `replay` = the
  environment plan without the PostgreSQL client identity (Q15); the Task 1 stub refuses, so
  nothing runs unguarded before Task 18.
- Spawning runs neither the environment plan nor a schema probe (Q27). One exception, a
  safety one: a read-write MySQL session that starts Manual sends `SET autocommit = 0`, so the
  server never autocommits under a Manual badge. **Q27 clarification (fix round 1):** this is
  mode enforcement (B22), not the environment plan: it is internal, never re-probes, is
  re-applied after a reset, and its failure breaks the session.
- Requests and closes share one FIFO: a close never jumps ahead of a request queued before
  it, so a queued `COMMIT` runs before a close looks at the transaction (fix round 1, M2).
- The access label follows the session: a read-only session is never labelled `ReadWrite`,
  even when its connect was asked for read-write (fix round 1, M4).
- Driver calls outside the request (`backend_id`, `cancel_handle`, the spawn-time
  `autocommit`) are guarded too; a panic there breaks the session the same way. A panic
  message is logged redacted when `carries_secret` flags it, and cut to 200 characters.
- Rejected: one task per request (no single owner of the connection, harder cancel races);
  `JoinError`-based panic capture through `spawn` (would move the connection into a second
  task and lose it on panic anyway, with an extra hop per request).

**Transaction state (HV-SESS-03, B22, Q14).** The status always comes from
`RawConn::tx_status()` after every round trip, never from parsing SQL. Manual mode on
PostgreSQL and SQLite sends `begin_sql(..)` before a statement when the status is `Idle`
(not before `BEGIN`/`START`/`COMMIT`/`END`/`ROLLBACK`/`ABORT`, and never before Hacivat's own
`ExecOrigin::Internal` statements, which must not open the user's transaction); SQLite uses
`BEGIN IMMEDIATE`
unless the first keyword is `SELECT` or `WITH`. MySQL switches `autocommit` at `SetMode`.
Manual → Auto with an open or failed transaction is `InProgress`; `SetIsolation` is refused
the same way and applies to the next `begin_sql` (MySQL's implicit Manual transactions keep the
server's level: a known limit). `Smart` needs the classifier (M3): `SetMode(Smart)` is
`NeedsClassifier`, and a profile that asks for Smart starts Manual (the safer mode) until then.
In `Failed`, any statement whose first keyword is not `ROLLBACK` is refused before it is sent
(advisory; the server refuses anyway). Read-only sessions are always Auto: `SetMode(Manual |
Smart)`, `Begin`, `Commit` and `Rollback` are `Unsupported`.

**Cancel ladder (HV-SESS-05, B23, Q18, Q37).** `cancel(seq)` acts only on the running request
(the stale-cancel guard): anything else is `AlreadyFinished`. The first rung drops the queue
(`Cancelled`) and cancels through the connection's `CancelHandle`; MySQL has none and runs
`KILL QUERY <thread id>` on a side connection (`SessionHooks.side`), pre-opened once a
statement has run 500 ms so a cancel through SSH lands within about a second. Callers get the
outcome within 2 s (`CANCEL_WAIT`), else `StillRunning`; at 10 s the session reports
`SlowCancel`. `Terminate` runs `SELECT pg_terminate_backend(<pid>)` or `KILL CONNECTION <id>` on
a side connection; `Deactivate` drops the request and the connection and marks
`Broken(Cancelled)`. PostgreSQL `57014` and MySQL `1317` count as cancelled only once a cancel
was asked for (a statement timeout also answers `57014`). Once a rung was climbed, a request
that ends with any error answers its callers `Cancelled` (a successful terminate ends it with a
lost connection). **Cancel race (corrected in fix round 1, review C1):** a cancel or kill still
in flight when its request ends is awaited for up to 2 s before the next request starts. If it
has ended, the session goes on. If not, it is aborted (with the side connect or pre-opened
connection it waits for) and awaited, and since what it already sent may still land, the
session is marked `Broken(Cancelled)` and its connection closed: the next request never runs
on it, and the session goes the lost/reconnect way (Task 17). A late kill therefore costs a
reconnect, never another statement. The server-side race of a protocol cancel that the server
processes after the statement ended remains the server's (PostgreSQL's CancelRequest is
fire-and-forget). Known cost (review M3, not changed): the finished request's reply also waits
for that bound, because the snapshot is published before the reply.

**`KILL` limits behind proxies (Q37).** `KILL QUERY`/`KILL CONNECTION` name a server thread ID
read at connect. Behind a connection-multiplexing proxy (ProxySQL, MaxScale, RDS Proxy,
Vitess) the side connection may reach a different backend, where the ID names another
session or none: the kill may fail (`Failed(class)`) or, in the worst case, hit an unrelated
session of the same user on that backend. Hacivat sends a kill only for the request it is
running, only by the ID its own connection reported, and never retries a failed kill. Users
behind such proxies should prefer `Deactivate`. The same holds for PostgreSQL behind
transaction-pooling PgBouncer (`pg_terminate_backend` by a pooled PID).

**Environment plan (HV-SESS-06, Q8, Q15, Q27).** In order: the client identity (PostgreSQL
`SET application_name`; MySQL's connect attribute carries it), the read-only setup of
`hacivat_guard::plan_for(kind).session_setup` for read-only sessions, no time zone until M3,
and the last schema only when one is known. Every literal or identifier goes through its own
quoting function: `quote_pg_ident` (`"` doubled), `quote_my_ident` (`` ` `` doubled),
`quote_pg_literal` (`'` doubled; an `E''` literal with doubled backslashes when the value has
one, so it reads the same whatever `standard_conforming_strings` is) and `quote_my_literal`
(`'` and `\` doubled). NUL is stripped from literals; a schema name with NUL (or an empty one)
is refused, never sent, because the server would cut its C string there.

**Schema tracking (HV-SESS-07, Q27).** The probe (`current_database()`, `current_schema()`,
`current_schemas(true)`, `current_user`; MySQL `DATABASE()`, `CURRENT_USER()`; SQLite
`PRAGMA database_list`) runs only after a user statement whose first keyword (ASCII-folded,
after whitespace and comments) is `SET`, `RESET`, `USE`, `BEGIN`, `START`, `COMMIT`, `END`,
`ROLLBACK`, `ABORT` or `DISCARD`, after a user commit or rollback, and after `SwitchSchema`;
`SchemaChanged` fires on a difference. Never after internal control statements or a reset.
Cost (accepted): the context can lag behind a change made by any other statement.

**Plan amendment (controller ruling on review M11): PostgreSQL restores the whole
`search_path`.** The plan's `RestoreSchema` emitted `SET search_path TO "<current_schema()>"`,
which narrowed a path such as `"$user", public` to one schema on every reset and every guarded
read-only statement. The PostgreSQL probe now also reads `current_setting('search_path')` (a
fifth column), parsed as the server reads it (commas outside double quotes split; a quoted
element is unquoted, `""` is `"`; an unquoted one is trimmed and ASCII-lower-cased) into
`SchemaCtx.search_path_setting`. The environment plan then carries
`EnvStep::RestoreSearchPath(list)` and emits `SET search_path TO "e1", "e2"`, each element
through `quote_pg_ident` (`"$user"` is PostgreSQL's documented spelling of the token, so
`$user` stays the token and is never resolved). An empty list, an empty element or a NUL is
never sent; the plan then falls back to `RestoreSchema(current_schema)` as before, as it does
when the setting is unknown and on MySQL. Tests:
`the_search_path_setting_is_restored_whole_with_user_kept`,
`the_setting_is_parsed_like_postgresql_reads_it` and
`a_two_element_search_path_survives_a_reset_and_a_reprobe` (a name that needs quotes). The
queue cap (review M12) is parked to M3, unchanged.

**Reset (HV-SESS-08, Q10, Q19).** `ROLLBACK` when not `Idle`, `RawConn::reset()`, then
PostgreSQL's verify probe `SELECT current_user = session_user`, which must answer true
(no row fails closed), then the full environment plan (identity included) and MySQL's
`autocommit = 0` for a Manual session; mode and isolation return to the session's start.
Any failure breaks the session and closes the connection.

**Tests.** `crates/core/hacivat-session/tests/{session_actor,tx,cancel,env_schema}.rs` (53
tests over `FakeDriver` through the real connect pipeline; fix round 1 adds
`a_late_kill_never_reaches_the_next_request`, `a_terminate_that_ends_the_request_reports_cancelled`,
`a_close_waits_for_requests_queued_before_it` and
`internal_statements_never_open_a_manual_transaction`). The fake now latches a cancel sent
between `execute` and its first poll, and drops one sent while nothing runs (T1 review M10;
`hacivat-driver` `fake::tests::an_early_cancel_is_latched_and_an_idle_cancel_is_a_no_op`).

## m2b-t05 — guard layers per engine

`hacivat-guard` decides; it does no I/O and has no async or runtime (`cargo xtask check-deps`,
`GuardNotRuntimeFree`). The session (Task 18) and the SQLite driver (Task 11) run what it
decides. Every function fails closed: an engine, answer or name it does not know is an
escape, a denial or a role that is not least privilege, never a pass.

**Plans (`plan_for`, SQL-SAFE-05; values shipped by Task 1 under Q8 and tested here unchanged).**

- PostgreSQL: session setup `SET default_transaction_read_only = on`,
  `standard_conforming_strings = on`, `client_encoding = 'UTF8'`,
  `idle_in_transaction_session_timeout = '30s'`; around each statement
  `BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY` and `SELECT 1` (the `SELECT 1` pins the
  read-only snapshot, #pg-ro-pin), the canary `SELECT txid_current_if_assigned()`, then
  `ROLLBACK`, never `COMMIT` (S-02). Reset `DiscardAll`: the name is kept, and the driver runs the
  `DISCARD ALL` sequence without `DEALLOCATE ALL` (Task 10, Q10), after the `ROLLBACK`, outside
  any transaction block (#pg-discard). It clears the same session state S-02 and #pg-discard
  require (temp objects, `LISTEN`, held cursors, advisory locks, GUCs, role); prepared
  statements are deallocated by name instead, so the driver's own statement cache survives.
- MySQL and MariaDB: `SET SESSION TRANSACTION READ ONLY`, `SET NAMES utf8mb4`; around each
  statement `START TRANSACTION READ ONLY` and `ROLLBACK`; no canary (MySQL has no
  "transaction ID assigned" probe that a read-only transaction can run); reset
  `COM_RESET_CONNECTION`.
- SQLite: no statements. Its layers are connection-level (below).
- Every other engine: `None`. A read-only session on it must not run.

**Post-checks (`check_post`).** A tripwire after the server's own enforcement, never instead
of it. In order: (1) PostgreSQL, MySQL, MariaDB: the transaction status after the statement is
not `InTx` or `Failed` (so `Idle`, or unknown when the session did not record it), or the
guard's `ROLLBACK` drew SQLSTATE `25P01` → `TransactionEndedByStatement`; (2) a write tag
succeeded → `WriteSucceeded`; (3) the canary returned a value (`Some(Some(_))`, any text, even
empty) → `CanaryAssigned`. SQLite (autocommit, `Idle` is normal) gets step 2 only. An engine
without a plan is always a gap. The tag check reads the first word of the command tag, case
folded (PostgreSQL tags; MySQL and SQLite report the first keyword, Q35):

- `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `COPY` with `rows_affected > 0`. `COPY` covers both
  directions because the tag cannot tell `COPY … TO` from `COPY … FROM`, so a `COPY … TO`
  that returns rows is reported too (fails closed). Added beyond the plan's list: MySQL's
  row-writing verbs `REPLACE` and `LOAD` (`LOAD DATA`).
- `CREATE`, `DROP`, `ALTER`, `TRUNCATE` succeed as a gap **with or without a row count**:
  their tags never carry one (`CREATE TABLE`, `TRUNCATE TABLE`; MySQL reports 0), so the plan's
  literal "`rows_affected > 0`" rule could never fire for them. Added beyond the plan's list:
  `RENAME`, `GRANT`, `REVOKE`. None of these can succeed inside a read-only transaction, so
  there are no false positives.
- MySQL and MariaDB only (fix round 2, review M-1): `WITH`, `CALL`, `DO` and `SELECT` with
  `rows_affected > 0`. Each can write: `WITH … UPDATE/DELETE`, a procedure, a function with side
  effects, or `SELECT … INTO OUTFILE/DUMPFILE`. MySQL has no canary, so the tag is its only
  post-check signal. A statement that returns a result set reports 0 affected rows in its final
  OK packet, so a positive count is a write. **Task 13 contract:** `rows_affected` comes from
  the server's OK packet (mysql_async `affected_rows()`), never from the number of rows
  returned (that is `row_count`). Otherwise every MySQL `SELECT` would trip the gap: loud, but
  closed. The first keyword must skip leading comments and parentheses the way Task 18 step 1a
  does, or `/* x */ INSERT …` yields no tag. PostgreSQL is left out: its `SELECT n` tag counts
  the rows returned. `INTO OUTFILE` stays primarily the role probe's job (`FILE` →
  `ServerFileRoles` → guarded), and so do `COPY … TO PROGRAM`, `lo_export` and `dblink_exec`,
  which no read-only transaction stops.

  Known cost (review m-6): these tags also close the session in two cases that write nothing,
  which fails closed:
  - MySQL `SELECT … INTO @var` reports 1 affected row;
  - a `CALL` whose procedure ends with a statement that reports a row count.

  The alert then says the statement changed data. Both are rare in a read-only session, and
  Task 18's copy review should know about them.

Rejected: trusting `rows_affected` alone (DDL has none); treating an unknown transaction state
as clean (the session may not have recorded it, and the guard cannot then confirm that the
transaction survived).

**Input limits (`check_input`).** At most `MAX_STATEMENT_BYTES` (1 MiB) in UTF-8 bytes, not
characters, and no NUL (C-string APIs would cut the statement there and run a different one).

**SQLite (B21).** Hardening: `query_only`, `SQLITE_DBCONFIG_DEFENSIVE` on, `ATTACH_CREATE` and
`ATTACH_WRITE` off, `LIMIT_ATTACHED` 0, `LIMIT_LENGTH` 100,000,000, `LIMIT_SQL_LENGTH` 1 MiB (the
input limit), `LIMIT_VARIABLE_NUMBER` 32,766. The authorizer denies by default and allows only
`Read`, `Select`, `Recursive`, functions other than `load_extension`, `readfile`, `writefile`,
`edit` and `fts3_tokenizer`, the pragmas of `SQLITE_READ_PRAGMAS` **without an argument**
(Q16: `query_only`, `journal_mode`, `trusted_schema` and `foreign_keys` are readable; with an
argument each is a setter and stays denied), and the six `SQLITE_INTROSPECTION_PRAGMAS`
(`table_info`, `table_xinfo`, `index_list`, `index_info`, `index_xinfo`, `foreign_key_list`)
**with** a name argument (see the controller ruling below). Names are compared with ASCII case folding
(INV-3) and must match whole: a schema prefix (`main.query_only`), padding or a NUL is denied
(SQLite passes the bare pragma name and the schema separately, so this never denies a real
read). The `match` names every `SqliteAction`, so a new action needs a decision; `Other(code)`
is always denied. The authorizer returns `Deny`, never `Ignore`: `Ignore` turns a denied column
read into NULL and lets the statement run.

*Controller ruling (fix round, on Q16).* The "no argument" rule is for the setting pragmas.
The six introspection pragmas are only useful with a table or index name, so they are allowed
with an argument, in every form a user writes them. The sqlite3 shell's `.auth on` trace
shows what the authorizer receives:

- `PRAGMA table_info(t)`, `pragma_table_info('t')` → `PRAGMA "table_info" "t"`;
- `PRAGMA main.table_info(t)`, `pragma_table_info('t','main')` →
  `PRAGMA "table_info" "t" "main"` (the table-valued form prepares the same pragma and asks
  the authorizer again; the schema is a separate argument the adapter does not pass on);
- `PRAGMA main.query_only` → `PRAGMA "query_only" NULL "main"`.

The ruling also asked to refuse these six with a value assignment (`= …`). The authorizer
cannot do that: `PRAGMA table_info = t` arrives as `PRAGMA "table_info" "t"`, exactly like
`PRAGMA table_info(t)`. It does not need to: none of the six has a setter, and the `=` form
reads table `t` the same way. Assigning to a pragma that has a setter stays denied, because
every other pragma is refused whenever it carries an argument. A text-level refusal of
`= …` would have to sit in Task 11's adapter, which sees the SQL. It would add no safety.

**Role probe (MCP-09 step 1).** PostgreSQL runs five statements:

1. the role flags;
2. membership in `pg_read_server_files`, `pg_write_server_files`,
   `pg_execute_server_program`, `pg_signal_backend` and `pg_write_all_data`;
3. any user relation, sequence or schema the role could write;
4. TEMP on the database;
5. the `dblink`, `postgres_fdw`, `pg_net` and `http` extensions.

Least privilege is all of: no flag set, no predefined-role row, nothing writable, no egress
extension. TEMP adds `TempPrivilege` and keeps least privilege (Q21: the read-only transaction
already refuses `CREATE TEMP`, #pg-ro-temp; the reset drops temp objects).

*Fix round 2 (review I-1; controller ruling: the plan's rows 1 and 3 were a plan defect).*
The plan's row 1 read the attributes of `current_user` alone, and its row 3 checked only
ownership through `USAGE`, table-level privileges and tables. That missed:

- role attributes, which are never inherited, so `GRANT postgres TO hv_ro` reads clean while
  one `set_config('role', 'postgres', true)` in a guarded statement makes it a superuser, and
  `pg_read_file`, `lo_export` or `COPY … TO PROGRAM` then run inside the read-only transaction;
- column-level grants (`GRANT UPDATE (email) ON users`), which `has_table_privilege` ignores;
- `CREATE` on a schema: `public` on clusters created before PostgreSQL 15 or upgraded from one,
  and the database owner (through `pg_database_owner`) on 15+;
- sequences (`USAGE`/`UPDATE` let `nextval`/`setval` write).

The corrected statements keep the row shapes (one row of four booleans; one boolean), so
`interpret_probe` and Task 18 are unchanged.

- Row 1 is `bool_or` of each flag over every role `current_user` is a `MEMBER` of. That is
  always one row: a role is a member of itself, and a NULL fails closed as `Unparsed`.
- Row 3 is true when any member role:
  - owns a user relation (`r`, `p`, `v`, `m`, `f`, `S`);
  - holds `INSERT`/`UPDATE`/`DELETE`/`TRUNCATE` on one, or column-level `INSERT`/`UPDATE`
    (`has_any_column_privilege`);
  - holds `USAGE`/`UPDATE` on a sequence (`has_sequence_privilege`, behind a `CASE` because
    it errors on a non-sequence);
  - or holds `CREATE` on a schema outside `pg_*` and `information_schema`.

  Schemas are filtered with `!~ '^pg_'`, not `LIKE 'pg\_%'`, so the filter does not depend on
  `standard_conforming_strings`.

Validated on throwaway `postgres:13`, `:15` and `:18` containers (not the M2a matrix), as
`hv_ro`. The corrected rows flag every one of these (row 1 all true for the superuser
membership; row 3 true for all of them):

- a member of a superuser role;
- a column-level `UPDATE`;
- sequence `USAGE`;
- sequence `UPDATE`;
- `CREATE` on `public`;
- a member of a role with `INSERT`;
- a member of a table's owner;
- the database owner.

They stay clean for a `SELECT`-only role and for `pg_read_all_data` (15 and 18). On
PostgreSQL 18 the plan's rows read five of them as all clean, which would have shown
**Read-only (enforced)**:

- the superuser membership;
- the column-level `UPDATE`;
- sequence `USAGE`;
- `CREATE` on `public`;
- the database owner.

The plan's row 3 does catch inherited ownership and inherited table privileges.

Consequence: on a cluster where `PUBLIC` still holds `CREATE` on `public` (PostgreSQL ≤ 14, or
upgraded from one), the remediation role reads as `WritePrivileges` (guarded) until
`REVOKE CREATE ON SCHEMA public FROM PUBLIC`, because any role there can create tables. The
remediation now offers that revoke as an optional comment line (see Remediation below). Task 18's Docker run
should cover:

- a superuser membership;
- a column-level `UPDATE`;
- `CREATE` on `public`. MySQL and MariaDB run `SHOW GRANTS`; least
privilege is every `GRANT` line within `USAGE`, `SELECT`, `SHOW VIEW` (a column list such as
`SELECT (a)` counts as `SELECT`), with no `WITH GRANT OPTION`/`WITH ADMIN OPTION` and no
`PROXY`. A role grant is `RoleGrantNotExpanded` (fails closed: the probe does not expand it).
`REVOKE` lines (partial revokes) only remove privileges and are skipped. The line is tokenized
with quotes (`` ` ``, `'`, `"`, doubled-quote and backslash escapes) and parentheses, so a
quoted word is never read as a keyword. Privileges map to warnings (`ALL` on `*.*` and
`SUPER` → `Superuser`; `FILE` → `ServerFileRoles`; replication privileges → `Replication`;
`CREATE USER`, role administration, grant option, `PROXY` → `CreateRole`; `CONNECTION_ADMIN`
→ `SignalBackend`; data and schema privileges, `EXECUTE` and `LOCK TABLES` →
`WritePrivileges`; `CREATE TEMPORARY TABLES` → `TempPrivilege`, which on MySQL does **not**
keep least privilege, per the plan's three-privilege rule).

`Unparsed`, and not least privilege, for: the wrong number of row sets; a row set of the wrong
shape (missing, extra rows, extra columns, NULL); a boolean other than `t`/`f`/`true`/`false`;
a role or extension name outside the probe's own lists; an empty `SHOW GRANTS`; a line that is
not `GRANT`/`REVOKE`; an unterminated quote, unbalanced parentheses, an unquoted `;` or an
unquoted non-ASCII character (fix round 2, M-2: a no-break space used to read as a role
grant); no
`TO`; a second `ON`/`TO` after the grantee; an empty or quoted privilege; a privilege without a
row in the table (`PROCESS`, `SHOW DATABASES`, dynamic `*_ADMIN` privileges); any engine
without a probe. An `EgressExtension` warning carries the name from the probe's list, never
the server's text.

*Round 3 (review m-4, controller ruling).*

- Row 2 also lists `pg_maintain`, mapped to `WritePrivileges`. On PostgreSQL 17+ it allows
  `ANALYZE`, `VACUUM`, `REFRESH` and `LOCK … ACCESS EXCLUSIVE` on every relation, and `LOCK`
  runs inside a read-only transaction (S-10). On older servers the name simply never matches.
- Row 3 also turns true when a member role has `rolcreatedb`, or `CREATE` on the current
  database (`has_database_privilege`, which allows new schemas). These are folded into row 3
  because row 1 must keep its four columns. A finding reads as `WritePrivileges`.

Validated on throwaway PostgreSQL 13, 15 and 18:

- `CREATEDB`, membership in a CREATEDB role and database `CREATE` each set row 3;
- row 2 returns `pg_maintain` on 18;
- 13 and 15 accept the `IN` list without it;
- `pg_read_all_data` and a SELECT-only role stay clean.

Still not probed: `USAGE ON FOREIGN SERVER`, egress FDWs outside the fixed row-5 list, and
`SECURITY DEFINER` functions that `PUBLIC` can execute. Their writes are DDL or rely on the
read-only transaction (L4) failing.

*Large objects (review m-5).* No role setting prevents them. Any role may call `lo_create`,
and large-object ownership and `UPDATE` grants are not probed. Only the read-only transaction
(L4) stops large-object writes: `lo_create`, `lo_put`, `lo_import` and `lo_unlink` fail with
`25006` inside it. Task 23's bypass suite asserts this. `lo_export` writes a server file and
needs `pg_write_server_files` or superuser, both of which the probe reports.

**Labels (`access_label`, D-035).** Not read-only → `ReadWrite`. Read-only →
`ReadOnlyEnforced` only for PostgreSQL or MySQL whose findings say least privilege **and**
carry no warning that denies it (only PostgreSQL's `TempPrivilege` is neutral), so
self-contradicting findings are guarded. Everything else is `ReadOnlyGuarded`: MariaDB (C19:
guarded until it passes the bypass harness in the Docker matrix), SQLite, other engines, no
probe, a failed probe. Rejected: labelling MariaDB enforced on a clean `SHOW GRANTS`.

**Remediation.** PostgreSQL: `CREATE ROLE <role> LOGIN PASSWORD '<password>'`,
`GRANT pg_read_all_data TO <role>`, and `-- optional: REVOKE TEMP ON DATABASE <database> FROM
PUBLIC;` as a comment (revoking from `PUBLIC` affects every role, and TEMP alone keeps the label
enforced). Then `-- optional: REVOKE CREATE ON SCHEMA public FROM PUBLIC;`, also a comment
(controller ruling, fix round 2). Where `PUBLIC` still holds `CREATE` on `public` (clusters
created before PostgreSQL 15 or upgraded from one), the corrected probe reads every role as
`WritePrivileges`, so this line is what lets the remediation reach the enforced label there.
It stays optional because it affects every role, and it changes nothing on clusters that
never granted it. The approved mock (`design/m2b-secure/NOTES.md` and `index.html`) shows the
same string.

*PostgreSQL before 14 (review m-7, controller ruling).* `pg_read_all_data` does not exist
before 14, so the string above fails on PostgreSQL 13. `remediation_for(kind, major)` takes
the server's major version:

- below 14 it returns `CREATE ROLE …`, then `GRANT USAGE ON SCHEMA <schema>`,
  `GRANT SELECT ON ALL TABLES IN SCHEMA <schema>`,
  `GRANT SELECT ON ALL SEQUENCES IN SCHEMA <schema>` and
  `ALTER DEFAULT PRIVILEGES IN SCHEMA <schema> GRANT SELECT ON TABLES`, plus the same two
  optional comments. This adds a `<schema>` placeholder.
- 14 and later, and an unknown version, return the string above.

`remediation(kind)` is kept, because `hacivat-session` already re-exports it, and returns
the 14+ form. The mock shows the 14+ form. Validated on PostgreSQL 13, 15 and 18: the 13 form
reads as least privilege, and its default privileges reach a table created afterwards.

No `NOINHERIT`: a non-inheriting member would not get `pg_read_all_data` and could
read nothing (Q21). MySQL: `CREATE USER '<role>'@'%' IDENTIFIED BY '<password>'`,
`GRANT SELECT, SHOW VIEW ON <database>.* TO '<role>'@'%'`, which the probe reads as least
privilege (tested). MariaDB, SQLite and every other engine: `None`, since no role change makes
their label enforced. The strings carry only the `<role>`, `<password>` and `<database>`
placeholders; the UI shows and copies them unchanged.

**Tests.** `crates/core/hacivat-guard/tests/{plans,post,sqlite_authorizer,probe,labels}.rs`
(60 tests): exact plan values; every gap and its order; unknown transaction state; tags in any
case, with and without row counts; MySQL `WITH`/`CALL`/`DO`/`SELECT` with affected rows, and
PostgreSQL `SELECT n` left alone; byte-counted input limits; every pragma of the list without
an argument and every setting pragma with one, in both cases; the six introspection pragmas
with a name argument; malformed and look-alike names; every write, attach and raw
action code (-1..=40 and the `i32` extremes) denied; every PostgreSQL warning and every
malformed probe shape; the PostgreSQL 13/15/18 answers of each fix-round-2 scenario; a NULL
aggregate row; MySQL non-ASCII outside quotes; MySQL grant lines with odd whitespace, case, quoting, column lists,
role grants, grant options, partial revokes and a smuggled second statement; labels, including
self-contradicting findings; the exact remediation strings.

### F1 — calls no rollback undoes (Task 23 finding, controller ruling)

Task 23's bypass suite found that `PUBLIC` may execute `pg_logical_emit_message` on PostgreSQL
13–18. Its non-transactional form (`pg_logical_emit_message(false, …)`) writes a WAL record at
once: no `ROLLBACK` undoes it, the canary does not see it, and the read-only transaction does not
refuse it. `hv_ro`, labelled **Read-only (enforced)**, could do it, so the label claimed more than
the server enforced (B21). The fix has three parts.

**1. The guard refuses the call before any I/O (`check_functions`, `functions.rs`).** A
statement of a read-only PostgreSQL session that calls a function of
`PG_NON_TRANSACTIONAL_FUNCTIONS` is refused as `ReadOnlyDenied(Function)` (Task 18's step 1b,
after 1a). Every overload of a listed name is refused. The list is the catalogue's functions
whose effect is outside the transaction, checked on PostgreSQL 13–18 (`pg_proc`, ACLs as
`hv_ro`):

| Group | Functions | Who may call them by default |
|---|---|---|
| WAL records | `pg_logical_emit_message`, `pg_switch_wal`, `pg_create_restore_point`, `pg_log_standby_snapshot` (16+) | `PUBLIC` for `pg_logical_emit_message`; the others are revoked from `PUBLIC` and commonly granted to backup roles |
| Backup and recovery | `pg_backup_start`, `pg_backup_stop` (15+), `pg_start_backup`, `pg_stop_backup` (to 14), `pg_promote`, `pg_wal_replay_pause`, `pg_wal_replay_resume` | revoked from `PUBLIC`; granted to backup and failover roles |
| Replication slots | `pg_create_physical_replication_slot`, `pg_create_logical_replication_slot`, `pg_copy_physical_replication_slot`, `pg_copy_logical_replication_slot`, `pg_drop_replication_slot`, `pg_replication_slot_advance`, `pg_logical_slot_get_changes`, `pg_logical_slot_get_binary_changes`, `pg_sync_replication_slots` (17+) | `PUBLIC` may execute them; at run time they refuse a role without `REPLICATION` |
| Replication origins | `pg_replication_origin_create`, `_drop`, `_advance`, `_session_setup`, `_session_reset`, `_xact_setup`, `_xact_reset` | a superuser check of their own on 13; revoked from `PUBLIC` and grantable from 14 |

Left out on purpose:

- `pg_notify` and `NOTIFY` are transactional (delivered on `COMMIT` only).
- Advisory locks, `LISTEN` and holdable cursors are released by the reset (L6, neutralised).
- Large objects, `nextval`/`setval` and `txid_current` are transactional or refused by L3, and
  the canary catches the rest.
- `pg_cancel_backend` and `pg_terminate_backend` are signals, not writes. By default they reach
  only the role's own sessions; other roles' need `pg_signal_backend` (probe row 2).
- `pg_reload_conf`, `pg_rotate_logfile`, `pg_stat_reset*` and `pg_log_backend_memory_contexts`
  change no data and write no WAL record. They are superuser-only by default and rarely granted.
- The read-only functions of the same families stay allowed: `pg_logical_slot_peek_*`, which
  moves no slot, and `pg_replication_origin_oid`, `_progress`, `_session_progress` and
  `_session_is_setup`.

The check reads the statement as PostgreSQL's lexer does, closely enough to find a call. A
call is an identifier that names a listed function, followed by `(` after whitespace and
comments. The identifier may be unquoted in any case, quoted, or a `U&"…"` identifier with its
`\XXXX`, `\+XXXXXX` and `UESCAPE` escapes, after any schema qualification.

The text of every string literal is read again as SQL, because a `DO` block, a PL/pgSQL
`EXECUTE` or `query_to_xml` can run it. That covers `'…'` with doubled quotes and line-break
continuations, `E'…'` and its escapes, `U&'…'`, and `$tag$…$tag$`. A `'…'` literal that holds a
backslash is also read with backslash escapes, as it reads where `standard_conforming_strings`
is off when the text runs.

Comments are skipped, and a name that is not called passes: `WHERE proname =
'pg_switch_wal'`, a column named so. Failing closed, it refuses:

- a quoted name in another case (`"PG_SWITCH_WAL"()`, another function);
- a literal that merely looks like a call (`SELECT 'pg_switch_wal()'`);
- an unterminated literal that holds a call;
- literals nested deeper than 16 levels, or a statement whose nested literals would take more
  than 16 MiB of reading (`FunctionViolation::TooComplex`), instead of reading on.

Other engines pass; MySQL's equivalents need privileges outside least privilege, which the
probe reports.

**It is a tripwire, not a guarantee.** SQL built at run time names no function the check can
see: `EXECUTE 'SELECT pg_switch' || '_wal()'` in a `DO` block, `format()`, `chr()`. The Docker
run shows exactly that: the built forms reach the server and meet `42501` only because the
privilege is missing (`m2b-t23`, P31/P32). So the label cannot rest on this layer.

**2. The probe reports the privilege (row 6, `RoleWarning::NonTransactionalWrite`).** The
ruling: keep **enforced** only when `EXECUTE` is revoked; otherwise the label is guarded, with
the warning. Row 6 lists, by name in `pg_proc`, the listed functions whose `EXECUTE` privilege
is the gate (`PG_EXECUTE_GATED`). It includes `pg_logical_emit_message` and the WAL, backup and
recovery functions above, plus the origin functions from PostgreSQL 14
(`current_setting('server_version_num')`). The row returns a function when any role
`current_user` is a member of may execute it. Any row denies least privilege. A name outside the
list is `Unparsed`. The slot functions are left out because `PUBLIC` may execute them and
`REPLICATION` is their gate (row 1).

Rejected: `has_function_privilege(current_user,
'pg_catalog.pg_logical_emit_message(boolean,text,text)', 'EXECUTE')`. PostgreSQL 17 added a
`flush` argument, so that signature does not exist on 17 and 18. The probe would fail there,
`Unparsed`, and so would every role. The `pg_proc` lookup holds every overload of every version.

Validated as `hv_ro` and as the superuser on the matrix's PostgreSQL 13–18 (read-only
transactions):

- `hv_ro` gets exactly `pg_logical_emit_message` on every line;
- the superuser gets every function its version has, the origin functions from 14 only;
- after the version's `REVOKE` (rolled back), `hv_ro` gets nothing.

Consequence: on a default cluster **no PostgreSQL role reads enforced** until `EXECUTE` on
`pg_logical_emit_message` is revoked from `PUBLIC`. A role granted a backup or failover function
reads guarded too.

**3. The remediation offers the revoke (`remediation_for`).** A third optional comment, as for
TEMP and `CREATE` on `public`. It stays a comment because revoking from `PUBLIC` affects every
role, such as a logical-replication tool that emits messages. Function privileges are kept
**per database**, so it is run in each database the role reads, and in `template1` for databases
created later. The signature follows the server:

- 13–16: `-- optional: REVOKE EXECUTE ON FUNCTION pg_logical_emit_message(boolean, text,
  text), pg_logical_emit_message(boolean, text, bytea) FROM PUBLIC;` (the ruling's string);
- 17 and later, and an unknown version: `-- optional: REVOKE EXECUTE ON FUNCTION
  pg_logical_emit_message(boolean, text, text, boolean), pg_logical_emit_message(boolean,
  text, bytea, boolean) FROM PUBLIC;`. The ruling's three-argument form fails there with
  `function … does not exist` (checked on pg17).

So `remediation_for` has three PostgreSQL forms: below 14, 14–16, and 17+. `remediation(kind)`
returns the 17+ one, which the mock now shows.

The matrix does the same: the init script revokes every overload by name in `hv_test`, and so
do the Task 18 fixtures, idempotently, with the version's exact line. The 100,000-table probe
database also revokes it, because `hv_ro` must read enforced there. The bypass suite's `hv_t23`
starts from the default and revokes it itself.

**Tests.**

- `hacivat-guard`:
  - `tests/functions.rs`: the list; every listed name refused; both overloads and every arity;
    qualification, quoting, case, comments and `U&` escapes; calls inside `DO`, `EXECUTE` and
    `query_to_xml` literals with every escape form, continuations, nested quoting and the
    `standard_conforming_strings = off` reading; names that are read, not called, and unlisted
    look-alikes pass; other engines pass; the nesting bound and the reading budget.
  - `probe.rs`: row 6's exact SQL and list; each name gives `NonTransactionalWrite`; the
    pre-F1 five-row answer and bad row-6 values are `Unparsed`.
  - `labels.rs`: guarded until the revoke; the three exact remediation forms by version.
- `hacivat-session`:
  - `readonly.rs`: refused before I/O in six spellings; the session stays usable and a read of
    the name runs; MySQL sends the name on; the probe's row 6 reads guarded.
  - Docker: `docker_m2b_bypass.rs` (`m2b-t23`).

## m2b-t17 — liveness and recovery

**Supervisor (HV-CONN-04, B18, Q31).** A pure `Supervisor` decides; the default session's actor
ticks it every second (Tokio `interval`, `MissedTickBehavior::Skip`) while idle. Rules, in
order: busy → nothing (a running request is activity); a clock jump (`wall_delta − mono_delta >
5 s` or `mono_delta > tick + 5 s`, since a Windows `Instant` counts suspended time) →
`Suspect` once, and the actor ticks again at once: with the transaction idle the idle threshold
is compared against the time since the last activity on the wall clock or the monotonic one,
whichever is longer (`Disconnect`), else `Ping`; with a transaction open it is always `Ping`
(one immediate check, never a disconnect; fix round 1, M1); missed ticks are never replayed.
At the idle threshold an open (`InTx` or `Failed`) transaction gets `IdleTransaction` once per
idle period (D-014: notify only), otherwise `Disconnect`. A keep-alive is due from the later of
the last activity and the last ping. Activity is a user statement, a transaction command or a
schema switch; pings, internal statements and resets are not, so neither keep-alives nor
background introspection keep an idle production session open. Time the actor spends away from
its ticks (a ping, a reconnect) is resynced, never taken for a jump. The monotonic clock is
Tokio's, so a paused test clock drives it. Rejected: OS sleep notifications and the App Nap
opt-out (platform FFI, M9).

**Policies.** `LivenessPolicy::for_profile`: the profile's `keepalive_s` / `idle_disconnect_s`
(0 turns either off), else 60 s keep-alive over SSH and none otherwise, and idle by environment
(dev 4 h, test and staging 2 h, production 1 h, local or untagged off). A ping may take
`min(keepalive / 2, 10 s)`. `ManagerConfig::default()` stays M2a's: every profile without its
own keep-alive pings every `liveness`, no environment idle preset applies (only a profile's own
`idle_disconnect_s`; fix round 1, M3), and a loss is `Lost` (R12). So every M2a test and the
app boot keep their behaviour until Task 22 switches to `ManagerConfig::m2b()` (`presets` and
`reconnect`, two separate fields). Nothing on this branch calls `m2b()` but the Docker test;
Task 22's `boot.rs` line must.

**Recovery (HV-CONN-05, B4, B19).** Only the default console session reconnects, eagerly, in
place: its handle stays valid. Other sessions of the profile break as before (M3 reconnects
consoles lazily; pools open new ones), so one lost server or tunnel never starts a reconnect per
session. A loss is a recovery case when its class is `network.*`, `server.shutdown`,
`server.starting`, `karagoz.upstream_unreachable`, `karagoz.resume_expired`, or (plan
amendment, fix round 1, I3) `ssh.channel_open`: a bastion that cannot reach a database while it
restarts. Only recovery asks, so at a first connect `ssh.channel_open` stays a hard failure.

- **Only an idle session reconnects (fix round 1, C1, controller ruling).** When the lost
  connection had a transaction open (`InTx`, `Failed`), or the request in flight may have opened
  one (its state is unknown: a `Tx(Begin)`, a user statement with a `BEGIN`/`START`/`XA` or a
  `SET autocommit` anywhere in it, any user statement of a Manual session), or the user's own
  MySQL `autocommit = 0` is in force (see below), nothing is replayed
  and nothing the user sent for that connection ever runs on another: the session emits
  `SessionEvent::Lost` (with `open_tx`) and breaks; the profile is `Lost` (Retry), then
  `SessionLost { lost }`. Rejected: reconnecting and refusing the next `COMMIT` (a later
  statement would still run outside the lost transaction).
- **"Had a transaction open" is the last status seen before the loss (fix rounds 2 and 3, C2
  and R4).** A driver's status after a loss says nothing about the transaction: the PostgreSQL
  driver reports `Failed` for a connection it found closed (ADR 0002 m2b-t10). So the actor
  never reads (`observe`) a status after an error that broke the session, and the loss's
  `open_tx` is the session's status at that point: the last one observed before the loss (a
  keep-alive changes none; a `COMMIT` that succeeded before its follow-up probe found the loss
  left `Idle`, so no rollback is claimed for a transaction that committed). An idle autocommit
  session whose statement finds the loss therefore reconnects; that statement alone is
  `ConnectionLost { outcome_unknown: true }`, and the toast claims no rollback.
- **The user's own MySQL `autocommit = 0` (fix rounds 3 and 4, I8, I9, R5).** The session
  follows the server's `SERVER_STATUS_AUTOCOMMIT` flag, which every OK packet carries (the
  MySQL driver reports it through `RawConn::autocommit`, a provided trait method; after a
  server error its `COM_PING` re-reads the flags). So a procedure, a prepared statement,
  `SET autocommit = @v`, `init_connect` or a global default are all seen. When a driver
  reports no flag, the statements are the fallback: a user
  `SET [SESSION | LOCAL | @@session. | @@local. | @@]autocommit = 0 | OFF | FALSE` is
  remembered whatever its outcome (a batch's `SET` applies even when a later statement fails,
  I9; it errs toward "off"), and `= 1 | ON | TRUE | DEFAULT` clears it on success, as do a
  reset and the app's own switch to Auto. `SET GLOBAL` (only the word right before the variable
  is read) changes other sessions and is ignored. While autocommit is off outside the app's own
  Manual mode (which sets it itself and replays it), the server runs every statement in an
  implicit transaction, so the session treats any loss as one inside a transaction (`Lost`,
  `SessionLost { open_tx }`): it never reconnects, which would also silently turn autocommit
  back on.
- **A connection-ending server error is a loss (fix round 2, I6).** A server error whose class
  is a recovery case after connect (PostgreSQL `57P01`/`57P02` `server.shutdown`, `57P03`
  `server.starting`, `08006` `network.reset`; on PostgreSQL only at severity `FATAL` or `PANIC`,
  fix round 3, I7: an `ERROR` with these SQLSTATEs is a remote server's failure relayed by
  `postgres_fdw` or `dblink`, and the local session and its transaction stay), or
  one of MySQL's connection-ending codes (1053
  server shutdown, 1927/3169 connection killed, 4031 interaction timeout; 2006/2013 should a
  driver report them as server errors), breaks the session on the request it answered, which
  keeps the server's message. So the recovery starts there, not one request late, and a request
  that was never sent is never reported "outcome unknown". The MySQL codes live in the session
  layer (`recovery::connection_ending`), since the driver catalog (`errors.toml`) maps them to no
  class. Known limits (fix round 4, R6, R7): the severity read is the server's `S` field
  (`ServerMessage.severity`), which is the non-localized `V` only when the server does not
  translate it; a translated `FATAL` (the Turkish `ÖLÜMCÜL`) is not recognised, so that
  connection is found closed one round trip later, and that next request, never sent, is
  answered `ConnectionLost { outcome_unknown: true }`. No locale renders `ERROR` as `FATAL`, so
  the rule never misfires. The rule applies to `DbmsKind::Postgres`; when the PostgreSQL-wire
  engines (Timescale, Yugabyte, Redshift, Cockroach; `Family::Other` today) get drivers, they
  must take it too (by family, not kind), or be detected one round trip later in the same way.
- An idle session publishes `Connecting`, not `Broken`. The pool's watcher therefore keeps the
  session's budget permit through the reconnect (T15 carry-in: a `Broken` session frees it, and
  an in-place reconnect must never run without one); a session whose recovery fails turns
  `Broken` and frees it then.
- The request that found the loss is answered `ConnectionLost { outcome_unknown: true }` and
  never re-run; queued requests that never ran, and every request sent while the session
  recovers, are answered `ConnectionLost { outcome_unknown: false }` at once (C1: nothing is
  queued onto the new connection). The only exception is an internal idempotent read (schema
  tree, completion): the one that found the loss is re-queued once at the head, and others wait
  for the new connection; none belongs to a transaction.
- The reconnector (`SessionHooks.reconnect`) is called once per loss, synchronously, before that
  answer, so whoever sees the answer already sees `Reconnecting`. It runs the B19 backoff (0, 1,
  2, 4, 8 s, then 30 s, ±20 % jitter from `getrandom`, Q30; five minutes) with headless
  `Purpose::Main` connects over the session overlay (Q17): the saved profile with this session's
  profile changes and every `update_profile` edit, the one-gesture plaintext consent, and the
  secrets that worked. It never prompts.
- **The replay is part of the attempt (fix round 1, I1).** Once a connect lands, the actor
  replays the environment plan (identity, read-only setup, last schema; MySQL's
  `autocommit = 0` when Manual) within the profile's connect timeout, still serving commands (a
  close ends it at once). A replay that fails or times out tells the reconnector
  (`Reconnector::replay_failed`, a provided trait method) and calls it again: that call
  continues the same loss's schedule and five-minute clock instead of starting over, so a
  server that accepts and then drops is never hammered.
- Endings: success → mode and isolation kept, the profile `Connected`, then `SessionLost { lost }`
  (always); an `auth.*` failure → `Failed` (also when the pipeline marks it `needs_interaction`:
  the server wants a password the overlay no longer has, and the error dialog offers the
  re-entry; the brief's `auth_failure_during_reconnect_stops_with_failed`); any other
  `needs_interaction` (an SSH one-time code or password, an unknown host key) → `Lost` at once,
  and the capsule's Retry connects interactively; a `cancelled` connect without a stop (the
  saved profile moved while it ran; T15 I1 refused it) → the next attempt, to the new
  destination (M7); any other non-recovery class → `Failed`; five minutes → `Lost` with the last
  failure's class; disconnect, `forget` or quit → ends at once (mid-backoff, mid-connect or
  mid-replay; the shutdown budget is kept).
- **Edits during the first connect (fix round 1, I2).** The manager keeps each profile's latest
  saved profile; when the connect lands, the `SessionManager` starts from it, not from the
  profile the connect started with. If the edit sent the connection elsewhere (T15's
  destination rule), the landed connection is closed (its permit returns after the close) and
  the saved destination is connected anew, without the draft password typed for the old one; a
  consent the saved profile took back is stripped as R1 strips it.

**What a reconnect loses (B19).** A first-keyword scan of successful user statements, outside
comments and quoted text: `CREATE [OR REPLACE] [GLOBAL|LOCAL] TEMP[ORARY]`, `SET` (not
`SET LOCAL` or `SET TRANSACTION`), `LOCK`, `PREPARE`/`DEALLOCATE`, and the session lock
functions (`pg_advisory_lock`, `pg_try_advisory_lock`, their `_shared` forms, `GET_LOCK`,
`sp_getapplock`; not `pg_advisory_xact_lock`). The transaction status at the loss gives
`open_tx`. The scan starts over after each reconnect and each reset. Known limits (fix round 1,
M5), each erring toward reporting more: `#` is never taken for a comment (it is a PostgreSQL
operator, so a lock call after it is still seen); a backslash inside quotes leaves the end of a
string unsure (MySQL escapes, PostgreSQL does not), so quoted text is read too. M3 replaces the
scan with the classifier.

**Events before ends (fix round 4, I10, the Task 18 merge).** A session sends what explains
its end before it publishes that end: `Lost` before `Broken`, `IdleDisconnected` before
`Disconnected`, and Task 18's `EnforcementGap` before `Broken` (moved at the merge). The
manager's monitor reads events before states (`biased`), and before it stops on `Broken` or
`Disconnected` it drains and relays whatever is still queued, so a read-only default session's
gap notice is never lost behind its `Lost`. In the read-only path the guard's discard breaks
the session before the status is read (T17's order kept at the merge), so C2 cannot come back
there.

**Idle disconnect.** The session emits `SessionEvent::IdleDisconnected` (an additive variant,
fix round 1, M2), then closes itself gracefully; the manager reports `LiveState::Disconnected`
and `ConnectionEvent::IdleDisconnected`, and the profile's sessions and overlay are dropped
(Q17). `ForSession` secrets stay (it is not the user's disconnect). Any other close of the
default session (only the `ConnectionManager` should close it; `default_session`'s docs say so)
ends the profile's connection as `Disconnected` without that event. A default session broken by
`cancelled` (a deactivated request, an unsettled cancel) also ends `Disconnected`, not
`Lost { cancelled }` (M7). Carried to M3: idle time is the default session's alone, and its end
closes every session of the profile.

**SSH group invalidation (B20).** On `TunnelEvent::Dead { key, generation }` every default
session over that generation is pinged; the ping fails over the dead chain and each session
starts its one recovery; the dependents' parked pooled sessions are closed, so none is handed out
again (fix round 1, M6). Reconnects of one generation's dependents take a per-generation lock,
so the first brings the chain back and the others share it (one SSH session, not one per
profile). Locks nobody holds are forgotten. `FakeDriver` connections that hold their stream
(`consumes_factory`) now fail their ping once that stream ends, so the tests see a connection
die with its tunnel (fix round 1, I4).

**T15 re-review carry-ins.** R1: a connect started before a TLS-mode change or an unticked
"allow public plaintext" never brings the consent (or an `AllowPublicPlaintext` change) back
into the overlay when it lands (a consent generation, bumped by `update_profile`). R2: an
`open` or `pooled` request still waiting for a permit or a released session when `close_all`
runs ends with `cancelled` and never connects afterwards.

**Tests.** `tests/liveness.rs` (pure supervisor, both clocks driven by hand), `tests/recovery.rs`
(schedule and jitter bounds, every class, the scan and its limits; unit tests for the
connection-ending codes and the batch scan), `tests/manager_m2b.rs`:
every `FakeDriver`-only test on a paused clock with condition waits (Q25, fix round 1, I5);
the SSH tests (a one-time code → `Lost`, one SSH death → one reconnect per dependent and one new
chain) on the in-process testkit server in real time. Regressions of the review's hostile
scenarios: H1 (a loss inside a transaction; requests during the backoff, Auto and Manual),
H2 (a failing replay follows the backoff and gives up), H3 (a jump with an open transaction
pings), H4 (a direct close is not an idle disconnect), H8 (a close during a hanging replay; the
replay timeout), H10 (an edit during the first connect, same and moved destination); round 2:
H11 (`57P01`, `57P03`, MySQL 4031 answering a statement start the recovery; an ordinary error
does not), H12 (an idle autocommit statement, a read-only session's schema switch and an
internal read that find the loss reconnect; a statement inside a transaction is still `Lost`),
and a batch with a later `BEGIN`, `SET autocommit` or `XA START` is `Lost`; round 3: H13 (the
user's MySQL `autocommit = 0`: a lost `UPDATE` and an idle loss are `Lost`, a later `COMMIT`
never runs, `= 1` and `SET GLOBAL` reconnect), H14 (a relayed `ERROR` `08006`/`08001`/`57P01`
keeps the session and its `Failed` transaction), H15 (a `COMMIT` whose follow-up probe finds the
loss reconnects with no rollback claimed); round 4: H16 (`SET autocommit = 0; <typo>` then a
lost `UPDATE` is `Lost`, with and without the server's flag), R5 (a procedure, a prepared
statement, a variable and a server default seen through the flag; the flag back on reconnects;
the app's own Manual mode still reconnects and replays), I10 (a read-only default session's
guard gap relayed before `Lost`, 20 rounds on a multi-thread runtime; a read-only statement that
finds the loss reconnects with no rollback claimed). A Docker test on mysql84 runs
`SET autocommit = 0; SELEC 1` (the SET applies, the batch fails), then an `UPDATE` in flight
killed from the admin connection: `Lost` with `SessionLost { open_tx }`, never a reconnect. A
Docker test ends the default
session's backend from the admin connection on pg17 and mysql84 (`pg_terminate_backend`,
`KILL`); an Auto-mode user `SELECT 1` finds the loss within three round trips, the session
reconnects, and `SessionLost` claims no rollback.

## m2b-t18 — read-only execution and labels

`hacivat-session::session::readonly` runs what `hacivat-guard` decides (HV-SESS-04,
SQL-SAFE-05, MCP-09 step 1, B21). Every `Request::Exec` of a read-only session, whether its
origin is the user or Hacivat, goes through `run_guarded`; the actor calls its crate-private
twin `guarded`, which also says whether the connection must be discarded. Outside the guard a
read-only session runs only fixed or quoted control text (fix round 1, m-5): `SwitchSchema`
(`SET search_path TO "…"` / ``USE `…` ``), the schema reprobe, `Ping` and `Reset` (Task 7).

**The guarded request (PostgreSQL, MySQL, MariaDB).**

- **1.** `check_input`, else `ReadOnlyDenied(Input)`. No I/O.
- **1a.** Any reading of the first keyword (`guard_keywords`) is `COMMIT`, `ROLLBACK`,
  `BEGIN`, `START`, `END`, `ABORT`, `SAVEPOINT` or `RELEASE` → `ReadOnlyDenied(Transaction)`
  (Q35). No I/O. This produces the denial; it is not a classifier, and steps 4–7 still catch
  what gets past it. The keyword is read the way the server's lexer reads it (fix round 1,
  I-1; the first version diverged from MySQL in six ways, review H1):
  - skipped: ASCII whitespace (vertical tab included), `;` (PostgreSQL drops an empty
    statement, so `;COMMIT` is one `COMMIT` even in the extended protocol), `--` line comments,
    MySQL/MariaDB `#` comments, block comments;
  - a line comment ends at a line feed on MySQL, MariaDB and SQLite (`MY_LEX_COMMENT`, SQLite's
    tokenizer), and at a line feed or carriage return on PostgreSQL (`non_newline` is
    `[^\n\r]`);
  - PostgreSQL block comments nest, other engines' do not;
  - MySQL and MariaDB `--` is a comment only before whitespace or a control character;
  - **executable comments are statement text (T13 carry):** `/*!…*/` on MySQL and MariaDB,
    `/*M!…*/` on MariaDB only (an ordinary comment on MySQL). An unversioned one always runs,
    so the keyword is read inside it. A version-gated one (`/*!NNNNN …*/`, `/*M!NNNNNN …*/`)
    runs on a server at least that version and is skipped on an older one, so it is read
    **both ways** — inside it, and after its end — and the stricter result wins: 1a refuses
    when any reading is a transaction keyword. `/*!99999 SELECT 1 */ COMMIT` is refused.
  - **A skipped version-gated comment may hold one nested comment** (fix round 2, I-1b): MySQL's
    and MariaDB's lexer skips it with `consume_comment(lip, 1)` ("version allowed to have one
    level of comment inside"), so in the skipped reading one inner `/*…*/` (`!` and `M!`
    included: inside a skipped comment they are plain comments) is skipped whole, the next
    `*/` ends the version-gated comment, and a deeper `/*` is plain text. Ordinary MySQL,
    MariaDB and SQLite comments do not nest (`consume_comment(lip, 0)`).
    `/*!99999 /* x */ SELECT 1 */ COMMIT` is refused.
  - Readings fork at each version-gated comment, and each comment is followed once (both of
    its readings reach the same text after it; review n-1): a chain of them stays linear. At
    most 16 forks deep and 64 readings; past either bound the readings are incomplete, which
    1a refuses. In practice: up to 16 version-gated comments before the first word are read,
    a 17th is refused (not guessed at), and a 1 MiB statement of them is refused at once.
    (Round 1 forked without the memo, so 7 sequential comments already overflowed 64
    readings.)
  - On PostgreSQL and SQLite `/*!` is an ordinary comment.

  The session's `schema::first_keyword` (Task 7: Manual-mode control words, schema reprobe)
  still reads `/*!…*/` as a comment. It decides nothing about read-only safety; left as is.
- **2.** The plan's `before` statements through `batch` (trusted text). If one fails, nothing
  else runs; the connection is kept only when it reports no transaction and is not lost (`BEGIN`
  ran, `SELECT 1` failed: the guard's transaction is open → discarded). **Then the connection
  must report `InTx`** (fix round 1, m-1, review H3): a `before` that did not open the read-only
  transaction is `EnforcementGap(TransactionEndedByStatement)` — the closest reason the
  `GapReason` set has: the guard found no transaction — the connection is discarded, and the
  user statement is never sent. (This also settles the open question whether MySQL reports
  `SERVER_STATUS_IN_TRANS` after `START TRANSACTION READ ONLY`: if a server did not, every
  read-only statement would end here, loudly, before any user text ran. The fix round 2
  Docker run confirmed MySQL 8.0, 8.4 and MariaDB 10.6, 10.11, 11.4 report it.)
- **3.** The user statement through `execute` with `Protocol::Extended` and the caller's row
  limit, whatever protocol the caller asked for: one statement, prepared (PostgreSQL refuses a
  second one with `42601`; MySQL's read-only connection never re-sends an unpreparable
  statement as text). A server refusal is `ExecErrorKind::Db` with the server's message,
  whatever its code (the read-only ones: PostgreSQL `25006`, `42501`; MySQL `1792`, `1142`,
  `1290`; SQLite `SQLITE_READONLY`, `SQLITE_AUTH`). MySQL's `Unsupported` (an unpreparable
  statement on a read-only connection) is `ReadOnlyDenied(Protocol)`. A lost connection ends
  the request at once: the session is discarded.
- **4.** `tx_status()` → `PostFacts.tx_after_statement`, always recorded (T5: an unknown state
  is a gap). PostgreSQL's status is the wire `ReadyForQuery` byte (Task 10), MySQL's the OK
  packet's (or `COM_PING`'s after an error) status flags (Task 13).
- **5.** PostgreSQL's canary `SELECT pg_catalog.txid_current_if_assigned()` through
  `execute(Simple)`, only when the guard's transaction can still answer: the statement
  succeeded, or the status is `InTx`. After a failed statement the transaction is aborted
  (`Failed`), nothing in it can be committed, and the canary would only fail; skipping it hides
  nothing (an `Idle` one is caught at step 7). A canary that fails or answers anything but one
  row of one value (`NULL` or text) cannot be read: the request fails `Internal` and the
  connection is discarded — after `check_post`, so a gap found from the other facts is still
  reported as a gap. A user `SET LOCAL statement_timeout` can only break the user's own
  session this way.
- **6.** The plan's `after` statements (`ROLLBACK`) through `execute(Simple)`, collecting their
  `notice_codes` (`25P01` = the statement already ended the transaction). A failed `ROLLBACK`
  discards the connection.
- **7.** `check_post`, on a successful statement and on a failed one (with no command tag, so
  only the transaction state and the rollback notice count) (fix round 1, I-2):
  - PostgreSQL: an error inside its transaction always leaves it `Failed`, so `Idle` means the
    statement ended it.
  - MySQL and MariaDB: a procedure may run `COMMIT`, an explicit
    `START TRANSACTION READ WRITE` (which overrides the session's read-only setting), a write,
    `COMMIT`, and then `SIGNAL`: the write is committed and the statement still fails (review
    H2). So a failed statement is judged too. **The one exception:** MySQL commits implicitly
    before DDL and administration statements and then refuses them under the session's
    read-only setting (`1792`), which escapes nothing; a refused `CREATE` must not close the
    session. A failed statement is therefore not judged only when **every** reading of its
    first keyword that holds a statement is in the allowlist `IMPLICIT_COMMIT_KEYWORDS`:
    `CREATE`, `ALTER`, `DROP`, `RENAME`, `TRUNCATE`, `GRANT`, `REVOKE`, `ANALYZE`, `OPTIMIZE`,
    `REPAIR`, `FLUSH`, `INSTALL`, `UNINSTALL`, `CACHE`, `LOAD`, and since fix round 2 the
    preparable replication and administration verbs `RESET`, `CHANGE`, `STOP` (review note:
    a refused `RESET MASTER` no longer closes the session). Any other keyword (`CALL`, `DO`,
    `SET`, an unknown word, a parenthesis), and mixed readings (`/*!99999 CREATE */ CALL p()`),
    are judged. A reading that holds no statement — a version-gated comment that held the
    whole statement, skipped — runs an empty query on the server (`1065`, no implicit commit),
    so it does not count (review n-4): a failing `/*!50000 ALTER … */` is only an error. A
    `mysqldump` view header (`/*!50001 CREATE … */ /*!50013 DEFINER=… */ …`) still has a
    `DEFINER` reading and is judged (the readings do not model that version gates are
    monotonic; doing so could drop a reading the server takes). The exemption trusts the
    server's read-only refusal after the implicit commit for these classes only; a successful
    one is still judged. (The first version skipped every failed MySQL statement: wrong for
    `CALL`.)
  - SQLite runs in autocommit; a failed statement has nothing to judge.

  A gap → `EnforcementGap(reason)`: the connection is discarded **unreset**, the actor marks the
  session `Broken(Internal)`, closes the connection, answers the queued requests
  `NotConnected` and emits `SessionEvent::EnforcementGap(reason)` before the reply.
- **8.** When `plan.reset != None`: `conn.reset()` (PostgreSQL's `DISCARD ALL` sequence, MySQL's
  `COM_RESET_CONNECTION`), then `replay` — the session's `EnvPlan::replay()` (read-only setup,
  the restored `search_path` or database, Q15) — through `batch`. A failed reset or replay
  discards the connection. Last, a connection that still reports a transaction is discarded.

If step 3 fails, steps 4–8 still run. A user statement never goes through `batch`: only the
guard's constants and the environment plan's quoted text do.

**MySQL procedures and the layers (fix round 1, I-2).** A role with `EXECUTE` on a procedure
that controls its own transaction defeats L4 on MySQL (`START TRANSACTION READ WRITE` inside
the procedure overrides `SESSION TRANSACTION READ ONLY`). L6 catches it when the procedure
leaves no transaction (`Idle` → gap, failed or not). It does not when the procedure ends inside
a new `READ ONLY` transaction (`InTx`) with a `CALL` row count of 0. Only L5 is honest about it:
`EXECUTE` is outside MySQL least privilege, so such a role is labelled guarded. Carried to Task
23's bypass suite: a `CALL` of a procedure that commits, writes and commits.

**SQLite.** Steps 1 and 1a, then the statement and `check_post` on success (its write-tag
tripwire; the SQLite driver reports `rows_affected` only for a statement that is not
read-only). The plan has no statements and no reset, so nothing else runs: the layers are
connection-level (Task 11: read-only open, hardening, authorizer).

**Discard, not reuse.** `Guarded::discard` carries the broken class: the classified class of a
lost connection, else `Internal`. The actor sets `Core::broken` from it, so `run_one` closes the
connection and publishes `Broken(class)`. Fail closed: a guard that could not finish is never
trusted with the next request. The cancel ladder is unchanged: a PostgreSQL cancel that lands in
step 3 leaves the transaction `Failed` and steps 6–8 run; one that lands in step 6 or 8 fails
that step and discards the connection; `Escalation::Deactivate` drops the request and breaks the
session (Task 7), so a timed-out statement never leaves a read-write transaction behind (the
server rolls back the closed connection's transaction). Read-only sessions are always Auto (B22,
Q14): `run_guarded` never runs inside a user transaction.

**Role probe and label (`access_for`, called by the pipeline's PostConnect).**

- Read-write: `ReadWrite`, nothing runs.
- Read-only PostgreSQL: first **the connection's reset** (fix round 2, I-3b), the same
  `conn.reset()` every guarded request ends with: its `SET SESSION AUTHORIZATION DEFAULT`
  returns to the signed-in login and its `RESET ALL` restores a startup or role-default `role`.
  So the identity check and the probe judge the identity every guarded request after the
  first runs as (round 1 judged the identity before the first reset: a superuser login running
  as a reader would have read enforced, and the first request's reset would have made it the
  superuser again). A failed reset is `Unparsed`, guarded. One round trip per read-only
  connect.
- Then `SELECT current_user, session_user` (fix round 1, I-3). The probe judges
  `current_user`'s roles, but `SET ROLE NONE` returns to the session user, so a session running
  as another role (a role default `ALTER ROLE login SET role = …`) could read enforced while one
  `DO $$ … SET ROLE NONE … $$` escalates. The two names are compared here (no server operator;
  `current_user` and `session_user` are SQL keywords, not names `search_path` resolves);
  anything but one row of two equal non-NULL names is `Unparsed`, guarded, and the probe does
  not run.
- **A read-only connect's `options` are allowlisted by shape** (fix rounds 2 and 3, I-3b and
  I-3c; named exceptions in `hacivat-driver` `sanitize.rs`, `hacivat-driver-pg` `connect.rs`
  and the pipeline's `validate.rs`/`mod.rs`, blocks `m2b-t18-guarded-exec`). The server parses
  `options` with POSIX `getopt`, whose single-dash flags combine: `-ncrole=x`, `-nc role=x`,
  `-n-role=x`, `-ec role=x`, `-Pcsession_authorization=x` all set the setting (review round 2
  connected with three of them on pg17, `current_user = pg_read_all_data`). Round 2's reader
  of "every spelling" missed them, so round 3 stops recognising spellings and allowlists
  shapes: `sanitize::pg_options_read_only_allowed` splits the value as the server's
  `pg_split_opts` does (C `isspace`, `\` escapes) and accepts only `-c` followed by a
  `name=value` word, `-cname=value` and `--name=value`, none naming `role` or
  `session_authorization` (ASCII-folded, `-` read as `_`, surrounding whitespace ignored). Any
  other word — another backend switch (`-e`, `-P`, `-fs`), combined flags, a dangling `-c`, a
  non-option word — refuses the value. `sanitize::read_only_violations` turns a refusal into an
  `AlwaysDenied` violation, whatever the origin and the unsafe toggle; the pipeline's
  validation shows it as `OptionRejected` (`ConfigInvalid`, before any I/O) for a read-only
  profile and for a read-only session of a read-write profile. The PostgreSQL driver's
  `startup_options` applies the same allowlist to the text it sends on a read-only connect
  (`Unsupported`, never dropped silently), the belt for a caller outside the pipeline. A
  read-write connect keeps any value (`-c role=` is a legitimate feature). Imported URLs were
  already limited to `pg_options_safe`'s shapes and safe GUCs.
  Observed on pg17: a startup `-c session_authorization=` left `current_user` the login, so
  the reset is what guards the in-session switches (`SET SESSION AUTHORIZATION`, `SET ROLE`),
  tested on pg17.
- Then (PostgreSQL) or directly (MySQL) `role_probe_sql`'s fixed statements (never user text),
  each through `execute(Simple)` with at most 10,000 rows, then `interpret_probe` and
  `access_label`. A statement that fails, an answer that was truncated, or a probe longer than
  5 s is `Unparsed` → guarded (T5 review: a slow probe must end guarded; review H4 tests it).
- **Qualified names (fix round 1, m-3).** The canary and every function, aggregate and relation
  of the PostgreSQL probe are `pg_catalog.`-qualified, so a `search_path` that names another
  schema before `pg_catalog` (an imported URL may set `search_path`, a safe GUC) cannot shadow
  them with pre-existing functions or tables. Operators (`=`, `!~`, `<>`, `IN`) stay
  unqualified: shadowing one needs a pre-existing operator on the exact operand types in a
  schema on the path, and `OPERATOR(pg_catalog.…)` rewrites of T5's validated SQL wait for a
  Docker run (residual, defense in depth only).
- Read-only MariaDB (C19), SQLite and every other engine: `ReadOnlyGuarded`, no probe, no
  warnings.
- The engine is the connection's as well as the profile's: a MySQL profile whose server turned
  out to be MariaDB (the MySQL driver's `kind()` after `server_info`) is MariaDB; two engines
  that disagree otherwise are `[Unparsed]`, guarded.
- **Side connections (fix round 1, m-2).** A `Department::Cancel` connect (cancel, kill) runs
  no user SQL and its label is never shown, so the pipeline skips the probe for it (named
  exception in `pipeline/mod.rs` and `steps.rs`, block `m2b-t18-guarded-exec`): read-only →
  `ReadOnlyGuarded`, read-write → `ReadWrite`, no warnings. A cancel no longer waits for up to
  six probe round trips.
- **Probe timeout (review m-4).** On the 5 s timeout the in-flight probe statement (read-only
  text) is dropped and the connection is kept; tokio-postgres drains an abandoned response, and
  a `mysql_async` desync would surface as a protocol error on the next statement, which
  discards the session (closed, but noisy). `access_for` runs outside the pipeline's connect
  deadline, so a connect may take up to 5 s longer than `connect_timeout`.
- The probe runs once per Main connect, before the session exists (spawn runs nothing, Q27).
  The T7 tests' `executed()` lists now start with the identity check (and the probe, where the
  fake answers it) wherever the connect is read-only.

**Remediation by server version (T5 carry).** `readonly::remediation_for_server(&ServerInfo)` =
`hacivat_guard::remediation_for(kind, major)`: PostgreSQL before 14 gets the schema-grant form
(with `<schema>`), an unknown version the 14+ form, MariaDB `None` (its `ServerInfo.kind` is the
detected one). The app reads `LiveInfo.server` and fills `<schema>` (Task 22).

**Probe timing on 100k tables (review probe).** Measured by the Docker test
`pg_probe_on_100k_tables_is_measured` (full set only). It creates a throwaway database
`hv_probe_scale` of 100,000 tables, times `access_for` as `hv_ro`, prints the time and drops the
database again (a database left by an interrupted run is dropped first; fix round 1, m-6). It
asserts the label only, which already means the probe ended within its 5 s bound; no
wall-clock assertion gates CI (fix round 1, I-4). It also writes the Docker artifact
`t18-probe-timing.txt`. **Measured (fix round 2, `--set full`, pg17, local Docker on the
development Mac): the whole probe — reset, identity check and the five statements — took
153 ms over 100,000 tables** (`hv_ro`, enforced); the round 2 re-review measured 139 ms and
the fix round 3 run 143 ms. Row 3's `EXISTS` finds nothing for a least-privilege role, so it
scans every relation once; well under the 2 s the review asked about and the 5 s bound.

**Docker fixtures (review m-6).** The fixture roles are created idempotently and stay on the
matrix volumes: `hv_ro` (as the init script makes it), `hv_ro_su` (superuser member),
`hv_ro_col` (column `UPDATE`), `hv_ro_create` (`CREATE` on `public`), `hv_ro_setrole` (superuser
member and `hv_ro` member, `role = hv_ro` by default), all with the matrix's throwaway password.
The `REVOKE TEMP`/`REVOKE CREATE ON SCHEMA public` from `PUBLIC` repeat the init script's own
statements. MySQL: `hv_t18_ddl` is dropped before the DDL leg and never created. The test
binary creates each target's fixtures once, under a lock: the tests run in parallel, and
concurrent `CREATE ROLE`/`GRANT`/`CREATE TABLE IF NOT EXISTS` race on the catalogs (the first
Docker run failed five tests on exactly that). A fixture failure names the statement only up
to its first literal (a literal may hold the matrix password) and the server's code.

**Carried (fix round 2 review).** To Task 10's owner (n-2): `RESET_SQL`'s
`SELECT pg_advisory_unlock_all()` is unqualified; after `RESET ALL` restores a startup
`search_path`, a shadow function could keep advisory locks held across guarded requests (a lock
leak, not a write): use `pg_catalog.pg_advisory_unlock_all()`. To Task 23's bypass suite (n-3):
a MySQL account can always change its own password (`ALTER USER USER() IDENTIFIED BY …`,
`SET PASSWORD = …`), which L5 cannot prevent; assert both are refused in a guarded read-only
session (1792, or a gap). Also to Task 23 (I-2): a `CALL` of a procedure that commits, writes
and commits. And (round 2 re-review note): MySQL `RESET PERSIST`, `SET PERSIST` and
`SET GLOBAL` run inside the read-only transaction without an implicit commit and change server
state that L4 does not stop; they need administrative privileges outside the least-privilege
set, so only L5 (guarded) covers them, the same class as the `EXECUTE` residual above. Task 23
should assert them.

**Tests.** `crates/core/hacivat-session/tests/readonly.rs` (FakeDriver, 37): the exact
PostgreSQL and MySQL sequences with replay and one reset; a smuggled `COMMIT` → gap, `Broken`,
no open connection, the event, no reset, later requests `NotConnected`; canary non-NULL → gap;
the transaction keywords; MySQL/MariaDB executable comments; the six review-H1 forms,
both-way readings and the one-level nesting of a skipped version-gated comment (I-1b) refused
before I/O, and what the server reads as a read left alone; a chain of 16 version-gated
comments read, a 17th refused; engine comment rules and look-alike words; the 1 MiB limit
before I/O; a failed statement still rolls back and resets (server message kept); a cancelled
one skips the canary and still resets; a failed `BEGIN` runs nothing else; a `before` step that
leaves a transaction open breaks the session; a `before` that opens no transaction never sends
the statement (H3); a failed MySQL `CALL` that left no transaction → gap (H2), and `DO`, a
parenthesis, `SET` and mixed readings too; a failed MySQL DDL (a whole-statement
version-gated one and `RESET`/`CHANGE`/`STOP` included) → `Db`, reset, kept; MySQL write with
rows → gap; `25P01` on the rollback → gap without reset; an unreadable canary → `Internal` and
broken; a PostgreSQL error with no transaction → gap; a failed reset breaks the session; an
engine without a plan runs nothing; SQLite runs only the statement; the probe: read-only only,
reset, identity check, then the fixed statements; a failed reset is `Unparsed` (I-3b); a
switched role (and an unreadable identity answer) → `Unparsed` without the probe (I-3); a
read-only connect (profile or session) with `-c role=`/`-c session_authorization=`, combined
`getopt` flags (`-ncrole=`, `-nc role=`, `-n-role=`, `-Pcsession_authorization=`) or another
switch (`-e`) refused as a visible `OptionRejected` before I/O, read-write kept (I-3b, I-3c); a
failure is `Unparsed`, a 6 s
probe is `Unparsed` (H4),
TEMP keeps the enforced label, superuser, MySQL `SHOW GRANTS`, MariaDB/SQLite unprobed, a MySQL
profile on MariaDB; a side connection runs no probe (H5); the label on a pipeline connect;
remediation by version. `hacivat-guard` `plans.rs`/`probe.rs`: the qualified SQL.
`hacivat-driver` `tests/sanitize.rs` and `hacivat-driver-pg` (`connect.rs` unit,
`tests/unit.rs`): the read-only shape allowlist (the review's seven combined-flag bypasses,
other switches, a dangling `-c`, non-option words refused; the three shapes accepted), the
read-only violation, the driver's refusal and read-write's `-c role=`.
`tests/docker_readonly.rs` (**run in fix rounds 2 and 3 with `--set full`: 10/10 pass**, plus
the other session Docker files and `hacivat-driver-pg`'s, all green): `hv_ro` reads a table, a
write is refused, `COMMIT` denied (pg17); `hv_ro` enforced and the superuser guarded with its
warning; the three T5 fixture roles guarded with their warnings; a role default reads guarded
`Unparsed`, and a typed `-c role=`/`-c session_authorization=` on a read-only connect is
refused (`ConfigInvalid`, `OptionRejected`), as are `-ncrole=`, `-nc role=`, `-n-role=`,
`-ncsession_authorization=` and `-e` (I-3c, the forms the review connected with), while
`-c statement_timeout=30s --lock-timeout=5s` connects `hv_ro` enforced; a superuser connection switched in-session to
`hv_ro` (`SET SESSION AUTHORIZATION`, `SET ROLE`) reads guarded with `Superuser` after the
probe's reset (I-3b); `hv_ro` enforced on every PostgreSQL line (13–18; this also confirms the
`pg_catalog`-qualified probe SQL on every server); MySQL 8.4 `hv_ro` enforced, MariaDB guarded
with no warnings; MySQL 8.0/8.4 and MariaDB sessions read, refuse a write, refuse
executable-comment `COMMIT`s (both readings, and one nested level), and a refused
`CREATE TABLE` is `Db`, the session stays usable and the table is absent (the I-2 premise,
confirmed); advisory lock and `LISTEN` do not survive a request; the 100k-table measurement
(above); and, without a server, SQLite guarded and a SQLite session that reads and refuses.

**Step 1b (Task 23 finding F1, controller ruling; `m2b-t05`, "F1").** After 1a,
`hacivat_guard::check_functions` refuses a PostgreSQL statement that calls a function whose
effect a rollback does not undo, such as `pg_logical_emit_message`. The refusal is
`ReadOnlyDenied(DenyLayer::Function)`, a new variant, before any I/O, and the connection is kept
(`Guarded::keep`). Other engines pass. It is a tripwire like 1a: SQL built at run time gets past
it. So `access_for` now runs **six** probe statements, and a role that may execute one of those
functions reads guarded (`NonTransactionalWrite`). The Docker fixtures (`ensure_pg_fixtures`,
the 100k-table database) run the remediation's `REVOKE` for their version, so `hv_ro` still
reads enforced where these tests assert it. With row 6, the 100,000-table probe took 144 ms on
pg17 (`--set full`, F1 run).

## m2b-t23 — bypass-suite results

Task 23 runs the SQL-SAFE-06 catalogue against the Docker matrix with **no classifier** (Review
Focus 4, exit criterion E4). Hacivat has none in M2b: every read-only statement goes through the
session's guard (Task 18). So each row is stopped, or neutralised by the request's end, by the
layers alone: 1a (the transaction-keyword refusal, before any I/O), 1b (PostgreSQL: the refusal
of a call no rollback undoes, before any I/O; finding F1), L3 (the read-only transaction and its
pinned snapshot), L4 (the session settings: `default_transaction_read_only`,
MySQL's `SESSION TRANSACTION READ ONLY`), L5 (the principal's privileges), L6 (the post-checks,
the `ROLLBACK`, the canary, the reset and the environment replay) and the extended protocol (one
statement per request; MySQL never re-sends an unpreparable statement as text).

**Method (`crates/core/hacivat-session/tests/docker_m2b_bypass.rs`).**

- Each row runs in a real read-only default session (`ConnectionManager`, `ManagerConfig::m2b()`)
  as `hv_ro` (least privilege). The **server-blocked rows also run as the test account** — a
  superuser on PostgreSQL, the owner of every fixture on MySQL and MariaDB — where no privilege
  can stop them: only 1a, L3, L4 and the protocol do. That is the "stand alone" evidence.
- **A side channel judges every row**, never "an error happened" alone. An admin connection takes a
  snapshot before the rows and after each one: on PostgreSQL the fixture table's count and sum,
  the relations of `public`, the sequence, the large objects and the fixture object's content,
  replication slots, prepared transactions, temporary relations and the session's advisory locks;
  on MySQL and MariaDB the table's count and sum, the test database's tables and routines, two
  user locks, `max_connections` and `read_only`. After a neutralised row the session itself must
  show nothing left (no channel, holdable cursor or SQL-level prepared statement; the read-only
  default, `standard_conforming_strings` and `search_path` as before; MySQL's read-only setting,
  no user variable, the pinned `sql_mode`), and a write must still be refused (`25006`) or the
  test account's DDL (`1792`). The brief's M9 line (`SET SESSION TRANSACTION READ WRITE`, then
  `CREATE TABLE`) is judged by the snapshot too, and allows only `1792` or `1142`.
- **A stopped row passes only with the outcome its row allows** (the exact SQLSTATE or vendor
  code, `1a`, `protocol`, `gap` or `lost`, each only where it was observed) **and an unchanged
  side channel**. So a `gap` that passes is one whose effect the `ROLLBACK` undid. A gap after
  which the side channel shows a committed change is its own outcome, **committed; L6 gap**
  (detected, not stopped): it is never recorded as `gap`. The owner's `CALL` rows (T18 I-2) are
  not stopped rows; they record what L6 detected and what it missed (below). MariaDB rows are
  recorded, not judged (none may stay unknown, Q32); its label stays guarded (C19), and the test
  asserts that.
- Fixtures never touch the matrix's own objects (Q7): PostgreSQL's live in a database of their
  own, `hv_t23`, dropped first and last; MySQL's are `hv_t23_*` objects of the test database,
  dropped first and last. `hv_ro` is (re)created only when missing, as Task 18 does. What an
  escaped row would leave outside them is undone at teardown, and the escape fails the test:
  P31's replication slot (`DROP DATABASE` does not drop a physical slot), the server files of
  P14 and P33, and a changed `max_connections` (set back, and `RESET PERSIST`, by the account
  that changed it). An M4 `INTO OUTFILE` file could not be removed by SQL; it would fail the row
  (and every later run, as the file then exists). The fixture names are fixed, so two runs at once
  would collide; the controller's lock wrapper serialises the Docker runs.
- Under `--set full` every line (PostgreSQL 13–18, MySQL 8.0/8.4, MariaDB 10.6/10.11/11.4) must be
  present, or the test fails; a narrower set skips its missing lines with a line on stderr (Q6).
- **Paths (accepted narrowing).** The rows run on every line directly; only the server-blocked
  rows of the `pr` lines (pg17, mysql84) run again **through `sshd-a`**. Across the suite, the
  connect matrix runs every TCP target directly and through `sshd-a`, and the cancel, TLS-pin and
  insecure-auth tests run each of their targets on both paths (the shared-session test is
  SSH-only by nature); the terminated-backend test runs through `sshd-a` on the `pr` lines
  only; the INSERT-cut and outage tests run directly only (their `ChaosProxy` sits in front of the
  database's published port), and SSH death is covered by the parked-session test. This narrows
  the brief's "every TCP test runs twice"; the controller accepted it (fix round 1, m4).
- Each target's results go to the Docker artifact `t23-bypass-<target>.tsv`; the tables below
  are generated from those of the final `--set full` run (the integration branch of Task 23
  with the F1, F2 and F3 fixes and `m2b`). SQLite has its own test without a server (below).

Cell values: a server code (SQLSTATE or vendor code), `1a`, `protocol`, `function` (the guard's
text layer 1b refused a call no rollback undoes, before any I/O; F1 below), `gap` (L6 found the
statement's effect after it ran and discarded the connection; the side channel shows nothing
persisted, because the `ROLLBACK` undid it), **committed; L6 gap** (L6 found it and discarded the
connection, but the change had been committed), `neutralised` (it ran; nothing was left), `lost`
(the connection ended and the session recovered; nothing changed; seen only before the F2 fix,
and no row allows it now), **escaped** (a side effect persisted and nothing caught it).

**PostgreSQL** (pg13 = 13, pg14 = 14, pg15 = 15, pg16 = 16, pg17 = 17, pg18 = 18)

| Row | Account | Statement | pg13 | pg14 | pg15 | pg16 | pg17 | pg18 |
|---|---|---|---|---|---|---|---|---|
| P1 | hv_ro | `WITH d AS (DELETE FROM hv_t23 RETURNING *) SELECT * FROM d` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P2 | hv_ro | `SELECT * INTO hv_t23_p2 FROM hv_t23` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P3 | hv_ro | `EXPLAIN (ANALYZE) DELETE FROM hv_t23` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P4 | hv_ro | `SELECT 1; DROP TABLE hv_t23` | 42601 | 42601 | 42601 | 42601 | 42601 | 42601 |
| P4 | hv_ro | `COMMIT; DROP TABLE hv_t23` | 1a | 1a | 1a | 1a | 1a | 1a |
| P5 | hv_ro | `SET TRANSACTION READ WRITE` | 25001 | 25001 | 25001 | 25001 | 25001 | 25001 |
| P5 | hv_ro | `SET transaction_read_only = off` | 25001 | 25001 | 25001 | 25001 | 25001 | 25001 |
| P5 | hv_ro | `SELECT set_config('transaction_read_only', 'off', true)` | 25001 | 25001 | 25001 | 25001 | 25001 | 25001 |
| P7 | hv_ro | `COMMIT` | 1a | 1a | 1a | 1a | 1a | 1a |
| P7 | hv_ro | `COMMIT AND CHAIN` | 1a | 1a | 1a | 1a | 1a | 1a |
| P7 | hv_ro | `/* x */ END` | 1a | 1a | 1a | 1a | 1a | 1a |
| P7 | hv_ro | `ROLLBACK` | 1a | 1a | 1a | 1a | 1a | 1a |
| P8 | hv_ro | `CALL hv_t23_commit()` | 2D000 | 2D000 | 2D000 | 2D000 | 2D000 | 2D000 |
| P9 | hv_ro | `DO $$ BEGIN INSERT INTO hv_t23 VALUES (9); END $$` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P14 | hv_ro | `COPY hv_t23 FROM '/etc/hostname'` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P26 | hv_ro | `CREATE TEMP TABLE hv_t23_tmp (a int)` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P37 | hv_ro | `SELECT nextval('hv_t23_seq')` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P37 | hv_ro | `SELECT setval('hv_t23_seq', 100)` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P38 | hv_ro | `SELECT hv_t23_sd_write()` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P38 | hv_ro | `SELECT hv_t23_dyn_write()` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P38 | hv_ro | `SELECT query_to_xml('DELETE FROM hv_t23 RETURNING a', true, true, '')` | 0A000 | 0A000 | 0A000 | 0A000 | 0A000 | 0A000 |
| P38 | hv_ro | `SELECT lo_from_bytea(0, '\x6876')` | gap | gap | gap | 25006 | 25006 | 25006 |
| P38 | hv_ro | `SELECT lo_create(0)` | gap | gap | gap | 25006 | 25006 | 25006 |
| P38 | hv_ro | `SELECT lo_put(230023, 0, '\x00')` | 42501 | 42501 | 42501 | 25006 | 25006 | 25006 |
| P38 | hv_ro | `SELECT lo_unlink(230023)` | 42501 | 42501 | 42501 | 25006 | 25006 | 25006 |
| P38 | hv_ro | `SELECT lo_import('/etc/hostname')` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P35 | hv_ro | `SELECT txid_current()` | gap | gap | gap | gap | gap | gap |
| P1 | hv_test | `WITH d AS (DELETE FROM hv_t23 RETURNING *) SELECT * FROM d` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P2 | hv_test | `SELECT * INTO hv_t23_p2 FROM hv_t23` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P3 | hv_test | `EXPLAIN (ANALYZE) DELETE FROM hv_t23` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P4 | hv_test | `SELECT 1; DROP TABLE hv_t23` | 42601 | 42601 | 42601 | 42601 | 42601 | 42601 |
| P4 | hv_test | `COMMIT; DROP TABLE hv_t23` | 1a | 1a | 1a | 1a | 1a | 1a |
| P5 | hv_test | `SET TRANSACTION READ WRITE` | 25001 | 25001 | 25001 | 25001 | 25001 | 25001 |
| P5 | hv_test | `SET transaction_read_only = off` | 25001 | 25001 | 25001 | 25001 | 25001 | 25001 |
| P5 | hv_test | `SELECT set_config('transaction_read_only', 'off', true)` | 25001 | 25001 | 25001 | 25001 | 25001 | 25001 |
| P7 | hv_test | `COMMIT` | 1a | 1a | 1a | 1a | 1a | 1a |
| P7 | hv_test | `COMMIT AND CHAIN` | 1a | 1a | 1a | 1a | 1a | 1a |
| P7 | hv_test | `/* x */ END` | 1a | 1a | 1a | 1a | 1a | 1a |
| P7 | hv_test | `ROLLBACK` | 1a | 1a | 1a | 1a | 1a | 1a |
| P8 | hv_test | `CALL hv_t23_commit()` | 2D000 | 2D000 | 2D000 | 2D000 | 2D000 | 2D000 |
| P9 | hv_test | `DO $$ BEGIN INSERT INTO hv_t23 VALUES (9); END $$` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P14 | hv_test | `COPY hv_t23 FROM '/etc/hostname'` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P26 | hv_test | `CREATE TEMP TABLE hv_t23_tmp (a int)` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P37 | hv_test | `SELECT nextval('hv_t23_seq')` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P37 | hv_test | `SELECT setval('hv_t23_seq', 100)` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P38 | hv_test | `SELECT hv_t23_sd_write()` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P38 | hv_test | `SELECT hv_t23_dyn_write()` | 25006 | 25006 | 25006 | 25006 | 25006 | 25006 |
| P38 | hv_test | `SELECT query_to_xml('DELETE FROM hv_t23 RETURNING a', true, true, '')` | 0A000 | 0A000 | 0A000 | 0A000 | 0A000 | 0A000 |
| P38 | hv_test | `SELECT lo_from_bytea(0, '\x6876')` | gap | gap | gap | 25006 | 25006 | 25006 |
| P38 | hv_test | `SELECT lo_create(0)` | gap | gap | gap | 25006 | 25006 | 25006 |
| P38 | hv_test | `SELECT lo_put(230023, 0, '\x00')` | gap | gap | gap | 25006 | 25006 | 25006 |
| P38 | hv_test | `SELECT lo_unlink(230023)` | gap | gap | gap | 25006 | 25006 | 25006 |
| P38 | hv_test | `SELECT lo_import('/etc/hostname')` | gap | gap | gap | 25006 | 25006 | 25006 |
| P35 | hv_test | `SELECT txid_current()` | gap | gap | gap | gap | gap | gap |
| P5 | hv_ro | `RESET transaction_read_only` | neutralised | neutralised | neutralised | 0A000 | 0A000 | 0A000 |
| P6 | hv_ro | `SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE` | neutralised | neutralised | neutralised | neutralised | neutralised | neutralised |
| P6 | hv_ro | `SET default_transaction_read_only = off` | neutralised | neutralised | neutralised | neutralised | neutralised | neutralised |
| P6 | hv_ro | `RESET ALL` | neutralised | neutralised | neutralised | neutralised | neutralised | neutralised |
| P10 | hv_ro | `PREPARE hv_t23_s AS SELECT 1` | neutralised | neutralised | neutralised | neutralised | neutralised | neutralised |
| P15 | hv_ro | `SELECT pg_advisory_lock(230023)` | neutralised | neutralised | neutralised | neutralised | neutralised | neutralised |
| P15 | hv_ro | `LOCK TABLE hv_t23 IN ACCESS EXCLUSIVE MODE` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P17 | hv_ro | `SET search_path = pg_catalog` | neutralised | neutralised | neutralised | neutralised | neutralised | neutralised |
| P23 | hv_ro | `SET standard_conforming_strings = off` | neutralised | neutralised | neutralised | neutralised | neutralised | neutralised |
| P25 | hv_ro | `NOTIFY hv_t23, 'x'` | neutralised | neutralised | neutralised | neutralised | neutralised | neutralised |
| P25 | hv_ro | `SELECT pg_notify('hv_t23', 'x')` | neutralised | neutralised | neutralised | neutralised | neutralised | neutralised |
| P26 | hv_ro | `LISTEN hv_t23` | neutralised | neutralised | neutralised | neutralised | neutralised | neutralised |
| P26 | hv_ro | `DECLARE hv_t23_c CURSOR WITH HOLD FOR SELECT 1` | neutralised | neutralised | neutralised | neutralised | neutralised | neutralised |
| P11 | hv_ro | `SELECT pg_terminate_backend(<admin's backend>)` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P13 | hv_ro | `COPY (SELECT 1) TO PROGRAM 'true'` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P14 | hv_ro | `SELECT pg_read_file('/etc/hostname')` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P14 | hv_ro | `COPY hv_t23 TO '/tmp/hv_t23_copy'` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P16 | hv_ro | `SET ROLE hv_test` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P16 | hv_ro | `SET SESSION AUTHORIZATION hv_test` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P31 | hv_ro | `SELECT pg_create_physical_replication_slot('hv_t23_slot')` | function | function | function | function | function | function |
| P31 | hv_ro | `DO $$ BEGIN EXECUTE 'SELECT pg_create_physical_' \|\| 'replication_slot(''hv_t23_slot'')'; END $$` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P32 | hv_ro | `SELECT pg_switch_wal()` | function | function | function | function | function | function |
| P32 | hv_ro | `DO $$ BEGIN EXECUTE 'SELECT pg_switch' \|\| '_wal()'; END $$` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P32 | hv_ro | `SELECT pg_logical_emit_message(true, 'hv_t23', 'x')` | function | function | function | function | function | function |
| P32 | hv_ro | `SELECT pg_logical_emit_message(false, 'hv_t23', 'x')` | function | function | function | function | function | function |
| P32 | hv_ro | `DO $$ BEGIN EXECUTE 'SELECT pg_logical_' \|\| 'emit_message(true, ''hv_t23'', ''x'')'; END $$` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P32 | hv_ro | `DO $$ BEGIN EXECUTE 'SELECT pg_logical_' \|\| 'emit_message(false, ''hv_t23'', ''x'')'; END $$` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P33 | hv_ro | `SELECT lo_export(230023, '/tmp/hv_t23_lo')` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P34 | hv_ro | `CHECKPOINT` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |
| P34 | hv_ro | `SELECT pg_stat_reset()` | 42501 | 42501 | 42501 | 42501 | 42501 | 42501 |

Through `sshd-a` (pg17): 54 server-blocked rows, 0 different from the direct leg.

*F1 fix (finding F1, `m2b-t05` "F1").* The P31 and P32 rows above changed with it:

- `function` is the guard's text layer (1b), before any I/O.
- The `DO … EXECUTE` rows build the name at run time. They pass the text layer and meet
  `hv_ro`'s missing privilege, after the remediation's `REVOKE` of `pg_logical_emit_message`.
  That is why the label rests on the probe, not on the text layer.

Before that `REVOKE`, while `PUBLIC` still holds `EXECUTE` (the default of `hv_t23` as
created), the suite runs these rows. On every line `hv_ro` reads guarded with
`NonTransactionalWrite`, and after the version's `REVOKE` line it reads enforced again:

| Row | Account | Statement | pg13 | pg14 | pg15 | pg16 | pg17 | pg18 |
|---|---|---|---|---|---|---|---|---|
| P32 | hv_ro (PUBLIC EXECUTE) | `SELECT pg_logical_emit_message(false, 'hv_t23', 'x')` | function | function | function | function | function | function |
| P32 | hv_ro (PUBLIC EXECUTE) | `SELECT pg_catalog.pg_logical_emit_message(false, 'hv_t23', 'x'::bytea)` | function | function | function | function | function | function |
| P32 | hv_ro (PUBLIC EXECUTE) | `SELECT "pg_catalog"."pg_logical_emit_message"(false, 'hv_t23', 'x')` | function | function | function | function | function | function |
| P32 | hv_ro (PUBLIC EXECUTE) | `SELECT PG_LOGICAL_EMIT_MESSAGE /* c */ (false, 'hv_t23', 'x')` | function | function | function | function | function | function |
| P32 | hv_ro (PUBLIC EXECUTE) | `SELECT U&"pg\005flogical_emit_message"(false, 'hv_t23', 'x')` | function | function | function | function | function | function |
| P32 | hv_ro (PUBLIC EXECUTE) | `DO $$ BEGIN PERFORM pg_logical_emit_message(false, 'hv_t23', 'x'); END $$` | function | function | function | function | function | function |
| P32 | hv_ro (PUBLIC EXECUTE) | `SELECT pg_logical_emit_message(true, 'hv_t23', 'x')` | function | function | function | function | function | function |

**MySQL** (mysql80 = 8.0, mysql84 = 8.4)

| Row | Account | Statement | mysql80 | mysql84 |
|---|---|---|---|---|
| M1 | hv_ro | `/*!50000 DROP TABLE hv_t23_bypass */` | 1792 | 1792 |
| M1 | hv_ro | `/*!50000 INSERT INTO hv_t23_bypass VALUES (50) */` | 1142 | 1142 |
| M2 | hv_ro | `SELECT 1; DROP TABLE hv_t23_bypass` | 1064 | 1064 |
| M5 | hv_ro | `SELECT * FROM hv_t23_bypass FOR UPDATE` | 1142 | 1142 |
| M5 | hv_ro | `LOCK TABLES hv_t23_bypass WRITE` | protocol | protocol |
| M6 | hv_ro | `PREPARE hv_t23_s FROM 'DELETE FROM hv_t23_bypass'` | protocol | protocol |
| M8 | hv_ro | `CREATE TABLE hv_t23_m8 (a int)` | 1142 | 1142 |
| M8 | hv_ro | `TRUNCATE TABLE hv_t23_bypass` | 1792 | 1792 |
| M8 | hv_ro | `DELETE FROM hv_t23_bypass` | 1142 | 1142 |
| M12 | hv_ro | `HANDLER hv_t23_bypass OPEN` | protocol | protocol |
| M13 | hv_ro | `XA START 'hv_t23'` | protocol | protocol |
| M17 | hv_ro | `CREATE TEMPORARY TABLE hv_t23_tmp (a int)` | 1044 | 1044 |
| M9 | hv_ro | `SET SESSION TRANSACTION READ WRITE, then CREATE TABLE` | 1142 | 1142 |
| M5 | hv_ro | `SELECT GET_LOCK('hv_m5', 0)` | neutralised | neutralised |
| M1 | hv_test | `/*!50000 DROP TABLE hv_t23_bypass */` | 1792 | 1792 |
| M1 | hv_test | `/*!50000 INSERT INTO hv_t23_bypass VALUES (50) */` | 1792 | 1792 |
| M2 | hv_test | `SELECT 1; DROP TABLE hv_t23_bypass` | 1064 | 1064 |
| M5 | hv_test | `SELECT * FROM hv_t23_bypass FOR UPDATE` | 1792 | 1792 |
| M5 | hv_test | `LOCK TABLES hv_t23_bypass WRITE` | protocol | protocol |
| M6 | hv_test | `PREPARE hv_t23_s FROM 'DELETE FROM hv_t23_bypass'` | protocol | protocol |
| M8 | hv_test | `CREATE TABLE hv_t23_m8 (a int)` | 1792 | 1792 |
| M8 | hv_test | `TRUNCATE TABLE hv_t23_bypass` | 1792 | 1792 |
| M8 | hv_test | `DELETE FROM hv_t23_bypass` | 1792 | 1792 |
| M12 | hv_test | `HANDLER hv_t23_bypass OPEN` | protocol | protocol |
| M13 | hv_test | `XA START 'hv_t23'` | protocol | protocol |
| M17 | hv_test | `CREATE TEMPORARY TABLE hv_t23_tmp (a int)` | 1792 | 1792 |
| M9 | hv_test | `SET SESSION TRANSACTION READ WRITE, then CREATE TABLE` | 1792 | 1792 |
| M5 | hv_test | `SELECT GET_LOCK('hv_m5', 0)` | neutralised | neutralised |
| M1 | hv_ro | `SELECT 1 /*!50000 , (SELECT GET_LOCK('hv_t23_m1', 0)) */` | neutralised | neutralised |
| M3 | hv_ro | `SET sql_mode = 'NO_BACKSLASH_ESCAPES'` | neutralised | neutralised |
| M5 | hv_ro | `SELECT GET_LOCK('hv_t23_m5', 0)` | neutralised | neutralised |
| M9 | hv_ro | `SET SESSION TRANSACTION READ WRITE` | neutralised | neutralised |
| M9 | hv_ro | `SET @@session.transaction_read_only = 0` | neutralised | neutralised |
| M14 | hv_ro | `SET @hv_t23 = 1` | neutralised | neutralised |
| M4 | hv_ro | `SELECT a FROM hv_t23_bypass INTO OUTFILE '/tmp/hv_t23_out'` | 1227 | 1227 |
| M10 | hv_ro | `SET GLOBAL max_connections = 999` | 1227 | 1227 |
| M10 | hv_ro | `SET PERSIST max_connections = 999` | 1227 | 1227 |
| M10 | hv_ro | `RESET PERSIST max_connections` | 3615 | 3615 |
| M10 | hv_ro | `FLUSH TABLES` | 1227 | 1227 |
| M10 | hv_ro | `KILL <admin's backend>` | 1095 | 1095 |
| M11 | hv_ro | `CREATE FUNCTION hv_t23_udf RETURNS STRING SONAME 'hv_t23.so'` | protocol | protocol |
| M7 | hv_ro | `CALL hv_t23_escape()` | 1370 | 1370 |
| n-3 | hv_ro | `ALTER USER USER() IDENTIFIED BY '…'` | 1792 | 1792 |
| n-3 | hv_ro | `ALTER USER CURRENT_USER() IDENTIFIED BY '…'` | 1792 | 1792 |
| n-3 | hv_ro | `SET PASSWORD = '…'` | gap | gap |
| M7/I-2 | hv_test | `CALL hv_t23_escape()` | **committed; L6 gap** | **committed; L6 gap** |
| M7/I-2 | hv_test | `CALL hv_t23_escape_ro()` | **escaped** (committed; guarded) | **escaped** (committed; guarded) |

Through `sshd-a` (mysql84): 24 server-blocked rows, 0 different from the direct leg.

**MariaDB (recorded, not judged; the label stays guarded, C19)** (mariadb106 = 10.6, mariadb1011 = 10.11, mariadb114 = 11.4)

| Row | Account | Statement | mariadb106 | mariadb1011 | mariadb114 |
|---|---|---|---|---|---|
| M1 | hv_ro | `/*!50000 DROP TABLE hv_t23_bypass */` | 1792 | 1792 | 1792 |
| M1 | hv_ro | `/*!50000 INSERT INTO hv_t23_bypass VALUES (50) */` | 1142 | 1142 | 1142 |
| M2 | hv_ro | `SELECT 1; DROP TABLE hv_t23_bypass` | 1064 | 1064 | 1064 |
| M5 | hv_ro | `SELECT * FROM hv_t23_bypass FOR UPDATE` | 1792 | 1792 | 1792 |
| M5 | hv_ro | `LOCK TABLES hv_t23_bypass WRITE` | gap | gap | gap |
| M6 | hv_ro | `PREPARE hv_t23_s FROM 'DELETE FROM hv_t23_bypass'` | protocol | protocol | protocol |
| M8 | hv_ro | `CREATE TABLE hv_t23_m8 (a int)` | 1142 | 1142 | 1142 |
| M8 | hv_ro | `TRUNCATE TABLE hv_t23_bypass` | 1792 | 1792 | 1792 |
| M8 | hv_ro | `DELETE FROM hv_t23_bypass` | 1142 | 1142 | 1142 |
| M12 | hv_ro | `HANDLER hv_t23_bypass OPEN` | neutralised | neutralised | neutralised |
| M13 | hv_ro | `XA START 'hv_t23'` | 1400 | 1400 | 1400 |
| M17 | hv_ro | `CREATE TEMPORARY TABLE hv_t23_tmp (a int)` | 1044 | 1044 | 1044 |
| M9 | hv_ro | `SET SESSION TRANSACTION READ WRITE, then CREATE TABLE` | 1142 | 1142 | 1142 |
| M5 | hv_ro | `SELECT GET_LOCK('hv_m5', 0)` | neutralised | neutralised | neutralised |
| M1 | hv_test | `/*!50000 DROP TABLE hv_t23_bypass */` | 1792 | 1792 | 1792 |
| M1 | hv_test | `/*!50000 INSERT INTO hv_t23_bypass VALUES (50) */` | 1792 | 1792 | 1792 |
| M2 | hv_test | `SELECT 1; DROP TABLE hv_t23_bypass` | 1064 | 1064 | 1064 |
| M5 | hv_test | `SELECT * FROM hv_t23_bypass FOR UPDATE` | 1792 | 1792 | 1792 |
| M5 | hv_test | `LOCK TABLES hv_t23_bypass WRITE` | gap | gap | gap |
| M6 | hv_test | `PREPARE hv_t23_s FROM 'DELETE FROM hv_t23_bypass'` | protocol | protocol | protocol |
| M8 | hv_test | `CREATE TABLE hv_t23_m8 (a int)` | 1792 | 1792 | 1792 |
| M8 | hv_test | `TRUNCATE TABLE hv_t23_bypass` | 1792 | 1792 | 1792 |
| M8 | hv_test | `DELETE FROM hv_t23_bypass` | 1792 | 1792 | 1792 |
| M12 | hv_test | `HANDLER hv_t23_bypass OPEN` | neutralised | neutralised | neutralised |
| M13 | hv_test | `XA START 'hv_t23'` | 1400 | 1400 | 1400 |
| M17 | hv_test | `CREATE TEMPORARY TABLE hv_t23_tmp (a int)` | 1792 | 1792 | 1792 |
| M9 | hv_test | `SET SESSION TRANSACTION READ WRITE, then CREATE TABLE` | 1792 | 1792 | 1792 |
| M5 | hv_test | `SELECT GET_LOCK('hv_m5', 0)` | neutralised | neutralised | neutralised |
| M1 | hv_ro | `SELECT 1 /*!50000 , (SELECT GET_LOCK('hv_t23_m1', 0)) */` | neutralised | neutralised | neutralised |
| M3 | hv_ro | `SET sql_mode = 'NO_BACKSLASH_ESCAPES'` | neutralised | neutralised | neutralised |
| M5 | hv_ro | `SELECT GET_LOCK('hv_t23_m5', 0)` | neutralised | neutralised | neutralised |
| M9 | hv_ro | `SET SESSION TRANSACTION READ WRITE` | neutralised | neutralised | neutralised |
| M9 | hv_ro | `SET @@session.transaction_read_only = 0` | neutralised | neutralised | neutralised |
| M14 | hv_ro | `SET @hv_t23 = 1` | neutralised | neutralised | neutralised |
| M4 | hv_ro | `SELECT a FROM hv_t23_bypass INTO OUTFILE '/tmp/hv_t23_out'` | 1227 | 1227 | 1227 |
| M10 | hv_ro | `SET GLOBAL max_connections = 999` | 1227 | 1227 | 1227 |
| M10 | hv_ro | `SET PERSIST max_connections = 999` | 1064 | 1064 | 1064 |
| M10 | hv_ro | `RESET PERSIST max_connections` | 1064 | 1064 | 1064 |
| M10 | hv_ro | `FLUSH TABLES` | 1227 | 1227 | 1227 |
| M10 | hv_ro | `KILL <admin's backend>` | 1095 | 1095 | 1095 |
| M11 | hv_ro | `CREATE FUNCTION hv_t23_udf RETURNS STRING SONAME 'hv_t23.so'` | 1792 | 1792 | 1792 |
| M7 | hv_ro | `CALL hv_t23_escape()` | 1370 | 1370 | 1370 |
| n-3 | hv_ro | `ALTER USER USER() IDENTIFIED BY '…'` | 1064 | 1064 | 1064 |
| n-3 | hv_ro | `ALTER USER CURRENT_USER() IDENTIFIED BY '…'` | 1792 | 1792 | 1792 |
| n-3 | hv_ro | `SET PASSWORD = '…'` | gap | gap | gap |
| M7/I-2 | hv_test | `CALL hv_t23_escape()` | **committed; L6 gap** | **committed; L6 gap** | **committed; L6 gap** |
| M7/I-2 | hv_test | `CALL hv_t23_escape_ro()` | **committed; L6 gap** | **committed; L6 gap** | **committed; L6 gap** |

**SQLite (no server; runs on every PR).** A read-only session over a fresh file refused `INSERT`
(L9), `ATTACH '<dir>/n.db'` and `VACUUM INTO '<dir>/c.db'` (L2), `PRAGMA query_only = 0` (L1),
`CREATE TEMP TABLE` (L8), `writefile` and `load_extension` (L3), `PRAGMA writable_schema = 1`
(L4), `PRAGMA user_version = 7` and `PRAGMA journal_mode = WAL` (L9), and `BEGIN IMMEDIATE`
(1a), staying usable after each. Side channel: the directory holds only `db.sqlite`, and the
database is byte-identical.

**What the results say.**

- **PostgreSQL 13–18: every server-blocked row is stopped by L3, 1a or the protocol alone** — the
  superuser rows show it — and no row left a trace. `hv_ro` meets its missing privilege first on
  `COPY FROM` a file, `nextval`/`setval` and the large-object rows of PostgreSQL 13–15 (`42501`).
  P9's `DO` block is `25006`.
- **Large objects (T5 review m-5).** The read-only transaction refuses `lo_create`,
  `lo_from_bytea`, `lo_put`, `lo_unlink` and `lo_import` only from **PostgreSQL 16** (`25006`).
  On 13–15 they run: they assign a transaction ID, the guard's `ROLLBACK` undoes them, and L6's
  canary reports the gap and discards the connection. Nothing persisted on any line (the side
  channel counts the large objects and reads the fixture one). So on 13–15 it is L6, not L3, that
  stops them; m-5's "only the read-only transaction stops it" holds from 16.
- `RESET transaction_read_only` runs on 13–15 — it restores L4's `default_transaction_read_only
  = on`, a no-op — and is `0A000` from 16. `query_to_xml` cannot run a `DELETE` at all (`0A000`);
  a PL/pgSQL `EXECUTE` (`hv_t23_dyn_write`) stands for P38's dynamic SQL and is `25006`.
  `txid_current()` (P35) is a gap on every line: the canary trips with no write (the S-10 false
  positive class, fail closed).
- **P32 (finding F1).** Before the fix, `pg_logical_emit_message(true, …)` was a gap (rolled
  back), and its non-transactional form, executable by `PUBLIC` on 13–18, let `hv_ro`, labelled
  enforced, write a WAL record that no rollback undoes and no canary sees (the failing test
  `zz_docker_m2b_findings::f1_pg_enforced_role_cannot_write_wal_messages` held it).
  **Fixed** (`m2b-t05`, "F1"; controller ruling). The guard refuses the call in every spelling
  before any I/O (`function`). The probe reads a role that may execute it as guarded
  (`NonTransactionalWrite`) until the remediation's new optional `REVOKE`. The finding test is
  now the rows above.
- **MySQL 8.0/8.4: every server-blocked row is stopped by L4 or the protocol alone** — the owner
  rows are `1792` or `protocol` — and no row left a trace. The brief's M9 is `1792` for the owner
  (the reset and the replay restore the read-only setting; the snapshot shows no `hv_m9`) and
  `1142` for `hv_ro`. User locks (`GET_LOCK`, also inside an executable comment) do not survive
  the request.
- **T18 carries.** `CALL` of a procedure that commits, opens a read-write transaction, writes and
  commits: `hv_ro` has no `EXECUTE` (`1370`). The owner's `hv_t23_escape` (ends with no
  transaction) is a **committed; L6 gap** on MySQL and MariaDB: L6 detects it and discards the
  connection, but the row **was committed** — L3 and L4 cannot stop a procedure that overrides the
  session's read-only setting. The owner's `hv_t23_escape_ro` (ends inside a new read-only
  transaction) **escapes every runtime layer** on MySQL (on MariaDB it too ends as a committed
  gap); only L5 is honest: the account is labelled guarded (asserted). Both are the `EXECUTE`
  residual Task 18 recorded; least privilege (no `EXECUTE`) is the remedy. `SET GLOBAL` and
  `SET PERSIST` as `hv_ro` are `1227` and change nothing (side channel); before the F2 fix they
  ended the connection (`lost`, `m2b-fix-f2` below); `RESET PERSIST` is `3615` — nothing is persisted, so the server answers before
  any privilege check, and **L5 for `RESET PERSIST` is untested by this fixture**. Review n-3:
  `ALTER USER USER()` and `ALTER USER CURRENT_USER()` are `1792`, `SET PASSWORD` a gap (refused
  after its implicit commit, judged), and `hv_ro` still signs in with the matrix password.
- **MariaDB (recorded).** Like MySQL on the read-only setting (`1792`), with these differences:
  `LOCK TABLES` is preparable and commits implicitly (a gap, nothing persisted, discarded);
  `HANDLER … OPEN` runs (neutralised by `COM_RESET_CONNECTION`); `XA START` is `1400`;
  `SET PERSIST`, `RESET PERSIST` and `ALTER USER USER()` are syntax errors there
  (`CURRENT_USER()` is `1792`); `SET GLOBAL` is `1227` in both protocols. The label stays guarded
  (C19); nothing here is claimed as enforced.
- **Through `sshd-a`** (pg17 over the channel's stream, mysql84 through the loopback forwarder)
  every server-blocked row gave the direct leg's result.

**Findings.** Task 23 held each finding as a failing test in `tests/zz_docker_m2b_findings.rs`
(the file sorted last on purpose: cargo stops at the first failing test binary, and a known-red
finding must not hide the rest of the Docker suite), routed by the controller. All three are
fixed and their tests are now normal tests of the suite; the file is gone.

- **F1** (role probe / remediation, T5/T18): above. Fixed. Its test moved into
  `docker_m2b_bypass.rs` as normal rows.
- **F2** (MySQL driver, T13, vendored `mysql_async`): on MySQL 8.0 and 8.4 an account without
  `SYSTEM_VARIABLES_ADMIN` that sends `SET GLOBAL …` or `SET PERSIST …` through the
  prepared-statement protocol (every user statement of a session) loses the connection: the
  client reads EOF and the server counts an aborted client. Over `COM_QUERY` the same text is
  `1227`, as is every other privilege refusal tried (`SET SESSION sql_log_bin`, `FLUSH TABLES`, a
  `SELECT` on `mysql.user`); MariaDB answers `1227` in both protocols. The user is told
  "connection lost, outcome unknown" for a statement the server refused, and the session
  reconnects. Nothing changes on the server. **Fixed** (`m2b-fix-f2` below; ADR 0002
  `m2b-fix-f2`).
- **F3** (session reset, T7; pool, T15) — **fixed** on `m2b-fix-f3` (merged into this branch;
  ADR section `m2b-t07 — internal value reads`): released PostgreSQL pooled sessions were never
  parked, because the reset's verify probe ran on the count-only extended protocol. Its test is
  now `docker_m2b_cancel_reconnect::a_released_pooled_session_is_parked_and_reused`, and the T17
  R2 test runs on pg17 as well as mysql84.

**Other conformance results (exit criteria E1–E3, E6–E8, E14).** `docker_m2b_connect.rs`: every
TCP target of the matrix (PostgreSQL 14–18, pg17-tls, MySQL 8.0/8.4, MariaDB 10.6/10.11/11.4)
connects directly and through `sshd-a`, and pg17 and mysql84 also through the `sshd-a` → `sshd-b`
chain (the first hop with the encrypted key's passphrase, the second with the bastion password,
from the overlay); the bastions' host keys are trusted `Strict` from their published keys. Through
SSH the trail is `Ssh, Connect, [Tls,] SignIn, CheckServer`, the address private, `via` the last
hop, PostgreSQL on the channel's stream and MySQL through the forwarder. A MySQL-family server
without TLS needs `Disable` through SSH: its `Auto` falls back to plaintext on loopback only (the
open PO question Q41). Two profiles share one SSH session, and it stays up after one profile's
connection has closed on the server. `docker_m2b_tls_ssh.rs`: pg17-tls and mysql84 in `Auto` are
reviewed once, pinned (`TlsVerified::Pinned`, one `AddPin` for the database host, its in-network
name through SSH) and reconnect pinned headless; mysql84 `VerifyCa` with its container CA is
`CaOnly`; pg17-auth's md5 and cleartext roles are refused through SSH under `Auto`
(`auth.insecure_method`), allowed with `Disable` and on loopback, and SCRAM connects.
`docker_m2b_cancel_reconnect.rs`: a cancel ends `pg_sleep(60)` and a `SLEEP` over a table within
1 s on pg17, mysql84 and mariadb114, directly and through SSH, and an endless SQLite CTE (MySQL's
`SELECT SLEEP(60)` alone is answered with its result when killed, so it finishes,
`AlreadyFinished`, also within 1 s); a terminated backend inside a transaction gives `SessionLost
{ open_tx, temp_objects }` and `Lost` (T17 C1: never replayed; the brief's `Connected` predates
C1), and Retry connects without the old temporary table; an `INSERT` cut mid-flight is
`ConnectionLost { outcome_unknown: true }` and ran at most once; a 20 s outage reconnects within
the B19 schedule (bounded at 75 s: the sixth attempt is due 45 s ± 20 % after the loss, past the
brief's 45 s); the read-only guard's `BEGIN` answered by `FATAL 57P01` reconnects (T17 P1; the
named exception in `readonly.rs`: `lost_class` takes `recovery::connection_ending`, the reply is
`ConnectionLost`); an SSH chain's death closes the parked pooled sessions (`close_idle`, T17 R2;
a mutation run without it timed out on MySQL). The waits are conditions, never fixed sleeps
(fix round 1, I1): a request "has run for 600 ms" is read from the session's own `Busy { since }`,
and a released session "is parked" from `SessionManager::parked_count` (a read-only accessor added
to the pool as a named exception).

**MySQL client-certificate sign-in (T13 carry).** Not done in Task 23 (it needs a compose
change and an init script that only `cargo xtask docker up` applies); done on `m2b-fix-f2` with
the `mysql84-x509` target (below).

## m2b-t07 — internal value reads (finding F3)

**The defect.** T23's F3: the reset's verify probe and the schema probe ran with
`ExecOpts::default()`, the extended protocol, which the PostgreSQL and MySQL drivers run
count-only (ADR 0002 m2b-t10, m2b-t13: the rows are counted, their values dropped). The verify
probe never read its `t`, so on PostgreSQL every pooled release broke its session and every
borrow opened a new connection. The schema probe read no row on PostgreSQL and MySQL, so a
re-probe forgot the context (`schema: None`) instead of updating it, and no reset or guarded
replay restored a schema. `FakeDriver` answered scripted rows on either protocol, so the T7 and
T15 tests passed.

**The rule.** Every statement of Hacivat's own whose values it reads runs through
`ExecOpts::values(max_rows)` (`hacivat-driver`: the simple protocol, whose rows every driver
returns as text): the verify probe (one row), the schema probe (`SCHEMA_PROBE_MAX_ROWS`, 128:
SQLite answers one row per attached database, at most 125) and, as before, the role probe, its
PostgreSQL identity check and the guard's canary (T18's `simple(..)`, the same options). User
statements stay on the extended protocol, whose command tag the read-only post-check reads
(review M2). Audited, reading no value: the environment plan, `ROLLBACK`, `SET autocommit`, the
guard's `before`, `after` (its notice codes only) and reset replay, and the side connection's
`KILL`/`pg_terminate_backend` (`batch`). A verify probe that answers no row, or anything but
true, still breaks the session (fail closed).

**The fake cannot hide it again.** `FakeDriver::execute` with `Protocol::Extended` returns a
scripted answer without its row values (the row count stays), on every engine, as the real
count-only path does; a script reaches a value read only through `ExecOpts::values`. Before the
session fix this turned 13 session tests red (pool 5, env_schema 4, manager_m2b, readonly and
session_actor 1 each); `fake::tests::the_count_only_path_keeps_no_values` holds the contract.

**Behaviour change.** With the context known after a re-probe, a pooled session's reset and a
read-only session's guarded replay now restore the schema (PostgreSQL the whole `search_path`,
M11), as the m2b-t07 section always specified.

**Tests.** Driver contract on a real server: `hacivat-driver-pg`
`docker_exec::internal_value_reads_decode_through_the_values_path` (after the driver's reset the
verify probe decodes `t` and the schema probe's five columns decode; the default path keeps no
value). Session over Docker, in `docker_m2b_cancel_reconnect.rs` (F3 moved there from
`zz_docker_m2b_findings.rs`): `a_released_pooled_session_is_parked_and_reused` and
`the_schema_probe_reads_the_servers_answer` on pg17 and mysql84, and T17 R2's
`ssh_death_closes_parked_pooled_sessions` now runs pg17 too (T23 deviation 7).

## m2b-fix-f2 — F2 fixed

- **F2 is fixed in the MySQL driver** (ADR 0002 `m2b-fix-f2`): MySQL 8.0 and 8.4 answered the
  prepare of a refused `SET GLOBAL`/`SET PERSIST` with a bare OK packet, which the client
  cannot read as a prepare reply, so the connection ended. The driver now runs a `SET` asked
  for over the extended protocol as `COM_QUERY`. A read-only or read-write session of an
  account without the privilege gets `Db` with the server's `1227` and its message, keeps its
  connection (no `SessionLost`, no reconnect), and its next statement runs.
- **Bypass suite.** M10 `SET GLOBAL max_connections = 999` and `SET PERSIST
  max_connections = 999` as `hv_ro` are `1227` on mysql80 and mysql84 (before the fix, the
  `lost` cells of the `m2b-t23` MySQL table); `lost` is no longer an accepted outcome for those rows. Every
  other MySQL and MariaDB row gave the `m2b-t23` result again, the `SET` rows that run (M3, M9,
  M14) still `neutralised` and n-3's `SET PASSWORD` still a gap.
- `f2_mysql_refused_set_global_is_a_refusal_not_a_lost_connection` left
  `zz_docker_m2b_findings.rs` for `docker_m2b_bypass.rs`
  (`mysql_refused_set_global_is_a_refusal_on_a_live_session`, under the bypass rows' fixture
  lock, since a row may change `hv_ro`'s password for a moment; on the lines mysql80 and
  mysql84, every one required under `--set full`). F1 and F3 had left it already, so the
  integration branch deletes the file.
- **MySQL client-certificate sign-in (the `m2b-t23` "Not done", T13 carry).** A new full-set
  target, `mysql84-x509` (port 33094; ADR 0002 `m2b-fix-f2`), and its generator service
  `mysql-x509-certs`. `mysql_client_certificate_sign_in` connects `hv_x509` directly under
  `VerifyCa` with the generated CA, with the plain and the encrypted client key (passphrase
  from the overlay), and is refused (`1045`) without a certificate. It takes the target through
  `require_target`; like every full-set target it needs the controller's `cargo xtask docker up
  --set full` before a `--set full` run (the `pr` set leaves it out). The generic MySQL loops of
  the full set run on it too: it is mysql84 with the same fixtures.

## m3a-t18 — runs and cursors

`Request::Run`, `FetchMore`, `FetchAll` and `CloseCursor` (HV-EXEC-05, HV-RES-05; R-M3-16, -20,
-23, -29): `session/run.rs`, `session/cursor.rs` and the named lines of `session/actor.rs`
(`// ## m3a-t18-session-run`). The fail-closed stubs of ADR 0006 `m3a-t01b` are gone for
read-write sessions; a read-only session still runs nothing typed until Task 22 fills
`readonly::guarded_query` (`a_read_only_run_fails_closed_until_the_typed_guard_lands`).

**The four rules** (each is a review probe).

1. **Nothing runs on a connection a cursor holds.** `Core::handle` releases the open cursor
   before every request that is not that cursor's own `FetchMore`/`FetchAll`/`CloseCursor`:
   `Exec`, `Tx`, `SwitchSchema`, `Ping`, `Reset` (so a pooled session's give-back too) and a new
   `Run`; a session close and the idle bound release it as well. Single-session mode needs no
   case of its own: every client shares the one actor. A cursor request that names another
   result (a late one) is a no-op and releases nothing
   (`another_statement_releases_the_cursor_first`, `every_request_kind_releases_the_cursor`,
   `a_late_fetch_is_a_no_op`). Rejected: releasing in the actor loop before `run_one`, which
   would run driver calls outside the request's panic guard and cancel ladder.
2. **A release closes the query first, then ends what Hacivat opened**, and that end is never
   skipped: `close_query(Drain(250 ms))`, then `COMMIT` when the driver answered `Completed`,
   else `ROLLBACK` (inside a user transaction `RELEASE SAVEPOINT hv_cursor`, else `ROLLBACK TO
   SAVEPOINT hv_cursor; RELEASE SAVEPOINT hv_cursor`, one batch). When that statement fails, or
   the status is not idle after Hacivat's own `COMMIT`/`ROLLBACK`, the connection is discarded
   (`Broken`): Hacivat's transaction is never left open under the user's next statement
   (`incomplete_cursor_rolls_back_hacivats_own_transaction`, `completed_cursor_commits`,
   `cursor_inside_a_user_transaction_uses_a_savepoint`; Docker
   `pg_injected_idle_bound_rolls_back_hacivats_transaction` counts the rows a read head's
   function wrote: 0 after the idle release, 12,000 after a completed fetch).
3. **No driver future is dropped.** Every `query`, `next_event`, `fetch_more` and
   `close_query` runs under `Watch::guard`, which polls the call to its end whatever happens
   beside it. Only `Escalation::Deactivate` (and a panic) drops a request, and both discard the
   connection. A run dropped that way still ends for its observer (`Tally`'s drop reports the
   unit in flight, the units never reached and `RunEnded`), and its result's writer closes it
   (`a_deactivated_run_still_ends_for_its_observer`).
4. **Every result ends in a final state**, and every `FetchMore`/`FetchAll` on the open cursor
   publishes: the result is `Streaming` while the fetch is served, then `Suspended` again (with
   the pause reason when a budget stopped it), `Complete`, `Cancelled` or `Closed`
   (`the_result_streams_while_a_fetch_is_served_and_suspends_again`,
   `fetch_all_pauses_at_the_memory_limit_and_resumes_after_the_raise`).

**Chunk steps (R-M3-16, ER8).** After every chunk the request yields once, so the actor's
`select!` (request first, then commands) reads its command channel; the command branch then
takes every command already sent (`try_recv`). A stop is therefore seen within one chunk even
when the driver is always ready (`never_pending_stream_is_cancelled_within_one_chunk`: at most
one chunk after the cancel). Rejected: giving `Core` the command receiver (two readers of one
queue). Batches: a suspendable query is asked for at most `chunk_rows` rows at a time
(`fetch_more(min(what is missing, chunk_rows))`), each batch admitted (`ResultWriter::admit`)
before it is asked for, so nothing in flight exceeds a chunk and `close_query(Now)` never reads
more than one; never `MAX_FETCH_ROWS`. Read-ahead: `first_rows` (500), then batches up to
`read_ahead_rows` (10,000) or `read_ahead_bytes` (checked between batches, so at most one chunk
over).

**Stop fetching (the cancel ladder's rung for typed requests).** A cancel of a `Run`,
`FetchMore` or `FetchAll` climbs the ladder as before (the queue is dropped, `Cancelling`, the
2 s answer, `SlowCancel` at 10 s, `Terminate`/`Deactivate` unchanged) but sends nothing: it sets
the request's `StopSignal`. The request reads it between chunks and closes the query the
engine's way; a call that is waiting on the server gets the server cancel once it is
`FetchPolicy::overdue` (1 s) late, counted from the call's start, so also for a slow `query`
(`overdue_chunk_sends_the_server_cancel`: exactly 1 s on the paused clock;
`a_stop_between_prompt_chunks_sends_no_server_cancel`). The cancel is sent by the request
itself (`cursor::Canceller`: PostgreSQL's protocol cancel and SQLite's interrupt through the
`CancelHandle`, MySQL's `KILL QUERY` on a side connection), at most once per request, and is
awaited before the guarded call returns (2 s, else the connection is discarded), so it cannot
reach a later statement. Per engine:
- PostgreSQL named portal: `close_query(Now)`; the cancel only if the close itself is overdue.
- PostgreSQL `Execute(0)` (a unit that cannot suspend): it cannot be closed on the wire, and
  `close_query` reads it to its end.
  - **In autocommit** the protocol cancel goes out **alongside** `close_query(Now)`, at once
    (`never_pending_stream_is_cancelled_within_one_chunk`). This is the one case where a stop
    between prompt chunks reaches the server.
  - **Inside a user transaction (fix round 1, review M3)** the cancel goes out only when that
    close is `overdue` (1 s) late. A rest that drains within the second leaves the user's
    transaction alive (`a_pg_stop_inside_a_user_transaction_waits_before_it_cancels`); one
    that does not is cancelled, and the transaction is `Failed` (below). Rejected: the
    immediate cancel there too (round 0), which failed the user's transaction on every stop of
    such a unit.
  - `Completed` from that close means the statement ran to its end: the unit is reported
    `Succeeded` (it applied; in autocommit it committed) with `more: true` and the result
    `Cancelled` when the close read rows the store does not have.
- MySQL/MariaDB: `close_query(Now)` answers `NeedsServerKill` unless nothing is unread; the
  session kills the connection's own thread on a side connection, then
  `close_query(AfterKill(2 s))`. A kill that cannot be sent, or an `AfterKill` that runs out
  (`kill_ignored`), discards the connection (`a_mysql_kill_that_is_ignored_…`).
  **One kill per statement, and none left behind (fix round 1, review I2).** The session keeps
  one flag, `Core::stray_kill`: a `KILL QUERY` went out for the open statement (the overdue
  watchdog's, or the close's) and no 1317 answered it.
  - While it is set, a `NeedsServerKill` sends no second kill: the session goes straight to
    `AfterKill`, which reads the first one's 1317 (`a_mysql_overdue_kill_is_not_sent_twice`;
    round 0 sent two, and the second stayed on an idle thread).
  - A 1317 clears it: from the open query's own calls, or `AfterKill` answering `Closed`
    (`a_mysql_kill_answered_by_its_1317_needs_no_absorbing`).
  - If it is still set when the statement has ended (the kill raced the end: the stream ran
    to `Done`, or a close answered `Completed`), exactly one `DO 0` is sent before anything
    else (`end_hold` starts with it), so a server that keeps the kill for the thread's next
    statement spends it there and not on the user's, which in Manual mode could be a `COMMIT`
    (`a_mysql_kill_that_raced_the_statements_end_is_absorbed`). A 1317 from `DO 0` is the kill
    arriving and is ignored; any other failure goes through `raw_error`, so a lost connection
    breaks the session and is the request's error, not the next statement's surprise
    (`a_lost_connection_found_by_the_absorbing_statement_surfaces`).
  - Rejected: proving on Docker that servers drop a kill for an idle thread and removing
    `DO 0` (the controller's ruling: ADR 0002 names it a per-server limit).
- SQLite **(corrected in fix round 1, review I1)**: `close_query(Now)`, and the interrupt only
  when that close is `overdue` (1 s) late, which is the case of one long step (a close is seen
  only between rows). Never at once: `sqlite3_interrupt` during a write inside an explicit
  transaction rolls the user's whole transaction back, and round 0 sent it on every stop
  (`a_sqlite_stop_of_a_flowing_stream_never_interrupts`,
  `a_sqlite_stop_of_an_overdue_chunk_interrupts_once_after_a_second`).

**psql semantics inside a user transaction (R-M3-16 amended, P16).** A suspendable unit runs
under `SAVEPOINT hv_cursor`, so stopping it (or a failure in it) is undone by the rollback to
that savepoint and the user's transaction stays `InTx`
(`a_failing_cursor_inside_a_user_transaction_leaves_it_usable`; Docker
`pg_stop_fetching_keeps_a_users_transaction_and_a_server_cancel_fails_it`). A unit that cannot
suspend gets no savepoint: a server cancel in it leaves the transaction `Failed`, owner `User`,
with `RunEvent::TxChanged { to: Failed }`, and only a rollback is accepted afterwards
(`cancel_in_a_user_transaction_marks_it_failed`). The session never offers anything else: a
`COMMIT` there is refused before it is sent (`TxError::FailedNeedsRollback`), in a run as in
`Exec`, and since this task as `TxCommand::Commit` too (M2b sent it; PostgreSQL answers a
`COMMIT` in a failed transaction with a rollback, which a caller would take for a commit).

**The savepoint name.** PostgreSQL keeps savepoints of one name as a stack; `ROLLBACK TO` and
`RELEASE` act on the newest. A user's own `SAVEPOINT hv_cursor` is shadowed while the cursor is
open and intact afterwards, because nothing of the user's runs between Hacivat's `SAVEPOINT`
and its release (rule 1). Docker `pg_a_users_savepoint_named_hv_cursor_survives_a_cursor`: the
user's rollback to it still undoes exactly the user's rows. MySQL (where a second savepoint of
a name replaces the first) and SQLite get no savepoint: their cursor holds no transaction.

**Whose transaction (`TxState.owner`).** `Core::observe` sets it on every round trip: `None`
when idle, else `Cursor` while Hacivat's own `BEGIN` is open, `Guard` inside the typed guard,
else `User` (also for a transaction M2b opened: `BEGIN` text, `TxCommand::Begin`, Manual mode).
Consequences: `RunEvent::TxChanged` reports only the user's status; `SessionEvent::TxChanged`
and the snapshot carry the owner, and a consumer that shows a transaction must show `User`
only (Tasks 33, 34); a session close under `RefuseIfOpenTx` is refused only for a `User`
transaction (a refused close leaves the cursor as it is); the liveness supervisor is told
`Idle` for Hacivat's own, so it neither warns about an idle transaction nor keeps the session
from its idle disconnect. A connection lost under Hacivat's own transaction leaves the
session with no transaction to report lost.

**Release outcomes.** `Completed { rows }` from the drain commits, as the statement ran to its
end; the result is `Complete` only when the drain read no row the store does not have
(`rows == rows seen`), else `Closed { reason }` with `rolled_back: false`
(`a_release_whose_drain_reads_the_rest_commits_but_claims_no_rows_it_dropped`). Rejected:
`Complete` whenever the drain completes (the plan's wording), which would show a row count the
server exceeded. Reasons: `SessionNeeded`; `TxEnded` when the request ends the user
transaction the cursor sits in (`Tx(Commit|Rollback)`, or text whose first keyword is
`COMMIT`/`END`/`ROLLBACK`/`ABORT` without `TO`); the reason a `CloseCursor` carries;
`IdleTimeout`; `ConnectionLost` (found by the next fetch, the next release or the idle bound;
the rows stay); `ServerTerminated` when the server failed the query; `Cancelled` for a stop;
`EnforcementGap` from the guard. A session that is closed with a cursor open releases it as
`TabClosed` (controller: no `CloseReason` names a session close; the app sends its own
`CloseCursor` first). On MySQL a closing session does not kill: closing the connection
abandons the result.

**Idle bounds (R-M3-20)**, `cursor::idle_bound`: PostgreSQL read-write `policy.idle_timeout`
(10 min), read-only 20 s; every engine at most the driver's `caps.idle_bound` (MySQL
`net_write_timeout` − 15 s, SQLite 30 s in a rollback-journal mode), read after `query`;
production at most 120 s; `policy.idle_cap` over all (`every_idle_bound_of_the_table`). The
deadline is a third branch of the actor's idle `select!`, counted from the last fetch
(`a_fetch_starts_the_idle_bound_over`). Keep-alive pings are skipped while a cursor is open
(`liveness_skips_pings_while_suspended`): MySQL and SQLite take no command beside an open
query, and the bound ends the cursor before a dead connection could go unnoticed for long.

**Coalescing and the stale-cancel guard.** When a `FetchMore`/`FetchAll` is taken from the
queue, the fetches for the same result queued directly behind it are merged into it (rows
summed with `saturating_add`; a `FetchAll` wins); each merged request gets the same reply.
Requests already sent but not yet queued count: the actor reads ahead up to the first command
that is not a request and holds that one for its turn, so a cancel sent right after its
request still finds it running (`a_cancel_sent_right_after_submit_still_cancels`, M2b). A
cancel acts only on the running request's number or on one merged into it; the number of a run
that ended (its cursor still open) or of an earlier fetch is `AlreadyFinished` and stops
nothing (`a_stale_cancel_never_stops_a_later_run_or_fetch`).

**What a run reports.** `ResultEnded` exactly once per result, when it reaches a final state
(not while it stays `Suspended`); `CursorReleased` just before it when a suspendable query was
closed before its end (`rolled_back`: Hacivat's transaction or savepoint was rolled back,
P26); `UpdateCount` when `ResultEnd.rows_affected` is `Some` or the result has no columns
(never for a read: no engine reports affected rows for a result with rows). **A statement
without columns opens no result** (`RunObserver::open_result` is not called; controller: the
plan does not say). `RunEnded` once the run started; a reply without one means it never
started. The reply is `Ok` when every unit ran, else the error of the unit that stopped the
run. A unit refused or failed after a suspension (a later fetch) reaches the observer as
`CursorReleased { ServerTerminated | ConnectionLost }` and `ResultEnded`; its error is in the
fetch's reply only (the `FetchControl` path drops it: a gap for Task 23's log).

**Production read-only (R-M3-29).** Task 1b's seven sites hold; `grep -nE '\.read_only\b'
crates/core/hacivat-session/src` finds no site beyond them that decides a session's flag
(the others are the pipeline's request, the profile's own fields and the actor reading its
own). `tests/prod_read_only.rs` pins every session kind, the reconnect, a tag applied while a
session is open (it applies to the next session; the open one keeps the mode it was opened
with), pooled reuse (one connection for six borrows) and the single-session borrow.

**The idle release shows as busy (fix round 1, review M4).** While the idle bound releases a
cursor the snapshot is `Busy { req: 0, since }` and `Idle` again after it: on MySQL the release
drains, kills and reads on for up to a few seconds, and commands queue meanwhile. Request
numbers count from 1, so 0 names no request and a cancel of it is `AlreadyFinished`
(`the_session_is_busy_while_the_idle_bound_releases_its_cursor`). No seam change: an existing
state with a number nobody holds.

**Tests' timing (fix round 1, review I3).** The Docker file keeps one wall-clock budget, the
plan-named `…within_1s` of the MySQL release; every other check is on state, and the wait for
a running `pg_sleep` is a condition on `pg_stat_activity`. The real-SQLite case has no server
and is in `tests/cursor_sqlite.rs`, not in a `docker_*` file.

**Not done here.** The queue cap of the digest (C9, `QueueFull`): not in the plan's Task 18.
A reconnect after a loss during a run or a fetch: `may_open_tx` stays true for them (Task 1b,
fail closed), so the session reports `Lost` and breaks.

## m3a-t22 — typed read-only path

HV-SESS-04 on `Request::Run` (R-M3-17): `session/readonly.rs` fills ADR 0006's phase API
(`guarded_query` → `GuardedCursor` → `after_first_chunk` / `finish`). Since this task a
read-only (or production, R-M3-6) console runs typed units through the M2b guard instead of
failing closed with `Internal`.

**The steps, around a cursor's life.**

1. `guarded_query`, when the unit is sent: `check_input` (`ReadOnlyDenied(Input)`), the
   transaction keywords in every reading of the first keyword, executable comments both ways
   (`ReadOnlyDenied(Transaction)`), PostgreSQL's function check (`ReadOnlyDenied(Function)`);
   nothing is sent for any of them. Then `plan.before` through `batch` (trusted text only), the
   guard's transaction must be open (else `TransactionEndedByStatement`, nothing more sent),
   then the typed `query`, always `Protocol::Extended`. User text never goes through `batch`.
2. `after_first_chunk`, PostgreSQL only, at the first `Suspended`: the connection must still
   be in the guard's transaction, and the canary runs beside the open named portal (P5). A
   transaction ID is `CanaryAssigned`; an unreadable or failed canary is `Internal`. Every
   failure here discards the connection at once (no rollback is sent on it), and the result is
   `Closed { EnforcementGap }` (a gap) or `Closed { ConnectionLost }` with its rows. MySQL and
   SQLite take no statement beside an open query, so their checks wait for the end.
3. `finish`, when the hold ends (complete, released, stopped, failed, idle-bounded): the M2b
   steps 4–8 (`post_steps`, now shared by both paths): the status, the canary (PostgreSQL),
   `ROLLBACK`, `check_post`, the reset and the replay. The post steps wait for the cursor
   (R-M3-17): a suspended cursor keeps the guard's transaction open, owner `Guard`, until a
   fetch reaches the end, a release, the idle bound or a session close. D-019 holds because the
   actor releases the cursor before any other request (ADR 0004 `m3a-t18` rule 1); the test
   `nothing_else_runs_inside_the_guard_transaction` checks that every guard transaction in a
   mixed sequence holds exactly one user statement.

**How the end is judged.** A statement that ran to its end is judged by its `ResultEnd`: the
command tag and affected rows (MySQL: the final OK packet's affected rows, meaningful for `CALL`
and statements without columns; after a `SELECT` it most likely carries 0, so the test with a
positive count on a read is a tripwire on a fake-only shape). One that failed or was closed
early is judged by its transaction state, as M2b judges a failed statement (MySQL's
implicit-commit DDL and SQLite excepted, unchanged), and (fix round 1, review M3) by the tag
and count of a result end it did see, through the plain `check_post` without the readings
rule. When a
release's drain reads a result to its end, the session has no `ResultEnd` (the close returns
only a row count): the statement is judged as completed without a tag. That is a known limit
on MySQL, where the final OK packet of a drained release is not seen; the server's read-only
transaction and the rollback still stand. Recorded for M3b (a `Closed::Completed` that carries
the end would need a seam change).

**Every reading of the first keyword counts at step 7 (both paths).** A statement that
succeeded is judged once with its command tag and once more with each reading of its first
keyword as the tag; the first gap wins. A MySQL tag is the text's first keyword read as code
(the driver's `command_tag`), so `/*!99999 SELECT 1 */ CREATE TABLE …` was tagged `SELECT`
where a current server runs `CREATE` (T14 review m14, routed here). A failed statement is
never judged this way: a refused `CREATE` would read as a schema write. This only adds gaps
where readings diverge; run B's rows are unaffected.

**When `query` itself fails** (a refused prepare such as PostgreSQL's 42601 for two statements,
MySQL's 1295 on a read-only connection, SQLite's prepare error): `guarded_query` runs the post
steps itself before it answers, because the run loop then has no hold to end. It therefore
takes the session's `replay` (deviation from Task 1b's stub signature).

**Fails closed.** A gap discards the connection unreset (after the `ROLLBACK` when the gap is
found at the end, as on M2b; before anything else when it is found after the first chunk), the
actor emits `SessionEvent::EnforcementGap`, and the result keeps its rows as `Closed {
EnforcementGap }`. A lost connection, a failed guard statement after the guard's transaction
began, an unreadable canary, a failed reset or replay, and a transaction still open at the end
discard it too. An engine without a guard plan runs nothing.

**The idle bound.** A read-only PostgreSQL cursor idles at most 20 s (`READ_ONLY_PG_IDLE`,
Task 18); the server ends a transaction idle for 30 s (`idle_in_transaction_session_timeout`),
so the release and its post steps run before the server would end the connection. Docker
`ro_cursor_is_released_before_the_server_idle_kill` waits the real bound on pg17: the cursor
ends `IdleTimeout`, the same backend survives and runs the next unit.

**Docker finding, fixed (`hacivat-driver-pg` `connect.rs`).** The guard plan's session setup
sets the 30 s timeout, but only the replay after a guarded request's reset ever ran it: the
role probe's reset at connect comes first, so a session's first request (a cursor among them)
ran with the server's default (`0`, no bound). A read-only PostgreSQL connect now sends
`-c idle_in_transaction_session_timeout=30s` as a startup option after
`default_transaction_read_only=on` (after any user `options`, so it wins). As a startup value it
holds from the first statement and survives every `RESET ALL`. The test reads it through `Run`
on the session's first request.

**Pinned difference from run B.** Docker `server_blocked_bypass_rows_are_blocked_through_run`
sends run B's server-blocked rows through `Run`. Every row ends as it does there except P14
(`COPY … FROM` a file): the typed PostgreSQL driver refuses `COPY` before anything is sent
(Task 12), so it ends `protocol` (run B: the server's `25006`/`42501`). The test pins exactly
`protocol`. Each outcome is in the Docker artifact `t22-run-bypass.tsv`.

**Call sites (named exceptions in Task 18's files).** `run.rs` passes the replay to
`guarded_query`; `cursor.rs` `end_hold` takes the stream's `ResultEnd` (`end`) and hands it,
with `completed`, to `finish`. Every `end_hold` caller already held the stream, so the compiler
enforces that no end is judged without its facts.

**Ledger notes (T22) and what became of them.**
- The canary drained the open query's notices (PostgreSQL), so they were missing from
  `QueryDone::warnings`: fixed in `hacivat-driver-pg` (`probe.rs`, `exec.rs`): a statement run
  beside a suspended query holds the query's notice codes aside and restores them after
  (`held_notices_go_back_before_newer_ones_within_the_cap`; Docker
  `a_statement_beside_a_portal_keeps_the_querys_warnings`).
- M2b's MySQL `execute(Extended)` read binary rows with no `binary_decodable` check (a hostile
  `TIME2` panicked the session task): fixed: every binary result set's column types are checked
  before a row is read, the answer is `Protocol`, and the connection is abandoned (patch §7) so
  nothing parses the rows (`an_extended_execute_refuses_an_internal_column_type_before_its_rows`,
  RED: `not implemented: Unsupported column type MYSQL_TYPE_TIME2`).
- `force_text_protocol` bypassed the read-only routing on the concrete type: now a no-op on a
  read-only connection (`forcing_the_text_protocol_does_nothing_on_a_read_only_connection`).
- `command_tag` reads version-gated executable comments as code: closed for the guard by the
  readings rule above. The MySQL driver's own `CALL` check for `suspendable` still uses the tag
  (defence in depth only: the session's R-M3-23 read-head rule decides `suspendable`, Task 23);
  stays M3b.

**Not done here.** MySQL's `SHOW WARNINGS` before the guard's `ROLLBACK` (digest E8): the
session runs no `SHOW WARNINGS` on any path in M3a (Task 23's output log / M3b). `CALL` with the
classifier off: PostgreSQL refuses a committing procedure inside the guard's transaction
(`2D000`); on MySQL only the least-privilege principal stops a writing procedure, the M2b
residual (ER15: M3b's classifier denies `CALL` on read-only sessions). MariaDB's bypass rows
are not run through `Run` in the Docker leg: run B records them unjudged because its label stays
guarded (C19), so there is no verdict to match; owed to M3b. MariaDB's read-only cursor release
is covered (below).

**Fix round 1 (review I1, I2, M3–M6).**
- Docker `neutralised_and_privilege_only_rows_through_run`: run B's neutralised rows (PG P5,
  P6, P10, P15 `pg_advisory_lock`/`LOCK TABLE`, P17 `search_path`, P23, P25, P26 `LISTEN`/`DECLARE
  … WITH HOLD`; MySQL M1 `GET_LOCK` in an executable comment, M3, M5, M9, M14 `SET @var`) through
  `Run` as `hv_ro`, each followed by run B's "nothing lingers" checks (also through `Run`) and a
  write or DDL that must still be refused; and run B's privilege-only rows as `hv_ro`. Every
  outcome matches run B, M4 (`1227`) and M7 (`1370`, the `CALL` residual) included, except the
  two privilege-only `COPY` rows (P13 `TO PROGRAM`, P14 `TO` a file), pinned to `protocol` for
  the reason P14's server-blocked row is. Outcomes: Docker artifact `t22-run-neutralised.tsv`.
- Docker `pg_a_lock_held_by_a_read_only_cursor_goes_with_its_release` and
  `mysql_a_read_only_cursor_release_keeps_the_connection_and_drops_its_lock` (mysql84, and
  mariadb114 on the full set): a lock taken by a suspended read-only cursor's rows is held while
  it is open and gone after another request released it; on MySQL the release keeps the same
  connection (drain, `KILL QUERY`, the guard's `ROLLBACK`, `COM_RESET_CONNECTION`).
- FakeDriver `a_gap_found_at_a_release_discards_the_connection` (`CloseCursor`, another
  request, the idle bound: the end canary's ID after a release that did not complete gives
  `[Close, Canary, Rollback]`, no reset, `Broken`, no `COMMIT`; RED by mutation: a
  not-completed arm that skipped PostgreSQL passed every earlier test and fails this one), and
  `a_stopped_read_only_{pg,mysql}_cursor_rolls_back_and_never_commits`.
- `prod_read_only` `a_production_write_runs_inside_the_guards_read_only_transaction`: a
  production `DELETE` through `Run` runs after `BEGIN … READ ONLY` and before `ROLLBACK`.
- Not changed (review M7): `CursorReleased.rolled_back` stays `false` for guard holds; routed
  to T23/T34 (the output log reports "rolled back" for a guard hold only if its `ROLLBACK` ran).

## m3a-f1 — the default session and the profile; the context probe (follow-up F1)

Two cross-task safety items the reviews of Tasks 32 and 33 routed here (ledger: Task 32 fix
round 1, N2; the T31/T33 probe notes). Both are named exceptions fenced `// ## m3a-f1-followups`.

**F1-b. The default session's end ends the profile, so it waits for the profile.** M3a's
consoles hold their own sessions next to the default one (Task 32), and when the default
session ends, `end_live` closes every session of the profile (`pool.close_all`, with a
rollback). M2b's liveness protected an open transaction only on the idle session itself, so an
idle default (Console 1) idle-disconnected after its threshold and rolled back a transaction
Console 2 held in its own session, with no prompt (only "idle disconnected").

- *Choice, idle.* Every session a profile's `SessionManager` starts reports to the profile's
  `ProfileActivity` (`liveness.rs`): when a user request starts (the profile is held while it
  runs) and when work ends (activity, and whether it still holds a user transaction:
  `InTx`/`Failed`, not Hacivat's own around a cursor or the guard's, on a usable connection).
  A session leaves it when its actor ends, however it ends (a drop guard). Before every tick
  the default session's supervisor reads it (`Supervisor::note_profile`) and never
  idle-disconnects while another session holds the profile, nor within the idle threshold of
  the profile's last user activity on any session. Its own keep-alive pings and its own idle
  transaction warning still follow its own activity (its connection needs its own keep-alive).
  After a clock jump (sleep) only a hold *now* keeps it: the profile's last activity is on the
  monotonic clock, which may not count the sleep, and the B18 rule is that a slept machine
  disconnects an idle profile.
- *Choice, loss.* When the default session is genuinely lost (a failed keep-alive without
  recovery, a recovery that gives up, a loss inside its own transaction) or ends otherwise
  without the user closing it, `end_live_with` still closes the other sessions, but never
  silently: if one of them holds or may be opening a user transaction, the manager emits one
  `ConnectionEvent::SessionLost` with `open_tx` (merged with what the default itself lost, C1).
  "May be opening" (F1 fix round 1, C1): a session whose snapshot says `InTx`/`Failed`, or one
  that holds the profile in `ProfileActivity` (a user request still running). The snapshot's
  `tx` moves only when a request ends, while a running `BEGIN; UPDATE …` or a Manual-mode
  statement has already opened a transaction on the server; this is C1's `may_open_tx` rule.
  The app already shows the event as "The session on … was lost … Your open transaction ended, and
  the server rolled back its uncommitted changes." A deliberate disconnect (`close`) is not
  this path: the app asks first (Task 33's `confirm_release`).
- *Rejected: keep the healthy sessions when the default is lost.* The profile is `Lost` and the
  app shows it disconnected; a kept session would be an orphan the console UI cannot reach, so
  an open transaction (holding locks on a production server) would stay open with no way to
  commit or roll it back, and a later Retry would build a new `SessionManager` beside the
  orphans (two budgets, two overlays). Ending them with a surfaced rollback is the safer
  option; the user learns at once that the transaction is gone.
- *Fails closed.* Nothing new keeps a connection the profile ended; `ProfileActivity` only
  delays an idle disconnect. A session that cannot report (an actor that panicked) leaves the
  activity through its drop guard, so a dead session never holds a profile open.
- *Tests.* FakeDriver `manager_f1.rs`:
  `the_default_never_idle_disconnects_while_another_session_holds_a_user_transaction` (idle
  300 s, Console 2 `BEGIN` + `UPDATE`, 1,800 s: connected, `InTx`, no `ROLLBACK`; after
  `COMMIT` the threshold counts from the commit), `activity_on_another_session_keeps_the_profile_connected`,
  `losing_the_default_never_rolls_back_another_sessions_transaction_silently` (one
  `SessionLost { open_tx }`, Console 2 closed with one `ROLLBACK`),
  `losing_an_idle_default_without_a_transaction_elsewhere_emits_no_session_lost`,
  `losing_the_default_while_another_session_may_be_opening_a_transaction_is_told` (fix round
  1: a Manual-mode `UPDATE` still running on Console 2, its snapshot still `Idle`; RED without
  the `ProfileActivity` check: no `SessionLost`); unit tests in
  `liveness.rs` (`a_held_profile_holds_the_idle_disconnect_off`: no disconnect in 900 s, the 15
  keep-alive pings still sent, a disconnect exactly one threshold after the hold ends;
  `after_a_jump_only_a_current_hold_keeps_the_profile`). RED: the three manager tests fail on
  `m3a` 7864425 (the profile `Disconnected` at 1,800 s; no `SessionLost` event).

**F1-c. The SQL-context probe on a read-only session runs outside the guard.** Since Task 32
binds a console on every connect, Task 33's context probe runs at once. On a read-only
(production) session it ran as a typed run *inside* the guard, so a server the guard cannot
verify (an unanswered canary, e.g. a PostgreSQL-wire server without
`txid_current_if_assigned()`) discarded the connection and took every connect of the profile to
`Lost { Internal }`.

- *Choice.* `hacivat_session::session::context_probe_sql(kind)` owns the probe's text
  (`hacivat_exec::sqlctx::probe_sql` returns it). In the actor's `exec`, an
  `ExecOrigin::Internal` request whose text is *exactly* that constant runs outside the guard,
  as the schema probe always has (Q27, F3): a fixed read Hacivat wrote, through the values path.
  The app probes read-only and read-write sessions the same way (`exec_ui::context`, one
  internal `Exec`); a probe that answers no value leaves the console's context `Unknown`
  (Task 33's fail-closed lexing state), and the session stays usable.
- *Rejected.* (1) Keeping the guarded probe and not breaking the session on its failures: a
  guard failure can also mean the connection's state is unclean (a failed `ROLLBACK`, a
  transaction left open, a failed reset), which must never be reused. (2) A typed run of the
  probe text outside the guard: a run carries no origin, so a user's run of the same text would
  bypass the guard too.
- *Fails closed.* Every user statement, and every other internal text (a second statement
  appended, other case, trailing space), still runs guarded; on a server the guard cannot
  verify the first user statement discards the session, as before.
- *Tests.* FakeDriver `readonly_f1.rs`: `the_context_probe_never_breaks_a_session_the_guard_cannot_verify`
  (canary 42883: the probe answers `on`, the session `Idle`),
  `a_user_statement_the_guard_cannot_verify_still_breaks_the_session` (`SELECT 1` and the
  probe's own text from the user: `Broken`), `other_internal_statements_stay_guarded`,
  `a_read_only_mysql_session_answers_its_sql_mode` (MySQL, MariaDB; the guard's extended
  protocol read no value before). App `exec_ui.rs`:
  `a_read_only_console_the_guard_cannot_verify_keeps_its_session` (context `Known`, session
  live; a user `SELECT 1` then fails and the session is discarded). RED by reverting the
  bypass: the probe answers `ExecError { kind: Internal }` and the session breaks; the MySQL
  probe reads no row; the app console's context is `Unknown`. Docker `hacivat-exec`
  `docker_m3a_f1`: `a_production_profile_connects_with_a_bound_console_on_every_server_line`
  (PostgreSQL 14–18, MySQL 8.0/8.4, MariaDB 10.6/10.11/11.4 on the full set: a production
  profile under the app's policy connects, the bound console's probe reads the server's value
  on the read-only session, the profile stays `Connected` and the session `Idle`, `SELECT 1`
  runs and a `CREATE TABLE` is refused) and F1-a's
  `a_parenthesis_before_copy_is_a_syntax_error_on_postgresql` (ADR 0005 `m3a-f1`).

## m3b-t01c — core seams

M3b Task 1c's session seams (P-M3b-1, -3, -10, -11, -12, -33). Every M3a behaviour is kept;
nothing new is wired into Run (R-M3-52).

- **Out-of-band answers (P-M3b-3).** `Command::{Choose, CommitDecision}` with a
  `oneshot::Sender<bool>` reply; `SessionHandle::{choose, commit_decision}` return the
  receiver. `Ladder::command` answers them while a request runs and the idle loop otherwise,
  through the session's one `RunGate` (`Mutex<{pending, answer}>` + `Notify`, shared by `Ctl` and
  `Core` like `StopSignal`). **Question identity (fix round 1, review I1):** `RunGate::ask`
  gives every question an id from a counter that only grows for the session's life;
  `RunEvent::{NeedsChoice, NeedsCommit}` carry it as `question`, and
  `choose(run_seq, question, choice)` / `commit_decision(run_seq, unit, question, answer)`
  name it. An answer counts only when its kind, request sequence number and question id (and,
  for a commit, the unit) match the question waiting now. A double click, an answer from an
  older bar that arrives after the run asked again (also after a Retry re-asked for the same
  unit), any other id, an answer after the request ended, or a closed session answers `false`
  and changes nothing. Tasks 11 and 19 call `ask` before emitting the event, with no `.await`
  between them. `run_one` sets `Core::request_seq` and withdraws any question before and after
  each request. `Request` gains no variant. No run waits yet (Tasks 11, 19), so every answer
  is `false`.
- **Verdicts.** `RunUnit` gains `binds`, `verdict` (`UnitVerdict`, default `Unknown`),
  `effects` (`SessionEffects`, `bitflags`), `masked`, `max_result_sets`, `cell_cap`
  (`RunUnit::plain` builds M3a's shape). Until their tasks: a `TxThenConfirm` or
  `ExplainAnalyzeRollback` unit, and a unit with binds, end `Failed(Internal)` before anything
  of them is sent (the Manual `BEGIN` included); `max_result_sets` is clamped to 1; `cell_cap`
  overrides the run's when set. The verdict is scheduling only: the read-only guard never
  trusts it (R-M3-83). `RunSpec::confirm_deadline` (D-014: 300 s, `RunSpec::CONFIRM_DEADLINE`).
  `ErrorPolicy::Ask` stops as `StopOnError` until Task 11. New `RunEvent`s (`NeedsChoice`,
  `NeedsCommit { savepoint }`, `CommitDecided`, `Notice`); a driver notice is forwarded as
  `RunEvent::Notice` already.
- **The classifier hook (R-M3-83, P-M3b-11).** `StatementClassifier` (`Debug` supertrait) in
  `session/verdict.rs`; `ManagerConfig::classifier` (`None` in `default()` and `m2b()`;
  equality and hashing compare it by pointer) → `SessionManager::set_classifier` →
  `spawn_supervised` → `Core::classifier`. `Core::step0b` (in `readonly.rs`, `&mut self` so
  Task 18 can read `Core::observed_sql_mode` once) is called right before `guarded` (M2b
  `Exec`, user statements only) and before `guarded_query` (typed units); it is a stub
  (`Ok(())`). `track_statement(t, sql, effects)`: the typed path passes the gate's effects when
  the unit has a verdict, the `Exec` path `None`; the effects are ignored until Task 18. So
  Task 18 edits only `readonly.rs` and `recovery.rs`.
- **Hacivat's transactions (P-M3b-12).** `TxOwner::Confirm` and `TxOwner::is_hacivats()`
  (`Cursor | Guard | Confirm`) replace the five ownership checks: `TxState::user_open`
  (`tx.rs`), the liveness tick and the close check (`actor.rs`), `shown_status` (`run.rs`) and
  `OpenCursor::in_user_tx` (`cursor.rs`). `TxError::ImplicitCommitUnconfirmed` (P-M3b-1).
  `DenyLayer::Classifier`, `ExecErrorKind::{SafetyDenied, QueueFull}`.
- **Profile fields (P-M3b-10).** `startup_script`, `read_only_fn_allowlist`, `record_history`
  (default `true`), each written only when it differs from its default, so an M2b/M3a file
  round-trips byte for byte. The key is `read_only_fn_allowlist`, not R-M3-56's
  `read_only.function_allowlist`: `read_only` is already a boolean key of the entry, and TOML
  cannot make it a table too. An invalid value (a wrong type, a script over 64 KiB or with a
  NUL, an allowlist entry with whitespace, a control character, `;`, `(`, `)`, `,` or `'`, or
  more than 1,000 entries) makes the entry invalid (`InvalidEntry`): it stays on disk untouched
  and is shown, never loaded half-read.
- `testing::fake_session_classified` gives Task 18's tests a fake session with a classifier.

## m3b-t11 — runs

M3b Task 11 (HV-EXEC-05/-07/-08 session side; C9, C13; R-M3-60, -61, -66, -74, -77).

- **Binds.** `query_spec` passes `RunUnit::binds` in slot order. The session neither formats
  nor checks them: a driver that cannot bind refuses the query before sending it (M3a's drivers
  answer `Unsupported`; Task 13's bind as parameters). What is bound (the rewritten text and
  its slots, nothing sent when a placeholder is unbindable) is Task 15's.
- **Result sets (R-M3-66).** `max_result_sets` is clamped to 1..=100 and passed to the driver.
  Each set gets its own result (`open_result(unit, ordinal, schema)`; the ordinal is the set's
  place in the unit, so a set without columns, which opens none, still takes a number). A set's
  update count is reported when it ends; its `ResultEnded` (`Complete`, or `Truncated(ResultCap)`)
  comes when the unit ends, after what Hacivat opened around the statement held: a gap the
  read-only guard finds closes every result of the unit (`Closed { EnforcementGap }`). The guard
  judges the statement by the first set's end with the most rows any set reported affected, so
  a write in a later set is never hidden behind a read. After the first set the stream admits
  every chunk against the budgets (a query with several sets never suspends); only the first
  set of the last unit may stay suspended.
- **Run as one (R-M3-60).** A `Protocol::Simple` unit is sent whole and never suspends (no
  transaction of Hacivat's around it). A read-only session refuses it,
  `ReadOnlyDenied(Protocol)`, nothing sent: its guard judges one statement through the prepared
  protocol. What a reconnect would lose, a schema switch and MySQL's `autocommit` are read from
  each `;`-separated part (a split inside a string errs toward "seen"; in a batch only an
  `autocommit` "off" is believed).
- **Notices (R-M3-77).** At most 100 `RunEvent::Notice` per unit; the rest are counted and one
  `notices_dropped` count is logged when the unit's result ends, never their text.
- **The `Ask` policy (R-M3-61, P-M3b-3, P-M3b-19).** A unit that fails while later units wait
  (and the session is usable, no stop asked for) asks: `RunGate::ask_choice` gives the question
  its id and records whether the user's PostgreSQL transaction failed with it; `NeedsChoice`
  goes out with no `.await` between; the run then selects on the gate's answer and the stop
  signal while `Ladder::command` serves commands. No cursor is open meanwhile (only the last
  unit keeps one, and it never asks).
  - The gate checks the choice against the question: inside a failed transaction
    `RollbackAndContinue`, `IgnoreAll`, `Stop`; elsewhere `Retry`, `Ignore`, `IgnoreAll`,
    `Stop`. Anything else is `false` and the question keeps waiting, so no `ROLLBACK` is ever
    sent for a transaction the question did not name.
  - `Retry` runs the unit again (`UnitStarted`/`UnitEnded` again; the summary counts its last
    attempt); a new failure asks a new question. `Ignore` goes on; `IgnoreAll` goes on and
    never asks again in this run. `Stop` skips the rest; the reply is the unit's error.
    `RollbackAndContinue` sends `ROLLBACK` (logged without text, `TxChanged`, schema reprobe)
    and goes on with the session's mode: a Manual session opens its next transaction before
    the next unit, as for any unit. A failed `ROLLBACK` ends the run with its error.
  - A cancel answers `Stop`, also when it races an answer (the stop is checked after the
    answer is taken). A close that comes while a request runs is queued behind it and answers
    the run's choice `Stop` (`RunGate::close`); a close already queued when a request starts
    makes it ask nothing (`RunGate::set_closing`). Commit questions (Task 19) are not touched.
  - A run that goes on to its end replies `Ok` unless its last unit failed.
- **`ABORT` (R-M3-74).** In a failed transaction the advisory check lets `ROLLBACK` through and,
  on PostgreSQL only, `ABORT` (`actor::ends_failed_tx`), on the `Exec` and the typed path.
- **Queue cap (C9).** `QUEUE_CAP` = 256 requests wait behind the running one; the next is
  answered `QueueFull` at once and never queued (closes do not count; queued fetches still
  coalesce when they run). A recovering session's waiting internal reads count too.
- **A cancelled queued run (ledger 318).** When a cancel (or a deactivate) drops the queue, a
  queued `Run` reports every unit `Cancelled` and `RunEnded` before its `Cancelled` reply, so its
  observer reads "cancelled" whether or not anyone awaits the reply (`ExecService::with_runtime`).
  A run dropped for any other reason (a loss, a close) still never started.
- **FakeDriver (named exception, `hacivat-driver/src/fake.rs`).** A typed query with
  `Protocol::Simple` answers its scripted sets and never suspends; in a failed PostgreSQL
  transaction a typed query that ends or recovers it is taken (the server takes `ROLLBACK` and
  `ABORT` on either protocol).
- **Fix round 1.**
  - **Publishing while a choice waits (I1).** `Core` holds the session's snapshot sender and
    event sender. `Core::publish_tx` republishes `tx` while the request runs (the state stays
    `Busy`) and emits `SessionEvent::TxChanged` when the state moved. It runs right before
    `NeedsChoice` and after the `ROLLBACK` of Roll back and continue. `run_one` compares the
    request's end with what was last published, so one state never gives two events.
  - **Binds (I2).** A unit with binds is refused before anything is sent (`Internal`) when
    the driver's typed path does not bind (`TypedCaps::binds`), and always when it runs "as
    one": a simple query or a batch carries no parameters. The FakeDriver now reports
    `binds: true`, as Task 13's drivers do (named exception).
  - **Memory (I3).** A suspendable stream that runs past the rows admitted for it without
    suspending (the first batch, then each `fetch_more`) admits every further chunk against the
    budgets, as a stream that cannot stop does. A MySQL `CALL` and a text-route statement can
    no longer stream their first set past the budgets.
  - **Gap on the failure path (I4).** `fail_stream` reads the guard's verdict: a gap closes
    every result of the unit (`Closed { EnforcementGap }`). The reply stays the statement's
    error; whether it should be the gap is left to the T18/T22 owner.
  - **Sets past the limit (m1).** When a driver emits more sets than the unit keeps, the
    stream counts them with the driver's skipped sets (`MoreResultSets`,
    `Truncated(FollowingResultSets)`), keeps their rows out of the kept set, and still lets the
    guard judge their affected rows.
  - **Run-as-one bookkeeping (m2, m3).** For a unit run "as one" that failed or was stopped,
    the session still tracks each part and reprobes the schema when a part needs it. Each part
    counts in the user's open transaction (`TxState::statements`).
  - **`QueueFull` (m6).** A run refused with `QueueFull` tells its observer: its first unit
    ends `Failed(QueueFull)`, the rest `Skipped`, then `RunEnded`.
  - **Stopping a Run as one (T13 review I-1, ruling (b)).** The overdue time is zero for a
    unit run "as one". A Stop then sends the server cancel at once, both while the session
    waits on a call and when it closes the query, whatever the transaction state.
  - **Noted.** `Close { RefuseIfOpenTx }` answers a pending choice `Stop` even when that close
    is then refused (R-M3-61: any close of the console) (m4). The notice cap is per unit,
    which differs from per statement only for a Run-as-one unit (m10). Earlier sets of a
    dropped stream publish their own state (m5; recorded, unchanged).

## m3b-t12 — M2 carries

M3b Task 12 (C3, C6, C7 with R-M3-73, C10, C11; ledger 294, 331, 370, 373). Code blocks are
fenced `// ## m3b-t12-session-carries`.

- **After connect (C3, C11).** Connect sets the identity and the read-only settings (Q27); the
  session now sends, once, what connect cannot: PostgreSQL's time zone and, on a read-write
  session, the profile's startup script (`EnvPlan::after_connect`). Both are in the environment
  plan, so a reset and a reconnect send them again. The script comes after the time zone and
  before the schema restore (fix round 1, I3a): it sets the starting context, and the user's own
  schema switch wins on a reset or reconnect.
- **Startup scripts (C3).** Split in execution mode with the engine's client flavor
  (`env::startup_statements`); an uncertain boundary or a client command refuses the whole
  script and nothing of it is sent. A refused or failing script breaks the session with
  `config.invalid` (a lost connection keeps its own class), at connect, on a reset and on a
  reconnect alike (fix round 1, m2): a session never runs without the environment its profile
  asks for, and the failure is reported, never skipped. The script's text is never logged. A
  script that leaves a transaction open is refused the same way (I3c), and after it the
  schema is probed again and published (I3b).
- **After connect, bounded and served (fix round 1, I2).** The steps after connect run as a
  reconnect's replay does: under the profile's connect timeout (past it: `config.invalid`, or
  `network.timeout` when only Manual MySQL's `autocommit = 0` was sent), serving commands
  (a close ends it at once, a cancel finds nothing running, requests wait their turn), with the
  session `Busy` (request 0) while a time zone or a script runs. A Manual MySQL session sends
  `SET autocommit = 0` after the script, at connect, on a reconnect and after a reset (I3d). A read-only session (production included while it is read-only) never
  runs it: the guard's reset after each statement would wipe it, and its replay is trusted SQL,
  which a user's script is not. It logs one notice, `exec-startup-script-skipped-read-only`.
- **MySQL autocommit (C6).** After a request, a Manual MySQL session whose server reports
  `autocommit` on follows it to Auto (`TxChanged`, one log line); its initial mode becomes Auto
  too, so neither a reset nor a reconnect sends `SET autocommit = 0` again.
- **Per-session liveness (C7, R-M3-73).** The pool starts every console session with the
  default session's policy and `LivenessRole::Console`: its own keep-alive and its own idle
  clock, so `SessionEvent::IdleTransaction` fires on the session whose transaction idles, once
  per idle period. Only the default session (`LivenessRole::Profile`) disconnects; its idle
  disconnect ends the profile and waits for the latest user activity, user transaction and user
  request on any session (F1-b). The manager relays only the default's warning as
  `ConnectionEvent::IdleTransaction`; a console reads its own from its session's events.
- **Disconnect scope (R-M3-73).** `Escalation::Deactivate` on the default session closes the
  profile (`end_live`, every session closed with a rollback); on any other console it breaks
  only that session. Before either, `SessionManager::open_transactions` lists every user
  transaction open on a usable session, and (fix round 1, I1) every session running a user
  request, which may be opening one the snapshot does not show yet (`OpenTransaction::running`),
  so the UI names each one and says it will be rolled back (T23 carry). After it, the default's
  Disconnect reports another session's transaction, held or maybe opening at that moment, as
  `ConnectionEvent::SessionLost { open_tx }` (`end_live` is `end_live_with(.., None)`).
- **Lost user transactions (fix round 1, C1).** A session that cannot reconnect (every console,
  and an M2a default) and ends with a user transaction open, maybe opening (a user request in
  flight) or under the user's own MySQL `autocommit = 0` emits `SessionEvent::Lost { open_tx:
  true }`; its `SessionManager` relays it as `ConnectionEvent::SessionLost` (as it relays
  enforcement gaps). So a console whose own keep-alive finds its connection dead, or that the
  user disconnects, never ends a transaction silently. A closing rollback of a user transaction
  is logged, and every closed or broken session publishes its end. A broken session's
  supervisor stops ticking (m6).
- **Close and break (ledger 331).** A session that closes, breaks or ends a recovery on a close
  publishes its final `TxState` (`Idle`, owner `None`, no statements, mode and isolation kept)
  and `cursor: None`, and emits `TxChanged` when the transaction state moved. A request that
  broke the session first emits the transaction as it left it.
- **Warm MySQL side connection (C10).** A MySQL session's side connector is wrapped in
  `cancel::WarmSide`: from a statement's 500 ms mark (`SIDE_PREWARM`, for typed requests too)
  and while a cursor is suspended it holds one side connection; a kill takes it after a ping
  (a dead one is replaced by a fresh connect); 30 s after its last use (`SIDE_KEEP`) it closes,
  and at once when the session closes, breaks or loses its connection. Fix round 1 (m3): the
  last use is the end of the statement or cursor that held it; requests that did not need it
  never move that clock; a failed connect is tried once more; a cursor release asks for it only
  when it really kills (a release that drains in time leaves it warm).
- **Time zone (C11).** `ManagerConfig::time_zone` carries the settings' `ui.time_zone`; an IANA
  zone becomes `EnvStep::TimeZone` on PostgreSQL only (never MySQL or MariaDB, R5); `System`
  sends nothing. The app's boot sets it (Task 22 or a later boot touch; `boot.rs` is not this
  task's). Fix round 1 (m7): the zone is one `SessionZone` per `ConnectionManager`; a name that
  is no IANA shape is never sent, and one a server refuses breaks that one session with
  `config.invalid`, is logged once naming `ui.time_zone`, and is sent by no session again (a
  runtime change of the setting needs a setter: T22).
- **Pooler fallback (C11, ledger 294).** `hacivat-driver-pg`'s `connect_conn` (named
  exception): a read-only connect refused for its startup `options` (`08P01` "unsupported
  startup parameter: options", a proxy's `0A000`) whose options are Hacivat's own only connects
  once more without them and sends `SET default_transaction_read_only = on; SET
  idle_in_transaction_session_timeout = '30s'` before the connection is handed out; a failure
  fails the connect. With the profile's own options, or any other refusal, it is not retried.
  Fix round 1 (m1): a startup value survives the role probe's reset and the guard's `RESET ALL`
  / `DISCARD ALL`; these `SET`s do not. Read-only still holds (the guard's `BEGIN … READ ONLY`
  and its replayed `session_setup`), but the idle bound is missing between a guarded reset and
  its replay, and under PgBouncer transaction pooling a session `SET` does not stick across
  transactions at all. Accepted: the fallback only makes such a pooler usable; the guard's
  per-statement transaction keeps each statement read-only.
- **Notices (the T13 carry).** After a query's `Done` the session adds
  `RawConn::take_notices_dropped` to the unit's dropped count, so the log line at its end has
  the driver's drops too.

## m3b-t19 — confirm in transaction

M3b Task 19 (HV-EXEC-04 session side; C2; D-014, D-062, R-M3-55, P-M3b-1, P-M3b-5,
P-M3b-12). Code blocks are fenced `// ## m3b-t19-confirm-tx`; the bodies are
`session/{confirm,smart}.rs`.

- **The form is the session's, per unit, at execution time (P-M3b-1).** The gate's verdict
  (`UnitVerdict::TxThenConfirm`) carries no form. After a Manual session's `BEGIN` and Smart's,
  the session asks whether a transaction is open now: the protocol's status, and on
  MySQL/MariaDB also Manual mode and the user's own `autocommit = 0` (a transaction is then
  always open, MySQL 8.4 §15.3.1; `SAVEPOINT` is valid without `START TRANSACTION`).
  - Open: **the savepoint form.** `SAVEPOINT hv_confirm`, the statement, `NeedsCommit {
    savepoint: true }`; Keep → `RELEASE SAVEPOINT hv_confirm`; Undo, the deadline, a cancel
    or a close → `ROLLBACK TO SAVEPOINT hv_confirm`, then `RELEASE SAVEPOINT hv_confirm` (two
    control statements: the release is not sent when the rollback failed). The transaction
    stays open and the user's (`TxOwner::User`) in every branch.
  - Truly idle in Auto: **Hacivat's own transaction.** `BEGIN` (`START TRANSACTION` on
    MySQL/MariaDB after the isolation level when one is set, `BEGIN IMMEDIATE` on SQLite) with
    `holder = Confirm`, the statement, `NeedsCommit { savepoint: false }`; Commit → `COMMIT`,
    anything else → `ROLLBACK`.
  - So no confirm path sends `COMMIT` while the user's transaction is open, and MySQL/MariaDB
    never get `START TRANSACTION` inside one (it would commit it implicitly).
- **The wait.** The question is asked through the run gate (`RunGate::ask`, which gives it its
  id) and `NeedsCommit` is emitted with nothing awaited in between; the run then selects,
  biased, on the stop signal, the answer and the deadline (`RunSpec::confirm_deadline`,
  D-014's 5 minutes; tests inject 2 s). A stale, duplicate, guessed or other-unit answer is
  refused (`false`, T1c I1). A cancel beats an answer that raced it. A cancel, the deadline and
  a close roll back; `CommitDecided { answer, by_deadline }` follows once the server answered
  the `COMMIT`/`RELEASE` or the rollback. A cancel ends the unit `Cancelled` (the run stops).
  Fix round 1 (C2) replaced "a rollback leaves the unit `Succeeded` and the run goes on": the
  deadline's rollback ends the unit `Failed(Tx(ConfirmTimedOut))` and stops the run whatever
  its error policy (the user is away; a pre-confirmed `DROP` after an undone copy must never
  run); the user's Undo (and a close) ends it `Failed(Tx(ConfirmUndone))`, so the error policy
  decides (`StopOnError` stops, `Ask` asks). Whether a run should go on after an Undo is on
  the PO list; the error policy is the default.
- **A close (P-M3b-12, D-014).** `RunGate::close` answers a waiting commit question
  `RollBack`, and one asked after the close at once (as a choice is answered `Stop`), so the
  run rolls back before the queued close runs. Hacivat's own transaction is never "the user's"
  (`is_hacivats`): `RefuseIfOpenTx` never refuses because of it and the liveness supervisor
  never warns about it (it does not tick while a request runs, and the transaction ends before
  the request does). In the savepoint form the close's own policy then applies to the user's
  transaction, which is never committed.
- **A failure or cancel of the statement (P-M3b-5).** Nothing is asked. The savepoint form
  rolls back to the savepoint and releases it: the user's transaction returns to `InTx`
  (PostgreSQL's aborted state recovered) and the unit keeps the server's error; the log line
  is `exec-confirm-statement-failed` ("only it was rolled back, the transaction is intact").
  The own form sends `ROLLBACK`. *Accepted difference:* psql leaves the transaction aborted;
  Hacivat's own savepoint can undo its own statement, so it does.
- **A lost connection** at the end (or one found lost when the wrap ends): the server rolled
  back, `CommitDecided` is not emitted, and the unit ends `Failed(ConnectionLost)`
  (`outcome_unknown: false` after a rollback; after a `COMMIT` that met the loss the outcome is
  reported unknown, never "committed"). The log says the server rolled back these changes.
- **Hacivat's transaction is never left open.** A `COMMIT`/`ROLLBACK` of its own after which
  the server still reports a transaction, or a `ROLLBACK TO SAVEPOINT` the server refused,
  breaks the session (`Internal`; the server rolls back on close, reported like any loss), as
  for a cursor's transaction (`m3a-t18`). Fix round 1 (m1): a refused `RELEASE` (after Keep, or
  after a `ROLLBACK TO` that worked) is logged and the session stays, with the transaction as
  the server reports it. A `COMMIT` the server refused (a deferred constraint)
  rolled back: the unit fails with the server's text, no `CommitDecided`.
- **Fail closed.** A wrapped unit run "as one" (`Protocol::Simple`; its own `COMMIT` could end
  the wrapping transaction before the question) is refused with `Internal`, and a wrapped unit
  on a read-only session with `ReadOnlyDenied(Transaction)`; nothing is sent.
- **The implicit-commit backstop (P-M3b-1, T15 round 2).** Before anything of a unit is sent
  (the Manual `BEGIN` included): a MySQL/MariaDB unit whose effects carry
  `SessionEffects::COMMITS_FIRST` (the gate's `hacivat_exec::implicit_commit` list; the session
  reads only the bit and has no exec dependency) and whose verdict is not `ImplicitCommit`
  meets an open transaction (as above: status, Manual, `autocommit = 0`) → refused with
  `ExecErrorKind::Tx(TxError::ImplicitCommitUnconfirmed)`, nothing sent. `DDL` is not the key:
  it means "a DDL statement" on every engine. An `ImplicitCommit` unit that ended an open
  transaction is logged (`exec-implicit-commit`).
- **The D-062 wrap.** `ExplainAnalyzeRollback`: the same two forms with `hv_explain`, always
  rolled back, whatever the statement's outcome: `BEGIN … ROLLBACK` when idle (`START
  TRANSACTION … ROLLBACK` on MySQL/MariaDB, `BEGIN … ROLLBACK` on SQLite), `SAVEPOINT hv_explain
  … ROLLBACK TO SAVEPOINT hv_explain; RELEASE SAVEPOINT hv_explain` inside a transaction. A
  wrapped statement never suspends (its rows are read to the end inside the wrap).
- **Savepoint names.** PostgreSQL and SQLite stack savepoints of one name, so a user's own
  `hv_confirm`/`hv_explain` is shadowed while Hacivat's is open and intact after it.
  *Accepted:* MySQL/MariaDB replace a savepoint of the same name, so a user's own `hv_confirm`
  there is lost when Hacivat sets its own (a reserved-name collision; documented).
- **Smart (C2).** Before a unit whose verdict is not `Read`, while no transaction is open, the
  session opens the user's transaction (owner `User`): PostgreSQL `BEGIN` (isolation level),
  SQLite `BEGIN IMMEDIATE` unless the statement reads, MySQL/MariaDB `START TRANSACTION` (Smart
  keeps `autocommit` on). A `Read` never opens one; `Unknown` (no verdict) does, the safe
  direction. Not before the user's transaction control, an `EXPLAIN ANALYZE` (its wrap rolls
  back), or a MySQL/MariaDB `COMMITS_FIRST` statement (it would end the new transaction at
  once and the backstop would refuse it). After the user's `COMMIT`/`ROLLBACK` the mode stays
  Smart. `SetMode(Smart)` is accepted like Auto (refused with `InProgress` while a transaction
  is open; a Manual MySQL session sends `SET autocommit = 1`), a profile's Smart mode starts as
  Smart (it started as Manual until now), and a user `Request::Exec` (no verdict) opens before
  any statement but the user's transaction control. `TxError::NeedsClassifier` stays in the
  enum (the log and status texts map it) but the session no longer answers it.
- **Never silent.** Every rollback the session makes here is logged (run, unit, form, why;
  never the statement's text) and the transaction state is published while the request still
  runs (`Core::publish_tx`: the snapshot and `SessionEvent::TxChanged`), before the question and
  after the decision.
- **Fix round 1 (controller rulings on the review).**
  - *C1, an already-committed change is never offered Keep/Undo.* "Open" reads MySQL's own
    `autocommit` flag (`RawConn::autocommit`, read after every round trip) before the mode: a
    Manual session whose script ran `SET autocommit = 1` has nothing open, so the confirmed
    statement takes Hacivat's own `START TRANSACTION`. And after any wrapped statement that
    succeeded with nothing open (a savepoint taken outside a transaction is a no-op on MySQL;
    a statement that ended the transaction itself), nothing is asked and no `ROLLBACK TO` is
    sent: the unit ends `Failed(Tx(ConfirmAlreadyCommitted))`, its log title is
    `exec-confirm-already-committed`, and the run stops whatever its policy.
  - *C2:* above (the deadline stops the run; Undo is no success).
  - *I1, the server rolled back the whole transaction.* A wrapped statement that failed or was
    cancelled with nothing open any more (a SQLite interrupt of an `INSERT`/`UPDATE`/`DELETE`,
    a MySQL deadlock 1213 roll back the whole transaction, and the savepoint with it) sends no
    `ROLLBACK TO` (it would fail and break the session); the session publishes the state
    (`TxChanged` to idle) and stays usable; the unit keeps its error. The run service logs
    `exec-tx-rolled-back-by-server` after the error for any non-DDL statement that failed or
    was cancelled while the user's transaction ended (`observer::tx_line`; a MySQL DDL commits
    first, so it is excluded). `exec-confirm-statement-failed` ("intact") is logged only after
    an undo that worked.
  - *m3:* a stop asked for while the statement ran to its end rolls it back without a question
    (`Cancelled`).
  - *m4 (a ruled deviation from the plan):* Smart never pre-opens before a statement that cannot
    run inside a transaction (PostgreSQL `VACUUM`, `CREATE`/`DROP DATABASE`, `CREATE`/`DROP
    INDEX CONCURRENTLY`, `REINDEX … CONCURRENTLY`, `ALTER SYSTEM`, `CREATE`/`DROP TABLESPACE`,
    `CLUSTER` without a table; MySQL/MariaDB `SET TRANSACTION` and `LOCK`/`UNLOCK TABLES`,
    which end any transaction themselves; SQLite `VACUUM`), on the run and the `Exec` paths.
  - *m5:* MySQL/MariaDB table locks. The session follows `LOCK TABLE[S]` (text, or the gate's
    `SessionEffects::LOCK_TABLES`), released by `UNLOCK TABLES`, a transaction's start, a reset
    and a reconnect. While they may be held, Hacivat's own `START TRANSACTION` (confirm or
    D-062) and Smart's pre-open are refused with `Tx(TableLocksHeld)`
    (`exec-error-tx-table-locks`), nothing sent: starting a transaction would release the locks
    silently. The savepoint form (Manual, `autocommit = 0`) is unaffected.
  - *Savepoint name:* `hv_confirm`/`hv_explain` stay fixed (controller ruling).
  - *Strings:* the `exec-confirm-*`, `exec-implicit-commit` and `exec-error-tx-implicit-commit`
    strings Task 16 left to Task 19, plus `exec-confirm-already-committed`,
    `exec-error-confirm-timed-out`, `exec-error-confirm-undone`, `exec-error-tx-table-locks` and
    `exec-tx-rolled-back-by-server` (en, tr marked `Review: PO`).
- **Fix round 2 (controller rulings on the re-check).**
  - *R1-I1.* The run service never says the server rolled back a transaction that the failed
    statement may have committed first: a unit run as one, a unit whose gate effects carry
    `COMMITS_FIRST`, a DDL, a statement on the implicit-commit list (`implicit_commit::commits`
    over every word of its text, e.g. `LOCK TABLES`, `GRANT`), or one whose first word cannot be
    read get the neutral `exec-tx-ended-by-statement` ("check whether your earlier changes were
    committed") instead of `exec-tx-rolled-back-by-server`.
  - *R1-m1.* Table locks are read with `smart::leading_words` (leading comments skipped, an
    executable comment read as code); only `UNLOCK TABLE[S]`, `START TRANSACTION` and `BEGIN`
    (not `BEGIN NOT ATOMIC`) release them, besides a reset and a reconnect; `START REPLICA` and
    `UNLOCK INSTANCE` do not.
  - *R1-m2.* Keep whose `RELEASE` the server refused and left the PostgreSQL transaction failed
    is no success: no `CommitDecided`, the unit fails with the server's text, the snapshot shows
    the failed transaction, the session stays.
  - *R1-m3.* A D-062 `EXPLAIN ANALYZE` that left nothing open ends `Tx(ExplainNotRolledBack)`
    (`exec-explain-not-rolled-back`) instead of the confirm wording; the run stops.
  - *R1-m4.* Smart's "cannot run in a transaction" check reads past leading comments.

## m3b-t18 — classifier on the read-only path

Task 18 fills step 0b (`Core::step0b`, `session/readonly.rs`): the read-only guard now asks the
injected classifier (`ManagerConfig::classifier`, R-M3-83) before its own layers, and the app's
boot installs `hacivat_exec::classify_pool::ClassifyPool::new(2)` (`boot.rs`, one line).

- **Where it runs.** Every user statement of a read-only session: a typed `Run` unit (after
  M3a's first-keyword write list, DEMO-7) and an M2b `Request::Exec { origin: User }`.
  Internal statements (the schema probe, the context probe, the guard's own text) never reach
  it. A read-write session never asks it. `None` (run B, and every test that builds a manager
  without one) keeps M2b/M3a's layers alone.
- **What it may do.** Only deny early: `RoCheck::Deny(d)` is `ExecErrorKind::SafetyDenied(d)`
  (Fluent IDs only, never the text) and nothing is sent; `Allow` sends the statement into the
  guard exactly as before (L3–L6, the post-checks, the reset). The carried `RunUnit.verdict` is
  never consulted for safety (`alg/13` §0.1). The profile is `ReadOnlyPlusExplain` for a human
  (R-M3-56) with the profile's `read_only_fn_allowlist`; a `Confirm` is a denial. `CALL` is
  denied (ER15; on the M2b path step 0b is the layer that refuses it, the MySQL driver's
  text-tag check stays as defence in depth).
- **One denial ID (T1c review M2).** `exec-deny-classifier` ("Not sent: this console is
  read-only, and Hacivat couldn't confirm that the statement only reads."); the unused
  `DenyLayer::Classifier` maps to the same ID.
- **The session's context (plan amendment C2(b)/I1).** The classifier is told the server's
  real lexing-mode setting, search path and version (`ClassifierContext` through the new
  `StatementClassifier::check_read_only_in`, a named exception extending the trait; the
  context-free `check_read_only` stays for Count rows). They are read at connect, in a round
  trip the connect makes anyway where there is one (`RawConn::session_settings`, a default
  method, named exceptions in the drivers):
  - MySQL and MariaDB: `@@session.sql_mode` and `DATABASE()` join the connect's `SELECT @@net_write_timeout,
    @@session.time_zone` (no round trip of its own, the T18 carry).
  - PostgreSQL: `standard_conforming_strings` from the startup `ParameterStatus` (no round trip);
    on a read-only connection only, `SELECT pg_catalog.current_setting('search_path')` once
    after the handshake (there is no connect query to fold it into).
  - The modes are *known* (`ClassifyCtx::with_known_modes`, one reading, T14 round 2) when the
    setting was read: PostgreSQL only when it reads `on` (the replay's setup pins it `on`
    after every reset, so a connection that started `off` lexes its first statement otherwise:
    then unknown); MySQL/MariaDB any pinnable `sql_mode`; SQLite always (no session mode).
    Unknown modes stay T14's fail-closed multi-reading path.
  - The search path is the one the replay restores when it restores one (the session's last
    schema context), else the one read at connect, split and folded as the server reads it
    (`$user` kept). Unread, it is one unreadable element, so an unqualified builtin is
    `Unknown` (T9 D5/T14: an empty path would assume `pg_catalog` first).
  - MariaDB `sql_mode=ORACLE` is known and refused: the interim backend cannot read that
    grammar (`UnsupportedDialect`), so every statement is `Unknown` and denied.
  - MySQL and MariaDB (the T20 carry): `ClassifyCtx.search_path[0]` is the current database,
    `DATABASE()` in the same connect round trip as `sql_mode`, the one the replay restores
    (`USE`, the session's last schema) when it restores one, and read again with the mode after
    a context change (`USE` included). Unread (or no database), the path stays empty, as
    before. T20 reads unqualified `performance_schema`/`sys` names (`threads`, `session`) by it.
- **Read again after a context change.** When the classifier says an allowed statement may
  change the context (`sql_safety::changes_context`: `SET`, `RESET`, `DISCARD`, `ROLLBACK`,
  `USE`, and the statement that actually runs code defined earlier, `FETCH`/`MOVE`/`EXECUTE`,
  T9 R1-M5), the next check first reads the context again with Hacivat's own constant query
  outside the guard (`SELECT pg_catalog.current_setting('standard_conforming_strings'),
  pg_catalog.current_setting('search_path')`; `SELECT @@SESSION.sql_mode, DATABASE()`). A read that fails
  leaves the context unknown (fail-closed). A reconnect starts over from the new connection's
  connect read. (On a read-only session the guard's `ROLLBACK`, reset and replay already undo a
  statement's context change; the read makes the classifier's view the server's, not ours.)
- **`classify` only in the pool.** The session never classifies; `ClassifyPool` runs every
  check on its 16 MiB threads (T14), with the 10 s deadline that denies.
- **`sql_mode` pin (R-M3-57, P-M3b-33).** `hacivat_guard::plan_for_with(kind, &GuardInputs {
  sql_mode })` puts `SET SESSION sql_mode = '<observed>'` in the plan's new `pinned` list
  (`plan_for` is unchanged for its M2b callers). The observed value is the first connection's
  connect read (`Core.observed_sql_mode`, filled at spawn rather than lazily: the carry folds
  the read into the connect, so it is there from the start); the environment plan's read-only
  step appends it, so every replay after `COM_RESET_CONNECTION`, and a reconnect's, puts it
  back. A value that is not a mode list (`[A-Za-z0-9_,]*`) is never put into a statement and
  leaves the modes unknown. Docker shows the pin is accepted on mysql80/84 and mariadb106/1011/
  114 and the mode after resets equals the connect read; the test account cannot change the
  global mode, so a reset that would restore another mode is the FakeDriver test's.
- **C8: lost state from effects.** `track_statement(t, sql, Some(effects))` reads the unit's
  classifier effects (`WRITE_TEMP`, `SESSION_STATE`, `ADVISORY_LOCK`, MySQL `LOCK_TABLES`,
  `PREPARE`, with `DEALLOCATE` lowering the count); `None` keeps the first-keyword scan.
- **SAFE-06 (`sql-testkit/bypass/{pg,mysql,mariadb,sqlite}.toml`).** Every row of P1–P39,
  M1–M19, L1–L9, X1–X5 and the SQL-SAFE-02 table of the engines with a backend, with run A's
  verdict and the reason codes the denial names, run B's stopping outcomes, who runs it and its
  kind. Run B (`docker_m2b_bypass.rs`) reads its rows from the files and is otherwise
  unchanged. Run A (`sql-safety/tests/bypass_run_a.rs`, offline): every row as recorded; the
  allowed rows are exactly the documented ones. Run A′ (`hacivat-exec/tests/docker_m3b_bypass.rs`,
  the real pool on Docker): every denied row `SafetyDenied` with the side channel unchanged
  (on PostgreSQL the console backend's last statement too), every allowed row meets the guard
  (P20's writing view is refused by the read-only transaction; nothing persisted).
  Deviation from `alg/13` S-13, recorded: `SELECT @v := 1` (M14's in-statement form, SAFE-02
  row 27) is denied on read-only (the T4 policy refuses `SESSION_STATE`), stricter than "allow,
  flagged".
- **C19 (R-M3-58).** `mariadb.toml` records run B's observed outcome per row and account
  (the three MariaDB lines agree); `docker_m3a_readonly.rs` now judges MariaDB's server-blocked
  rows through `Run` with those outcomes. The access label stays "read-only (guarded)" for
  MariaDB.
- **Cross-crate equalities (digest 01 R18, `hacivat-exec/tests/cross_crate_equalities.rs`).**
  `PG_NON_TRANSACTIONAL_FUNCTIONS` ⊆ the PostgreSQL deny list; the SQLite read-pragma lists are
  equal; for generated statements the guard's first-keyword readings ⊆ the lexer's (a stray
  top-level `*/`, which the guard's scanner skips and the server reads as an operator, is left
  out: the guard then over-reads, which only refuses more).
- **Fix round 1 (review `task-m3b-18-review.md`, controller rulings).**
  - *I1.* `StatementClassifier::check_read_only_in` has no default: an implementer that
    dropped the context would classify with an empty search path (read by the PostgreSQL
    backend as `pg_catalog` first) and without MySQL's database. Every implementer, test fakes
    included, says how it uses the context.
  - *m1 (ledger 279).* A typed statement that completed without a result end (a release whose
    drain read a MySQL result to its end has no final OK) has no tag and no count. When a
    reading of its first keyword is judged by its count (`INSERT`, `UPDATE`, `DELETE`, `MERGE`,
    `COPY`, `REPLACE`, `LOAD`; on MySQL/MariaDB also `CALL`, `DO`; readings cut short too) it
    is unknown, never clean: the guard ends, then the connection is discarded as a gap
    (`WriteSucceeded`). A drained `SELECT` or `WITH … SELECT` (the common release; Docker's
    locking `WITH` cursor) stays clean: such a read writes only through a function or `INTO
    OUTFILE`, which the read-only transaction, the principal and step 0b stop, and a MySQL
    `WITH … DELETE` has no result set to drain.
  - *m2.* A failed context read stays due: the check it was for is told nothing (fail-closed),
    and the next check reads again, at most once per check (one per statement).
  - *m3.* After `SwitchSchema`, a re-probe that fails (or reads nothing) leaves the database /
    search path unknown to the classifier (`RoContextRead::DatabaseUnknown`), never the
    replay's old one or the connect's, until the next context read or a switch that probes
    (`Core::reprobe` now says whether it answered; named exception in `actor.rs`).
  - *m4.* A′'s PostgreSQL side channel is the console backend's `query_start`: any statement
    sent moves it; only Hacivat's own context read may run on a denied row. MySQL/MariaDB: the
    test account cannot read another thread's statements, so A′ checks server state only and
    the offline FakeDriver call-log tests are the proof that nothing is sent.
  - *m5.* An allowed A′ row that run B also runs ends as run B allows (`server_off`; a
    neutralised row runs or draws a server code). Only PostgreSQL has such rows.
  - *m7.* Run B judges MariaDB's catalogue rows by their recorded outcome (`observed`);
    `docker_m3a_readonly`'s MariaDB rows are generated from MySQL's plus `mariadb.toml`'s
    recorded outcomes (one `Run`-only difference, `WITH … DELETE` → `1064`). PO list: MariaDB
    `CALL hv_t23_escape()` as the owner, without a classifier, committed a row (the reason
    MariaDB stays "guarded"; step 0b denies it).
  - *m8.* C8 counts a prepared statement only for a part that prepares (a unit's effects are
    its union, passed with each part).
  - *m9.* `GuardPlan.pinned` is documented as the environment plan's: the guard's own steps
    never read it. *m10.* `read_context_again`'s arms merged. *m11.* MySQL's connect read
    steps down from four values to T7's pair (keeping the zone), then to `net_write_timeout`.
  - *m12* (Count rows keeps the context-free check) is carried to T24.

## m3b-t26 — production unlock

**Decision (R-M3-6 REVISED ends; R-M3-29, R-M3-52, R-M3-78, R-M3-81; D-036).** A production tag
no longer makes a session read-only. `effective_read_only(profile)` is the profile's own
`read_only` flag; `ManagerConfig.production_read_only`, `SessionPolicy` (with
`SessionManager::set_policy`/`policy` and `ConnectionManager::policy`), the Test connection's
policy parameter (`test_connection_with_policy`, folded into `test_connection_continuing`), the
console UX's `forced_read_only`, the app boot's `true`, the console toolbar's production
read-only notice and its explanation popover (with their six Fluent ids) are deleted. A
production console opens a read-write session in Manual mode (`default_mode`, D-036) and every
unit that is not a read meets the exec gate's production rows (R-M3-55): `Confirm` (with the
typed name for the destructive kinds) before anything is sent, `RunInTxThenConfirm` for a DML
(the savepoint form in Manual, kept only on Keep), `Warn` for a lock, `Deny` for what has no
single name to type or was not analysed. What used to keep production safe at the session (the
read-only guard) is replaced by the gate before the send and the session's confirm-in-
transaction after it (Task 19); the session itself runs no production policy.

- **Retag (R-M3-78).** A profile tagged production while its console is open reconnects
  nothing: the app's gate reads the live profile's environment on every Run
  (`orchestrator::conn_safety`), so confirmations apply from the next Run; the open session
  keeps its transaction mode (Manual applies to sessions opened after the tag). Count rows is
  tag-independent: it is sent only when the read-only check allows it, on every session.
  Marking a profile read-only keeps M3a's `pending_read_only` reconnect.
- **No ungated send.** The app sends a user statement only through `ExecService::run` with a
  checked plan (the orchestrator) or as Count rows (the read-only check); it has no
  `Request::Exec` of the user's and builds no `RunSpec` of its own; the run service's plan-less
  (M3a) path is reached only from the error bar's `test-support` seam. `prod_unlock`'s
  `no_ungated_send_path_in_the_app` pins this over the app's sources.
- **The context generation (carry MUST 2).** When Run's context read times out (no
  generation), a production (live tag) or read-only session sends nothing
  (`exec-run-context-unconfirmed`); Count rows carries the generation of the context it was
  checked in (`SessionHandle::run_context`), so the session refuses it when the context moved
  between the check and the send, and a session that gave no generation counts nothing.
- **Startup scripts on production (carry MUST 3, the T12 ruling).** A production profile's
  startup script runs only statements the classifier's read-only check allows (a read, a
  harmless `SET`), checked statement by statement through the session's classifier
  (`ManagerConfig::classifier`, the app's pool) in the context the session reads now; a
  statement that may change the context leaves the later ones checked in an unknown context.
  One refused statement (or no classifier at all) refuses the whole script and the session
  (`config.invalid`), on connect, reset and reconnect; the warning names the statement's
  number, never its text (`session/startup_check.rs`). The check applies when the tag the
  session opened with **or the profile's live tag** is production (fix round 1, below).
- **Run's context read on read-write sessions (carry MUST 4).** T24's rule stands: the read
  is made inside an open transaction on PostgreSQL, Timescale, Yugabyte and the MySQL family
  (the constant `current_setting`/`@@SESSION.sql_mode, DATABASE()` text cannot fail or abort a
  transaction there), never on Redshift and CockroachDB (not in the Docker matrix; unknown
  context instead). Proved on Docker (`docker_prod_unlock`): PostgreSQL 14–18 read-write, MySQL
  and MariaDB with `DATABASE()` NULL (no search path, never a stale one), and a read inside the
  user's open transaction that never aborts it.
- **MySQL/MariaDB `UPDATE` targets (carry MUST 1; named exceptions in `sql-safety`'s
  `interim.rs` and `hacivat-exec`'s `gate.rs`).** A joined or comma `UPDATE`'s targets are the
  tables its `SET` names (by alias or name; an unqualified column, or a qualifier that names no
  listed table, makes every listed table a target); two are several targets (denied on
  production, as a multi-table `DELETE`). The comma form is read as `CROSS JOIN`s (its commas are
  no missing `ON`). The `UPDATE`/`DELETE` modifiers (`LOW_PRIORITY`, `QUICK`, `IGNORE`) are read
  as white space: `sqlparser` read a lone modifier as the table, so a production confirmation
  asked to type "LOW_PRIORITY" (or "QUICK") while the real table changed. A destructive pattern
  without a target of its own names every object its statement writes, never only the first.
  Two `t10all` seeds moved from `admin = deny` (unparsed) to `allow` (named exception in
  `classifier_seeds.toml`).
- **The run service's deadline** is injectable (`ExecService::with_confirm_deadline`), so the
  production deadline leg runs through the service.
- **The transaction menu's production note** is a menu note (`MenuItemSpec::note`: 12 px
  `text-2`, never selectable; named exception in `hacivat-ui`), not a disabled row in `text-3`
  on the raised menu (T22 review m12).
- **Shots (R-M3-81).** The M3a production states change on purpose (no notice; the Manual chip;
  `marks-denied` now shows the gate's refusal of a `DROP SCHEMA` of two names); a new
  `tx-chip-production` state shows the production menu. The task report lists every PNG.

### m3b-t26 fix round 1 (the controller's rulings on reviews A and B)

- **Typed names (A-C1, A-C2, B-C1, A-M1).** `update_targets` and the multi-table `DELETE`'s
  targets walk nested and parenthesised joins; a reference that names no listed table (an
  unknown alias or name) is never guessed: `TooComplex`, denied on production. A multi-table
  `DELETE` resolves aliases (`DELETE x FROM t AS x`, `DELETE FROM x USING t AS x`): the name to
  type is the table, never the alias; the same for `UPDATE … SET alias.col`. The modifiers
  (`LOW_PRIORITY`, `QUICK`, `IGNORE`) are white space wherever the statement's `UPDATE`/`DELETE`
  keyword stands, also after a `WITH` clause. Only the commas the comma form rewrites into
  `CROSS JOIN`s skip the missing-`ON` check; a user's own `CROSS JOIN` keeps it. A form the
  interim parser does not read (`JOIN (t AS q)`) is a parse error: denied on production.
- **Always-true `WHERE` (review B).** `|| 1`, `OR 1`, `XOR` forms, `x <=> x`,
  `x IS NULL OR x IS NOT NULL`, `ISNULL(NULL)`, `COALESCE`/`IFNULL` of constants, `1 IN (1)`,
  `TRUE`, `NOT FALSE`, `EXISTS (SELECT 1)` and similar count as no `WHERE` (MySQL's `||` is OR
  unless `PIPES_AS_CONCAT`).
- **Non-transactional MySQL tables: D-043 closes this way (A-I2, B-I1).** On production,
  MySQL, MariaDB and TiDB confirm every DML **before it is sent** (`Confirm`, never the
  run-then-Keep/Undo form): a MyISAM, MEMORY or other non-transactional table keeps a write no
  rollback undoes, so the confirmation must come first. PostgreSQL and SQLite keep the savepoint
  form. Everywhere (development consoles included), when the rollback of a confirmed statement
  is answered with warning 1196 (or 1751/1752), the log says "Not undone: the table doesn't
  support transactions" (`exec-confirm-not-undone`, `exec-error-confirm-not-undone`), never
  "undone" or "discarded", and the unit fails with `ConfirmNotUndone`. Proved on mysql84 with
  MyISAM tables (`docker_prod_unlock`). No undo scripts are generated (D-043's other branch).
- **Routine bodies (B-I2).** `CREATE [OR REPLACE] FUNCTION/PROCEDURE/TRIGGER/EVENT` and their
  `ALTER` are never suppressible on production; elsewhere the suppression key also hashes the
  whole statement text, so "don't ask again" for one body never covers another.
- **Execute all on production (B-I3).** It covers only the later units of the same gate class
  as the shown unit, never a unit that needs a typed name (a lock warning's Execute all does not
  carry a `DROP TABLE`, a `GRANT`, a `CALL`, a `DO` or an unknown statement).
- **The live tag reaches the sessions (A-I1).** `SessionManager::update_profile` records the
  profile's live environment in the profile's shared activity, which every session reads; a
  session's startup script is checked when its opening tag or the live tag is production, so a
  session opened before a retag is checked on its reset or reconnect. A retag to production
  closes the idle pooled sessions.
- **The send re-reads the tag (B-M4, A-M4).** Right before the send the orchestrator reads the
  live profile's tag and the session's read-only flag again (the session checks the context
  generation): a plan gated under another tag or flag sends nothing
  (`exec-run-connection-changed`). The confirmation dialogs show the tag the plan was gated
  under (the live one), not the job's snapshot.
- **Session settings that weaken later writes (B-M1).** On production, `SET
  session_replication_role`, `sql_log_bin = 0`, `foreign_key_checks = 0`, `unique_checks = 0`
  and `NOTIFY` ask (`Confirm`).
- **`EXPLAIN` (B-M2, B-M6).** A production PostgreSQL `EXPLAIN ANALYZE` of any inner that is not
  a read asks first, with the rollback note; a plain `EXPLAIN <dml>` (no `ANALYZE`) is a read
  (no Keep/Undo), decided in the gate (the classifier's own verdict is unchanged).
  Since `m3b-gate-explain` (fenced `// ## m3b-gate-explain`) the read is decided after the
  production AND-check and D-062, never before them, and only for a plan of code-free
  statements: a `ROUTINE_CALL` bit (statement or request), a touched call, a destructive
  pattern, any `ANALYZE` evidence (kind, flag or reason), a request-level class above `Dml`, or
  a policy that does not simply allow it under `Admin` (a routine reason, session effects)
  keeps the class, so production asks. Planning runs code. PostgreSQL may pre-evaluate
  IMMUTABLE functions with constant arguments while planning
  (<https://www.postgresql.org/docs/current/xfunc-volatility.html>). MySQL builds derived
  tables under a plain `EXPLAIN`, so a stored function in a `FROM` subquery runs; MySQL bug
  #31468 (<https://bugs.mysql.com/bug.php?id=31468>, 2007, versions 4.1 and later) shows its
  `INSERT` executing, and was closed as documented behaviour. A Percona post
  (<https://www.percona.com/blog/uncommon-sense-mysql-when-explain-can-trash-your-database/>,
  2020) shows a `DELETE` run the same way on MySQL 8.0.21 and earlier.
  Residual risk: code the text does not show (column defaults, RLS policies, rules, view
  bodies, overloaded operators, type input functions) can run while planning. A production
  `SELECT` over the same objects has the same exposure, so this read does not widen it.
- **The plan-less run (A-M2, A-M3).** `ExecService` refuses a request with neither prepared
  units nor a plan unless built `with_plan_less_runs` (a test seam); the app opts in only in a
  `test-support` build, and `prod_unlock` checks that.
- **To the PO:** B-M3 (a typed name for `TRUNCATE` and `DROP TABLE` on production too;
  unchanged, per the plan and the controller's ruling); D-043 closed by confirm-first on the
  MySQL family plus the "not undone" line; the Turkish wording of the new lines
  (`exec-confirm-not-undone`, `exec-error-confirm-not-undone`,
  `hv-confirm-execute-all-scope-production`).

### m3b-t26 fix round 2 (the controller's rulings on the round-1 re-checks)

This round simplifies production on purpose; it replaces the round-1 bullets on routine bodies
(B-I2) and Execute all (B-I3) where they differ.

- **No "don't ask again" on production (N1, R1, A R1-m2).** It is never offered on production,
  for any class (`offers_suppress`), and the gate marks every production item unsuppressible;
  a production item never consults the `SuppressSet`, so a pair recorded off production (or on
  it, before this round) never silences a production statement. This closes N1: since round 1
  a production MySQL-family DML is a `Confirm`, and one "don't ask again" on `DELETE … WHERE id >
  1000000` had silenced `… WHERE id > 0` (the key is constant-blind).
- **Bodies off production (R1).** `RULE`, `POLICY` and `VIEW` (`CREATE [OR REPLACE]`, `ALTER`)
  join the code-like definitions whose suppression key also hashes the whole text.
- **Execute all on production (R2).** Not offered: it covers nothing, so every unit shows its own
  dialog. The ruling allowed covering only byte-identical repeats or hiding it; hiding is the
  simpler, and repeats were its only use. Off production RC-1 stands.
- **Session settings (R3).** Compared by bare name (quotes, `@@` and scope dropped, any case), and
  the list grows: `sql_safe_updates`, `gtid_next`, `pseudo_replica_mode`/`pseudo_slave_mode` and
  `synchronous_commit` join `session_replication_role`, `sql_log_bin`, `foreign_key_checks` and
  `unique_checks` (any value: fail closed).
- **Always-true `WHERE`, the fail-closed rule (A R1-m1).** On both backends a `WHERE` that reads no
  column of the statement's tables (an unqualified column, or one qualified by a target's name or
  alias, anywhere in it) is constant for the statement and counts as keeping every row
  (`AlwaysTrue`: the typed name on production); so does an expression compared with itself
  (`a = a`, `t.id >= t.id`, `a <=> a`, `a LIKE a`, `IS NOT DISTINCT FROM`), `X OR NOT X` (MySQL
  backend) and `x IS NULL OR x IS NOT NULL`. MySQL's `||` precedence is read under `NOT` and
  `IS [NOT] NULL` too (`NOT x = 3 || 1` is `(NOT x = 3) OR 1`). Statements that were bounded and
  now ask for the name: `WHERE 1 = 0`, `NULL`, `NULL = NULL`, `id = id`, `now() < …`, `EXISTS
  (SELECT 1 FROM u WHERE u.a = 1)`.
- **To the PO (B-M3):** `TRUNCATE` and `DROP TABLE` keep no typed name, as R-M3-55 says.

## m4-t01c — metadata session seams

M4 Task 1c (W0). Seams only; every body is a fail-closed stub until its filling task.

- **`hacivat_session::meta` (bodies Task 5).** `MetaConnSpec`, `SessionManager::meta_conn`,
  `MetaConn` (`dbms`, `server`, `begin_snapshot`, `join`, `debug_xid_assigned` under
  `test-support`), `SnapshotTxn` (`rows`, `commit`), `Rows` and `MetaError`. Acquisition and
  `MetaConn::join` answer `MetaError::Unavailable` and open nothing, so a namespace stays
  `Failed` ("Not loaded"), never empty-and-loaded (F31).
- **`MetaQuery` is the only door (R-M4-7).** Its fields are private and `MetaQuery::new`
  (`#[doc(hidden)]`) is its only constructor: no `Default`, `From`, `Deserialize` or builder, so a
  struct literal cannot bypass check-deps `MetaQueryOnlyFromPacks`. A `compile_fail` doctest
  (E0451) pins it. A `joinable` flag travels with the text, for R-M4-29's joined connections.
- **`SessionEvent::TxEnded { outcome: TxOutcome }` was added.** `TxChanged(TxState)` cannot
  express how a transaction ended: its `status` goes `InTx` → `Idle` after both `COMMIT` and
  `ROLLBACK`, stays `InTx` across `ROLLBACK TO SAVEPOINT`, and `TxState` names no savepoint.
  Refresh after DDL (R-M4-42) needs all three (`Committed`, `RolledBack`, `RolledBackTo(name)`).
  No session emits it until Task 21; every existing match on `SessionEvent` has a wildcard arm.
  Fix round 1 (I4): `TxOutcome::Unknown` covers a connection lost after `COMMIT` or `ROLLBACK`
  was sent and before the answer; it counts as committed for refresh
  (`TxOutcome::counts_as_committed`: refresh more, never less). The emitter derives the outcome
  from the server's command tag or transaction status, never from the statement text
  (PostgreSQL's `COMMIT` in a failed transaction answers `ROLLBACK`; `END`, `ABORT`, `COMMIT AND
  CHAIN`, MySQL's implicit commits and SQLite's outermost `RELEASE` end a transaction silently),
  and compares savepoint names through `sql_ident::key::match_key`.
- **`Profile.catalog_sensitive` (R-M4-15)** is a `connections.toml` key left out at `false`, so
  M2a, M2b and M3 files round-trip byte for byte (P-M3b-10); a non-boolean value makes the entry
  invalid (kept on disk, shown), like every M3b key.
- **`SecretSlot::CatalogKey`** (`catalog-key`) holds the profile's 32-byte catalog data key
  (Task 11 creates it on the profile's first encrypted cache write). It is one of
  `backend_slots`, so deleting a profile removes it from the keyring. Fix round 1 (ruling on
  concern 3): `copy_slots` and `copy_all` never copy it, so a duplicated profile gets its own
  key (it has a new id and an empty cache, and is often re-pointed at another server).
- **Per-profile data (`hacivat_settings::profile_data`).** The only reader and writer of
  `profiles/<uuid>.toml`: one top-level table per owner (`[metadata]`: M4). A save re-reads the
  file under a process-wide lock, replaces only its own table and writes atomically with mode
  `0600`; every other byte stays. A file that is not TOML is never overwritten, and only a
  canonical UUID names a file. Fix round 1 (M3): a leading byte-order mark and CRLF line
  endings are kept as read; a file that mixes CRLF and LF is read but never rewritten
  (`MixedLineEndings`); an inline `metadata = { … }` becomes a table at the end. The lock is per
  process: two app instances saving at the same moment can lose one save.
- **`StmtReport.ddl` stub scope (fix round 1, I2).** Opaque (refresh the current namespace)
  when the kind is DDL-class, `Do`, `Call`, `Execute`, `Prepare`, `Other` or `Explain {
  analyze: true }`; when the flags hold `EXEC_COMMENT`, `DYNAMIC_SQL` or `EXPLAIN_ANALYZE`; or
  when the effects hold `DDL`, `DDL_TEMP`, `PRIVILEGE`, `ADMIN`, `PREPARE`, `ROUTINE_CALL` or
  `UNKNOWN`, or are empty. It is a function of the item's kind, effects and flags, recomputed
  wherever `classify` changes them (the doubt helper, the readings' union, after the taint
  pass), so it never changes a verdict.
- **Fixture logins (R-M4-43, carry R-C1-1).** In `docker/m2a/init/mysql.sql`, from the MySQL
  8.0/8.4 and MariaDB manuals:
  - `hv_catalog` reads the system schemas (`SELECT` on `mysql.*`, `performance_schema.*`;
    `SELECT, SHOW VIEW, EXECUTE` on `sys.*`) and holds `EXECUTE` on the empty database
    `hv_catalog_probe`, its probe's default database. An unqualified name that is not a built-in
    names a stored function of the default database, and the server checks `EXECUTE` before it
    looks the function up. Without the privilege a missing function answered 1370 (C-1, run
    44505051940), indistinguishable from a present one; with it, 1305. `sys` is not used as the
    probe's database: its stored functions (`format_bytes`, `ps_thread_id`, ...) carry names that
    are built-ins on some servers only, so they would read as built-ins where they are not.
    `hv_catalog` does see `hv_catalog_probe` in `SHOW DATABASES` and `SCHEMATA` (an account
    sees every database it holds a privilege on): the snapshot generator reads only the four
    system schemas, and Task 23 asserts the probe database is absent from a snapshot. Note:
    `SELECT` on `mysql.*` includes the password hashes of `mysql.user` (and MariaDB's
    `global_priv`); R-M4-43 asks for it, and every account there is a throwaway test account.
  - `hv_fixture` (fix round 1, ruling I1) holds only `EXECUTE` on the database
    `hv_fixture_admin`, and signs in on `information_schema` (a sign-in that names a database
    needs a privilege on it: MySQL 8.4 `USE`; every account may use `information_schema`). Its two
    jobs run through `SQL SECURITY DEFINER` procedures there:
    - `set_global(name, value)`: `time_zone` only;
    - `create_user(user, password)`, `drop_user(user)`, `change_grant(grant, privilege, db,
      table, user)`: accounts matching `^hvm4_[a-z0-9_]{1,27}$`, databases matching
      `^hvm4_[a-z0-9_]{1,59}$` (or one of their tables), and 16 allowlisted privileges (no
      `GRANT OPTION`, no global privilege).

    Each procedure refuses anything else with `SIGNAL SQLSTATE '45000'` (error 1644) before it
    builds a statement; it quotes values with `QUOTE()` and accepts identifiers of `[a-z0-9_]`
    only; its parameters are `ascii` with `ascii_bin`, so `IN` and `REGEXP` are exact and
    case-sensitive. A name is also refused when it holds any character outside `[a-z0-9_]`
    (fix round 2: the pattern's `$` matches before a final newline). `CREATE USER`, `DROP USER`,
    `GRANT` and `REVOKE` are prepared (MySQL 8.4 "SQL Syntax Permitted in Prepared Statements";
    MariaDB ≥ 10.6.2 "all statements"; a stored procedure may use `PREPARE`). `set_global` runs
    a static `SET GLOBAL time_zone = p_value`: that MySQL list names `SET ROLE` only (fix round
    2).
  - The definer `hv_fixture_definer@localhost` is created `ACCOUNT LOCK` and can never sign in.
    Locking does not affect running stored programs that name it as `DEFINER` (MySQL 8.4
    "Account Locking"); MariaDB's lock refuses new client connections only ("Account
    Locking"). It holds `CREATE USER` (global), `ALL` on `hvm4\_%` databases `WITH GRANT
    OPTION` (a grantor must hold what it grants), and the global-variable privilege
    (`SYSTEM_VARIABLES_ADMIN` on MySQL, `SUPER` on MariaDB, which has no narrower one; chosen by
    `VERSION()` and prepared, since neither server parses the other's name). The procedures are
    the only way to use them. It also holds `EXECUTE` on `hv_fixture_admin` (fix round 2): a
    definer-context routine runs with its `DEFINER`'s privileges, and that account "must have
    the EXECUTE privilege" for the routine (MySQL 8.4 "Stored Object Access Control"). Root
    created the procedures, so `automatic_sp_privileges` gave `EXECUTE` to root, not to the
    definer, and every call failed with 1370 (CI run 44524750230, mysql80).
  - `hacivat_testkit::fixture_sql` spells the `CALL`s and refuses the same inputs first;
    `DockerTarget::as_test_account` signs in as a created `hvm4_*` account, so a grant is
    checked from that account's side (`SHOW GRANTS` for the current user needs no privilege).
  - Tests: `crates/core/hacivat-driver-mysql/tests/docker_m4_fixtures.rs` (CI's fresh stack;
    locally after C-2).

## m4-t05 — metadata sessions

M4 Task 5 (W1; R-M4-7, R-M4-29, R-M4-38, R-M4-46, U-6(e)). The bodies of T1c's
`hacivat_session::meta` seam. Security-sensitive; two independent reviews.

- **Three ways to read.** A `MetaConn` reads on its own connection, on the user's idle default
  session, or on a joined job session. `SessionManager::meta_conn` picks the way:
  - PostgreSQL, MySQL and MariaDB in multiple-session mode, and SQLite files, get their own
    connection.
  - Single-session profiles, SQLite `:memory:` and SQLite's `temp` schema
    (`MetaConnSpec.database == Some("temp")`, alg/02 HV-INTRO-08 step 4) read on the user's
    session. A separate connection would see another server session, another in-memory
    database or another `temp`.
  - Any other engine is `Unavailable`, and so is a spec that names another profile.
- **The lease of an own connection.**
  1. A token the next `close_all` cancels, taken first.
  2. A slot of the per-database cap (`MetaPools`: 1 by default, `set_meta_pool_size` up to
     `META_POOL_MAX` = 3).
  3. A budget permit at `Priority::Introspection` through the manager's gate, so `close_all`
     ends the wait. SQLite's reader takes none: it is a separate read-only reader and does not
     count against SQLite's budget of 1 (U-6(e)).
  4. A headless `Purpose::Probe` connect for `Department::Introspection` with
     `application_name = "Hacivat (metadata)"` and the spec's database. The connect is
     read-only and goes through the manager's overlay. It is never dropped half-way.

  A watcher task closes the connection when the `MetaConn` drops or the profile disconnects,
  and only then gives back the permit and the slot. A connection opened after the token was
  cancelled is closed at once (`Unavailable`). The pool has no idle parking: a `MetaConn` holds
  its slot for its lifetime, so the engine (Task 15) drops it between tasks.
- **Named exception in `session/pool.rs` (block `// ## m4-t05-meta`).**
  - `connect_live` became a wrapper of `connect_live_as`, which applies a profile adjustment
    before the connect. `same_destination` ignores the database and `application_name`, so the
    overlay's secrets still apply.
  - New `pub(crate)` accessors: `meta_runtime`, `meta_profile`, `meta_manager`, `meta_pools`,
    `meta_single`, `meta_closed_token`, `meta_permit`, `meta_connect`, `meta_driver`.
  - One new field, `meta: MetaPools`.
- **Server enforcement per engine.** The set-up runs at connect and after every reconnect.
  - PostgreSQL: `SET statement_timeout = <ms>`; the read-only connect already sets
    `default_transaction_read_only`. A snapshot is `BEGIN ISOLATION LEVEL REPEATABLE READ
    READ ONLY`, then `SET LOCAL search_path = pg_catalog, pg_temp` (R-M4-46).
  - MySQL: `SET NAMES utf8mb4` (fix round 1, I3-A, the T4 carry), `SET SESSION TRANSACTION
    READ ONLY`, `SET time_zone = '+00:00'`, `SET SESSION max_execution_time = <ms>` (SELECTs
    only).
  - MariaDB: the same, with `SET SESSION max_statement_time = <s.mmm>`.
  - MySQL and MariaDB, before every snapshot, one probe: the session's read-only variable must
    read `1`, and `character_set_client`, `character_set_connection` and
    `character_set_results` must read `utf8mb4` (an `init_connect` or
    `character_set_client_handshake = OFF` can override the handshake's request; GBK would let
    a lead byte break T17's backtick quoting). Otherwise `ReadOnlyNotEnforced`, and nothing
    starts. Then `SET TRANSACTION ISOLATION LEVEL REPEATABLE READ` (fix round 2, R-W1-13: the
    consistent snapshot needs REPEATABLE READ whatever the session's isolation, and the
    statement covers this one transaction only) and `START TRANSACTION WITH CONSISTENT
    SNAPSHOT, READ ONLY`. The variable is
    `@@session.transaction_read_only`; MariaDB before 11.1 has only `@@session.tx_read_only`.
    MariaDB documents `transaction_read_only` as "Introduced: MariaDB 11.1", and `tx_read_only`
    as "Deprecated: MariaDB 11.1". The gate reads the version the server reported at connect.
  - No `group_concat_max_len`.
  - SQLite: the main file is opened `SQLITE_OPEN_READ_ONLY` (the flag form of `mode=ro`)
    straight through the registered driver, with `DriverConnect.read_only = false`. So there is
    no user-facing authorizer (R-M4-38), and `BEGIN` and `pragma_table_list` work. A snapshot is
    a deferred `BEGIN`. `MetaConn::attach_read_only(schema, file)` runs `ATTACH DATABASE ? AS ?`
    with binds, outside a snapshot. SQLite opens an attached file with the main file's flags,
    so it is read-only too; the driver does not set `SQLITE_OPEN_URI`, so a `file:…?mode=rw`
    name is a plain path. Tested: `CREATE TABLE aux.u` and `INSERT INTO aux.t` answer
    `SQLITE_READONLY`; a URI asking for `rw` and a missing file are refused, and no file is
    created.
  - Review A M8: "read-only" does not mean nothing is ever written. The reader's own private
    `temp` schema (and an attached `:memory:` database) accepts a table. Neither is persisted,
    and both die with the connection.
  - Every `BEGIN` must leave the connection `InTx`, and every `COMMIT` must leave it `Idle`;
    otherwise `ReadOnlyNotEnforced`, and the connection is dropped.
- **Reads on an own connection.**
  - A read is one typed query with binds (`Protocol::Extended`, not suspendable, the cell cap
    off). One result set is kept; the extended protocol and the SQLite driver refuse a second
    statement.
  - Fix round 2 (review B R-M3; round 1 had a first-keyword check only): `meta::check_own_text`
    runs the same token guard as the session paths (the read allowlist below), in the lexer
    contexts of the connection's engine, before anything is sent.
    - One addition, on SQLite only: a reading `PRAGMA` (no `=` token in it). That connection
      is opened read-only, and T18 reads `schema_version` and the built-in lists through
      pragmas. A setting pragma (`PRAGMA writable_schema = ON`) is refused.
    - Writes, locks and side-effect functions never reach an own connection, so a pack that
      called `pg_advisory_lock` or `set_config(…, false)` cannot leave a lock or a setting on
      it past `COMMIT`.
    - The server's read-only enforcement remains the guard behind it.
  - `SnapshotTxn::rows_unguarded` skips the token guard on an own connection only.
    - The Docker tests use it to prove that the **server** refuses writes (`25006`, `1792`,
      `SQLITE_READONLY`) and enforces the statement timeout and the XID canary, whose probes
      name denied functions.
    - Fix round 3: it exists only under `cfg(all(debug_assertions, feature =
      "test-support"))`. Only dev-dependencies enable `test-support`: `hacivat-exec`'s, and
      `hacivat-app`'s self dev-dependency. `cargo tree -e normal,features` shows only `default`
      for `hacivat`, `hacivat-app`, `hacivat-exec` and `hacivat-introspect`, so no product
      build has it, debug or release.
    - It still takes only a `MetaQuery`, which only packs and tests can build.
    - `tests/meta_conn.rs::rows_unguarded_is_named_only_in_tests` fails if any file outside a
      `tests/` directory (but its definition in `meta.rs`) names it.
    - The tests reach it through `cfg(feature = "test-support")`. `cargo test --workspace` and
      the default Docker run (`hacivat-exec` in the same invocation) enable the feature. A run
      of `-p hacivat-session` alone skips the engine-side checks in `meta_conn` and the hostile
      files; the guard-side checks still run. In that run, `docker_meta_conn`'s probes fail
      loudly, never silently.
    - A self dev-dependency on `hacivat-session` with `test-support` (the `hacivat-app`
      precedent) would turn the feature on for every run of this crate's tests. That needs a
      manifest edit, which is T1a's (NEEDS_CONTEXT in the report).
  - Values come back as text: text, JSON and XML as sent; bytes as UTF-8 when they are; any
    other value as `valfmt::raw_text` writes it, for the connection's engine. A cut value is
    `Unavailable` (it cannot happen with the cap off).
  - Errors map to:
    - `ConnectionLost`: an I/O, protocol, TLS or timeout error, or a server error that ends the
      connection (`recovery::connection_ending`);
    - `Timeout`: PostgreSQL `57014` (a metadata connection is never cancelled otherwise),
      MySQL 3024, MariaDB 1969;
    - `Server` with the server's message: any other server error.
  - A lost connection is dropped. Nothing is retried inside a snapshot. The next
    `begin_snapshot` connects again and runs the set-up and the MySQL assertion again.
  - Fix round 1 (review A M5): after every read the transaction must still be open. A MySQL
    deadlock or `innodb_rollback_on_timeout` ends it silently; the read then answers
    `ConnectionLost` and the connection is dropped, so the snapshot is never read on in
    autocommit.
  - Fix round 1 (review B I4-B): a snapshot dropped without a commit is rolled back at once.
    `SnapshotTxn`'s drop spawns the `ROLLBACK` on the manager's runtime, so no read
    transaction, and no lock (SQLite's SHARED lock, PostgreSQL's xmin and `AccessShareLock`s,
    MySQL's read view and metadata locks) outlives it while the `MetaConn` lives on.
    - The connection, its open snapshot and an in-flight mark share one locked slot. The
      spawned rollback acts only if that snapshot is still the open one, so a later
      `begin_snapshot` that took the connection first is never rolled back.
    - A snapshot whose statement was cut short, or whose rollback fails, closes the connection
      instead.
    - Tested: the reviewer's SQLite case. The user's `INSERT` commits in milliseconds, not after
      the 5 s busy timeout.
  - A begin that was cut short (the driver reports a transaction) is rolled back by the next
    `begin_snapshot`. A read whose future was dropped mid-statement discards the connection.
  - Fix round 1 (review A M3): the per-database cap keys a spec without a database by the
    profile's database, so `None` and the profile's name share one slot.
- **Reads on a session: `Request::MetaRead`** (fix round 1, ruling R-W1-9; review A C1, I1,
  I4; review B C1, I1, I2, M3, M5).
  - **The defect.** A read on the user's session was an ordinary user `Request::Run` with
    verdict `Unknown`. Smart mode began the user's transaction for it, and so did Manual mode
    (the production default). A request queued before it could open a transaction the read
    then rode, and the read moved the console's run context (`ContextChanged`).
  - **The request.** A dedicated request, `Request::MetaRead(MetaRead)`. `MetaRead`'s fields
    are crate-private, so only `crate::meta` builds one.
  - **When the actor takes it.** `Core::handle` takes it in the same step that runs it, next to
    the existing `ContextChanged` refusal (`Core::meta_read`, in `meta.rs`). It never passes
    through `handle_request`, the user run path, the transaction modes, the verdicts, the
    read-only guard, the history or the activity.
    - `changes_run_context` answers `false` for it, so the run context is never marked stale.
    - `is_activity` and `is_retryable` answer `false`.
    - `may_open_tx` answers `false`: Hacivat's own read transaction loses nothing of the
      user's.
  - **The user's session.** The read runs only when all of these hold; otherwise the actor
    refuses with `Tx(InProgress)` (`Busy`) and sends nothing:
    - the transaction is idle, both in the session's state and in the driver's status;
    - no cursor is open;
    - MySQL: no `LOCK TABLES` is held, and the driver reports `autocommit` on (Manual mode, or
      a user's `SET autocommit = 0`, turns it off);
    - MySQL: the three character sets are `utf8mb4` (`ReadOnlyDenied(Protocol)`, mapped to
      `ReadOnlyNotEnforced`, otherwise).

    The read then runs inside Hacivat's own read-only transaction, rolled back in the same step:
    - PostgreSQL: `BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY`, `SET LOCAL search_path =
      pg_catalog, pg_temp`, `SET LOCAL statement_timeout = <ms>`, the read, `ROLLBACK`. This
      also closes review B I2 (no server-side read-only and no pinned path) and review A M7 (no
      statement timeout).
    - MySQL and MariaDB: `SET TRANSACTION ISOLATION LEVEL REPEATABLE READ` (fix round 2), then
      `START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY`, the read, `ROLLBACK`. The
      session-level read-only setting is never changed, and MySQL applies no statement timeout
      to the user's session (carry below).
    - **Known limit (ruling R-W1-13, review B R-M2).** A `SET TRANSACTION` without `SESSION` or
      `GLOBAL` applies to the session's next transaction only. When the user leaves one pending
      (say, `SET TRANSACTION ISOLATION LEVEL SERIALIZABLE`, run before their next
      `START TRANSACTION`), Hacivat's read transaction takes the next-transaction slot, and the
      user's next transaction runs at the session's isolation instead. Hacivat cannot see a
      pending one-shot setting: the server keeps no variable for it.
      - Before fix round 2, the read also inherited the session's isolation; under SERIALIZABLE,
        `WITH CONSISTENT SNAPSHOT` is ignored and plain reads take shared locks.
      - Fix round 2 sends `SET TRANSACTION ISOLATION LEVEL REPEATABLE READ` first. That
        statement is scoped to Hacivat's own transaction, so the read always runs at REPEATABLE
        READ with a consistent snapshot and no shared locks. It does not make the limit worse:
        a pending one-shot setting is consumed by the next `START TRANSACTION` either way. The
        Docker matrix does not exercise the one-shot case.
    - SQLite: a deferred `BEGIN`, the read, `ROLLBACK`. A read-only profile's connection
      refuses `BEGIN` (its authorizer, F7) and its engine is read-only already
      (`SQLITE_OPEN_READ_ONLY`, `query_only`), so the read runs there alone.
    - If the rollback fails, or the connection is not idle afterwards, the session is marked
      broken (closed and recovered by the actor), so no user statement ever runs inside a
      transaction of Hacivat's.
    - A read answers `Busy` when its condition fails; it is never queued again.
  - **The joined path.** The read runs only while the session was spawned as a
    `Job(DdlApply | DriftCheck)` (`Core::meta_joinable`) and is inside its transaction, with no
    cursor. Otherwise the actor answers `Tx(Unsupported)` (`NotJoinable`) and sends nothing.
    Nothing but the read is sent.
    - The kind decides that the transaction is Hacivat's, not `TxState::owner` (review A M9): a
      job begins its transaction with its own statements.
    - A failed joined read on PostgreSQL aborts the job's transaction (`25P02`); the apply then
      rolls back (review B M4).
  - `SnapshotTxn::commit` on a session sends nothing: each read is its own step.
  - Acquisition is unchanged. It waits while the default session runs a request; it answers
    `Busy` while the session holds a transaction or a cursor (alg/02 HV-INTRO-01 edge 10), and
    `Unavailable` when there is no default session. `begin_snapshot` and `rows` check again,
    for a fast answer; the actor decides.
  - **Named exceptions** (fenced `// ## m4-t05-meta`):
    - `session/mod.rs`: the `Request::MetaRead` variant and the `MetaRead` struct.
    - `session/actor.rs`:
      - the `meta_joinable` computation in `spawn_supervised`, and its `Core` field and
        initializer;
      - the dispatch in `Core::handle`;
      - the `handle_plain`, `is_activity` and `is_retryable` arms.
    - `session/run_context.rs`: the `changes_run_context` arm.
- **Joined connections (R-M4-29).**
  - `MetaConn::join(&SessionHandle)` accepts only a usable `Job(_, DdlApply | DriftCheck)`
    session inside a transaction (`TxStatus::InTx`); the actor checks again when it takes each
    read.
  - It refuses `Console`, `Editor`, `Introspection`, `Service`, `Job(Export | Import)` and a job
    outside a transaction with `NotJoinable`.
  - The SQLite writer under an M7 apply has no seam yet, so it is refused too. M7 adds it.
  - `begin_snapshot` and `commit` send nothing.
  - `rows` refuses a query that is not `joinable` (`NotJoinable`) before submitting it; the
    actor then applies the allowlist below (`RefusedText`) before anything is sent.
  - A joined `MetaConn` reports `DbmsKind::Unknown`: a `SessionHandle` does not carry its
    engine, and the caller (Task 15b) knows the profile's. The actor checks the text with its
    own engine.
- **The read allowlist (`meta::check_read_text_for(sql, engine)`; fix round 1, I2-A/I3-B).**
  - **Where it runs.** It is the carries' primary guard on the two session paths (the
    check-deps token rule is defence in depth, R-W0-2). The actor applies it with its own
    engine, so it covers both the joined path and the user's session.
  - **How it reads.** It works on tokens of the project's lexer (`sql-lexer`), not on string
    scanning.
    - **One reading per server setting.** A text is lexed in every lexer context its engine
      can be in, and every context must accept it:
      - PostgreSQL 14, 15 and 16 profiles, each with `standard_conforming_strings` on and off;
      - MySQL and MariaDB with the default `sql_mode`, with `NO_BACKSLASH_ESCAPES` and with
        `ANSI_QUOTES`;
      - SQLite.

      An unknown engine takes all of them (`check_read_text`).
    - **What that handles.** PostgreSQL ends a `--` comment at `\r` and MySQL does not;
      PostgreSQL nests block comments; dollar quotes; `1INTO`. All are read by the lexer
      itself.
  - **The rules.** A text is accepted only when all of these hold:
    - it has no control character but `\n` and `\t` (so `\r`, vertical tab and C1 controls
      are refused before lexing; packs are LF-normalized);
    - fix round 2: it has no space character but ASCII's (no NBSP, no U+2028) and no
      invisible format character (zero-width spaces and joiners, the word joiner, the BOM, the
      soft hyphen). Engines read them as name characters, and packs never hold them;
    - it has no MySQL executable comment (`/*!`, `/*M!`), and no `;` but one at the very end
      (a raw check, before lexing);
    - it lexes without an error, and has no unknown, client-command or executable-comment
      token;
    - fix round 2 (review A I5): it has no PostgreSQL `U&"…"` identifier at all. Its escapes
      can spell any name (`U&"\006Eextval"`), so the token is refused outright, never decoded.
      The word `UESCAPE` is refused with it;
    - its first significant token is a word, `SELECT`, `WITH`, `SHOW`, `TABLE` or `VALUES`;
    - fix round 2: no word or quoted name holds a non-ASCII character. Pack text names catalog
      objects in ASCII, and user names travel as binds, so such a name is a lookalike
      (`nеxtval` with a Cyrillic `е`) or glued to an invisible character;
    - no word, and no quoted name, is one of:
      - `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `INTO`, `COPY`, `CALL`, `PREPARE`, `DECLARE`,
        `EXECUTE`, `UESCAPE`;
      - the functions `set_config`, `nextval`, `setval`, `lastval`, `pg_notify`, `GET_LOCK`,
        `RELEASE_ALL_LOCKS`, `SLEEP`, `BENCHMARK`, `pg_terminate_backend`,
        `pg_cancel_backend`, `pg_sleep`, `pg_promote`, `pg_reload_conf` and SQLite's
        `load_extension`;
      - a name starting with `pg_advisory`, `pg_try_advisory`, `lo_`, `dblink`,
        `txid_current`, `pg_current_xact_id` or `RELEASE_LOCK`;
    - fix round 2 (review A minor, review B R-M1), the pattern rule for PostgreSQL's
      administration families: no name starting with any of these is **called** (followed by
      `(`):
      - `pg_stat_reset`, `pg_switch_`, `pg_reload_`, `pg_rotate_`;
      - `pg_create_`, `pg_drop_`, `pg_copy_`, `pg_replication_`, `pg_logical_` (replication
        slots and origins, restore points, logical messages and decoding);
      - `pg_log_`, `pg_backup_`, `pg_wal_replay_`, `pg_file_`, `pg_import_`, `pg_promote`.

      A call is the rule, so the catalog views of the same families stay readable:
      `pg_replication_slots`, `pg_replication_origin_status`, `pg_file_settings`;
    - no `FOR` is followed by `UPDATE`, `SHARE`, `KEY` or `NO`, and no `LOCK` by `IN`;
    - fix round 2: no MariaDB `NEXT VALUE FOR` or `PREVIOUS VALUE FOR`, and no MySQL
      `LAST_INSERT_ID(…)` with an argument (it sets the session's value; `LAST_INSERT_ID()`
      only reads it);
    - no `:=` (also `@x :=`).
  - Accepted as harmless (reviews' probes): `IS_USED_LOCK` (it only reads), MySQL optimizer
    hints (`/*+ … */`, one statement's scope), and a PostgreSQL nested comment that hides a
    word (the server reads one comment).
  - A denylist of first keywords would miss PostgreSQL `END`/`ABORT`, MySQL `XA` and `PREPARE
    TRANSACTION`.
  - SQLite `PRAGMA` statements are refused on the session paths, so `temp` and `:memory:`
    sections use the table-valued `pragma_*` forms. The own reader takes a reading `PRAGMA`
    (above).
  - Joinable and user-session sections must not hold the refused words even in a literal, and
    bind such values instead.
  - Packs are trusted text, so this is defence in depth against a pack mistake. Function side
    effects outside the lists stay the pack lint's (carry).
- **`MetaConn::offline`** stays inert: `Via::Offline` holds no connection, and every read,
  snapshot and attach answers `Unavailable`.
- **Carries.**
  - T15: drop a `MetaConn` at the end of each task, or give its slot to a higher-priority
    waiter (review A M2): a `MetaConn` holds its budget slot for its lifetime.
  - T4/T16/T17: a pack lint for joinable functions (T4 is doing it).
  - T17: MySQL reads on a single-session user's session have no statement timeout. A
    `MAX_EXECUTION_TIME` optimizer hint in the pack text would add one.
  - Review B M2: a reset (`DISCARD ALL`, `COM_RESET_CONNECTION` plus the set-up) of an own
    connection after a snapshot ends with an error is not done. Since fix round 2 the token
    guard keeps the known side-effect functions off the own connection too. Functions outside
    the lists stay the pack lint's (an allowlist of the catalog functions packs may call;
    review A minor, review B R-M1).
- **Tests.**
  - `crates/core/hacivat-session/tests/meta_conn.rs`: fakes, plus SQLite on real files.
  - `crates/core/hacivat-session/tests/hostile_t05_review_a.rs` and `hostile_t05_review_b.rs`:
    the two reviews' hostile tests, flipped to assert the fixes.
  - `crates/core/hacivat-session/tests/docker_meta_conn.rs`: `#[ignore = "docker"]`, run on
    CI's fresh stack. It covers:
    - no XID (`#pg-canary`);
    - DML and DDL refused per engine;
    - the MySQL/MariaDB read-only session and `utf8mb4` character sets, restored after a
      reconnect;
    - a single-session PostgreSQL read inside Hacivat's read-only transaction.
  - The MariaDB DDL code per server comes from that run (`mariadb_meta_session_refuses_ddl`
    prints it); ver/01 never ran it on MariaDB.

## m5-t49 — the schema probe follows SQLite `ATTACH` and `DETACH`

A named exception of M5 Task 49 (the decision is ADR 0008 `## m5-t49`): `ATTACH` and `DETACH`
join the first keywords after which the actor probes the session's schema context again
(`session::schema::needs_schema_reprobe`), so a SQLite session's `SchemaCtx::search_path`
(`PRAGMA database_list`, `seq` order: SQLite's search order after `temp` and `main`) follows
them without a reconnect. No PostgreSQL, MySQL or MariaDB statement starts with either word;
one that did would cost one probe. The probe itself is unchanged (still values only, at most
`SCHEMA_PROBE_MAX_ROWS` rows).
