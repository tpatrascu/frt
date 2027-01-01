# Audit of `6e68c91` · broker: the test that measures how fast an app is frozen runs alone

Commit of 2027-01-01, range `6e68c91^..6e68c91`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The test that measures how fast an app is frozen is now a test program of its own, so nothing else of this repository runs next to it. Its limits and its body are the same as before, and the shared helpers have moved without a second copy.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/tests/b3.rs` (94)<br>`crates/frt-broker/tests/common/mod.rs` (59)<br>`crates/frt-broker/tests/freezing.rs` (53) | R-01, R-02, R-03 |
| `sub:docs` (low risk) | `plans/known_issues.md` (6)<br>`plans/sync_y3_results.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the message of the commit and from the known issue 5 that it removes (plans/known_issues.md at 6e68c91^).

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The test is alone in a test program of its own | `sub:frt-broker` | Met | — | crates/frt-broker/tests/freezing.rs:14. `cargo test` runs one program after the other, and the repository has no other way to run tests |
| R-02 | Its limits are the same as before | `sub:frt-broker` | Met | — | freezing.rs:31-37 and :52 are equal to the removed lines of b3.rs |
| R-03 | The helpers are shared, and no other test is changed | `sub:frt-broker` | Met | — | crates/frt-broker/tests/common/mod.rs:270-319, and all other tests of `b3` pass |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

The same test with artificial load on all processors, to learn how much reserve the limit of 110 ms has.

## 7. Validation results and unverified areas

This commit was audited by one independent reviewer and by the orchestrator, who both read the complete diff and the code around it. The orchestrator then checked every finding in the code. Everything was built from a clean copy of `ab2a780`, outside of the repository, without optimization. `freezing` passed three times in a row alone, in 5.2 s each. `b3` passed with 39 tests.

**Not verified:**

- How often the test failed before.
