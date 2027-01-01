# Audit of `275c362` · store s2 phase A: groups of live queries and bundles

Commit of 2026-12-27, range `275c362^..275c362`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 Critical, 1 High, 3 Medium, 2 Low

Groups of live queries deliver consistent bundles while the store runs. Closing the store can hang for ever (F-001), and jobs that are not finished keep the database locked afterwards (F-002). Both are fixed today. A change can still be lost without a word if reading its rows fails while another query uses up the turn (F-005). The random runs cannot see bundles with mixed versions (F-003).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Critical | Closing the store can hang for ever on the follower thread | `crates/frt-store/src/follow.rs:121` |
| F-002 | High | Unfinished live jobs keep the database locked after closing | `crates/frt-store/src/reader.rs:305` |
| F-003 | Medium | Random runs cannot detect mixed or wrongly versioned bundles | `crates/frt-sim/src/live.rs:429` |
| F-004 | Medium | The harness silently drops live queries that the store wrongly refuses | `crates/frt-sim/src/live.rs:641` |
| F-005 | Medium | A failed source is forgotten when another one ends the turn | `crates/frt-store/src/follow.rs:469` |
| F-006 | Low | Fact test about complete changes does not notice lost changes | `crates/frt-sim/tests/fdb_facts.rs:546` |
| F-007 | Low | A hanging random run never reports its seed | `crates/frt-sim/src/live.rs:382` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app-schema+frt-sim` | `crates/frt-app-schema/Cargo.toml` (10)<br>`crates/frt-app-schema/src/lib.rs` (5)<br>`crates/frt-app-schema/src/store.rs` (197)<br>`crates/frt-app-schema/tests/same_as_store.rs` (515)<br>`crates/frt-sim/src/live.rs` (689)<br>`crates/frt-sim/src/main.rs` (14)<br>`crates/frt-sim/tests/fdb_facts.rs` (276) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |
| `sub:frt-store+frt-app+frt-broker+frt-sync` | `crates/frt-store/Cargo.toml` (3)<br>`crates/frt-store/src/answer.rs` (13)<br>`crates/frt-store/src/app.rs` (76)<br>`crates/frt-store/src/app_schema.rs` (218)<br>`crates/frt-store/src/bundle.rs` (35)<br>`crates/frt-store/src/errors.rs` (6)<br>`crates/frt-store/src/follow.rs` (624)<br>`crates/frt-store/src/grant.rs` (4)<br>`crates/frt-store/src/housekeeping_tests.rs` (1)<br>`crates/frt-store/src/inbox.rs` (254)<br>`crates/frt-store/src/lib.rs` (10)<br>`crates/frt-store/src/live.rs` (84)<br>`crates/frt-store/src/live_tests.rs` (495)<br>`crates/frt-store/src/own.rs` (79)<br>`crates/frt-store/src/reader.rs` (126)<br>`crates/frt-store/src/schema.rs` (5)<br>`crates/frt-store/src/shape.rs` (222)<br>`crates/frt-store/src/shape_tests.rs` (274)<br>`crates/frt-store/src/source.rs` (229)<br>`crates/frt-store/src/store.rs` (54)<br>`crates/frt-store/src/waiting.rs` (127)<br>`crates/frt-store/src/write_tests.rs` (27)<br>`crates/frt-store/src/writer.rs` (32)<br>`crates/frt-store/tests/idle.rs` (28)<br>`crates/frt-store/tests/same_as_store.rs` (563)<br>`crates/frt-app/src/store_backend.rs` (2)<br>`crates/frt-broker/Cargo.toml` (2)<br>`crates/frt-broker/src/queries_file.rs` (1)<br>`crates/frt-broker/src/store_host.rs` (5)<br>`crates/frt-sync/src/errors.rs` (16) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |
| `sub:deps` (low risk) | `Cargo.lock` (6) | claims and pins |
| `sub:docs` (low risk) | `plans/store_s2_plan.md` (2)<br>`plans/store_s2_results.md` (103)<br>`specs/frt_store.md` (44) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s2_plan.md, section "5. A — Groups and bundles", as of 275c362^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Give each app the right `CREATE VIEW` with its grant, and keep the kind `Schema` forbidden for all of its own SQL. Only the session that creates a view allows it. The store chooses the names, `frt_live_1`, and never uses one twice. | `sub:frt-app-schema+frt-sim`, `sub:frt-store+frt-app+frt-broker+frt-sync` | Met | — | crates/frt-store/src/grant.rs:309, crates/frt-store/src/own.rs:461-471 (only `create_view` allows `Schema`; names come from a counter) |
| R-02 | Create the empty views of D5 when the store is opened. They belong to the store, so no app can follow them. If a change still fails with `CdcConsumerRaced`, the writer repeats it, at most three times. | `sub:frt-app-schema+frt-sim`, `sub:frt-store+frt-app+frt-broker+frt-sync` | Met | — | crates/frt-store/src/own.rs:437-455, crates/frt-store/src/writer.rs:407-419 (3 repeats) |
| R-03 | Register live queries with the package, as a list of their own. Checked at installation: rights, types of parameters, and whether fdb can keep the query up to date. `ORDER BY` without `LIMIT`, time and random values are refused. | `sub:frt-app-schema+frt-sim`, `sub:frt-store+frt-app+frt-broker+frt-sync` | Met | — | crates/frt-store/src/shape.rs:38-72, crates/frt-store/src/app.rs:492-502, schema.rs (`check_package`) |
| R-04 | Write `shape.rs`. It puts values into the text with the parser of `sqlparser`, never by joining strings, and parses the result again to compare it, as `grant.rs` does. Text, bytes, times, `NULL`, `NaN` and infinity get a `CAST` to the declared type. | `sub:frt-app-schema+frt-sim`, `sub:frt-store+frt-app+frt-broker+frt-sync` | Met | — | crates/frt-store/src/shape.rs:121-191, crates/frt-store/src/shape_tests.rs:141 |
| R-05 | Write `live.rs`: ```rust let group = app.open_group(on_changed)?; // one per app, `Busy` for a second one let id = group.add(number, &params)?; // returns at once group.change(id, &params)?; // other values, for example while scrolling group.remove(id); let bundle = group.take()?; // waits only for snapshots of a `Reset` ``` Aft | `sub:frt-app-schema+frt-sim`, `sub:frt-store+frt-app+frt-broker+frt-sync` | Met | — | crates/frt-store/src/live.rs:44-76, crates/frt-store/src/follow.rs:317-342 |
| R-06 | A bundle has a version and parts in a fixed order: \| Part \| Meaning \| \| --- \| --- \| \| `Snapshot(rows)` \| Replaces everything that the app has of this query \| \| `Delta(rows)` \| Rows with `-1` or `+1`, or more for equal rows. A large snapshot continues like this \| \| `Ended(answer)` \| The query is over. Its last rows stay valid for | `sub:frt-app-schema+frt-sim`, `sub:frt-store+frt-app+frt-broker+frt-sync` | Partial | F-005 | crates/frt-store/src/follow.rs:491-534. Changes can be lost without a new snapshot |
| R-07 | Write `waiting.rs`: a map from row to weight. What adds up to zero disappears. Compare values bit by bit, so that `-0.0` and `NaN` neither get lost nor stay for ever. | `sub:frt-app-schema+frt-sim`, `sub:frt-store+frt-app+frt-broker+frt-sync` | Met | — | crates/frt-store/src/waiting.rs:37-66 |
| R-08 | Write `follow.rs`: one thread for all groups. It reads the apps in turns, one with much to read after the others. It never holds a lock that the writer needs. | `sub:frt-app-schema+frt-sim`, `sub:frt-store+frt-app+frt-broker+frt-sync` | Broken | F-001, F-005 | crates/frt-store/src/follow.rs:103-157, 454-488 |
| R-09 | A view goes with its last live query. Creating one runs on the threads for queries, with their time limit and as one of the four queries of the app. | `sub:frt-app-schema+frt-sim`, `sub:frt-store+frt-app+frt-broker+frt-sync` | Partial | F-002 | crates/frt-store/src/source.rs:70-151, crates/frt-store/src/reader.rs:340-353. Fine while the store runs, jobs leak on close |
| R-10 | Exit check: For 10,000 random runs with lists, totals, joins, `DISTINCT` and `LIMIT`: after each bundle, the rows of the app equal a new query as the app at this version. This includes queries that come, change and go during writes, rows that occur twice, and values such as `NULL`, `-0.0` and `NaN`. For 100,000 random values, a query with the value in its text finds the same rows as one with a parameter. Constant writing never fails because a live query opens. A change that is undone before `take` delivers nothing. `on_changed` comes once until the next `take`, and not for commits that do not concern the app. | `sub:frt-app-schema+frt-sim`, `sub:frt-store+frt-app+frt-broker+frt-sync` | Partial | F-001 | 1 of 10,000 runs hung, and the results say so. Simulator: other slice |
| R-11 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 275c362^:plans/store_s2_plan.md`) | `sub:frt-app-schema+frt-sim`, `sub:frt-store+frt-app+frt-broker+frt-sync` | Met | F-006 | Eight new fact tests exist, as claimed. The three groups named in the plan (race, readers after a change of rights, views given up) are covered. One fact test is weaker than its comment |

## 4. Canonical findings

### F-001 · Critical · Closing the store can hang for ever on the follower thread

- **Severity / Confidence / Category / Slice / Req:** Critical / high / `concurrency` / `sub:frt-store+frt-app+frt-broker+frt-sync` / R-08, R-10
- **Location:** `crates/frt-store/src/follow.rs:121`

**Issue.** The thread wakes and reads `closing == false`. `close()` then sets `closing` and calls `wake()`. The flag is still set, so there is no `unpark`. The thread clears the flag in `take()`, finishes its step and parks for ever. `Store::drop` waits in `join`.

**Evidence.** crates/frt-store/src/store.rs:378 → crates/frt-store/src/follow.rs:104-109 → crates/frt-store/src/inbox.rs:35 (`swap` returns true) → crates/frt-store/src/follow.rs:125 → crates/frt-store/src/follow.rs:119 → crates/frt-store/src/inbox.rs:48

All places: crates/frt-store/src/follow.rs:121-125 (with crates/frt-store/src/inbox.rs:34-51)

**Fix.** Keep "woken" and "closed" in one atomic, and never clear "closed".

**Test.** Wake and close a follower 10,000 times with a timeout.

**At HEAD.** Fixed (by 8733b8d)

### F-002 · High · Unfinished live jobs keep the database locked after closing

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-store+frt-app+frt-broker+frt-sync` / R-09
- **Location:** `crates/frt-store/src/reader.rs:305`

