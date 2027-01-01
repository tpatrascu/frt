# Audit of `897ce92` · store implement phase E of step S1

Commit of 2026-12-25, range `897ce92^..897ce92`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 7 Low

The commit lets apps ask for ordinary indexes and adds a housekeeping thread that creates and drops indexes, runs `VACUUM` and makes checkpoints. Indexes are requested, shared, built, repaired after a crash and dropped as planned, and I found no lost wakeup and no deadlock. The most important defect is F-001: while an index is built, no checkpoint and no urgent cleaning can begin, so the log grows and a full database stays full. The other findings are small: F-002 and F-005 make `open_app` fail in rare cases, F-003 and F-006 break the rules for pauses, F-004 drops an index of the schema with a reserved name. F-001, F-002, F-003, F-004, F-005 and F-008 are still open today. F-006 and F-007 are fixed. The commit itself names its largest limit: a long query stops all writing after about 191 batches, which later versions of fdb removed.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A long index build blocks every checkpoint and the cleaning of a full database | `crates/frt-store/src/housekeeping.rs:439` |
| F-002 | Low | After a smaller grant, the same package can no longer open the app | `crates/frt-store/src/own.rs:648` |
| F-003 | Low | Previews and refused batches postpone the cleaning although they write nothing | `crates/frt-store/src/writer.rs:143` |
| F-004 | Low | Housekeeping drops a unique index of the schema that has a reserved name | `crates/frt-store/src/own.rs:671` |
| F-005 | Low | Opening an app fails on a full database, and nobody cleans it up | `crates/frt-store/src/own.rs:617` |
| F-006 | Low | An idle store makes checkpoints every 10 s while the change log is damaged | `crates/frt-store/src/housekeeping.rs:362` |
| F-007 | Low | Old stores clean all tables after every opening, even if nothing is left | `crates/frt-store/src/housekeeping.rs:26` |
| F-008 | Low | The random runs never crash during housekeeping and never remove an app | `crates/frt-sim/src/apps.rs:1271` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sim+frt-sync` | `crates/frt-store/src/app.rs` (69)<br>`crates/frt-store/src/errors.rs` (6)<br>`crates/frt-store/src/grant.rs` (12)<br>`crates/frt-store/src/housekeeping.rs` (576)<br>`crates/frt-store/src/housekeeping_tests.rs` (930)<br>`crates/frt-store/src/index.rs` (156)<br>`crates/frt-store/src/lib.rs` (4)<br>`crates/frt-store/src/own.rs` (233)<br>`crates/frt-store/src/reader.rs` (44)<br>`crates/frt-store/src/rights_tests.rs` (3)<br>`crates/frt-store/src/statement_tests.rs` (3)<br>`crates/frt-store/src/store.rs` (76)<br>`crates/frt-store/src/write_tests.rs` (2)<br>`crates/frt-store/src/writer.rs` (50)<br>`crates/frt-store/tests/idle.rs` (138)<br>`crates/frt-sim/src/apps.rs` (165)<br>`crates/frt-sim/src/statements.rs` (1)<br>`crates/frt-sync/src/errors.rs` (9)<br>`crates/frt-sync/src/tx_fdb.rs` (38)<br>`crates/frt-sync/src/tx_tests.rs` (27) | R-01, R-02, R-03, R-04, R-05 |
| `sub:deps` (low risk) | `Cargo.lock` (4) | claims and pins |
| `sub:docs` (low risk) | `plans/store_s1_plan.md` (11)<br>`plans/store_s1_results.md` (41)<br>`specs/frt_store.md` (6) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s1_plan.md, section 9 "E", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Ordinary indexes on readable + indexable columns only, at most as many as granted; equal requests share one; the store names them | `sub:frt-store+frt-sim+frt-sync` | Met | F-004 | `crates/frt-store/src/index.rs:41-73` checks readable and indexable columns, `crates/frt-store/src/own.rs:599-626` checks the number and shares equal names |
| R-02 | Created on the housekeeping thread during writes; `frt_indexes` notes the request first; crash repaired on open | `sub:frt-store+frt-sim+frt-sync` | Met | F-005 | `crates/frt-store/src/own.rs:617-620` notes the request before `crates/frt-store/src/store.rs:186` wakes the thread, `crates/frt-store/src/housekeeping.rs:407-413` compares wanted and existing indexes after opening |
| R-03 | Removed with its last app; retried when no query is open; never holds up a query | `sub:frt-store+frt-sim+frt-sync` | Met | — | `crates/frt-store/src/own.rs:704-717` never waits, `crates/frt-store/src/housekeeping.rs:414-418` and `450-460` try again. Queries that overlap all the time prevent the drop, which the results say |
| R-04 | Housekeeping after 10 s without a write, in vacuum steps, stops when somebody writes; checkpoint after 64 MB without waiting; no wakeups when idle | `sub:frt-store+frt-sim+frt-sync` | Partial | F-001, F-003, F-006, F-007 | The pause, the steps and the stop when somebody writes work (`crates/frt-store/src/housekeeping.rs:389-435`, `520-576`). The checkpoint after 64 MB waits for index builds, and two cases break the rules for pauses and wakeups |
| R-05 | Exit check: no write fails and no content changes; crash at each point -> indexes equal requests; bounded files after 100,000 changes to five rows | `sub:frt-store+frt-sim+frt-sync` | Partial | F-008 | `crates/frt-store/src/housekeeping_tests.rs:265`, `343`, `395` and `535` cover the exit check. Writes do fail during a long query after about 191 batches, which `plans/store_s1_results.md:196` and `215` say openly |

## 4. Canonical findings

### F-001 · Medium · A long index build blocks every checkpoint and the cleaning of a full database

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-store+frt-sim+frt-sync` / R-04
- **Location:** `crates/frt-store/src/housekeeping.rs:439`

