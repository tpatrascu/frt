# Audit of `c4a6710` · ipc: a flooding channel does not keep the thread for itself

Commit of 2027-01-01, range `c4a6710^..c4a6710`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

Both loops of `frt-ipc` now read at most 64 frames of a channel in each round and then turn to the others. Commands, deadlines and other channels get their turn in each round, because `epoll` reports a socket that is not empty again. A channel whose peer has gone is closed only after everything in the socket was read. F-002 of `a511f2e` is corrected completely. Only the limit in `AppLoop` has no test F-001.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | No test covers the limit in the loop of the app | `crates/frt-ipc/src/loop.rs:1735` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc` | `crates/frt-ipc/src/lib.rs` (4), `crates/frt-ipc/src/loop.rs` (125) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-002 of `a511f2e` (High) is corrected completely, for every way that the finding names: One flooding peer keeps the thread of the service for itself | Met | — | `MAX_FRAMES_PER_ROUND` in the loop of the service (crates/frt-ipc/src/loop.rs:834) and in that of the app (loop.rs:1735) |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | The end of the peer counts only once the socket is empty (loop.rs:832, 918, 940). So no last message is lost by the limit |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Partial | F-001 | `a_flooding_channel_does_not_keep_the_thread_for_itself` (loop.rs:2389) fails without the limit, but it covers only `ServiceLoop` |

## 4. Canonical findings

### F-001 · Low · No test covers the limit in the loop of the app

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-ipc` / R-03
- **Location:** `crates/frt-ipc/src/loop.rs:1735`

**Issue.** F-002 and this commit name both loops. The new test floods only a `ServiceLoop`. If the limit in `run_app_loop` is removed, no test fails. Then one service that never stops sending again holds up all other channels of the app.

**Evidence.** crates/frt-ipc/src/loop.rs:2389 is the only test for it, and it starts a `ServiceLoop`. The limit for the app is at loop.rs:1735.

**Fix.** Add the same test for `AppLoop`.

**Test.** Flood an app with events on one channel from a raw socket, make a call on a second channel, and expect its reply within a second while the flood goes on.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:1836 has no test).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (No test covers the limit in the loop of the app)

## 6. High-leverage tests to add

- Nothing beyond F-001.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- Nothing.
