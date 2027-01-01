# Audit of `c896782` · broker: make two tests of phase C reliable

Commit of 2026-12-27, range `c896782^..c896782`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

This commit wants to make two tests of `b3.rs` independent of timing. The first one now waits until the broker has counted the failure and the process of the store has ended, which is correct. The second one saves 300 rows instead of 600. On a fast disk or in memory, the app is then done before all twenty stores are dead, and the test fails (F-001). That was corrected later in `865f38a` ("broker: save enough rows to outlast twenty dead stores"), so nothing is open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | 300 rows can be saved before all twenty stores are dead | `crates/frt-broker/tests/b3.rs:519` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/tests/b3.rs` (15) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: the commit message. The change belongs to phase C of `plans/broker_b3_plan.md`.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `a_damaged_database_stays_as_it_is_and_wakes_up_nobody` waits until the failure is counted and the store process has ended | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b3.rs:666-675 and 687. `failures` rises only in `StoreLife::ended`, which also sets `Stopped` |
| R-02 | `an_app_survives_twenty_dead_stores_and_saves_every_row_once` saves 300 rows, overlaps all twenty kills, and ends within the time limit | `sub:frt-broker` | Partial | F-001 | crates/frt-broker/tests/b3.rs:519-534. The time limit holds, but 300 rows do not always last for twenty kills |

## 4. Canonical findings

### F-001 · Low · 300 rows can be saved before all twenty stores are dead

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker` / R-02
- **Location:** `crates/frt-broker/tests/b3.rs:519`

**Issue.** The test kills twenty stores while one app saves rows, and it expects 21 opened channels. The app saves each row as a batch of its own. The time per row depends on the disk, and the home of the test is in the temporary folder, which can be in memory. If the app saves about 30 rows between two kills, it is done after about 11 kills. Then it ends, no channel opens any more, and the test fails although the broker is right.

**Evidence.** b3.rs:519 (300 rows) → b3.rs:524 waits for one open channel in each of the twenty rounds → without an app it runs into the 8 s of `until` (crates/frt-broker/tests/common/mod.rs:181). The message of `865f38a` reports exactly this.

**Fix.** Save clearly more rows than all kills need, and give the app more time for the rest.

**Test.** None, this is a test itself.

**At HEAD.** Fixed in `865f38a` with 1,000 rows (crates/frt-broker/tests/b3.rs:487). Line 502 now allows 40 s.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

Nothing to do at HEAD: F-001

## 6. High-leverage tests to add

- None.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

Not taken over from the earlier report:

- Low, "Results still say the kill test saves 600 rows": plans/broker_b3_results.md:71 describes the run of phase C (`3b541c8`), and the test saved 600 rows then. The sentence records a measurement and stays true after the test has changed.

**Not verified:**

- I did not run the tests, so the times in the commit message are not confirmed.
