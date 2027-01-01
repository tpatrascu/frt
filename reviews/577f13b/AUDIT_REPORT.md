# Audit of `577f13b` · plans/store_s2_plan.md

Commit of 2026-12-26, range `577f13b^..577f13b`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium, 1 Low

The commit adds the plan for step S2 of the store (live queries), moves fdb to `c29dba3`, and writes down which problems of S1 this version solves. The statements about S1 agree with the results, and the pin agrees with the text. The limits of the plan have three gaps. Snapshots that nobody takes have no common limit (F-001), the memory for views does not suffice for the 16 apps that the plan promises (F-002), and a `Take` after many new snapshots cannot end within the time of one query (F-003). The pin also moved before all required checks had run, which the results say openly (F-004). All four are fixed today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Snapshots that an app never takes can need 1.6 GB in the store | `plans/store_s2_plan.md:178` |
| F-002 | Medium | The memory for views is not enough for the promised 16 apps | `plans/store_s2_plan.md:192` |
| F-003 | Medium | Many slow queries cannot all have a new snapshot within one query time | `plans/store_s2_plan.md:108` |
| F-004 | Low | The new version of fdb is used before its required checks have run | `Cargo.lock:256` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:deps` | `Cargo.lock` (4) | R-01, R-02, R-03 |
| `sub:docs` | `plans/store_s1_plan.md` (16)<br>`plans/store_s1_results.md` (61)<br>`plans/store_s2_plan.md` (313)<br>`specs/frt_store.md` (16) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | S1 status is updated with evidence | `sub:deps`, `sub:docs` | Met | — | `plans/store_s1_results.md:495-529` lists each solved problem with its test, the two tests that still fail, and what is left to do |
| R-02 | S2 limits keep a hostile app within its memory | `sub:deps`, `sub:docs` | Partial | F-001, F-002, F-003 | `plans/store_s2_plan.md:172-192` limits waiting changes, views and single snapshots, but not all snapshots together, and the memory for views does not add up |
| R-03 | The pin agrees with the text and was checked | `sub:deps`, `sub:docs` | Partial | F-004 | `Cargo.lock:256` names `c29dba3` like `plans/store_s1_results.md:497`. `plans/store_s1_results.md:524` says which checks have not run |

## 4. Canonical findings

### F-001 · Medium · Snapshots that an app never takes can need 1.6 GB in the store

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:docs` / R-02
- **Location:** `plans/store_s2_plan.md:178`

**Issue.** The plan allows 100 live queries for each app and 16 MiB for each snapshot. Its common limit of 16 MiB counts only waiting changes. The store reads the snapshot as soon as a query is added. A hostile app adds 100 queries with long rows and never calls `take`. The store then holds up to 1.6 GB for one app, although the exit check says that such an app "uses less than its limits", and the goal says that no app can exceed a limit.

**Evidence.** `plans/store_s2_plan.md:175` allows 100 queries, `178` allows 16 MiB per snapshot, and `176-177` limit only changes. `plans/store_s2_plan.md:146` starts the snapshot when the query is added. The goal is `plans/store_s2_plan.md:18`, and the exit check is `plans/store_s2_plan.md:195`.

**Fix.** Limit all rows that are ready but not taken to 64 MiB for each app. Read a larger snapshot only when the app asks for it.

**Test.** Open 100 queries with 16 MiB each and never take. The memory of the store must stay below the common limit.

**At HEAD.** Fixed in `3a6be5a` (`MAX_READY_BYTES`, `crates/frt-store/src/lives.rs:21`, `crates/frt-store/src/follow.rs:454`).

