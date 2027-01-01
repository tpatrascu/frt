# Audit of `a6f6822` · store find out why changes miss 8 ms during queries

Commit of 2026-12-25, range `a6f6822^..a6f6822`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium

The commit explains why changes take longer than 8 ms during expensive queries, and decides to leave the store as it is. `store_times` now shows three parts of the time of a change, and it measures them at the right places. But the decision rests on a disk with a constant delay that is not in the repository (F-001). The user has since accepted the missed target, but nobody can repeat the measurement, also not today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The measurement that the decision rests on cannot be repeated | `plans/store_s1_results.md:450` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/examples/store_times.rs` (73) | R-01 |
| `sub:docs` (low risk) | `plans/store_s1_results.md` (25)<br>`specs/frt_store.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: commit message "store find out why changes miss 8 ms during queries".

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The measurement code measures what the results claim | `sub:frt-sim` | Partial | F-001 | The three parts are measured directly before and after the commit and when the view has the change (crates/frt-sim/examples/store_times.rs:459-479, :975-1000). The constant disk, on which the conclusion rests, is missing |

## 4. Canonical findings

### F-001 · Medium · The measurement that the decision rests on cannot be repeated

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:docs` / R-01
- **Location:** `plans/store_s1_results.md:450`

**Issue.** The results close problem 6 with the sentence "With a constant disk the target of 8 ms holds". For this disk, the files are in memory and each sync waits for 1.5 ms. Neither `store_times` nor any other file of the commit can do that, and the results do not say how it was done. The program itself says that `TMPDIR` must not be in memory. The trial with a lower priority for the threads is missing as well.
The evidence is also weaker than the sentence says:
- Each run has 400 changes, so p99 is the fourth-largest value. The two runs gave 7.1 and 7.7 ms, and the limit is 8 ms.
- With the same constant disk, p99 is 16 ms as soon as other programs use two to three processors. So the disk is not the only cause, although the table of problems and the specification name only the disk. The commit message says "p99 stays below 8 ms" without this condition.
- The trial with three threads compares "6.5, 19 and 35 ms" with "10, 24 and 34 ms", but it does not say which disk was used.
Whoever wants to check the decision on another computer cannot separate the disk from the processors.

**Evidence.** crates/frt-sim/examples/store_times.rs:386-516 always syncs the real files (:394), and :7-9 forbids a directory in memory. plans/store_s1_results.md:383, :448-455 and :465. specs/frt_store.md:186. `part` in crates/frt-sim/examples/measure/mod.rs:98-99 returns the value at position 396 of 400.

**Fix.** Add the constant delay as an option of `store_times`, for example as a pause in the write hook at `Point::Commit` with files that are not synced. Repeat the runs with the 3,000 changes of phase G, and name the disk for every number.

**Test.** With the option on, the part "the commit" is at least 1.5 ms for every change.

**At HEAD.** Still present (plans/store_s1_results.md:448-465, and crates/frt-sim/examples/store_times.rs has no such option). The missed target was accepted on 2026-12-26 and 2026-12-28.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-sim`: F-001 (The measurement that the decision rests on cannot be repeated)

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Print next to p99 how many values are above 8 ms. Then it is visible when only four values decide.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- Whether busy processors really slow down the disk of this computer. The results say themselves that this was not checked.
- All measured times.
