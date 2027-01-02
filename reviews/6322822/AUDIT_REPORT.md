# Audit of `6322822` · broker: an old version that still runs keeps its own queries

Commit of 2027-01-01, range `6322822^..6322822`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

`AddApp`, `Install` and `OpenApp` now name the package, and the store keeps the last four packages of each app. A process of an old version gets its own queries and statements on every new channel, and an unknown package is denied. A store that starts again also opens the old packages that still run. F-001 of `9549a7e` is corrected completely. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/interfaces/broker.frt` (9), `crates/frt-broker/src/reconcile.rs` (66), `crates/frt-broker/src/serve.rs` (21), `crates/frt-broker/src/store_host.rs` (70), `crates/frt-broker/tests/b2.rs` (43), `crates/frt-broker/tests/store_host.rs` (31) | R-01 to R-03 |
| `sub:frt-store` | `crates/frt-store/src/store.rs` (15) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `9549a7e` (High) is corrected completely, for every way that the finding names: After an update, a running v1 gets the queries and statements of v2 on every new channel | Met | — | The broker sends the hash with which the process was started (crates/frt-broker/src/serve.rs:2453, 2467). The store looks it up in `Versions` (crates/frt-broker/src/store_host.rs:967). Queries, statements and live queries all use the `App` of the channel |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | `open_old` runs before the newest package is opened, so the newest is the last to be forgotten (crates/frt-broker/src/reconcile.rs:701-715). Old packages do not change the indexes (crates/frt-store/src/store.rs, `open_old_app`) |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | The late channel in crates/frt-broker/tests/store_host.rs and `a_late_channel_of_an_old_version_gets_the_old_queries` (crates/frt-broker/tests/b2.rs:763) fail without the correction. specs/frt_broker.md:171 is still true |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Five updates while the first version still runs. The first version must get `Denied` and never the queries of another one.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- The first half of the test in b2.rs depends on an update that takes less than 1.5 seconds. On a slower computer, it passes without testing anything. The second half and the test in store_host.rs do not depend on this.