### F-002 · Medium · The memory for views is not enough for the promised 16 apps

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:docs` / R-02
- **Location:** `plans/store_s2_plan.md:192`

**Issue.** The plan sets 1 GiB, which is exactly 16 pools of 64 MiB. But decision D5 also creates one empty view of the store on each shared table. These views belong to no user, and fdb reserves the whole limit of each from the same 1 GiB. The standard limit is 64 MiB and the smallest one is 1 MiB, and the plan sets none. So at most 15 apps fit. With the standard limit, each shared table costs the place of one app, and with 16 tables no app can open a live query with a view. The app gets `Busy` although it has done nothing wrong.

**Evidence.** `plans/store_s2_plan.md:192` computes only the pools of the apps. `plans/store_s2_plan.md:120` and `139` create the views of the store. In fdb `c29dba3`, `memory_for_view` claims `limit_bytes` for a view without a user from the same budget (`crates/fdb-query/src/exec/spill/memory.rs:235-253`), and `docs/CONFIGURATION.md:178-180` says "add what your own views claim".

**Fix.** Set the smallest limit for the empty views, and add their number to the budget.

**Test.** A schema with 16 tables and 16 apps that each open one total. All of them must get a snapshot.

**At HEAD.** Fixed in `76def4c` (the store has no views of its own anymore, and fdb counts only memory that is used).

### F-003 · Medium · Many slow queries cannot all have a new snapshot within one query time

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `perf` / `sub:docs` / R-02
- **Location:** `plans/store_s2_plan.md:108`

**Issue.** After a `Reset`, `Take` waits for all queries that need a new snapshot, "at most the time limit of a query", and ends the rest with `Timeout`. But only four queries of an app run at once.
1. An app has 100 live queries that take 0.5 s each. That is well within the limit of 2 s.
2. Its grant changes, so each query that is still allowed needs a new snapshot.
3. Four at a time need about 12.5 s. After 2 s, only about 16 are ready.
4. All others end with `Timeout`, although each one keeps its limit. Calls beyond 32 get `Busy` from S1.

**Evidence.** `plans/store_s2_plan.md:108` and `311` promise the time of one query. `plans/store_s2_plan.md:164` runs the creation of a view "as one of the four queries of the app". `plans/store_s2_plan.md:170` gives every allowed query a new snapshot after a change of rights. The limits of S1 are `MAX_OPEN` and `MAX_CALLS` in `crates/frt-store/src/reader.rs:25-27`.

**Fix.** Count the time only while a query runs, or allow the time of one query for every four that are missing.

**Test.** 40 queries with a view that take half of their time each. After a change of the grant, one `Take` must deliver all of them.

**At HEAD.** Fixed in `e358e29` (the time of a query for every four queries that are missing, `plans/store_s2_results.md:439`).

### F-004 · Low · The new version of fdb is used before its required checks have run

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:deps` / R-03
- **Location:** `Cargo.lock:256`

**Issue.** `Cargo.lock` moves to fdb `c29dba3`, but the tests of `frt-sync`, `clippy`, the 100,000 twin runs and the measurements have not run with it. One run of the hostile test exceeded its own limit (1.44 s instead of 0.8 s), and some limits of S1 were not tested one by one. The four tests for the solved problems still have `#[ignore]`, so the usual test run does not protect them. The results say all of this, but the message of the commit does not name the new version, so a later failure is hard to trace to it.

**Evidence.** `plans/store_s1_results.md:506`, `518` and `522-524`. The ignored tests are `crates/frt-store/src/write_tests.rs:646`, `crates/frt-store/src/query_tests.rs:299`, `crates/frt-store/src/housekeeping_tests.rs:807` and `crates/frt-store/tests/hostile.rs:651`. The rule is `plans/store_s1_plan.md:299`.

**Fix.** Move the version in a commit of its own, together with the checks and the four tests.

**Test.** None needed beyond the four tests.

**At HEAD.** Fixed in `0c613bc` (the four tests run by default, and the open checks are recorded with fdb `2c54a2bd`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

Nothing to do at HEAD: F-001, F-002, F-003, F-004

## 6. High-leverage tests to add

- An app that opens the allowed 100 queries with the allowed 16 MiB each, never takes, and is then compared with its limits (F-001).

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- Creating the empty views of D5 may read all rows of each shared table at every opening, as long as fdb has no views without contents. I did not follow whether the planner of fdb avoids the scan when the condition is never true.
- The measurements in section 2 of the plan. I did not run anything.
