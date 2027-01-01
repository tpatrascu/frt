# Audit of `e24cad6` · store implement phase D of step S1

Commit of 2026-12-25, range `e24cad6^..e24cad6`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 5 Medium, 4 Low

The commit lets an app register `INSERT`, `UPDATE` and `DELETE` statements. The store turns each one into a query of its own and then into steps by key, and it adds `Preview`. This works, and the store never runs the text of an app as a statement that writes. Three defects can lead to wrong rows in special cases: an `INSERT ... SELECT *` can put values into the wrong columns after a change of rights (F-001), an assignment that changes nothing here disappears without a check (F-002), and a repeated batch can run after later ones (F-003). A preview can also write to the log of fdb (F-004), and the random statements do not cover subqueries (F-005). Today F-006 and F-008 are fixed, and all others are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | `INSERT ... SELECT *` can fill the wrong columns after a change of rights | `crates/frt-store/src/app.rs:617` |
| F-002 | Medium | An assignment without an effect here is lost, and no device notices | `crates/frt-store/src/statement.rs:164` |
| F-003 | Medium | A repeated batch that found nothing can run after later batches | `crates/frt-store/src/writer.rs:367` |
| F-004 | Medium | Previews and refused batches can write large amounts to the log | `crates/frt-store/src/writer.rs:405` |
| F-005 | Medium | No test covers `expect` for subqueries or the rows after a merge | `crates/frt-sim/src/statements.rs:259` |
| F-006 | Low | A preview does not use the turn of its app | `crates/frt-store/src/writer.rs:78` |
| F-007 | Low | Large earlier steps exceed the memory that is meant for the query | `crates/frt-store/src/app.rs:593` |
| F-008 | Low | A full database gives an internal error if a statement follows a step | `crates/frt-store/src/writer.rs:310` |
| F-009 | Low | The list of differences to fdb leaves out a known one | `plans/store_s1_results.md:156` |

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
| R-01 | Statement parsed at install and turned into a SELECT; only that is prepared; app statements never run | `sub:frt-sim+frt-store+glue` | Met | — | crates/frt-store/src/statement.rs:95-111 and 206 (everything is parsed and compared with the rebuilt text), crates/frt-store/src/app.rs:414-429 and 617-622 (only the query of the store is prepared) |
| R-02 | `set` only for changed values, rows without change give no step; `add` for c=c+x / c-x whole numbers if c is used nowhere else; `expect` = old values of all columns in WHERE and SET except add-only ones; NULL counter goes into expect | `sub:frt-sim+frt-store+glue` | Partial | F-002, F-005 | crates/frt-store/src/statement.rs:114-177: `set`, `add`, `expect` and the counter with `NULL` work as planned, but an assigned column without a change is neither in `set` nor in `expect` |
| R-03 | DELETE, INSERT..SELECT, INSERT..VALUES; the store fills in defaults | `sub:frt-sim+frt-store+glue` | Partial | F-001 | crates/frt-store/src/statement.rs:383-481: all three forms work, but after a change of rights the number of columns is not checked |
| R-04 | Refused at install with reason: MERGE, TRUNCATE, ON CONFLICT, UPDATE..FROM, DELETE..USING, WITH, RETURNING, key columns, views, several statements; warning for conditions on other rows | `sub:frt-sim+frt-store+glue` | Met | — | crates/frt-store/src/statement.rs:95-111, 320-431; the warning comes from `reads_others` at 682 and `App::unchecked_statements` at crates/frt-store/src/app.rs:233 |
| R-05 | Stop after 10,000 rows, 32 MB or 0.5 s -> TooLarge/Timeout, nothing written | `sub:frt-sim+frt-store+glue` | Met | F-004, F-007 | crates/frt-store/src/app.rs:690-719, crates/frt-store/src/writer.rs:416-422: no row is saved. The log can still grow, and a batch can be refused below 32 MB |
| R-06 | Later steps see earlier ones via a transaction in the app's session that is always rolled back | `sub:frt-sim+frt-store+glue` | Met | — | crates/frt-store/src/writer.rs:403-415, crates/frt-store/src/app.rs:624-645, crates/frt-store/src/own.rs:323-329; a failed `ROLLBACK` replaces the session |
| R-07 | Preview = steps 1-7, on the writer after all waiting changes, uses the app's turn, leaves files unchanged | `sub:frt-sim+frt-store+glue` | Partial | F-004, F-006 | crates/frt-store/src/writer.rs:76-80 and 214: previews come last, but they have a turn of their own, and with larger rows the files change |
| R-08 | Exit check: 100,000 random statements against fdb as reference; 10,000 with a differing second device | `sub:frt-sim+frt-store+glue` | Partial | F-005, F-009 | crates/frt-sim/src/statements.rs: the comparison exists, but it leaves out subqueries and one known difference. The results report 125,053 statements and 15,237 changes on a second device. I did not repeat the runs |

