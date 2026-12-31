# Audit of `e24cad6` · store implement phase D of step S1

Commit of 2026-12-25, range `e24cad6^..e24cad6`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 2 Low

SQL statements become row changes that carry the values they used, and a comparison with plain fdb covers many random statements.

An SQL step after another step runs in a trial transaction that writes to the log of fdb. This has effects that a preview must not have (F-001). F-002 tests a case that matters for two devices and is not covered anywhere.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A preview writes to the log of fdb | `crates/frt-store/src/writer.rs:405` |
| F-002 | Medium | No test for values that only a subquery uses | `crates/frt-store/src/statement_tests.rs:282` |
| F-003 | Low | A full database is reported as an internal error in the trial | `crates/frt-store/src/writer.rs:303` |
| F-004 | Low | The random statements avoid the one conversion that is known to lose data | `crates/frt-sim/src/statements.rs:703` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store+glue` | `crates/frt-sim/src/apps.rs` (75)<br>`crates/frt-sim/src/main.rs` (20)<br>`crates/frt-sim/src/script.rs` (2)<br>`crates/frt-sim/src/statements.rs` (1443)<br>`crates/frt-store/src/app.rs` (291)<br>`crates/frt-store/src/batch.rs` (196)<br>`crates/frt-store/src/deep.rs` (22)<br>`crates/frt-store/src/errors.rs` (6)<br>`crates/frt-store/src/grant.rs` (7)<br>`crates/frt-store/src/lib.rs` (4)<br>`crates/frt-store/src/own.rs` (24)<br>`crates/frt-store/src/query_tests.rs` (2)<br>`crates/frt-store/src/statement.rs` (743)<br>`crates/frt-store/src/statement_tests.rs` (872)<br>`crates/frt-store/src/store.rs` (21)<br>`crates/frt-store/src/write_tests.rs` (77)<br>`crates/frt-store/src/writer.rs` (324)<br>`Cargo.toml` (5) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (30) | claims and pins |
| `sub:docs` (low risk) | `plans/store_s1_plan.md` (9)<br>`plans/store_s1_results.md` (50)<br>`specs/frt_store.md` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s1_plan.md, section 8 "D", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Statement parsed at install and turned into a SELECT; only that is prepared; app statements never run | `sub:frt-sim+frt-store+glue` | Met | — | frt-store/src/statement.rs:95-111, app.rs:414-429, app.rs:617-622 (only the generated query is prepared) |
| R-02 | `set` only for changed values, rows without change give no step; `add` for c=c+x / c-x whole numbers if c is used nowhere else; `expect` = old values of all columns in WHERE and SET except add-only ones; NULL counter goes into expect | `sub:frt-sim+frt-store+glue` | Met | F-002 | statement.rs:114-177, 345-371; test gap C |
| R-03 | DELETE, INSERT..SELECT, INSERT..VALUES; the store fills in defaults | `sub:frt-sim+frt-store+glue` | Met | — | statement.rs:383-481, batch.rs:413 |
| R-04 | Refused at install with reason: MERGE, TRUNCATE, ON CONFLICT, UPDATE..FROM, DELETE..USING, WITH, RETURNING, key columns, views, several statements; warning for conditions on other rows | `sub:frt-sim+frt-store+glue` | Met | — | statement.rs:102-110, 288-396, 417-431; warning 682, app.rs:233 |
| R-05 | Stop after 10,000 rows, 32 MB or 0.5 s -> TooLarge/Timeout, nothing written | `sub:frt-sim+frt-store+glue` | Met | — | app.rs:690-719, writer.rs:416-421 |
| R-06 | Later steps see earlier ones via a transaction in the app's session that is always rolled back | `sub:frt-sim+frt-store+glue` | Met | — | writer.rs:403-415, app.rs:608-646 (rollback traced on query error, timeout, apply error and TooLarge; session replaced if ROLLBACK fails) |
| R-07 | Preview = steps 1-7, on the writer after all waiting changes, uses the app's turn, leaves files unchanged | `sub:frt-sim+frt-store+glue` | Partial | F-001 | order and turn OK; files do change with larger data |
| R-08 | Exit check: 100,000 random statements against fdb as reference; 10,000 with a differing second device | `sub:frt-sim+frt-store+glue` | Partial | F-002, F-004 | generator omits subqueries and one known difference; claimed run counts not reproduced (no runs allowed) |

## 4. Canonical findings

### F-001 · Medium · A preview writes to the log of fdb

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-store+glue` / R-07
- **Location:** `crates/frt-store/src/writer.rs:405`

**Issue.** An SQL step after another step runs in a trial transaction that writes to fdb's log.
(1) Preview `[insert with 2 MB of text, UPDATE statement]`: `wal.log` grows, although plan and results say Preview leaves the files as they are. Many small Previews do the same once 1 MiB of log is pending.
(2) An app already at `app_bytes`, or a database at the app share, sends `[large row step, SQL step]`. The rows are logged first and `Full` is checked afterwards. Each refused batch can log up to the batch's row limit (32 MB). That growth is not in the app's used bytes or `room.unmeasured`, and it can use the 10% kept for other devices.

**Evidence.** writer.rs:405 `apply` (no size check) → 415 `compute` → app.rs:630 BEGIN → 631 `apply_zset` → fdb a8cb808 src/btree/mod.rs:1001-1014 `append_wal` → src/wal/manager.rs:359-368 writes pending bytes to the file at `auto_flush_bytes` (1 MiB, 51-56). ROLLBACK appends `TxnAbort` the same way (src/mvcc/txn.rs ~414).