**Issue.** One thread does all housekeeping, and it builds an index in a single call. The code itself says that this takes minutes for a large table.
1. An app with a new index on a large table is opened. The thread begins `Task::Create`.
2. Other apps go on writing. The build and the writes fill the log beyond `max_log_bytes`.
3. `choose` is not called before the build ends, so the checkpoint that should not wait for a pause waits for minutes.
4. If the host has set `max_database_bytes`, the log counts toward it. A batch gets `Full` and calls `needs_room`. That only sets a flag and does not cancel the build.
5. All writes are refused until the build ends or fails.

The results of phase G later measured a log of 2.5 GB during the build of an index over ten million rows.

**Evidence.** `crates/frt-store/src/housekeeping.rs:439` calls `Own::create_index` (`crates/frt-store/src/own.rs:679-701`) on the housekeeping thread. The checkpoint is chosen only in `choose` (`crates/frt-store/src/housekeeping.rs:397-401`), and the urgent cleaning too (`393-396`). `needs_room` (`265-269`) sets `full` and wakes a thread that is not asleep. Only `update_indexes` (`283-287`) and `close` cancel a build. Writes are refused at `crates/frt-store/src/writer.rs:325-334` and `353-356`. At this commit, fdb `256ed6a` also keeps its log during a build (`src/db/checkpoint.rs`, `keeps_log`, `builds_index`), so a second thread alone would not have helped.

**Fix.** Cancel the build when `needs_room` is called, clean first and then begin the build again. With the fdb of today, which can begin a new log during a build, let another thread make the checkpoint that is due.

**Test.** Hold a build at a hook, write more than `max_log_bytes`, and require a checkpoint before the build ends. A second test fills a small database during a build and requires that the same batch succeeds soon.

**At HEAD.** Still present (`crates/frt-store/src/housekeeping.rs:438`, `crates/frt-store/src/own.rs:1025`). `plans/store_s1_results.md:545` still reports a log of 2,480 MB during a build. The fdb of today keeps its log only for an unfinished split, so now only the store prevents the checkpoint.

### F-002 · Low · After a smaller grant, the same package can no longer open the app

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-store+frt-sim+frt-sync` / R-01
- **Location:** `crates/frt-store/src/own.rs:648`

**Issue.** `change_grant` says that an app "goes on running" and only "loses the indexes that it could not ask for anymore". That is true until the app is opened again.
1. A package asks for three indexes, and the grant allows three.
2. The host lowers `limits.indexes` to one. `fit_indexes` removes two requests without a message.
3. At the next start, `open_app` gets the same package and fails with `Error::Index`.

An index only makes queries faster, so it should not decide whether an app starts. The random runs hide this, because their model also shortens the list of the package before it opens the app again.

**Evidence.** `crates/frt-store/src/own.rs:457` calls `fit_indexes` (`648-659`). `open_app` calls `request_indexes` (`crates/frt-store/src/store.rs:185`), which returns `Error::Index` at `crates/frt-store/src/own.rs:607-613`. The model drops the indexes at `crates/frt-sim/src/apps.rs:1128` and opens with the shorter list at `1298-1299`.

**Fix.** When an installed app is opened, leave out the requests that the grant no longer allows and report them, as `unchecked_statements` does. Keep the error for `install`.

**Test.** Install an app with three indexes, lower `limits.indexes` to one, open it with the same package, and require that it opens with one index.

**At HEAD.** Still present (`crates/frt-store/src/own.rs:431`, `crates/frt-store/src/own.rs:994`, `crates/frt-store/src/store.rs:297`). No app of today names indexes yet (`plans/app_a2_results.md:62`).

### F-003 · Low · Previews and refused batches postpone the cleaning although they write nothing

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-store+frt-sim+frt-sync` / R-04
- **Location:** `crates/frt-store/src/writer.rs:143`

