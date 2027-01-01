# Audit of `2730cab` · broker b3 phase H: measure and decide

Commit of 2026-12-27, range `2730cab^..2730cab`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

All measurements that the plan asks for exist. The document says openly that the limit of 5 ms for an honest app is exceeded (7.8 ms) and leaves the decision to the user.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/bin/frt-b1-app.rs` (14)<br>`crates/frt-broker/src/pressure.rs` (39)<br>`crates/frt-broker/tests/b3.rs` (20)<br>`crates/frt-broker/tests/bench_b2.rs` (103)<br>`crates/frt-broker/tests/bench_b3.rs` (550)<br>`crates/frt-broker/tests/common/bench.rs` (89)<br>`crates/frt-broker/tests/common/mod.rs` (22) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12 |
| `sub:docs` (low risk) | `plans/broker_b3_plan.md` (2)<br>`plans/broker_b3_results.md` (88)<br>`plans/implementation_order.md` (2)<br>`specs/frt_broker.md` (47) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b3_plan.md, section "12. H — Measure and decide", as of 2730cab^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Hidden:** 20 apps, half of them busy loops that ignore `Suspend`, on 5 databases. For 60 s, processor time and wakeups of all processes. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b3.rs:114-230 (asserts that nothing ran) |
| R-02 | **Freezing:** from `set_visible(false)` to frozen, for an app that answers at once and one that never does. From `set_visible(true)` to the first answer of the store. 100 times each. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b3.rs:234-293 |
| R-03 | **First request** with a stopped store: median and maximum of 40, split into sandbox, opening and reconciling. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b3.rs:297-350 |
| R-04 | **After killing a store** during writes: time until the app has saved again, 40 times. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b3.rs:383-409 |
| R-05 | **Honest app:** broker latency while 20 apps are switched, a store is killed again and again, and 100 MB are being unpacked. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b3.rs:422-550 |
| R-06 | **Revoking** during an offer of 100 MB, 40 times. | `sub:frt-broker` | Met | — | tests/bench_b2.rs, `h3_revoking_while_unpacking`, now 40 rounds |
| R-07 | **`Broker::open`** with 50 apps and 5 databases, to compare with 277 ms in B2. | `sub:frt-broker` | Met | — | existing `h2_state_and_h5_start` in bench_b2.rs |
| R-08 | **Idle:** 60 s with no running store, and 60 s with one app and a database that cannot be opened and that nobody asks for. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b3.rs:162-190, 226-229 |
| R-09 | Write `broker_b3_results.md`. Update [frt_broker.md]: sections 5, 6 and 4.3 (revoking with a stopped store), and appendix A. Mark phase D in the [fdb improvements plan] and number 2 of its [specification] as done. | `sub:frt-broker` | Met | — | specs/frt_broker.md sections 4.3, 5, 6 and appendix A; phase D and number 2 were already marked done |
| R-10 | **The design has to change before B4** if: - the 20 hidden apps use any processor time or wake up, - a hostile app still runs **120 ms** after it was hidden, - showing an app until the first answer of its store takes more than **16 ms** median, one frame at 60 Hz, - the first request with a stopped store takes more than **150 ms | `sub:frt-broker` | Partial | — | the 5 ms limit for an honest app is exceeded (7.8 ms); results, plan, spec and order file all say so |
| R-11 | Exit check: every phase leaves all checks passing | `sub:frt-broker` | Unverified | — | the results state that the planted mistakes did not run again |
| R-12 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 2730cab^:plans/broker_b3_plan.md`) | `sub:frt-broker` | Met | — | the only plan change adds an open question for the user |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. `watch(false)` directly followed by `watch(true)`, repeated: the new handle must be registered in epoll and a real event must arrive.
2. An event of a removed trigger while a new one is active and memory is fine: no app may end.
3. A short, not ignored version of the hidden and idle check.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- All measured numbers.