## 4. Canonical findings

### F-001 · Medium · `INSERT ... SELECT *` can fill the wrong columns after a change of rights

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-store+glue` / R-03
- **Location:** `crates/frt-store/src/app.rs:617`

**Issue.** The store checks only when an app is opened that the query of an `INSERT ... SELECT` has as many columns as the `INSERT` names. After a change of rights, the writer compiles the statement again but does not repeat this check.
1. An app has the statement `INSERT INTO t (space, id, a, b) SELECT * FROM u`. It may read exactly four columns of `u`.
2. `Store::change_grant` gives it one more column of `u`, which stands before the last one. The app goes on running, as the function promises.
3. `*` now has five columns. The query of the store names only the first four of them, and fdb allows that.
4. All values after the new column move by one place. If the types can be converted, the store saves them in the wrong columns and answers `Committed`. Other devices get these rows too.

fdb itself would refuse such an `INSERT`.

**Evidence.** `counts_columns` is built at crates/frt-store/src/statement.rs:469-476 and used only in `check_statement`, crates/frt-store/src/app.rs:424-427. Change of rights → writer.rs:279 `set_rights` → app.rs:508-513 → `forget` clears `statements` → `compute_once` at 617-622 prepares only `statement.query`, which is `SELECT ... FROM (source) AS new (c0, c1, ...)` (statement.rs:459-464). In fdb at `a8cb80803`, `apply_column_aliases` (crates/fdb-query/src/sql/binder/scope.rs:84-106) refuses only more names than columns. The own check of fdb is at src/sql/statement/dml.rs:167. `*` contains only the columns that the app may read: crates/frt-store/src/rights_tests.rs:214-221 opens `SELECT * FROM tasks` for an app that may not read `price`.

**Fix.** Prepare `counts_columns` in `compute_once` too, and answer `Revoked` if it fails. Or count the columns of the prepared source query there.

**Test.** Open an app with `INSERT ... SELECT *`, add the right to read a text column that stands before another one, and submit the statement. Expect `Revoked` and no new row.

**At HEAD.** Still present (crates/frt-store/src/app.rs:857-863, the check is only at 650-653).

### F-002 · Medium · An assignment without an effect here is lost, and no device notices

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-sim+frt-store+glue` / R-02
- **Location:** `crates/frt-store/src/statement.rs:164`

**Issue.** If an `UPDATE` assigns several columns, `Statement::step` leaves out each one that already has the new value on this device. Such a column is also missing in `expect`, unless the statement reads it. Together with a change from another device, this can give a row that neither order of the two statements would give.
1. Task 3 is open and belongs to Ann on both devices.
2. Device X runs `UPDATE tasks SET state = 'open', owner = NULL WHERE id = 3`. `state` is open already, so the change only contains `owner = NULL`.
3. Device Y runs `UPDATE tasks SET state = 'closed', owner = 'Bob' WHERE id = 3` at the same time. Its change comes first in the order.
4. The change of X still applies. The task is now closed and has no owner. With X last it should be open without an owner, and with Y last it should be closed and belong to Bob.

