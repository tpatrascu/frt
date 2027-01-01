# Audit of `52dd43e` · broker b3 phase A: notice every exit with its reason, end processes through cgroups and expire calls

Commit of 2026-12-27, range `52dd43e^..52dd43e`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 3 Low

The broker notices the end of each process with its reason, and calls expire. A hostile app can undo the protection against core dumps, because it may lower its own limit from 1 to 0 (F-001). This is still open. The other findings are small.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A hostile app can switch its core dumps back on | `crates/frt-launch/src/main.rs:192` |
| F-002 | Low | An app whose channel failed inside the broker is never killed | `crates/frt-broker/src/serve.rs:1360` |
| F-003 | Low | The exit check is asserted only in part | `crates/frt-broker/tests/b3.rs:82` |
| F-004 | Low | Ended launches stay in memory until the broker stops | `crates/frt-broker/src/install.rs:449` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-sandbox+frt-launch` | `crates/frt-broker/src/bin/frt-b1-app.rs` (27)<br>`crates/frt-broker/src/install.rs` (23)<br>`crates/frt-broker/src/lib.rs` (31)<br>`crates/frt-broker/src/process.rs` (365)<br>`crates/frt-broker/src/reconcile.rs` (55)<br>`crates/frt-broker/src/serve.rs` (1560)<br>`crates/frt-broker/tests/b2_crash.rs` (18)<br>`crates/frt-broker/tests/b3.rs` (204)<br>`crates/frt-broker/tests/bench_b2.rs` (4)<br>`crates/frt-broker/tests/bench_g.rs` (2)<br>`crates/frt-sandbox/src/checks.rs` (2)<br>`crates/frt-sandbox/src/lib.rs` (2)<br>`crates/frt-sandbox/src/scope.rs` (227)<br>`crates/frt-sandbox/src/systemd.rs` (155)<br>`crates/frt-launch/src/main.rs` (23) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:docs` (low risk) | `plans/broker_b3_results.md` (33)<br>`specs/frt_sandbox.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b3_plan.md, section "5. A — Notice exits and stop quickly", as of 52dd43e^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Fix the spinning loop.** Call `expire_deadlines()` for apps and stores in every round and send the answers. A request that has timed out is removed from `pending`, so a late `AddApp` answer opens nothing. First write the test that shows the bug: a frozen store, a waiting app, shorter time limit. | `sub:frt-broker+frt-sandbox+frt-launch` | Met | F-003 | crates/frt-broker/src/serve.rs:671, 845-872 (expiry every round, `pending` pruned), 888-896 (timeout rounded up). The late-answer part is not really tested |
| R-02 | **`scope.rs`:** `freeze`, `thaw`, `kill`, `set_weight`, `set_limits`, `oom_kills`, all through an open handle of the scope's folder. A folder that is gone means "already ended" and is no error. | `sub:frt-broker+frt-sandbox+frt-launch` | Met | — | crates/frt-sandbox/src/scope.rs:84-125 (ENOENT/ENODEV become `false`/`None`) |
| R-03 | **`pidfd`** for each child, opened right after the start and before anybody can call `wait`. In the loop it is a new kind of entry next to channels and listeners. | `sub:frt-broker+frt-sandbox+frt-launch` | Met | — | crates/frt-sandbox/src/systemd.rs:430-440; crates/frt-broker/src/serve.rs:789-815 (`KIND_PROCESS`) |
| R-04 | **On exit:** read the channel to its end first, so that last messages count. Then get the exit status and the reason, kill what is left in the scope, close listener and channel, and report the exit to `life.rs`. | `sub:frt-broker+frt-sandbox+frt-launch` | Met | — | crates/frt-broker/src/serve.rs:1161-1176; crates/frt-broker/src/process.rs:176-194; scope killed on drop, crates/frt-sandbox/src/systemd.rs:305-315. `life.rs` does not exist yet, so the exit goes to `Process::report` |
| R-05 | **A closed channel without an exit:** the process gets 1 s, a store 10 s to finish saving. Then it is killed. Nothing runs without a channel to the broker. | `sub:frt-broker+frt-sandbox+frt-launch` | Partial | F-002 | crates/frt-broker/src/serve.rs:1118-1159, 875-884. Channels that fail on the broker's side are missed |
| R-06 | `wait_app` waits for a message of the loop. `AppCloses` grants end with the last process of the app. | `sub:frt-broker+frt-sandbox+frt-launch` | Met | — | crates/frt-broker/src/process.rs:212-230; crates/frt-broker/src/serve.rs:1127-1134 |
| R-07 | Stopping floods, `remove_app`, `stop_store` and shutdown use `kill`. `systemctl` remains for starting and for the leftovers of an older broker. | `sub:frt-broker+frt-sandbox+frt-launch` | Met | — | crates/frt-broker/src/serve.rs:1218-1226; crates/frt-broker/src/reconcile.rs:258-266; crates/frt-broker/src/install.rs:447-456; crates/frt-broker/src/process.rs:310-322 |
| R-08 | Exit check: The loop uses no processor time after an expired request. For exit 0, exit 1, signals 9 and 11, too much memory and a closed channel, the right reason arrives within 50 ms and the scope is gone. All tests of B1 and B2 pass. | `sub:frt-broker+frt-sandbox+frt-launch` | Partial | F-003 | crates/frt-broker/tests/b3.rs:62-145. Reasons are checked. The scope being gone is asserted for only two of the cases |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 52dd43e^:plans/broker_b3_plan.md`) | `sub:frt-broker+frt-sandbox+frt-launch` | Partial | F-001 | plans/broker_b3_results.md. The core dump claim is too strong |

