# Audit of `80a0a79` · broker b3 phase D: suspend, freeze, resume and stop

Commit of 2026-12-27, range `80a0a79^..80a0a79`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 1 Medium

Suspending, freezing and resuming follow the plan for apps that take part. A hostile app can avoid it: by keeping its channel full it holds the loop of the broker, so its deadline is never looked at, and revocations and other apps wait as well (F-001). An app that never says `Hello` gets 10 more seconds each time it is hidden (F-002). Both are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A flooding app can hold the loop and avoid being frozen | `crates/frt-broker/src/serve.rs:1548` |
| F-002 | Medium | An app that never connects runs 10 s after every hide | `crates/frt-broker/src/life.rs:370` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/interfaces/broker.frt` (15)<br>`crates/frt-broker/src/bin/frt-b1-app.rs` (123)<br>`crates/frt-broker/src/lib.rs` (35)<br>`crates/frt-broker/src/life.rs` (179)<br>`crates/frt-broker/src/process.rs` (25)<br>`crates/frt-broker/src/serve.rs` (248)<br>`crates/frt-broker/tests/b3.rs` (402)<br>`crates/frt-broker/tests/life.rs` (200)<br>`crates/frt-broker/tests/state_and_grants.rs` (94) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:docs` (low risk) | `plans/broker_b3_results.md` (43)<br>`specs/frt_broker.md` (14) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b3_plan.md, section "8. D — Suspend, freeze, resume and stop", as of 80a0a79^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Interface:** ```text interface Broker @1 { RequestDatabase(name: text) -> Granted(channel: handle<channel>) \| Denied \| Unavailable Ready(number: u64) -> Ok event Revoked(grant: u64) event Suspend(number: u64, deadline_ms: u32) event Resume() event Stop(number: u64, deadline_ms: u32) } ``` | `sub:frt-broker` | Met | — | crates/frt-broker/interfaces/broker.frt:136-149 |
| R-02 | **`set_visible(launch, bool)`** for the later UI service. The last call counts, also while the app is starting. | `sub:frt-broker` | Met | — | crates/frt-broker/src/lib.rs:317, crates/frt-broker/src/life.rs:366-388 |
| R-03 | **Hiding:** send `Suspend`, start the timer of 100 ms, freeze after `Ready` or the timer. Only the `Ready` with the current number counts. The loop goes on meanwhile. | `sub:frt-broker` | Partial | F-001, F-002 | crates/frt-broker/src/life.rs:366-401, crates/frt-broker/src/serve.rs:1323-1345. The deadline can be avoided |
| R-04 | **Showing:** thaw first, then `Resume`. While suspending, only `Resume` is sent. | `sub:frt-broker` | Met | — | crates/frt-broker/src/life.rs:373-384 |
| R-05 | **Messages to a frozen app** wait in its socket. `Revoked` is not lost and does not thaw it. If more than 1 MiB waits, the channel closes as for any app, and the frozen app is ended. | `sub:frt-broker` | Met | — | crates/frt-broker/src/serve.rs:1323-1330, crates/frt-broker/tests/b3.rs:1070 |
| R-06 | **`close_app`:** `Stop` with 100 ms, then kill. A frozen app is killed at once, because it has already saved. On shutdown, all apps get `Stop` at the same time, so 20 apps do not take 2 s. | `sub:frt-broker` | Met | — | crates/frt-broker/src/life.rs:406-420, crates/frt-broker/src/serve.rs:1470-1478, crates/frt-broker/src/lib.rs:357 |
| R-07 | The test app answers `Suspend` according to its script: at once, late, never, or with a wrong number. | `sub:frt-broker` | Met | — | crates/frt-broker/src/bin/frt-b1-app.rs:411 |
| R-08 | Exit check: Switching 1,000 times at random moments ends in the state that was asked for last. An app that ignores `Suspend` is frozen after 100 to 110 ms. Revoking, removing, closing and killing work for a frozen app, and a frozen app that was revoked gets `Revoked` as its first message after thawing. A frozen app does not delay queries and commits of another one on the same store. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/b3.rs:786, 828, 913, 1041 (the 110 ms bound is asserted for the median only, and the results say so) |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 80a0a79^:plans/broker_b3_plan.md`) | `sub:frt-broker` | Met | — | the results name the 10 s case. The plan file is unchanged |

## 4. Canonical findings

### F-001 · High · A flooding app can hold the loop and avoid being frozen

- **Severity / Confidence / Category / Slice / Req:** High / Confidence / `concurrency` / `sub:frt-broker` / R-03
- **Location:** `crates/frt-broker/src/serve.rs:1548`

**Issue.** The freeze deadline is checked only in `tick_apps`, once per loop round. `read_app` drains one channel until it is empty, without a limit. After one answered call, a hidden app can send `Cancel` or `Credit` frames for that call from several threads. The broker ignores them without replying, so the 1 MiB outbound limit never applies. While the socket never runs empty, the loop stays in `read_app`. The app is not frozen, and revocation, other apps and `StopApps` also wait. The drain loop is older than this commit. New here is that the 100 ms deadline depends on it.

**Evidence.** crates/frt-broker/src/serve.rs:845 tick_apps (only at the start of a round) <- app_event → 1549 while loop → frt-ipc channel.rs on_frame `Cancel`/`Credit` → `IgnoredLateControl` → 1562 → loop

All places: crates/frt-broker/src/serve.rs:1548-1573

**Fix.** Limit the messages per channel and round, as `MAX_NOTIFS_PER_TICK` does for refused calls. Level-triggered epoll brings the rest back.

**Test.** An app with 4 threads sending raw `Credit` frames is hidden and must be frozen within 120 ms, while another app gets answers in under 5 ms.

**At HEAD.** Still present (crates/frt-broker/src/serve.rs:2030-2055)

**Checked.** `read_app` ends only with `Incoming::Empty` or a broken channel (serve.rs:1549, today serve.rs:2031), and late `Cancel` and `Credit` frames are ignored without an answer (channel.rs:406, 433). The audit of `a511f2e` measured on this computer that two sending threads keep the queue of such a socket from being empty for 2.9 s of 3 s.

### F-002 · Medium · An app that never connects runs 10 s after every hide

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `bug` / `sub:frt-broker` / R-03
- **Location:** `crates/frt-broker/src/life.rs:370`

**Issue.** The 10 s for connecting count from hiding, not from the start of the process. An app that never sends `Hello` stays in `Starting`. Visible for an hour and then hidden, it computes for 10 more seconds. Showing it again resets the time (crates/frt-broker/src/life.rs:383), so each hide gives another 10 s. The spec says a hostile app can use 100 ms "and no more". Section 12 of the plan asks for a redesign if a hostile app still runs 120 ms after it was hidden. The results and crates/frt-broker/tests/life.rs:323-330 accept this behaviour.

**Evidence.** crates/frt-broker/src/lib.rs:317 → crates/frt-broker/src/serve.rs:1451 → crates/frt-broker/src/life.rs:366-371 `freeze_at = now + self.start` → tick → Freeze

**Fix.** Pass the start time to `AppLife::new`. Freeze at the later of (start + 10 s) and (hide + 100 ms).

**Test.** An unconnected app hidden 11 s after its start is frozen after 100 ms, also the second time.

**At HEAD.** Still present (crates/frt-broker/src/life.rs:545)

**Checked.** life.rs:370 sets `now + self.start` at each change from visible to hidden, also today (life.rs:545).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (A flooding app can hold the loop and avoid being frozen)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker`: F-002 (An app that never connects runs 10 s after every hide)

## 6. High-leverage tests to add

1. The flood test from A.
2. The late-hide test from B, with the invented clock and with `--spin`.
3. An app that closes its broker channel on `Suspend`: assert how long it may still compute (now 1 s through `app_end`, crates/frt-broker/src/serve.rs:1654).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- F-001: whether the senders keep the socket non-empty for long on real hardware. The unbounded loop itself is certain, but I ran nothing.
