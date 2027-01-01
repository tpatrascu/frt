# Audit of `88caf52` · broker b3 phase F: restart crashed apps and report launch status

Commit of 2026-12-27, range `88caf52^..88caf52`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

Crashed apps start again, a third crash stops this, and the status reaches the UI. Only the list of statuses grows without a limit (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Status of every ended launch is kept forever | `crates/frt-broker/src/serve.rs:1548` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/events.rs` (149)<br>`crates/frt-broker/src/install.rs` (58)<br>`crates/frt-broker/src/lib.rs` (38)<br>`crates/frt-broker/src/life.rs` (39)<br>`crates/frt-broker/src/process.rs` (7)<br>`crates/frt-broker/src/serve.rs` (474)<br>`crates/frt-broker/tests/b3.rs` (240)<br>`crates/frt-broker/tests/life.rs` (29) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |
| `sub:docs` (low risk) | `plans/broker_b3_results.md` (28) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b3_plan.md, section "10. F — Crashes of apps and the status", as of 88caf52^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Restart** after `Crashed`, with the arguments and visibility of the old process. No restart after any other reason. | `sub:frt-broker` | Met | — | crates/frt-broker/src/serve.rs:1586-1599, 1566-1570; crates/frt-broker/src/install.rs:373-380, 458-512 (original args and stdio); visibility crates/frt-broker/src/serve.rs:1041-1048, 1164-1166 |
| R-02 | **Third crash within 60 s:** the app stays closed. Opening it again starts the count from zero. | `sub:frt-broker` | Met | — | crates/frt-broker/src/life.rs:320-341; reset on explicit open crates/frt-broker/src/serve.rs:1041-1045; lockout covers other pending restarts crates/frt-broker/src/serve.rs:1601-1613 |
| R-03 | A crash of a hidden background app counts too. An app that crashes during `Suspend` is only started again when it is shown. | `sub:frt-broker` | Met | — | crates/frt-broker/src/life.rs:335-339; crates/frt-broker/src/serve.rs:1600, 1630 |
| R-04 | `AppCloses` grants end with the crash, even if the app is started again. | `sub:frt-broker` | Met | — | crates/frt-broker/src/serve.rs:1971-1979, for the last process of the app as phase A defines it; `Work::Expired` is queued before `Work::Restart` |
| R-05 | **Status:** `app_status(launch)` returns the state and reason. `Broker::events()` returns a receiver of changes: launch, state, reason. At most 1,024 wait. If nobody reads, old ones are dropped, and the receiver is told to ask for the full status. | `sub:frt-broker` | Met | F-001 | crates/frt-broker/src/events.rs:48-111; crates/frt-broker/src/lib.rs:333-347 |
| R-06 | Exit check: Random crashes with invented times against the model. With real processes: two crashes restart the app, the third closes it, and a crash 61 s after the first does not count as the third (with an invented clock). An update between two crashes starts the new version. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/life.rs:526-553; tests/b3.rs, five new or extended tests |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 88caf52^:plans/broker_b3_plan.md`) | `sub:frt-broker` | Met | — | the results match the code; plan not changed |

## 4. Canonical findings

### F-001 · Low · Status of every ended launch is kept forever

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-broker` / R-05
- **Location:** `crates/frt-broker/src/serve.rs:1548`

**Issue.** `statuses` gets an entry for each launch and is never pruned. A broker that runs for months keeps one entry per app ever opened. Each `app_statuses()` call, which is the prescribed answer to `Resync`, copies the whole history on the loop thread. Entries are small, so the impact is low.

**Evidence.** `add_app` crates/frt-broker/src/serve.rs:1058 → `change` 1546-1551 inserts → `finish_app` 1572-1576 removes from `active` only → `AppStatuses` 1797-1799 clones everything.

**Fix.** Keep a bounded number of ended launches, or drop them once the UI has forgotten the launch.

**Test.** Open and close 5,000 launches and assert that the snapshot stays bounded.

**At HEAD.** Still present (crates/frt-broker/src/serve.rs:1694, 1957)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (Status of every ended launch is kept forever)

## 6. High-leverage tests to add

1. Random interleavings of crash, `set_visible`, `close_app`, `remove_app` and update against a model of `Active`/`AppRun`. Only `Crashes` has a random model today.
2. Two launches of one app, one waiting to be shown, while the other causes the third crash: the waiting one must refuse `set_visible(true)`.
3. A replacement that fails to start: exactly one `Stopped(Crashed)` event, and a later explicit open works.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The reported count of 124 passing tests (nothing was run).