**Issue.** Add a live query and drop the store at once, or drop it while a job waits or is between two batches. The reader threads exit. `close` marks the job `Over` but leaves it in `all.queries`. `QueryRows` removes its own entry, but `JobHandle` has no `Drop` (766-775). The cycle Reader → queries → Call → Inner → Reader stays, and Inner also holds Own and the Database. fdb's directory lock is never released, so reopening in the same process fails, also the reopening that a failed sync requires.

**Evidence.** crates/frt-store/src/store.rs:380 → crates/frt-store/src/reader.rs:292-319 → `Call.app` (crates/frt-store/src/reader.rs:56) → `Inner.own`/`Inner.reader` (crates/frt-store/src/app.rs:200, 206) → fdb src/db/mod.rs `acquire_directory_lock`

All places: crates/frt-store/src/reader.rs:305-319

**Fix.** In `close`, remove abandoned entries and drop them outside the lock.

**Test.** Add a live query, drop group, app and store, reopen the same directory, 1,000 times. `a_closed_store_answers` (crates/frt-store/src/live_tests.rs:367) never reopens.

**At HEAD.** Fixed (crates/frt-store/src/reader.rs:415-421, by bd356ad)

### F-003 · Medium · Random runs cannot detect mixed or wrongly versioned bundles

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-app-schema+frt-sim` / R-10
- **Location:** `crates/frt-sim/src/live.rs:429`

**Issue.** The exit check wants the rows to equal a new query "at this version". In the harness, every write waits for its commit before the same thread calls `take`. So no commit ever lands during a `take`, and the goal is always the newest commit. `bundle.version` is only checked not to go backwards. If `Changes::next` ignored `goal`, query A could be at V and query B at V+1 in one bundle. If the store always reported version 0, that would pass too. All 10,000 runs would stay green in both cases.

**Evidence.** `World::write` live.rs:352 → `run_unlimited` waits for the job (crates/frt-store/src/writer.rs:197-203) → `take` live.rs:382 → `goal = own.version()` (follow.rs:279) → `take_if(commit <= goal)` (crates/frt-store/src/source.rs:66) never has to hold anything back. In this commit, crates/frt-store/src/live_tests.rs:202 checks the version only while nothing writes, and `queries_come_and_go_while_others_write` (live_tests.rs:415) compares rows only at the end.

**Fix.** Add a mode in which another thread commits during `take`, and compare each bundle with the content recorded for its version. In the quiet mode, assert that the version equals the last commit.

**Test.** A writer changes a counter in two tables in one transaction, and two live queries must show the same counter in every bundle.

**At HEAD.** The harness is unchanged (crates/frt-sim/src/live.rs:260 and 297). The store has a direct test since bd356ad, `a_commit_overtakes_take_between_two_sources` in crates/frt-store/src/live_tests.rs.

### F-004 · Medium · The harness silently drops live queries that the store wrongly refuses

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-app-schema+frt-sim` / R-10
- **Location:** `crates/frt-sim/src/live.rs:641`

