# Audit of `3b541c8` · broker b3 phase C: stores on demand, idle stop and restart

Commit of 2026-12-27, range `3b541c8^..3b541c8`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

Stores start on demand, end when idle, and are replaced after a crash without a loop of restarts. A request that moves from a dead store to the next one is not checked again, so a store can start for an app that has lost its right or has ended (F-001). No channel is granted in that case.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Moved requests start a store for revoked or ended apps | `crates/frt-broker/src/serve.rs:1474` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/interfaces/broker.frt` (3)<br>`crates/frt-broker/src/bin/frt-b1-app.rs` (54)<br>`crates/frt-broker/src/bin/frt-store-host.rs` (14)<br>`crates/frt-broker/src/grants.rs` (4)<br>`crates/frt-broker/src/install.rs` (172)<br>`crates/frt-broker/src/lib.rs` (7)<br>`crates/frt-broker/src/life.rs` (272)<br>`crates/frt-broker/src/process.rs` (10)<br>`crates/frt-broker/src/reconcile.rs` (211)<br>`crates/frt-broker/src/serve.rs` (440)<br>`crates/frt-broker/src/store_host.rs` (107)<br>`crates/frt-broker/tests/b2.rs` (9)<br>`crates/frt-broker/tests/b2_crash.rs` (26)<br>`crates/frt-broker/tests/b3.rs` (290)<br>`crates/frt-broker/tests/bench_b2.rs` (4)<br>`crates/frt-broker/tests/life.rs` (270) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12 |
| `sub:docs` (low risk) | `plans/broker_b3_results.md` (51)<br>`specs/frt_broker.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b3_plan.md, section "7. C — Stores on demand, idle stop and restart", as of 3b541c8^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **`Broker::open` starts no store.** Schema copies are still completed there, because this concerns files only. | `sub:frt-broker` | Met | — | crates/frt-broker/src/install.rs:373-390 (startup only completes schema copies) |
| R-02 | **Starting** as in [section 3]. The grant is checked before the start, so an app cannot start a store it has no right to. All requests for the same database wait for the same start. | `sub:frt-broker` | Partial | F-001 | grant checked first at crates/frt-broker/src/serve.rs:1609-1639, one shared start at crates/frt-broker/src/life.rs:147-154. A moved request skips the check |
| R-03 | **The worker** needs a store for `accept`, `create_space`, `set_role` and `store_apps`. It uses the same way and waits at most 5 s. If `accept` fails, it undoes everything as today. | `sub:frt-broker` | Met | — | crates/frt-broker/src/install.rs:352-371, crates/frt-broker/src/serve.rs:1245-1249 (5 s), rollback at crates/frt-broker/src/install.rs:586-614 |
| R-04 | **Revoking and expiry** look at the state of the store: \| Store \| What happens \| \| --- \| --- \| \| Running \| As in B2. If it does not confirm within 5 s, it is killed and starts again if it is needed \| \| Starting \| The new state is saved. Reconciling uses it \| \| Stopping, stopped, waiting \| The new state is saved, nothing else \| | `sub:frt-broker` | Met | — | crates/frt-broker/src/reconcile.rs:361-372, crates/frt-broker/src/serve.rs:1267-1275 |
| R-05 | **Idle:** after 2 min without a channel or a request, the broker closes the control channel. The store finishes and ends by itself. | `sub:frt-broker` | Met | — | crates/frt-broker/src/life.rs:241-248, crates/frt-broker/src/serve.rs:1098, 1150-1160 |
| R-06 | **The store asks for reopening:** `on_reopen` only sets a flag and wakes the main thread. It closes all channels, drops the store and ends with exit code 75. A reopening requested before the loop is ready must not be lost. Apps see their channel close, not a refused batch. | `sub:frt-broker` | Met | — | crates/frt-broker/src/store_host.rs:197, 915; crates/frt-broker/src/bin/frt-store-host.rs:18; `Answer::Closed` closes the channel |
| R-07 | **Restart after an unexpected end:** at once, then after 1, 2, 4, 8, 16, 32 and 60 s. One minute of healthy service starts the count again. Ending a store because of [D4] counts like a crash. Stopping it when idle does not. | `sub:frt-broker` | Met | — | crates/frt-broker/src/life.rs:34-41, 200-218, 267-271 |
| R-08 | **Only if somebody waits.** Apps that had a channel count only once they ask again. So a broken database does not wake up the computer once a minute. | `sub:frt-broker` | Partial | F-001 | no timer without a waiter (crates/frt-broker/src/life.rs:257-265), but a request of an ended or revoked app can still start a store |
| R-09 | **A damaged or unsuitable database** is never recreated or changed. The reason goes to the log and into the status, and the pauses apply. | `sub:frt-broker` | Met | — | crates/frt-broker/src/serve.rs:1163-1174, 1287-1294 |
| R-10 | The fixed configuration of B1 keeps its stores without a restart. Its tests need nothing else. | `sub:frt-broker` | Met | — | crates/frt-broker/src/serve.rs:869-873, 1483-1485 |
| R-11 | Exit check: Random events against the model in `life.rs`: never two processes for one database, never a pause that is too short, no timer without a waiting request, and no request without an answer. With real processes: a store killed 20 times during writes, and one that requests reopening. The app keeps its process, sends the same batch again, and it is there exactly once. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/life.rs:171, crates/frt-broker/tests/b3.rs:510, 557 |
| R-12 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 3b541c8^:plans/broker_b3_plan.md`) | `sub:frt-broker` | Met | — | the results name their deviations, and the plan file is unchanged |

## 4. Canonical findings

### F-001 · Low · Moved requests start a store for revoked or ended apps

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `bug` / `sub:frt-broker` / R-02, R-08
- **Location:** `crates/frt-broker/src/serve.rs:1474`

**Issue.** A store hangs while an app's `AddApp` is pending. The user revokes the grant, or the app exits. `recheck_waiting` and `close(App)` look only at `lives`, not at `StoreChEntry.pending`. After 5 s the store is killed because `Remove` was not confirmed. The pending request then goes to `need_store` with no check that the grant is active or the app still exists. A new store starts although nobody entitled waits. The revoked app gets `Denied` only after that start. If a pause applies, it gets `Unavailable` after 30 s.

**Evidence.** crates/frt-broker/src/reconcile.rs:365-368 discard_store → crates/frt-broker/src/serve.rs:1276 kill_store → 1459 close(Store) → 1474 drain → 1482 need_store → crates/frt-broker/src/life.rs:234-240 Start → 1654 or 1657 add_channel returns None

All places: crates/frt-broker/src/serve.rs:1474-1482

**Fix.** Before `need_store`, drop entries whose app is gone and deny those whose grant is inactive.

**Test.** Freeze a store, let an app request it, revoke, and assert `Denied` with the store phase staying `Stopped`.

**At HEAD.** Still present (crates/frt-broker/src/serve.rs:2178-2186)

**Checked.** `add_channel` checks the grant again (serve.rs:1654), so only the start is wasted, and no access is given.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker`: F-001 (Moved requests start a store for revoked or ended apps)

## 6. High-leverage tests to add

1. The test from A, also with the app exiting instead of being revoked.
2. Two databases in one `accept`: kill the first store while the second is still starting, then compare `store_apps` with the state.
3. A model test of `serve.rs` in which pending `AddApp` calls, revocation, app exit and store death interleave.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- `accept` (non-silent, two databases): if the first store dies after `reconcile(&after)` (crates/frt-broker/src/install.rs:579) and reopens inside the second `need_store`, it is reconciled with the old `self.state`. Rights could then differ from the state saved at 582. By reading, this needs both stores to be restarting within milliseconds. I did not reproduce it.
- Measurements and planted-mistake counts were not rerun.