**Issue.** Each job that does not come from housekeeping counts as a write. This includes a preview, a refused batch and a batch without effect. Such a job ends a round of cleaning and starts the pause of 10 s again. If one app previews every few seconds, no table is cleaned for any app, although nobody has written for a long time. The checkpoint after 64 MB and the cleaning of a full database still work.

**Evidence.** `crates/frt-store/src/writer.rs:143-151` calls `write_begins` and `write_ended` for `Source::Preview` too. `write_begins` raises `changes` (`crates/frt-store/src/housekeeping.rs:223-227`), which ends the round through `must_stop`. `written` sets `last_write` (`240-252`), and `choose` waits for `last_write` plus the pause.

**Fix.** Set `last_write` only if `log_written()` has changed during the job. A preview may still end the current step.

**Test.** Write once, then send a preview every half pause. `vacuums` must still rise.

**At HEAD.** Still present (`crates/frt-store/src/writer.rs:178-188`).

### F-004 · Low · Housekeeping drops a unique index of the schema that has a reserved name

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-store+frt-sim+frt-sync` / R-01
- **Location:** `crates/frt-store/src/own.rs:671`

**Issue.** The store takes every index whose name begins with `frt_index_` for one that an app asked for. `StoreSchema::new` reserves `frt_` only for tables. If a unique index of the schema is called `frt_index_0_3_on_tasks`, housekeeping drops it soon after opening. Then every change that has to check this index fails, and the database cannot be opened again. Only the host gives the schema at this commit, and it must choose exactly this beginning, so this is rare.

**Evidence.** `crates/frt-store/src/schema.rs:22-27` checks only the names of tables. `app_indexes` (`crates/frt-store/src/own.rs:671-676`) filters by `is_ours` (`crates/frt-store/src/index.rs:99-101`) and does not look at `unique`. `crates/frt-store/src/housekeeping.rs:414-418` then drops it. `unique_owner` uses the saved number of the index (`crates/frt-sync/src/tx_fdb.rs:718-725`), and `open_table` refuses the database because a unique index is missing (`crates/frt-sync/src/tx_fdb.rs:316-319`).

**Fix.** Refuse reserved beginnings for the names of unique indexes in `StoreSchema::new`, and skip unique indexes in `app_indexes`.

**Test.** `StoreSchema::new` with a unique index `frt_index_0_on_tasks` must fail.

**At HEAD.** Still present (`crates/frt-store/src/schema.rs:24-31`, `crates/frt-store/src/own.rs:1017`). Apps cannot cause it today, because `crates/frt-store/src/app_schema.rs:102` makes the names itself.

### F-005 · Low · Opening an app fails on a full database, and nobody cleans it up

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-store+frt-sim+frt-sync` / R-02
- **Location:** `crates/frt-store/src/own.rs:617`

**Issue.** `open_app` notes new index requests with an `INSERT`. If the database is full, this fails with an error of the database, and the app does not open although its queries would work. Batches that meet a full database call `needs_room`, but this path does not. So the next try fails in the same way until the cleaning after a pause has made room.

**Evidence.** `crates/frt-store/src/store.rs:185` passes on the error of `crates/frt-store/src/own.rs:617-620`. `needs_room` is called only in `crates/frt-store/src/writer.rs:329`, `354` and `466`.

**Fix.** Call `needs_room` for this error, and open the app without the new indexes. The request can be noted at the next opening.

**Test.** Fill a small database, open an app with a new index, and require that it opens and that the store begins to clean.

**At HEAD.** Still present (`crates/frt-store/src/own.rs:957-963`, `crates/frt-store/src/store.rs:297`).