The plan is not clear here. It wants only changed columns in `set`, but it also wants the old values of all columns in `WHERE` and `SET` in `expect`. The code follows the first rule, and for the second one it only takes the columns that are read. Hence the medium confidence.

**Evidence.** statement.rs:164-166 skips the column, and 171-175 adds only columns with `used` to `expect`. `used` comes from the names in expressions (statement.rs:728). Plan: plans/store_s1_plan.md:204 and 206. `other_device` in the simulator counts such a column as not used (crates/frt-sim/src/statements.rs:1056) and never looks at the resulting row.

**Fix.** If a row gets a step, put each assigned column without a change into `set` as well, or its old value into `expect`. Write the chosen rule into the plan and the spec.

**Test.** Apply the change of step 2 to a row with `state = 'closed'` and `owner = 'Bob'`. Expect either a conflict or the row that the statement itself gives.

**At HEAD.** Still present (crates/frt-store/src/statement.rs:164-166).

### F-003 · Medium · A repeated batch that found nothing can run after later batches

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-sim+frt-store+glue` / -
- **Location:** `crates/frt-store/src/writer.rs:367`

**Issue.** If the statements of a batch find nothing, the app gets `Committed`, but the store does not remember the number. A repeated batch then runs as a new one. `App::submit` lets an app send several batches without waiting, and tells it to repeat each one without an answer. So the order can change:
1. An app sends batch 5, `DELETE FROM tasks WHERE list = 3`. It finds nothing.
2. It sends batch 6, which inserts a task into list 3. The store saves it.
3. The app gets neither answer, for example because it crashed, and repeats both.
4. Batch 5 now deletes the task of batch 6. Batch 6 is known as saved, so the store does not insert the task again. The app gets `Committed` twice, and the task is gone.

The commit chose this on purpose, and a test asserts it. But the spec says that the store returns the first answer, and the text of `App::submit` says that it saves the batch only once. An app that waits for each answer before the next batch is not affected.

**Evidence.** writer.rs:355 returns `Known::NotSaved` for the number → 358 `work_out` → 428 `Ok(None)` → 365-367 answers without `save`. Test: crates/frt-store/src/statement_tests.rs:624-642. Promises: specs/frt_store.md:209, crates/frt-store/src/app.rs:261-263.

**Fix.** Save the number also for an empty result. Or refuse a number that is lower than a saved one and was never saved itself.

**Test.** Submit 5 and 6 as above, and then both again. Expect the task to exist.

**At HEAD.** Still present (crates/frt-store/src/writer.rs:495-500). The app library of today waits for each answer, so it needs several threads to get there.

### F-004 · Medium · Previews and refused batches can write large amounts to the log

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-store+glue` / R-05, R-07
- **Location:** `crates/frt-store/src/writer.rs:405`

**Issue.** If a statement follows another step, the store applies the earlier steps in a transaction and rolls it back. fdb writes these rows to its log before that.
- A preview of an insert with 2 MB of text and a statement makes the log grow. Many small previews do the same once 1 MiB of log waits in memory. Plan and results say that `Preview` leaves the files as they are.
- The checks for a full app and a full database come only after this. An app at its limit can send a large row step and a statement again and again. Each batch gets `Full`, but each can add up to 32 MB of rows to the log. This counts neither for the app nor in `room.unmeasured`. So it can use the space that is kept for changes from other devices.

**Evidence.** writer.rs:405-415 → app.rs:630-631 `start_trying` and `apply_zset`. In fdb at `a8cb80803`, src/btree/mod.rs:985-1025 logs each row, and `append` in src/wal/manager.rs writes to the file as soon as `auto_flush_bytes` (1 MiB) is reached. `ROLLBACK` only adds `TxnAbort`. The checks are at writer.rs:433-442. The test `a_preview_does_not_touch_the_files` (crates/frt-store/src/statement_tests.rs:793) uses one tiny row.