## 4. Canonical findings

### F-001 · Medium · A hostile app can switch its core dumps back on

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-broker+frt-sandbox+frt-launch` / R-09
- **Location:** `crates/frt-launch/src/main.rs:192`

**Issue.** The launcher sets soft and hard `RLIMIT_CORE` to 1, because only the value 1 stops a dump that is piped to a program. The app may lower the soft limit. It calls `prlimit64(0, RLIMIT_CORE, {0,1})` and then crashes. By the commit's own comment, a limit of 0 does not stop a piped dump. The app's memory then goes to the system's crash handler outside the sandbox, with contents the app controls. This machine's `core_pattern` pipes to Apport. The results document and specs/frt_sandbox.md:160 say this is stopped.

**Evidence.** main.rs:193-197 (hard = 1, so soft 0 is allowed) → crates/frt-sandbox/src/profiles.rs:517-523 (`prlimit64` = `SyscallRule::Allow`) → crates/frt-sandbox/src/bpf.rs:409-424 (allowed without an argument check).
Not run. The kernel comparing the soft limit with 1 is from my knowledge of the kernel, not checked here.

All places: crates/frt-launch/src/main.rs:192-206 (snapshot)

**Fix.** Allow `prlimit64` only with a null `new_limit` (argument check in the filter).

**Test.** A script command that sets the soft core limit to 0 must be refused.

**At HEAD.** Still present (crates/frt-launch/src/main.rs:197, crates/frt-sandbox/src/profiles.rs:556-559)

**Checked.** `prlimit64` is allowed without a check of its arguments (profiles.rs:518, today profiles.rs:556), and only the soft limit of 1 stops a dump that is piped to a program. `core(5)` says that other values are ignored for a pipe. The `core_pattern` of this computer pipes to Apport. The bypass follows from this; whether Apport keeps the dump was not tried.

### F-002 · Low · An app whose channel failed inside the broker is never killed

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-broker+frt-sandbox+frt-launch` / R-05
- **Location:** `crates/frt-broker/src/serve.rs:1360`

**Issue.** If the broker's own send fails (queue over 64 handles or 1 MiB, or an I/O error), `ChannelState` closes itself, but the socket stays open. The comment "Its event closes it" is wrong, because an open socket gives no event. Example: an app sends some hundred `RequestDatabase` calls, reads no answer, then stays silent. The kernel buffer fills, the 65th queued handle overflows, and the app runs on without a usable channel and without `kill_at`. Its open calls are also never answered, because closing clears their deadlines. It ends only when the app reads or sends again.

