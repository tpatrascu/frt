# Audit of `f4e5687` · broker b3 phase G: test process failures, revocation and planted mistakes

Commit of 2026-12-27, range `f4e5687^..f4e5687`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The tests end each process at each step and compare the state afterwards. All planted mistakes exist in the script and match the code, but they were not run for this audit.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-ipc` | `crates/frt-broker/src/bin/frt-b1-app.rs` (35)<br>`crates/frt-broker/src/install.rs` (1)<br>`crates/frt-broker/src/reconcile.rs` (6)<br>`crates/frt-broker/src/serve.rs` (16)<br>`crates/frt-broker/src/state.rs` (4)<br>`crates/frt-broker/src/store_host.rs` (8)<br>`crates/frt-broker/tests/b2_crash.rs` (46)<br>`crates/frt-broker/tests/b3.rs` (18)<br>`crates/frt-broker/tests/b3/mistakes.py` (174)<br>`crates/frt-broker/tests/b3/scenarios.rs` (778)<br>`crates/frt-ipc/src/loop.rs` (17) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |
| `sub:docs` (low risk) | `plans/broker_b3_results.md` (51) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b3_plan.md, section "11. G — End-to-end tests and planted mistakes", as of f4e5687^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Kill each process** in each state and check that all others still read and write: app, store, checker, frozen app, starting store, store that is ending. | `sub:frt-broker+frt-ipc` | Met | — | crates/frt-broker/tests/b3/scenarios.rs:194-205, 234-384; two clients with channels opened before the kill write and read afterwards |
| R-02 | **Kill the broker** in each of these states: no process and no scope is left. | `sub:frt-broker+frt-ipc` | Met | — | crates/frt-broker/tests/b3/scenarios.rs:209-229, 393-437; PIDs and scopes are checked before any cleanup |
| R-03 | **Hostile app:** ignores `Suspend`, sends `Ready` without being asked and in floods, starts threads while being frozen, floods with refused calls while hidden, asks for foreign databases (no store may start), fills its memory, crashes on purpose. | `sub:frt-broker+frt-ipc` | Met | — | crates/frt-broker/tests/b3/scenarios.rs:500-523, 694-778 |
| R-04 | **Revoking** in every state of the store and the app, also at the same time as a start, an idle stop and an offer. | `sub:frt-broker+frt-ipc` | Met | — | crates/frt-broker/tests/b3/scenarios.rs:439-498, 541-616, 618-692 |
| R-05 | **Crash tests of B2** again, with a new step for each new state write and each start of a store. | `sub:frt-broker+frt-ipc` | Met | — | crates/frt-broker/src/reconcile.rs:160, 277; crates/frt-broker/tests/b2_crash.rs:49-78 and `View.limits` |
| R-06 | Exit check: All tests pass, all 20 mistakes are caught, the control copies have 0 findings, and 0 scopes are left. | `sub:frt-broker+frt-ipc` | Partial | — | mistakes.py:22-93 has all 20 numbers in 24 variants. Each edit matches its source exactly once and each named test exists. Not executed |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show f4e5687^:plans/broker_b3_plan.md`) | `sub:frt-broker+frt-ipc` | Met | — | the results describe the tests that exist |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. Kill the broker while a crashed app is being replaced ("app restarting"): no scope may be left.
2. A hostile app that answers `Suspend` with number+1 as well as 0.
3. Revoke while an app waits hidden after a crash, then show it: the request must be denied.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- "115 steps", "136 tests passed" and "all 20 caught" need runs.