**Issue.** Every `Error::Live` or `Error::Query` removes the query from the run, whatever the reason. The comment assumes missing rights, but `RIGHTS[0]` grants everything and is used in more than half of the runs. If a regression refuses `... LIMIT $1` (query 16), it disappears from every run. The rarity check still passes, because it counts five kinds, not 18 queries, and query 17 (`LIMIT 3`) keeps "LIMIT" above 100. The same holds for single joins and lists.

**Evidence.** `Shape::new` or `check_live` fails → `Error::Live { number, reason }` (crates/frt-store/src/app.rs:232 and 493-503) → `known.remove(number)` live.rs:644, reason discarded → `kinds` counted by kind (live.rs:556-559) → `too_rare` live.rs:184.

All places: crates/frt-sim/src/live.rs:641-645

**Fix.** Work out from the rights which queries are allowed, and fail on any other refusal. Count each query separately.

**Test.** With `RIGHTS[0]`, assert that all 18 queries are installed.

**At HEAD.** Still present (crates/frt-sim/src/live_link.rs:282-283). The newer crates/frt-sim/src/followed.rs:221 does it correctly for its own queries.

### F-005 · Medium · A failed source is forgotten when another one ends the turn

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-store+frt-app+frt-broker+frt-sync` / R-06, R-08
- **Location:** `crates/frt-store/src/follow.rs:469`

**Issue.** Source 1 fails and goes into the local list `failed`. Source 2 then uses up the 4,096 rows, and `follow` returns false before `failed` is processed. Most fdb errors come again at the next read, but not one from reading the rows of a change: fdb has already taken that commit out of its queue. Example: `MemoryLimitExceeded` from "view_reader_scan", while other queries use up the query memory. The next step continues with the following commit. The app misses one delta, gets no `Ended` and no new snapshot, and stays wrong.
Limit: a delta in one memory run needs no reservation, so this needs a delta with several runs or one on disk. I did not produce one.

**Evidence.** crates/frt-store/src/source.rs:58-61 (change taken, then `rows.next_batch()?` fails, `ahead` stays empty) → crates/frt-store/src/follow.rs:474-476 → 469-471 → next step reads the next commit. fdb 2c54a2b: `poll_locked` in src/dbsp/view.rs does `pop_front`; src/sql/view_reader.rs:233-241 reserves memory.

All places: crates/frt-store/src/follow.rs:469-471 (with 474-484)

**Fix.** Process `failed` before every return, or remember the error in `Changes`.

**Test.** A source whose rows fail once, plus a second source with more than 4,096 changed rows; the first query must end or get a new snapshot.

**At HEAD.** Still present (crates/frt-store/src/follow.rs:489-491, whose comment assumes that the error repeats; crates/frt-store/src/source.rs:82-86)

**Checked.** follow.rs:470 returns while `failed` is a local list, and `Changes::next` has already taken the commit out of the reader (source.rs:58). Today the list is called `lost`, and the comment at follow.rs:490 says that a lost source reports it again. That does not hold if only the rows of one change failed.

### F-006 · Low · Fact test about complete changes does not notice lost changes

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-app-schema+frt-sim` / R-11
- **Location:** `crates/frt-sim/tests/fdb_facts.rs:546`