**Evidence.** store_reply 1341 → grant_channel 1360 → channel.rs `queue_frame` (`OutboundOverflow`) → `return Some(())` at 1367; `close()` (1118) is not called, so 1157 never sets `kill_at`.
The same results were ignored before this commit, but R-05 is new here.

All places: crates/frt-broker/src/serve.rs:1360-1367 (also 932, 1236, 1260)

**Fix.** In every round, call `close(Who::App(id))` for entries whose `state.is_closed()`.

**Test.** An app that requests 400 channels without reading must be killed after `app_end`.

**At HEAD.** Fixed (crates/frt-broker/src/serve.rs:1667-1673, added in 80a0a79)

### F-003 · Low · The exit check is asserted only in part

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker+frt-sandbox+frt-launch` / R-01, R-08
- **Location:** `crates/frt-broker/tests/b3.rs:82`

**Issue.** (1) The plan wants "the scope is gone" for every kind of exit. Only the two `SIGKILL` cases check the folder (line 118). Exit 0, exit 1, signal 11, too much memory and the closed channel do not, and the results document does not say so. (2) The late-answer check does not notice if the pruning of `pending` (crates/frt-broker/src/serve.rs:852-857) is removed. `send_reply_final` then returns `Ok(false)` for the expired call and drops the handle. The store reports the closed channel, and `open_channel_count` still returns to 0. In that case a `Once` grant would be used up without the app getting anything.

**Evidence.** crates/frt-broker/src/serve.rs:1330 → 1360 (`Ok(false)`, not an error) → 1369 `record_channel` → 1101 `remove_channel`.

All places: crates/frt-broker/tests/b3.rs:82-98, 121-144, 169-172

**Fix.** Remember every scope folder and wait for its end. For the late answer, use a `Once` grant and assert that it is still active.

**At HEAD.** (1) still present (tests/b3.rs, same test); (2) not checked

### F-004 · Low · Ended launches stay in memory until the broker stops

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-broker+frt-sandbox+frt-launch` / —
- **Location:** `crates/frt-broker/src/install.rs:449`

**Issue.** `remove_app` used to take the process out of the table (`take_app`). It now only reads it, so nothing removes an entry before shutdown. Each launch leaves a `Process`, with two pipe handles if its output was piped and never read. Its `ListenerEntry` also stays (crates/frt-broker/src/serve.rs:783-787 drops only the handle), as before this commit. A broker that runs for weeks grows with every launch.

**Evidence.** crates/frt-broker/src/install.rs:377 `insert_app` → 449 `app(id)` → no removal except `take_app` at 389 (failed attach) and `stop_all`.

All places: crates/frt-broker/src/install.rs:449; crates/frt-broker/src/process.rs:271-289

**Fix.** Keep only the last N ended launches, or drop them once the exit was read.

**Test.** Start and end 1,000 apps and check the table size and open handles.

**At HEAD.** Still present for `ProcessTable.apps` (crates/frt-broker/src/process.rs:402-406, no removal)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (A hostile app can switch its core dumps back on)
- `sub:frt-broker+frt-sandbox+frt-launch`: F-002 (An app whose channel failed inside the broker is never killed)
- `dom:testing`: F-003 (The exit check is asserted only in part)
- `dom:architecture`: F-004 (Ended launches stay in memory until the broker stops)

## 6. High-leverage tests to add

1. Mutation test for the pruning in `expire_calls`: `Once` grant, frozen store, expired call, thawed store; the grant must still be active.
2. A store that closes its control channel and goes on: killed after `store_end` (short `Times`), and it must not be killed earlier.
3. A hostile app that sends hundreds of requests without reading, then sleeps: it must end within `app_end`.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The measured times (50 ms, 999 ms before the fix) and the planted mistakes. I ran nothing.
- Whether Apport stores or discards a dump from the sandbox's PID namespace. This affects the impact of A, not the bypass.
- The exact number of unread replies needed for B. I estimate about 280 in the kernel buffer plus 64 queued.