All places: crates/frt-store/src/writer.rs:405-415 (Full check only at 433-442); app.rs:630-638

**Fix.** Do the app-bytes and `has_room` checks on the intermediate result before the trial, and count the logged bytes. Correct the "files unchanged" claim to "no committed change".

**Test.** Preview of a 2 MB row step + SQL step, comparing files; and an app at its limit repeating such a batch while log size stays bounded.

**At HEAD.** Still present (crates/frt-store/src/writer.rs:536-546, checks at 570-583; app.rs:872-882). Housekeeping checkpoints now shrink the log later, and turns are charged by time.

### F-002 · Medium · No test for values that only a subquery uses

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-store+glue` / R-02, R-08
- **Location:** `crates/frt-store/src/statement_tests.rs:282`

**Issue.** No fixed or random test checks `expect` for a column used only inside a subquery, e.g. `UPDATE tasks SET done = true WHERE EXISTS (SELECT 1 FROM lists l WHERE l.id = tasks.list)`. The code is right today. If name collection at statement.rs:687-695 were limited to depth 0 (as the OVER check at 696 is), `list` would silently leave `expect`, and a concurrent change of it on another device would be missed with every test passing. The only UPDATE subquery is a memory-limit test (statement_tests.rs:728).

**Evidence.** The simulator cannot use fdb as reference here: fdb binds UPDATE/DELETE expressions with `SCALAR_ONLY` (crates/fdb-query/src/sql/binder/query.rs:13), which refuses subqueries.

All places: crates/frt-store/src/statement_tests.rs:282-371; crates/frt-sim/src/statements.rs (generator)

**Fix.** Add fixed tests with correlated subqueries in SET and WHERE.

**Test.** Assert the exact `expect` list for EXISTS, IN and a scalar subquery, with and without alias.

**At HEAD.** Still present by text search of statement_tests.rs and frt-sim/src (only statement_tests.rs:734, the memory test)

### F-003 · Low · A full database is reported as an internal error in the trial

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-sim+frt-store+glue` / —
- **Location:** `crates/frt-store/src/writer.rs:303`

**Issue.** When sync has filled the database past fdb's writable limit, `[row step, SQL step]` fails in the trial with `DatabaseFull`. The app gets `Err(Internal)`, not `Rejected(Full)` as on the save path (writer.rs:332).

**Evidence.** app.rs:631 → `Failure::Running` → `Refusal::App` → `answer()` maps DatabaseFull to Internal → writer.rs:310-313 `Err(other)`.

All places: crates/frt-store/src/writer.rs:303-313

**Fix.** Map `DatabaseFull` to `Reject::Full` there.

**Test.** Small `max_database_bytes`, fill through the sync path, submit `[insert, SQL]`, expect Full.

**At HEAD.** Fixed (writer.rs:404-406)

### F-004 · Low · The random statements avoid the one conversion that is known to lose data

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:frt-sim+frt-store+glue` / R-08
- **Location:** `crates/frt-sim/src/statements.rs:703`

**Issue.** The generator casts every INSERT..SELECT expression because fdb types a bare `$1` as VARCHAR and converts through text, while the store casts the value directly. So `INSERT INTO t (id, n) SELECT $1, $2` with Float64 1.5 for a BIGINT column should fail in fdb and store a whole number here. The comment in the code knows this difference, but the results' list "The runs accept only these differences" (plans/store_s1_results.md:156-164) omits it.

**Evidence.** statement.rs:459 `SELECT CAST(c0 ..) FROM ({source})` → fdb fuses the projections (opt/rewrite.rs, `can_fuse`) → CAST of the parameter itself.

All places: crates/frt-sim/src/statements.rs:703-717

**Fix.** Document the difference, or require an explicit cast at install.

**Test.** Uncast parameters into each column type, with the expected result stated.

**At HEAD.** Still present (crates/frt-sim/src/statements.rs:766-782); results table not rechecked

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sim+frt-store+glue`: F-001 (A preview writes to the log of fdb); F-003 (A full database is reported as an internal error in the trial)
- `dom:testing`: F-002 (No test for values that only a subquery uses); F-004 (The random statements avoid the one conversion that is known to lose data)

## 6. High-leverage tests to add

1. Preview and refused batches with 1-32 MB of row steps before an SQL step: compare files, log size and free room before and after.
2. Property test for `expect`: random WHERE/SET with nested correlated subqueries; every target column named at any depth must be in `expect` or be the `add` column. Then change one such column on a second device and require a conflict.
3. INSERT..SELECT and VALUES with uncast parameters of every type into every column type, against a documented table of results.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Everything here is from reading. No build, test or simulation was run, so A's log growth was not measured.
- The claimed 125,053 statements and 15,237 second-device changes (results, section D) could not be confirmed.
- Whether fdb limits log size by itself at this commit; I found no size trigger.
- `INSERT INTO t (..) (WITH a AS (..) SELECT ..)`: only a top-level `source.with` is refused (statement.rs:429), so a parenthesised WITH may be accepted against R-04. Parse shape not confirmed; looks harmless.
- sqlparser's printing of some quoted strings (`'a''''b'`) may make `check_complete` refuse valid text; parse time for hostile nesting at install not measured.
- Whether functions outside the generator (POWER, ROUND, LOG, bitwise, arrays) give identical results in a query and in fdb's own UPDATE.
- For batches of several statements the simulator accepts fdb-only errors with a partial reason check (frt-sim/src/statements.rs:1207-1246, 1293-1300). The results disclose this, so it is not a finding.
