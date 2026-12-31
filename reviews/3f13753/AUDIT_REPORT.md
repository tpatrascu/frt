# Audit of `3f13753` · sync implement phase F

Commit of 2026-12-25, range `3f13753^..3f13753`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The added checks strengthen the random runs, and nothing was weakened. The results say openly that 14 of 15 planted mistakes are found by random runs, and number 14 only by a unit test.

One of the new checks copies the rule of the library that it should check, so both make the same mistake (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The check of the home's numbers repeats the rule of the library | `crates/frt-sim/src/world.rs:258` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/src/files.rs` (2)<br>`crates/frt-sim/src/store.rs` (10)<br>`crates/frt-sim/src/world.rs` (34) | R-01, R-02 |
| `sub:docs` (low risk) | `plans/sync_two_stores_plan.md` (2)<br>`plans/sync_two_stores_results.md` (57) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 9 "F", at this commit.

| Req ID | Requirement | Slice | Status | Findings |
| --- | --- | --- | --- | --- |
| R-01 | Each of the 15 planted mistakes is found within 1,000 random runs; if not, tests were improved first; results document records it truthfully | `sub:frt-sim` | Partial | — |
| R-02 | The changes in the test program really strengthen detection and do not weaken any check | `sub:frt-sim` | Met | F-001 |

## 4. Canonical findings

### F-001 · Low · The check of the home's numbers repeats the rule of the library

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim` / R-02
- **Location:** `crates/frt-sim/src/world.rs:258`

**Issue.** The new check says that the home may give out no number while it lacks entries. It learns what others have from the last `Have` that arrived, exactly like the library. The defect F-001 of `b535dbe` therefore stays invisible: a delayed `Have` lowers the end in both, and the `HistoriesDiffer` that follows is allowed after a return.

**Evidence.** `noticed` (`:258`): `device.ends.insert(from, have.log_number)` → comparison with `end` → no error → `allowed` accepts the later stop.

**Fix.** Compare with what the other devices really have in their logs.

**Test.** The script "`Have(3)`, older `Have(1)`, local change on the home" must fail.

**At HEAD.** Still present (`crates/frt-sim/src/world.rs:879`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The check of the home's numbers repeats the rule of the library)

## 6. High-leverage tests to add

1. The check above, based on the real logs of connected devices.
2. A failure in the second transaction of one call.
3. A script in the repository that plants the 15 mistakes, so that the claim can be repeated.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** The numbers of runs in the table of planted mistakes, since the altered copies are not in the commit. That mistake 14 is harmless was only compared with comments in fdb, not traced.
