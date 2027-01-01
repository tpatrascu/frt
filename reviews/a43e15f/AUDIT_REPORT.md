# Audit of `a43e15f` · broker: write to cgroup files on a thread of its own

Commit of 2026-12-27, range `a43e15f^..a43e15f`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The loop no longer writes to files of cgroups. Orders for one process keep their order, and no lock is held during a write.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/cgroups.rs` (59)<br>`crates/frt-broker/src/lib.rs` (1)<br>`crates/frt-broker/src/process.rs` (74)<br>`crates/frt-broker/src/serve.rs` (58)<br>`crates/frt-broker/tests/b3.rs` (79)<br>`crates/frt-broker/tests/b3/mistakes.py` (18)<br>`crates/frt-broker/tests/b3/scenarios.rs` (3)<br>`crates/frt-broker/tests/bench_b3.rs` (111) | R-01, R-02, R-03, R-04, R-05 |
| `sub:docs` (low risk) | `plans/broker_b3_plan.md` (3)<br>`plans/broker_b3_results.md` (82)<br>`plans/implementation_order.md` (2)<br>`specs/frt_broker.md` (20) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The loop writes no cgroup files | `sub:frt-broker` | Met | — | crates/frt-broker/src/serve.rs:799-803, 1231, 1236-1241, 1408, 1486-1487, 1521-1534, 2059 |
| R-02 | Orders for one process run in the order given | `sub:frt-broker` | Met | — | crates/frt-broker/src/cgroups.rs:40-59, one queue and one thread, joined before the loop ends (crates/frt-broker/src/serve.rs:510-518) |
| R-03 | Nobody holds a process lock during a write | `sub:frt-broker` | Met | — | crates/frt-broker/src/process.rs:194-224, 233-257, 277-300 |
| R-04 | A test counts the loop's write calls, plus four planted mistakes | `sub:frt-broker` | Met | — | tests/b3.rs `the_loop_never_writes_to_the_files_of_a_scope`; mistakes.py 21a-21d, each edit matches exactly once |
| R-05 | Documents state the remaining excess | `sub:frt-broker` | Met | — | results "Decision": 6.4 ms, 5 of 146,668; one unexplained wakeup is disclosed |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. Block the cgroup thread, then crash a store whose scope still has a living process: no second store may open the files.
2. Block the thread, queue freeze, thaw and freeze, then release: the app ends frozen.
3. Drop the broker with orders still queued: no scope is left.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The comparison of old and new latencies, and that all 28 copies were caught.
- At HEAD, the edit for mistake 11 matches twice in reconcile.rs, so `plant()` would raise an error. A later commit caused that, not this one.
