# Audit of `c896782` · broker: make two tests of phase C reliable

Commit of 2026-12-27, range `c896782^..c896782`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

Two tests become less dependent on time. The first one now waits until the failure is counted, which is right. The second one saves only half as many rows, and that made it unreliable in another way (F-001). This was corrected the next day.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | 300 rows can be saved before the twenty stores are dead | `crates/frt-broker/tests/b3.rs:519` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/tests/b3.rs` (15) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: the commit message. The change belongs to phase C of `plans/broker_b3_plan.md`.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `a_damaged_database_stays_as_it_is_and_wakes_up_nobody` waits until the process of the store has ended | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b3.rs:665-675. It still compares the exact number of failures |
| R-02 | `an_app_survives_twenty_dead_stores_and_saves_every_row_once` ends within the time limit of the app | `sub:frt-broker` | Partial | F-001 | crates/frt-broker/tests/b3.rs:519-534 |

## 4. Canonical findings

### F-001 · Low · 300 rows can be saved before the twenty stores are dead

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker` / R-02
- **Location:** `crates/frt-broker/tests/b3.rs:519`

**Issue.** The test kills 20 stores while an app saves rows, and expects 21 openings. With 300 rows the app can be done after about 11 kills. The test then waits for a store that nobody needs, and fails although the broker is right.

**Evidence.** The message of `865f38a` reports exactly this. The app saves about 30 rows between two kills.

**Fix.** Save enough rows for all kills.

**Test.** None, this is a test itself.

**At HEAD.** Fixed in `865f38a` with 1,000 rows.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond those in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading, directly by the orchestrator because it is small. It was neither built nor tested.

**Not verified:**

- Neither test was run.