**Fix.** Check `app_bytes` and the free room with the result of the earlier steps before the trial, and count the bytes that the trial logs. Change the claim to "saves nothing".

**Test.** Preview a row step of 2 MB and a statement, and compare the files. Then repeat such a batch with a full app, and expect that the log stays below a fixed size.

**At HEAD.** Still present (crates/frt-store/src/writer.rs:536-546 with the checks at 570-583, crates/frt-store/src/app.rs:872-874). Housekeeping now shortens the log later.

### F-005 · Medium · No test covers `expect` for subqueries or the rows after a merge

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-store+glue` / R-02, R-08
- **Location:** `crates/frt-sim/src/statements.rs:259`

**Issue.** Two important parts of the exit check are missing.
- The random statements contain no subquery in `SET` or `WHERE`. The plan has a rule for columns that only a subquery names, and no fixed test checks it either. Example: `UPDATE tasks SET done = true WHERE EXISTS (SELECT 1 FROM lists l WHERE l.id = tasks.list)`. The code handles this correctly today. If `list` ever disappeared from `expect`, a change of `list` on another device would stay unnoticed, and all tests would still pass.
- The check with a second device only compares whether `expect` refuses the change. It never compares the resulting row with what the statement would do there. So it cannot find (F-002).

**Evidence.** `expr` at crates/frt-sim/src/statements.rs:259 builds no subquery. `other_device` at 1016-1080 only compares `refused` with `used`. The names of a subquery are collected at crates/frt-store/src/statement.rs:688-695. The only `UPDATE` with a subquery in the tests checks the memory limit (crates/frt-store/src/statement_tests.rs:728). fdb cannot serve as the reference for such an `UPDATE`, because it refuses subqueries there.

**Fix.** Add fixed tests with the exact `expect` for `EXISTS`, `IN` and a scalar subquery. In `other_device`, run the statement on the changed row too, and compare the results if the change was applied.

**Test.** The example above must expect the old value of `list`. A change of `list` on a second device must give a conflict.

**At HEAD.** Still present (crates/frt-sim/src/statements.rs:1085 still compares only the refusal, and I found no such test in crates/frt-store/src/statement_tests.rs).

### F-006 · Low · A preview does not use the turn of its app

- **Severity / Confidence / Category / Slice / Req:** Low / high / `concurrency` / `sub:frt-sim+frt-store+glue` / R-07
- **Location:** `crates/frt-store/src/writer.rs:78`

**Issue.** `Preview(app)` and `App(app)` are separate sources with separate turns. An app can start a preview of 0.5 s while nobody waits, and send a batch of 0.5 s at once. If a batch of another app arrives during the preview, the batch of the first app can still come before it. The other app then waits for both. The plan wants a preview to use the turn of the app.

**Evidence.** writer.rs:76-90 reads and writes `served` for the exact source. 214 sends the preview as `Source::Preview(app.id)`.

**Fix.** Count the turn of a preview for the app.

**Test.** Let app 1 run a preview and queue a batch, then queue a batch of app 2 that had its turn later than the last batch of app 1. App 2 must come first.

**At HEAD.** Fixed in `a47e5a6` (a preview also counts as a turn of its app, with the test `a_preview_counts_as_a_turn`). Since `17f4d46`, `Source::account` does this.

### F-007 · Low · Large earlier steps exceed the memory that is meant for the query

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sim+frt-store+glue` / R-05
- **Location:** `crates/frt-store/src/app.rs:593`

**Issue.** The results say that the query of a statement gets at most 8 MiB. But the store sets this limit before it applies the earlier steps, and fdb counts their old and new rows too. A batch that deletes 5,000 rows of 2 kB each and then has a small statement gets `TooLarge`. The same deletes alone are accepted, because they stay far below 32 MB.

