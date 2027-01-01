# Audit of `76def4c` · FDB2 C: buffer first-view deltas and charge shared view memory by scope

Commit of 2026-12-27, range `76def4c^..76def4c`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

fdb keeps the changes that a first view needs, so the empty views of the store are gone. If many apps fill the shared memory together, one of them can lose a query as "too large" although it is within its own limit (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Shared memory pressure can end a live query as "too large" | `crates/frt-store/src/answer.rs:62` |
| F-002 | Low | The specification still describes the removed empty views | `specs/frt_store.md:47` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store` | `crates/frt-sim/src/live.rs` (70)<br>`crates/frt-sim/src/main.rs` (6)<br>`crates/frt-sim/src/twins.rs` (119)<br>`crates/frt-sim/tests/fdb_facts.rs` (27)<br>`crates/frt-store/src/answer.rs` (60)<br>`crates/frt-store/src/app.rs` (5)<br>`crates/frt-store/src/live_tests.rs` (70)<br>`crates/frt-store/src/own.rs` (43)<br>`crates/frt-store/src/reader.rs` (15)<br>`crates/frt-store/src/source.rs` (13)<br>`crates/frt-store/src/store.rs` (17)<br>`crates/frt-store/src/write_tests.rs` (2)<br>`crates/frt-store/src/writer.rs` (21) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (59)<br>`plans/store_s2_plan.md` (12)<br>`plans/store_s2_results.md` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb2_plan.md, section "4. C — Open the first view safely and charge actual memory (FI-28, FI-31, FI-35)", as of HEAD.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Extend [fdb_facts.rs] with the existing first-view interleaving. Write in a transaction, attach the first reader through a new view, then commit. With `always_buffer_logical_deltas = true` and no keeper, require a successful commit and exactly one change. Retain the default-off race as a control. | `sub:frt-sim+frt-store` | Met | — | fdb_facts.rs:349 |
| R-02 | Enable the flag in [Store::open]. Delete `Own::keep_watching`, `KEEPER_BYTES`, `keeper_bytes` and the budget addition. Inspect all views on open to prove there are no `frt_watch_*` views. In [live_tests.rs] create a real host view as a fixture and verify an app cannot select or drop it or create its own through SQL. | `sub:frt-sim+frt-store` | Met | — | crates/frt-store/src/store.rs:133, crates/frt-store/src/live_tests.rs:435, 490 (no views after opening; a real host view as fixture) |
| R-03 | Keep the bounded [writer retry] and its injected-race test initially. Count actual `Error::Raced` results before retry, including exhaustion. Expose that count to the release simulator through its test instrumentation. Exercise real submissions as well as `queries_come_and_go_while_others_write`, whose writer uses host SQL direc | `sub:frt-sim+frt-store` | Met | — | crates/frt-store/src/writer.rs:425-440, write_tests.rs (3/3, then 7/6), frt-sim crates/frt-store/src/live.rs:724 |
| R-04 | Replace `VIEWS_APPS` with a shared 256 MiB starting ceiling, keep 64 MiB per user and allow a 64 MiB shared ceiling in tests. Keep query memory separate. Match `MemoryLimitExceeded.scope` exhaustively in [answer.rs]. Return `Busy` for `Global` and `GlobalViewPool`, `TooLarge` for `Statement`, `View` and `UserViewPool`. Keep evic | `sub:frt-sim+frt-store` | Met | F-001 | crates/frt-store/src/store.rs:64, 139, crates/frt-store/src/answer.rs:68-73. `is_shortage` is gone |
| R-05 | Update [S2] D5, the corresponding planted fault in E and B step 4. Replace the 1 GiB workaround with measured shared usage. Mark the old measurements as historical. | `sub:frt-sim+frt-store` | Partial | F-002 | The S2 plan is updated, the specification is not |
| R-06 | Exit check: Keep small live queries open simultaneously for 32 different app users under the 64 MiB shared cap. Read a snapshot and a subsequent change for each. Force all five scopes, release pressure and retry the global failures. Extend [twins] with equal visible data and different hidden usage or limits. Under the same global failure, only the fixed answer reaches the app. No sizes, other user identity or diagnostic text escape. | `sub:frt-sim+frt-store` | Met | — | crates/frt-store/src/live_tests.rs:435, answer.rs (five scopes, on fdb's budgets directly), twins.rs:1025 |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 76def4c^:plans/improvements_for_fdb2_plan.md`) | `sub:frt-sim+frt-store` | Met | — | Failed hostile runs under load are reported |

## 4. Canonical findings

### F-001 · Low · Shared memory pressure can end a live query as "too large"

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-sim+frt-store` / R-04
- **Location:** `crates/frt-store/src/answer.rs:62`

**Issue.** The new shared ceiling is 256 MiB with 64 MiB per app, so five apps within their limits can exceed it during a commit. fdb then gives up the view of a large consumer with `OutOfMemory`, which has no scope. The app gets `Ended(TooLarge)`, although the plan text of this commit says that global view pressure gives `Busy` (store_s2_plan.md:222). The FDB2 plan says "keep eviction handling separate", so this may be accepted, but no document says so.

**Evidence.** Fdb src/dbsp/view.rs:2632, 4459-4482 → `ViewEvicted` → crates/frt-store/src/follow.rs:507-509 → crates/frt-store/src/answer.rs:62

**Fix.** Compare the reason's `limit` with the shared ceiling, or let fdb report the scope.

**Test.** Fill the pool with several apps by commits, not by opening views.

**At HEAD.** Still present (crates/frt-store/src/answer.rs:64)

### F-002 · Low · The specification still describes the removed empty views

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-05
- **Location:** `specs/frt_store.md:47`

**Issue.** It still promises one empty view per table and 1 MiB for each, which this commit deleted.

**Evidence.** All places: specs/frt_store.md:47, 124

**Fix.** Describe `always_buffer_logical_deltas` and the shared ceiling.

**Test.** None.

**At HEAD.** Fixed (specs/frt_store.md:51, 135)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:docs`: F-002 (The specification still describes the removed empty views)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sim+frt-store`: F-001 (Shared memory pressure can end a live query as "too large")

## 6. High-leverage tests to add

1. Eviction on commit under the shared ceiling, with several apps.
2. `Statement`, `View` and `UserViewPool` limits reached through real app calls.
3. Planted mistake: buffering off with the retry on; the race counter must fail the run.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- 10,000 live runs with zero races, and the measured 4,243,712 bytes: not repeated.