### F-006 · Low · An idle store makes checkpoints every 10 s while the change log is damaged

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-store+frt-sim+frt-sync` / R-04
- **Location:** `crates/frt-store/src/housekeeping.rs:362`

**Issue.** If fdb could not write its change log, it keeps `wal.log` until the database is opened again. Each checkpoint then reports that no new log has begun, and the thread plans the next one after a pause. An idle store therefore wakes up every 10 s and makes two checkpoints each time, for ever. `needs_reopening` is already true then, but the thread looks only at `is_doubtful`.

**Evidence.** `next` checks only `is_doubtful` (`crates/frt-store/src/housekeeping.rs:362`). `checkpoint` tries twice and sets `log_at` (`505-512`), and `choose` returns `Task::Checkpoint` again (`397-401`). fdb `256ed6a` keeps the log while `requires_wal_repair` is true (`src/db/checkpoint.rs`, `keeps_log`).

**Fix.** Do not begin any task while the store has to be opened again.

**Test.** Simulate the damage, wait for three pauses, and require that `checkpoints` does not rise.

**At HEAD.** Fixed in `efd9fac` and `41d12c0` (`must_reopen` stops the thread, `crates/frt-store/src/housekeeping.rs:361`).

### F-007 · Low · Old stores clean all tables after every opening, even if nothing is left

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `perf` / `sub:frt-store+frt-sim+frt-sync` / R-04
- **Location:** `crates/frt-store/src/housekeeping.rs:26`

**Issue.** After opening, the thread skips the first cleaning if the log is at most 1 MiB. At this commit, each checkpoint writes 16 bytes into the new log for every transaction that the database has ever had. So after about 65,000 transactions the log is always longer, and the shortcut never works again. Each opening then reads every page of every table once. The results name the 16 bytes, but not this effect.

**Evidence.** `SHORT_LOG_BYTES` (`crates/frt-store/src/housekeeping.rs:26`) decides about `clean_at` (`175-180`). With `u64::MAX` the store is never clean, so `clean` runs for all tables, because unknown tables start with `dead: 1` and `pages: 0` (`529-540`). The record of fdb `256ed6a` contains `committed_txns: Vec<(TxnId, u64)>` (`src/wal/record.rs:224`).

**Fix.** Compare with the length of the log right after the last checkpoint instead of a fixed number, or let fdb drop old transactions from the record.

**Test.** Make 70,000 transactions, close cleanly, open again, and require that no table is cleaned.

**At HEAD.** Fixed in the fdb that is pinned today (`6b7bcbc`). Its checkpoint writes `settled_before` and only the transactions after it.

### F-008 · Low · The random runs never crash during housekeeping and never remove an app

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-store+frt-sim+frt-sync` / R-05
- **Location:** `crates/frt-sim/src/apps.rs:1271`

**Issue.** Each random crash copy is made while housekeeping is held. So none of the 1,522 crashes in the results can hit a `VACUUM`, a checkpoint, a build or a drop. The results list them as evidence for the indexes after a crash and do not say this. Unit tests cover four moments of the indexes, but no crash during cleaning. The random runs also never remove an app, so the race between a removal and a build is tested only step by step.

**Evidence.** `crates/frt-sim/src/apps.rs:1268-1282` takes `hold_housekeeping` before the copy. `hold` waits until the thread sleeps (`crates/frt-store/src/housekeeping.rs:312-325`). The claim is in `plans/store_s1_results.md:201`.

**Fix.** Say it in the results. Add steps that remove and install apps, and kill a real process at random moments of housekeeping.

**Test.** Random `open_app`, `change_grant`, `remove` and `install` for the same index while it is built. At the end, the indexes must equal the requests.

**At HEAD.** Still present for these runs (`crates/frt-sim/src/apps.rs:1655`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (A long index build blocks every checkpoint and the cleaning of a full database)
- `sub:frt-store`: F-002 (After a smaller grant, the same package can no longer open the app); F-003 (Previews and refused batches postpone the cleaning although they write nothing); F-004 (Housekeeping drops a unique index of the schema that has a reserved name); F-005 (Opening an app fails on a full database, and nobody cleans it up)
- `dom:testing`: F-008 (The random runs never crash during housekeeping and never remove an app)

Nothing to do at HEAD: F-006, F-007

## 6. High-leverage tests to add

- Write during a build that a hook holds, and require a checkpoint and room before the build ends (F-001).
- Open every app with its unchanged package after each random change of the grant (F-002).

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- If `VACUUM` of one table always fails, `clean` ends at this table each time, so later tables are never cleaned (`crates/frt-store/src/housekeeping.rs:554`). I found no cause that would last.
- `change_grant`, `remove` and `open_app` return an error if `update_indexes` fails, although the change is done (`crates/frt-store/src/store.rs:186`, `199`, `209`). I found no concrete cause either.
- There is no upper bound for `limits.indexes`. Whether very many indexes can fill the catalog of fdb was not followed to the end.
- `plans/store_s1_results.md:202` says that no thread woke up in 60 s. The results of `577f13b` say later that the same test fails in a process of its own, because it counts the test program too. I did not run it.
