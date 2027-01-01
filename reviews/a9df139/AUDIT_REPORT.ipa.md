# Audit of `a9df139` · broker b2 phase H: release measurements, decision and spec updates

Commit of 2026-12-27, range `a9df139^..a9df139`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

Measurements only. All six points of the plan are measured, two of them in complete repeated runs, and the limits hold. The results also name what went badly: revoking waits for a package that is being unpacked, once for 7.6 s, and a slow disk can end a healthy store. Both were passed on to B3.

The code of the broker does not change, only the test app and the measurements.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/bin/frt-b1-app.rs` (37)<br>`crates/frt-broker/tests/bench_b2.rs` (514)<br>`crates/frt-broker/tests/common/mod.rs` (14) | R-01 to R-06 |
| `sub:docs` (low risk) | `plans/broker_b2_results.md` (88)<br>`specs/frt_broker.md` (133) | R-07, R-08 |

## 3. Requirement compliance matrix

Source: plans/broker_b2_plan.md, section "12. H — Measure and decide".

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Installing 1, 10 and 100 MB and 2,000 small files, median of 10, split into its parts | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b2.rs:108-193. A plain write and sync of the same file is measured next to it |
| R-02 | State write, median and maximum of 100 | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b2.rs:250-262, with the state of 50 apps |
| R-03 | Revoking until the end of the last channel, 40 times | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b2.rs:265-315. The apps print the time themselves, from a clock that all processes share |
| R-04 | Answers to an honest app during installations and 100 revocations | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b2.rs:361-419. It asks for a database that does not exist, so this measures the loop of the broker, not the store. That is what the limit of 5 ms is about |
| R-05 | Start with 50 apps and 5 databases until the first answer | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b2.rs:230-249 |
| R-06 | 60 s idle with 0 wakeups | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b2.rs:441-514. It counts context switches of every thread in every scope, and checks that the timer of the grant is armed |
| R-07 | Results and spec are updated | `sub:docs` | Met | — | plans/broker_b2_results.md, "Phase H". specs/frt_broker.md has the package file, `uses`, needs, choices and the copy of the schema |
| R-08 | The decision follows from the limits of the plan | `sub:docs` | Met | — | 100 MB in 125 to 132 ms (limit 2 s), revoking 12 to 30 ms (limit 100 ms), answers at most 3.0 ms (limit 5 ms). The stalls of the disk, up to 7.6 s, are reported openly and not counted as normal |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. Repeat the revocation while something large is being unpacked as a normal test with a limit, now that offers have left the worker (B3 phase B).

## 7. Validation results and unverified areas

This commit was audited by reading, directly by the orchestrator because it is small. It was neither built nor tested.

**Not verified:**

- The measurements were not repeated.
- The latency is measured by an app that asks again only after an answer. If the broker stands still, this counts as one slow answer, so p99 looks better than for an app that asks at fixed times. The maximum is not affected.
