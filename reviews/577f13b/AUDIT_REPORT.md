# Audit of `577f13b` · plans/store_s2_plan.md

Commit of 2026-12-26, range `577f13b^..577f13b`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 1 Low

The plan for S2 fits the state of S1. It had no common limit for rows that are ready but not fetched (F-001, corrected in phase B). The new version of fdb was taken over before the tests of `frt-sync` had run with it (F-002, done later).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | No total limit for snapshots that wait to be taken | `plans/store_s2_plan.md:178` |
| F-002 | Low | Database pin moved before the sync tests ran with it | `Cargo.lock (source of `fdb`)` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:deps` | `Cargo.lock` (4) | R-01, R-02, R-03 |
| `sub:docs` | `plans/store_s1_plan.md` (16)<br>`plans/store_s1_results.md` (61)<br>`plans/store_s2_plan.md` (313)<br>`specs/frt_store.md` (16) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | S1 status is updated with evidence | `sub:deps`, `sub:docs` | Met | — | plans/store_s1_results.md |
| R-02 | S2 limits keep a hostile app within its memory | `sub:deps`, `sub:docs` | Partial | F-001 | plans/store_s2_plan.md:18, plans/store_s2_plan.md:178 |
| R-03 | The pin agrees with the text and was checked | `sub:deps`, `sub:docs` | Partial | F-002 | plans/store_s1_results.md:524 |

## 4. Canonical findings

### F-001 · Medium · No total limit for snapshots that wait to be taken

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:docs` / R-02
- **Location:** `plans/store_s2_plan.md:178`

**Issue.** The table limits live queries to 100 and one snapshot to 16 MiB, but not their sum. An app that opens 100 large queries and never calls `take` can hold 1.6 GB in the store, although "a hostile app can neither exceed a limit" is part of the definition of done.

**Evidence.** plans/store_s2_plan.md:18 → limits table ending at plans/store_s2_plan.md:178 (a total exists only for waiting changes, plans/store_s2_plan.md:177)

**Fix.** Limit all ready rows of an app to 64 MiB together.

**Test.** 100 queries of 16 MiB without `take` stay within the total.

**At HEAD.** Fixed (plans/store_s2_results.md, phase B, "Rows that are ready but not taken can need 64 MiB together", which names this gap)

### F-002 · Low · Database pin moved before the sync tests ran with it

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-03
- **Location:** `Cargo.lock (source of `fdb`)`

**Issue.** The results say that frt-sync tests, clippy and the 100,000 twin runs had not run with the new fdb. The commit message does not mention the pin, so a later failure is hard to connect with this commit.

**Evidence.** Cargo.lock (c29dba3) → plans/store_s1_results.md:524

**Fix.** Move the pin in its own commit after the checks, or name the open checks in the message.

**Test.** None needed.

**At HEAD.** Closed by 0c613bc

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (No total limit for snapshots that wait to be taken)
- `sub:docs`: F-002 (Database pin moved before the sync tests ran with it)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** whether an fdb pool of 1 GiB (plans/store_s2_plan.md:192) fits next to everything else in a store process.
