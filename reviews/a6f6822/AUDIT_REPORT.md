# Audit of `a6f6822` · store find out why changes miss 8 ms during queries

Commit of 2026-12-25, range `a6f6822^..a6f6822`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium

The three parts of a change are measured at the right places. The decision to leave the store as it is rests on a disk with a constant delay that is not in the repository, and on 400 changes for each run (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The measurement behind the decision cannot be repeated | `crates/frt-sim/examples/store_times.rs:386` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/examples/store_times.rs` (73) | R-01 |
| `sub:docs` (low risk) | `plans/store_s1_results.md` (25)<br>`specs/frt_store.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: commit message "store find out why changes miss 8 ms during queries".

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The measurement code measures what the results claim | `sub:frt-sim` | Partial | F-001 | The three parts of the time are measured correctly (store_times.rs:459-479; the hook runs directly before and after the commit). The main conclusion comes from something that is not in the code. |

## 4. Canonical findings

### F-001 · Medium · The measurement behind the decision cannot be repeated

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-sim` / R-01
- **Location:** `crates/frt-sim/examples/store_times.rs:386`

**Issue.** The results close problem 6 with "With a constant disk the target of 8 ms holds". That disk ("files in memory, each sync waits for 1.5 ms") exists neither in this program nor anywhere else in the commit, and the results do not say how it was made. The program itself says that `TMPDIR` must not be in memory. The four endless loops and the trial with `nice` are missing too. Nobody can repeat the measurement that the decision rests on.
- The evidence is also thin. 400 changes leave 320 in the view, so p99 is the fourth-largest value. Two runs gave 7.1 and 7.7 ms against a limit of 8 ms. The same table shows 16 ms as soon as other programs use 2 to 3 processors.
- The trial with three threads compares with "10, 24 and 34 ms" for eight threads without naming the disk (plans/store_s1_results.md:465).

**Evidence.** `count` = 400 → :448-467 (every fifth change is not in the view) → `part(.., 99)` in measure/mod.rs:98 → plans/store_s1_results.md:450-454 → specs/frt_store.md:186.

All places: crates/frt-sim/examples/store_times.rs:386-516 (usage text :7-9)

**Fix.** Add the constant delay as an option of the program, for example a sleep in the write hook at `Point::Commit` with unsynced files, and use at least the 3,000 changes of phase G.

**Test.** With the delay on, the part "the commit" is at least 1.5 ms for every change.

**At HEAD.** Still present (store_times.rs:396; plans/store_s1_results.md:448-465).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-sim`: F-001 (The measurement behind the decision cannot be repeated)

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. The check in F-001.
2. Print the number of values above 8 ms next to p99, so that a result from four values is visible.
3. Repeat the run with three and eight threads on the same named disk.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Whether the disk really gets slower because of busy processors. The results say themselves that this was not checked.
