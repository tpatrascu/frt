# Audit of `c896782` · broker: make two tests of phase C reliable

Commit of 2026-12-27, range `c896782^..c896782`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

Two tests become less dependent on time. The first one now waits until the failure is counted, which is right. The second one saves only half as many rows (300 instead of 600), which made it unreliable in another way (F-001, corrected the next day in `865f38a`), and the results document still claims 600 rows (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | 300 rows can be saved before the twenty stores are dead | `crates/frt-broker/tests/b3.rs:519` |
| F-002 | Low | Results still say the kill test saves 600 rows | `crates/frt-broker/tests/b3.rs:519` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/tests/b3.rs` (15) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: the commit message. The change belongs to phase C of `plans/broker_b3_plan.md`.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `a_damaged_database_stays_as_it_is_and_wakes_up_nobody` waits until the failure is counted and the store process has ended | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b3.rs:665-675, :687. It still compares the exact number of failures |
| R-02 | `an_app_survives_twenty_dead_stores_and_saves_every_row_once` saves 300 rows, overlaps all twenty kills, and ends within the time limit | `sub:frt-broker` | Partial | F-001, F-002 | crates/frt-broker/tests/b3.rs:519-534 and the "saved too fast" assertion |

## 4. Canonical findings

### F-001 · Low · 300 rows can be saved before the twenty stores are dead

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker` / R-02
- **Location:** `crates/frt-broker/tests/b3.rs:519`

**Issue.** The test kills 20 stores while an app saves rows, and expects 21 openings. With 300 rows the app can be done after about 11 kills. The test then waits for a store that nobody needs, and fails although the broker is right.

**Evidence.** The message of `865f38a` reports exactly this. The app saves about 30 rows between two kills.

**Fix.** Save enough rows for all kills.

**Test.** None, this is a test itself.

**At HEAD.** Fixed in `865f38a` with 1,000 rows.

### F-002 · Low · Results still say the kill test saves 600 rows

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:frt-broker` / R-02
- **Location:** `crates/frt-broker/tests/b3.rs:519`

**Issue.** The test was changed to 300 rows here (and later 1,000 rows in `865f38a`), while the results document still claims evidence from 600 rows. A reader cannot reproduce the stated check as written.

**Evidence.** crates/frt-broker/tests/b3.rs:519 and :534 use 300; `plans/broker_b3_results.md` was not changed.

**Fix.** Update the number, or state that 600 was the original run.

**Test.** None needed.

**At HEAD.** Still present (`plans/broker_b3_results.md:91`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker`: F-002 (Results still say the kill test saves 600 rows)
- Nothing to do at HEAD: F-001 (fixed in `865f38a`)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading. It was neither built nor tested.

**Not verified:**

- Neither test was run, and the timings in the commit message were not checked.