**Evidence.** app.rs:593 sets `STATEMENT_MEMORY_BYTES` → `compute_once` → 631 `apply_zset`. In fdb at `a8cb80803`, `apply_context` in src/sql/mod.rs uses the limit of the session, and src/ingest/apply.rs:493-496 charges each row. Claim: plans/store_s1_results.md:183.

**Fix.** Apply the earlier steps with the normal limit, and lower it only for the query.

**Test.** Submit 10 MB of deletes followed by a statement that changes one row. Expect `Committed`.

**At HEAD.** Still present (crates/frt-store/src/app.rs:827 and 874).

### F-008 · Low · A full database gives an internal error if a statement follows a step

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-sim+frt-store+glue` / -
- **Location:** `crates/frt-store/src/writer.rs:310`

**Issue.** Changes from other devices may fill the part of the database that apps cannot use. If fdb then has no more room, a batch with a row step and a statement fails while the store tries the first step. The app gets the error `Internal`. The same row step alone gives `Rejected(Full)`.

**Evidence.** app.rs:631-633 `Failure::Running` → `Refusal::App` → `answer` maps `DatabaseFull` to `Internal` (crates/frt-store/src/answer.rs:82) → writer.rs:310-313 returns the error. The normal way checks `is_full` at 332.

**Fix.** Answer `Rejected(Full)` for `DatabaseFull` there too.

**Test.** Fill a small database with changes from another device, and submit an insert followed by a statement. Expect `Full`.

**At HEAD.** Fixed in `897ce92` (crates/frt-store/src/writer.rs:404-406 answers `Full` and asks housekeeping for room).

### F-009 · Low · The list of differences to fdb leaves out a known one

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:docs` / R-08
- **Location:** `plans/store_s1_results.md:156`

**Issue.** The results say that the runs accept only the listed differences. But the generator avoids one more, and only a comment in the code knows it. fdb gives a parameter without a type that a query only returns the type text, and converts it from there. The store converts it directly to the type of the column. So `INSERT INTO t (space, id, n) SELECT $1, $2, $3` can behave differently in the store and in fdb, for example with 1.5 for a whole number. The runs never compare such a statement.

**Evidence.** crates/frt-sim/src/statements.rs:703-717 puts a `CAST` around each such value. The store builds `SELECT CAST(c0 ...) FROM (source)` at crates/frt-store/src/statement.rs:459-464.

**Fix.** Add the difference to the table and to the documentation of statements, or ask for a cast at installation.

**Test.** Send parameters without a cast into a column of each type, and write down the expected result for each.

**At HEAD.** Still present (crates/frt-sim/src/statements.rs:766, plans/store_s1_results.md:156).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-store`: F-001 (`INSERT ... SELECT *` can fill the wrong columns after a change of rights); F-002 (An assignment without an effect here is lost, and no device notices); F-003 (A repeated batch that found nothing can run after later batches); F-004 (Previews and refused batches can write large amounts to the log); F-007 (Large earlier steps exceed the memory that is meant for the query)
- `dom:testing`: F-005 (No test covers `expect` for subqueries or the rows after a merge); F-009 (The list of differences to fdb leaves out a known one)

Nothing to do at HEAD: F-006, F-008

## 6. High-leverage tests to add

- Change the grant of an open app at random between two batches, and compare each statement with a freshly opened app that has the new grant.
- Repeat random parts of a session of batches, also several at once and in their order. The rows must be the same as without repeating.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- I did not build or run anything. The numbers in the results, the growth of the log in F-004 and the limit in F-007 are confirmed only by reading.
- How long the rollback of up to 32 MB of earlier steps holds the writer after the 0.5 s is not measured. It cannot be cancelled.
- For F-009 I did not confirm the exact result of 1.5 in both systems. The comment in the code states the difference.
- `WITH` inside parentheses as the source of an `INSERT` may be accepted, although the plan refuses `WITH`. I did not confirm how the parser represents it, and it looks harmless.
