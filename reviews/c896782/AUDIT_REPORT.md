# Audit of `c896782` · broker: make two tests of phase C reliable

Commit of 2026-12-27, range `c896782^..c896782`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

Both tests are reliable now and still check what they did before. The results document keeps the old number of rows (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Results still say the kill test saves 600 rows | `crates/frt-broker/tests/b3.rs:519` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/tests/b3.rs` (15) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The damaged-database test waits until the failure is counted | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b3.rs:666-674, 687 |
| R-02 | The twenty-kills test saves 300 rows and still checks that the kills overlap the writes | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b3.rs:534 and the "saved too fast" assertion |

## 4. Canonical findings

### F-001 · Low · Results still say the kill test saves 600 rows

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `integration` / `sub:frt-broker` / —
- **Location:** `crates/frt-broker/tests/b3.rs:519`

**Issue.** The test now saves 300 rows, but the results still claim evidence from 600. A reader cannot reproduce the stated check.

**Evidence.** crates/frt-broker/tests/b3.rs:519 and 534 use 300; the results text was not changed

**Fix.** Update the number, or say that 600 was the original run.

**Test.** None needed.

**At HEAD.** Still present (plans/broker_b3_results.md:91)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker`: F-001 (Results still say the kill test saves 600 rows)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The timings in the commit message.