**Issue.** The comment promises that all changes up to the last commit are there. The test asserts only that the newest delivered commit is at least `last`, and that `count >= seen`. If fdb skipped a commit in the middle, `seen` would be too small and both assertions would still hold. The store relies on this fact for the version of a bundle.

**Evidence.** `seen = count(at)` (line 536) → `seen += rows` (line 542) → `count(later) >= seen` (line 547) is only an upper bound.

All places: crates/frt-sim/tests/fdb_facts.rs:546-547

**Fix.** The writer inserts IDs 0, 1, 2 and so on, one per commit. Read the IDs from the reader, and assert that they continue without a gap and that `seen` equals the largest ID + 1.

**Test.** That stricter assertion is the regression test.

**At HEAD.** Still present (crates/frt-sim/tests/fdb_facts.rs:863-864)

### F-007 · Low · A hanging random run never reports its seed

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-app-schema+frt-sim` / R-10
- **Location:** `crates/frt-sim/src/live.rs:382`

**Issue.** `PATIENCE` limits only the polling loops. `Group::take`, `run_unlimited` and dropping the store wait without a limit, and crates/frt-sim/src/main.rs prints the seed of a run only after an error or a panic. This happened: one process stood still until it was stopped after 580 s, and the results could only guess the seed from the name of a directory that was left behind.

**Evidence.** `run` → `take` → `receiver.recv()` without a limit (crates/frt-store/src/live.rs:69), or `drop(store)` → `follower.close()` → `join` (follow.rs:104-110).

**Fix.** Let a watchdog thread print the seed and abort the process if one run takes longer than, for example, 60 s.

**Test.** Block the follower with a hook, and expect the process to end with the seed in its output.

**At HEAD.** `take` still waits without a limit (crates/frt-sim/src/live_link.rs:365), and a search of crates/frt-sim/src found no watchdog.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (Closing the store can hang for ever on the follower thread)
- `sub:frt-store+frt-app+frt-broker+frt-sync`: F-002 (Unfinished live jobs keep the database locked after closing)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-003 (Random runs cannot detect mixed or wrongly versioned bundles); F-004 (The harness silently drops live queries that the store wrongly refuses); F-006 (Fact test about complete changes does not notice lost changes); F-007 (A hanging random run never reports its seed)
- `sub:frt-store+frt-app+frt-broker+frt-sync`: F-005 (A failed source is forgotten when another one ends the turn)

## 6. High-leverage tests to add

1. Commits from a second thread during `take`, with every bundle compared with the recorded content of its version (F-003).
2. All 18 queries installed with full rights, and a count for each query instead of each kind (F-004).
3. A reader opened during constant writing delivers every commit exactly once, checked by contiguous IDs (F-006).
4. Close at every job state (waiting, running, between batches), then reopen the directory.
5. Fail the n-th read of a change's rows with several busy sources, and compare with a new query.
6. Close while commits keep waking the follower.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- Whether any of the 18 queries is refused with full rights at this commit. The harness hides it, and I could not run it.
- That the run that hung stopped at the deadlock in follow.rs. The mistake follows from the code, but no stacks of that run were recorded.
- The numbers in the results document (10,000 runs, planted mistakes, idle time).
- `goal` moves forward with every commit (crates/frt-store/src/follow.rs:276-280). If changes arrive faster than they are read, `take` might never be answered. Not measured.
- A step that panics every time is repeated without end (crates/frt-store/src/follow.rs:137-141). I found no input that causes it. Fixed in 8733b8d.
