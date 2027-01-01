# Audit of `3f13753` · sync implement phase F

Commit of 2026-12-25, range `3f13753^..3f13753`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit proves with planted mistakes that the random runs find errors, and improves the test program for that. It does what the plan asks. 14 of 15 mistakes were found by random runs, and the results say openly that number 14 was found only by a unit test. No check became weaker. One new check uses the same rule as the library that it tests (F-001), and this is still so today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The check of the home uses the same rule as the library | `crates/frt-sim/src/world.rs:258` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/src/files.rs` (2)<br>`crates/frt-sim/src/store.rs` (10)<br>`crates/frt-sim/src/world.rs` (34) | R-01, R-02 |
| `sub:docs` (low risk) | `plans/sync_two_stores_plan.md` (2)<br>`plans/sync_two_stores_results.md` (57) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 9 "F", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Each of the 15 planted mistakes is found within 1,000 random runs; if not, tests were improved first; results document records it truthfully | `sub:frt-sim` | Partial | — | 14 mistakes found within 1,000 runs, number 14 only by a unit test (plans/sync_two_stores_results.md:236, :256, :263). The plan was changed accordingly (plans/sync_two_stores_plan.md:277) |
| R-02 | The changes in the test program really strengthen detection and do not weaken any check | `sub:frt-sim` | Met | F-001 | `noticed` adds two checks after each call (crates/frt-sim/src/world.rs:249-267), and no old check was removed |

## 4. Canonical findings

### F-001 · Low · The check of the home uses the same rule as the library

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim` / R-02
- **Location:** `crates/frt-sim/src/world.rs:258`

**Issue.** The new check reports a home that gives out a number although it lacks entries. It learns the end of the log from the last `Have` that arrived, exactly like the library. If an older `Have` arrives after a newer one, both forget the higher end together. The home then gives out a number twice, and the check stays silent. The error that follows later is allowed in runs with old copies, so nobody notices.

**Evidence.** crates/frt-sim/src/world.rs:258 (`device.ends.insert(from, have.log_number)`) → :262-264 (compares with this end) and crates/frt-sync/src/exchange.rs:156 (`self.ends.insert(from, number)`) → exchange.rs:134-136. Example: the home returned to entry 1. `Have` with 3 arrives, then an older one with 1. Both ends are 1 again.

**Fix.** Compare with the logs that the connected devices really have. The test program can read them.

**Test.** The script "`Have` with 3, older `Have` with 1, own change of the home" must fail in the test program.

**At HEAD.** Still present (crates/frt-sim/src/world.rs:879).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The check of the home uses the same rule as the library)

## 6. High-leverage tests to add

- Keep the planted mistakes as a script in the repository, so that everybody can repeat phase F. Today, tests/planted/mistakes.py does this.
- Let a second transaction of the same call fail. `Faulty` fails once per call.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The altered copies are not part of the commit. So I could not confirm the numbers of runs in the table, nor that the mistakes were planted as described.
- That mistake 14 does no harm with today's fdb is explained in the results, but I did not follow it through fdb.
