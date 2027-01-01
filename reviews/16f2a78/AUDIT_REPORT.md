# Audit of `16f2a78` · store: leave it to fdb to plan again as tables grow

Commit of 2026-12-31, range `16f2a78^..16f2a78`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

The store no longer counts new rows to prepare queries again, because the newer fdb does that itself. This removes code, and a new test shows it for four kinds of queries. The commit alone uses an fdb that cannot do it yet (F-001), and recursive queries lose a protection (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The commit alone uses an fdb without the new planning | `crates/frt-sim/tests/fdb_facts.rs:539` |
| F-002 | Low | Recursive queries keep old plans while somebody writes constantly | `crates/frt-store/src/housekeeping.rs:577` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store` | `crates/frt-sim/tests/fdb_facts.rs` (65)<br>`crates/frt-store/src/housekeeping.rs` (2)<br>`crates/frt-store/src/housekeeping_tests.rs` (30)<br>`crates/frt-store/src/own.rs` (37) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/app_a2_results.md` (3)<br>`specs/frt_store.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Queries that were prepared for empty tables stay fast as the tables grow | `sub:frt-sim+frt-store` | Partial | F-002 | crates/frt-sim/tests/fdb_facts.rs, `prepared_queries_follow_tables_that_grow`; not for recursive ones |
| R-02 | No part of the old correction is left | `sub:frt-sim+frt-store` | Met | — | `Grown`, `GROWN_ROWS` and their test are removed |
| R-03 | The commit works by itself | `sub:frt-sim+frt-store` | Partial | F-001 | Cargo.lock still names the older fdb |
| R-04 | The specification says what the store relies on | `sub:frt-sim+frt-store` | Met | — | specs/frt_store.md:98 |

## 4. Canonical findings

### F-001 · Low · The commit alone uses an fdb without the new planning

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:frt-sim+frt-store` / R-03
- **Location:** `crates/frt-sim/tests/fdb_facts.rs:539`

**Issue.** The workaround is gone, but `Cargo.lock` still names `b5066e1`. The message of the commit says that an older fdb "can read a whole space for a single key". Whoever builds or bisects at this commit gets that, and probably a new test that fails.

**Evidence.** Cargo.lock names `b5066e1` here, and `6b7bcbc` only in the next commit, `a49c12b`

**Fix.** Update the dependency first, or in the same commit.

**At HEAD.** Solved by `a49c12b`.

### F-002 · Low · Recursive queries keep old plans while somebody writes constantly

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `perf` / `sub:frt-sim+frt-store` / R-01
- **Location:** `crates/frt-store/src/housekeeping.rs:577`

**Issue.** fdb does not plan recursive queries again when a table grows. The store now does it only after cleaning is complete, after a new index and after a join. Cleaning stops as soon as something is written. So during a long import, a recursive query that was prepared for empty tables, for example over nested tasks, can go on reading a whole space for each step. Before this commit, 64 new rows were enough to renew it.

**Evidence.** `clean` leaves with `must_stop` when `state.changes` differs → `renew_plans` in line 577 is not reached. The removed test had this case: "While somebody writes all the time, there is no pause for housekeeping."

**Fix.** Prepare recursive queries again when their tables have grown, or let fdb do it.

**Test.** A recursive query over 20,000 rows that were written without a pause. Limit the number of rows that it reads.

**At HEAD.** Still present (crates/frt-store/src/housekeeping.rs:577).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sim+frt-store`: F-001 (The commit alone uses an fdb without the new planning)
- `dom:concurrency-perf`: F-002 (Recursive queries keep old plans while somebody writes constantly)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by the orchestrator alone: the complete diff of the code, and the code that calls it or that it calls. Nothing was built or tested.

**Not verified:**

- Whether the new test fails with the older fdb. It was not run.
