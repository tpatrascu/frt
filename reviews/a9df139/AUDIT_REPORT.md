# Audit of `a9df139` · broker b2 phase H: release measurements, decision and spec updates

Commit of 2026-12-27, range `a9df139^..a9df139`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium

The measurements exist and the documents report the slow cases openly. The check of 5 ms for honest apps measures only requests that are refused without asking a store (F-001), so it says nothing about requests that are granted.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The 5 ms check never measures a granted request | `crates/frt-broker/src/bin/frt-b1-app.rs:498` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/bin/frt-b1-app.rs` (37)<br>`crates/frt-broker/tests/bench_b2.rs` (514)<br>`crates/frt-broker/tests/common/mod.rs` (14) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13, R-14 |
| `sub:docs` (low risk) | `plans/broker_b2_results.md` (88)<br>`specs/frt_broker.md` (133) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b2_plan.md, section "12. H — Measure and decide", as of a9df139^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Installing:** offer and accept for packages of 1, 10 and 100 MB (plus a multi-file package with 2,000 small assets to measure `fsync` scaling), median of 10, split into verifying and unpacking, `fsync`, checker and store installation. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b2.rs:111-194 |
| R-02 | **State write:** median and maximum of 100 writes. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b2.rs:252-262 |
| R-03 | **Revoking:** from `revoke` to the end of the last channel, median and maximum of 40. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b2.rs:268-314 |
| R-04 | **Honest app** broker latency during a 100 MB installation and during 100 revocations in a row. | `sub:frt-broker` | Partial | F-001 | crates/frt-broker/tests/bench_b2.rs:372-411 measures only refused requests |
| R-05 | **Start:** `Broker::open` with 50 installed apps and 5 databases, until the first request is answered. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b2.rs:234-250 |
| R-06 | **Idle:** 60 s with 5 installed apps, one running, and a grant expiring in one hour: 0 wakeups. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b2.rs:434-514 |
| R-07 | Write `broker_b2_results.md`. Update [frt_broker.md]: the package file, `uses` syntax and the syntax of needs in 3.1, the choices and per-database schema copy in 4.1, the status line and appendix A. | `sub:frt-broker` | Met | — | specs/frt_broker.md sections 3.1, 3.2, 4.1, 4.3, status, appendix A |
| R-08 | (step 8) verifying and unpacking 100 MB takes more than **2 s**, | `sub:frt-broker` | Met | — | 125/132 ms reported. The 7.6 s stall is disclosed |
| R-09 | (step 8) revoking takes more than **100 ms** median, | `sub:frt-broker` | Met | — | 12/24 ms reported. The longer wait during an offer is disclosed |
| R-10 | (step 8) an honest app's broker reply is delayed by more than **5 ms**, | `sub:frt-broker` | Partial | F-001 | The verdict rests on R-04's measurement |
| R-11 | (step 8) anything wakes up while idle, | `sub:frt-broker` | Met | — | crates/frt-broker/tests/bench_b2.rs:512 asserts 0 wakeups |
| R-12 | (step 8) any changed package installs. | `sub:frt-broker` | Met | — | Relies on phase G's tests |
| R-13 | Exit check: every phase leaves all checks passing | `sub:frt-broker` | Unverified | — | — |
| R-14 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show a9df139^:plans/broker_b2_plan.md`) | `sub:frt-broker` | Partial | F-001 | The results do not say that the measured request is always refused |

## 4. Canonical findings

### F-001 · Medium · The 5 ms check never measures a granted request

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `test-gap` / `sub:frt-broker` / R-04, R-10
- **Location:** `crates/frt-broker/src/bin/frt-b1-app.rs:498`

**Issue.** The honest app asks for "no-such-db" every time. The loop refuses that from memory without involving a store. A real `RequestDatabase` waits for the store's answer to `AddApp`, on the thread that also handles `Remove`. In the benchmark, the 100 revoked apps share the honest app's database, and the results give 7 to 9 ms per removal (line 161). A granted request would therefore probably exceed 5 ms, yet the table says "Pass" with 2.0 ms. B1 used the same refused request, but there no store was busy.

**Evidence.** crates/frt-broker/tests/bench_b2.rs:361 "latency" → crates/frt-broker/src/bin/frt-b1-app.rs:498 → crates/frt-broker/src/serve.rs:1232-1254 (no name, Denied). The granted path goes through crates/frt-broker/src/serve.rs:1286 to the store.

**Fix.** Measure both kinds, and state in the results which one the limit covers.

**Test.** In h4, also time repeated `open tasks` during the 100 revocations.

**At HEAD.** Still present (crates/frt-broker/src/bin/frt-b1-app.rs:625)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The 5 ms check never measures a granted request)

## 6. High-leverage tests to add

1. Latency of granted requests during revocations and installations on the same database.
2. Revocation time while the store runs a 2 s query of another app.
3. `Broker::open` with one database that needs more than 5 s to open.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- All measured numbers (nothing was run). The delay of granted requests is inferred from the reported 7 to 9 ms, not measured.
