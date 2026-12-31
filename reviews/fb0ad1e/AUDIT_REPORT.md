# Audit of `fb0ad1e` · sandbox implement phase F: Broker B1, IPC store host, flood guard, and 16/16 planted mistakes

Commit of 2026-12-26, range `fb0ad1e^..fb0ad1e`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 7 Medium, 3 Low

Broker, stores and apps start in their sandboxes, and the end-to-end path works in the tests. Four faults show as soon as something is not as in the tests: a flooding app holds the only thread of the broker (F-001, still open today), a store cannot open an existing database (F-002), late replies make the broker spin (F-003), and results above 64 KiB vanish (F-005).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A flooding app keeps the broker thread for itself | `crates/frt-broker/src/serve.rs:480` |
| F-002 | High | The store cannot open a database that exists already | `crates/frt-broker/src/store_host.rs:455` |
| F-003 | Medium | After an expired deadline, the broker loop spins | `crates/frt-broker/src/serve.rs:387` |
| F-004 | Medium | All stores get the demo schema and only one app | `crates/frt-broker/src/lib.rs:63` |
| F-005 | Medium | A result above 64 KiB is dropped without an answer | `crates/frt-broker/src/store_host.rs:352` |
| F-006 | Medium | A granted app can be refused at random during the start | `crates/frt-broker/src/store_host.rs:515` |
| F-007 | Medium | Reading the output of one app blocks the whole broker | `crates/frt-broker/src/lib.rs:286` |
| F-008 | Medium | All sandboxes end with the thread that started the broker | `crates/frt-broker/src/lib.rs:154` |
| F-009 | Medium | Three checks of the test prove less than they say | `crates/frt-broker/tests/b1.rs:338` |
| F-010 | Low | Shutdown hides that a scope did not stop | `crates/frt-broker/src/process.rs:81` |
| F-011 | Low | A flooding store keeps running but is reported as stopped | `crates/frt-broker/src/serve.rs:678` |
| F-012 | Low | A signal is sent to a stored process number | `crates/frt-broker/src/process.rs:31` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-sandbox` | `crates/frt-broker/Cargo.toml` (11)<br>`crates/frt-broker/build.rs` (13)<br>`crates/frt-broker/interfaces/b1.frt` (49)<br>`crates/frt-broker/src/bin/frt-b1-app.rs` (373)<br>`crates/frt-broker/src/bin/frt-store-host.rs` (21)<br>`crates/frt-broker/src/lib.rs` (311)<br>`crates/frt-broker/src/process.rs` (238)<br>`crates/frt-broker/src/serve.rs` (892)<br>`crates/frt-broker/src/store_host.rs` (420)<br>`crates/frt-broker/tests/b1.rs` (425)<br>`crates/frt-broker/tests/layers.rs` (314)<br>`crates/frt-sandbox/src/bwrap.rs` (43)<br>`crates/frt-sandbox/src/listener.rs` (52) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13, R-14 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "10. F — Broker B1 and planted mistakes", as of fb0ad1e^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Define the minimal B1 `Broker` interface (`.frt` IDL compiled by `frt-ipc-gen`, subset of [broker section 5]): - `RequestDatabase(name: text) -> Granted(channel: handle<channel>) \| Denied` - And a minimal B1 `StoreControl` interface (broker -> store): `AddApp(app_id: u64, channel: handle<channel>) -> Ok \| Denied`, plus a minimal | `sub:frt-broker+frt-sandbox` | Met | — | interfaces/b1.frt:39-49 |
| R-02 | (step 2) Loads a `FixedConfig` (one store with database directory + schema + grants per app; one or more apps with binary path, `jit` flag, `Limits`, and granted databases). | `sub:frt-broker+frt-sandbox` | Partial | F-004 | lib.rs:63-70, 263 of store_host.rs |
| R-03 | (step 2) Runs `StartupChecks::run` (including `frt-escape --quick`) before launching any app or store. | `sub:frt-broker+frt-sandbox` | Met | — | lib.rs:155-161 |
| R-04 | (step 2) Launches the store and apps in their sandboxes (`frt.slice` scopes), keeping `SO_PASSRIGHTS = 0` on the broker's and store's socket ends. | `sub:frt-broker+frt-sandbox` | Met | F-009 | process.rs:104,162; serve.rs:777 |
| R-05 | (step 2) Runs one `epoll` loop multiplexing all `Broker` IPC channels and all `SECCOMP_RET_USER_NOTIF` listener FDs (`listener.rs`): - Replies `-EPERM` to every refused syscall, tracks `(total, distinct_nrs)` per app, emits a warning when distinct refused calls exceed a threshold (default 8), and stops any app that floods refused syscall | `sub:frt-broker+frt-sandbox` | Partial | F-001, F-003, F-011 | serve.rs:480-532, 387-398, 678-684 |
| R-06 | (step 2) On `RequestDatabase`: if granted by `FixedConfig`, creates `ChannelPair::service_to_app()`, sends the store end to the store via `StoreControl::AddApp`, and replies `Granted(app_end)` — then steps out of the way. If not granted, replies `Denied`. | `sub:frt-broker+frt-sandbox` | Partial | F-006 | serve.rs:759-838; store_host.rs:431 |
| R-07 | (step 2) On `Drop` / shutdown: stops every transient `.scope` unit and verifies zero child processes remain. | `sub:frt-broker+frt-sandbox` | Partial | F-010 | process.rs:79-86 |
| R-08 | (step 3) **No-grant app:** asks for the database -> gets `Denied`; tries `frt-escape --full` -> 0 breakouts; broker records exact refused syscall counts and stays responsive. | `sub:frt-broker+frt-sandbox` | Partial | F-009 | tests/b1.rs:117 asserts only `> 400`, not exact counts |
| R-09 | (step 3) **Granted app:** gets a direct channel to the sandboxed `frt-store`, runs queries and change batches, cannot read hidden columns/rows (`frt-store` + `fdb` enforce rights), and keeps talking to the store even while the broker is idle. | `sub:frt-broker+frt-sandbox` | Partial | F-002, F-005 | works in the test; breaks after a restart and on large results |
| R-10 | (step 3) **Startup refusal:** broker refuses to start apps when given a broken launcher (simulating a sandbox regression that lets `frt-escape --quick` succeed) or a setuid `bwrap`. | `sub:frt-broker+frt-sandbox` | Met | — | tests/b1.rs:192-259. The "broken launcher" only fails the handoff; no real sandbox regression is simulated |
| R-11 | (step 3) **Hostile refused-syscall flooder:** one app loops `socket()` continuously while a second honest app keeps getting timely `Broker` replies (< 5 ms). | `sub:frt-broker+frt-sandbox` | Partial | F-009 | tests/b1.rs:329-332 asserts p95, not max |
| R-12 | **Planted mistakes.** Build each into an isolated copy with its own `CARGO_TARGET_DIR` (plus an unaltered control copy). Every one must fail the tests: \| # \| Mistake \| \| --- \| --- \| \| 1 \| Omit `--unshare-net` in `bwrap` \| \| 2 \| Omit `--unshare-pid` in `bwrap` \| \| 3 \| Omit `--disable-userns` in `bwrap` \| \| 4 \| Omit `--cap-drop AL | `sub:frt-broker+frt-sandbox` | Unverified | — | no mutation script, patch or log in crates/, specs/ or plans/ at this commit |
| R-13 | Exit check: All B1 end-to-end tests, `frt-escape --full`, `tests/layers.rs`, and the flooder test pass. All 16 planted mistakes are caught, and the unaltered control copy has zero findings. | `sub:frt-broker+frt-sandbox` | Unverified | — | — |
| R-14 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show fb0ad1e^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-broker+frt-sandbox` | Unverified | — | — |

## 4. Canonical findings

### F-001 · High · A flooding app keeps the broker thread for itself

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-broker+frt-sandbox` / R-05
- **Location:** `crates/frt-broker/src/serve.rs:480`

**Issue.** Reading an app channel has no limit per tick. After `Hello`, a hostile app with several threads sends `Event` or late `Cancel` frames nonstop. The broker thread never leaves this app's `while` loop as long as the queue is not empty. Honest apps get no replies. Refused syscalls of all apps stay unanswered, so the flood guard is also off. `Broker::drop` hangs in `join`, so `stop_all` never runs.

**Evidence.** serve.rs:480 → recv_into:481 → channel.rs:494 (`Event` => Ok) → serve.rs:513 `Ok(_) => {}` → loop; exits only at :526. Shutdown is handled only at :426-466; lib.rs:304-306 joins before `stop_all`. `MAX_NOTIFS_PER_TICK` limits only listeners.

**Fix.** At most N frames per channel and tick (level-triggered epoll returns); close app channels that send `Event`.

**Test.** 8 threads send `Event` frames; an honest app must stay < 5 ms and `shutdown()` must return within 2 s.

**At HEAD.** Still present (crates/frt-broker/src/serve.rs:2031 `read_app`; same pattern in `read_store`:2071)

**Checked.** See the measurement in `a511f2e` F-002, which has the same loop.

### F-002 · High · The store cannot open a database that exists already

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-broker+frt-sandbox` / R-09
- **Location:** `crates/frt-broker/src/store_host.rs:455`

**Issue.** The store cannot open an existing database. A second `Broker::start` with the same `db_dir` makes `create_space(7)` fail, and the store exits. `Broker::start` has already returned Ok; apps only get `Denied`.

**Evidence.** store_host.rs:455 → own.rs:807 → frt-sync/ordered.rs:70 `Err(Bug("space 7 exists"))` → exit 1.

**Fix.** Create the space only if missing.

**Test.** Start, commit, shut down, start again, query.

**At HEAD.** Fixed (68bcc03; remainder see `68bcc03` F-001)

### F-003 · Medium · After an expired deadline, the broker loop spins

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-sandbox` / R-05
- **Location:** `crates/frt-broker/src/serve.rs:387`

**Issue.** The loop uses `next_deadline()` for its timeout but never calls `expire_deadlines()`. If a store leaves `AddApp` unanswered for 30 s, the timeout becomes 0: the broker spins at 100% CPU until the store answers, and the app never gets `Timeout`. The store runs queries and `pending.wait()` on its only service thread (store_host.rs:308, 402), so a busy app can cause this.

**Evidence.** channel.rs:378 sets now+30 s → :278 → serve.rs:394 saturates to 0 → epoll_wait returns at once. No caller of `expire_deadlines` in frt-broker.

All places: serve.rs:387-398

**Fix.** Expire and flush every tick.

**Test.** SIGSTOP the store for 35 s; expect `Timeout` and no CPU use.

**At HEAD.** Fixed (52dd43e)

### F-004 · Medium · All stores get the demo schema and only one app

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-broker+frt-sandbox` / R-02
- **Location:** `crates/frt-broker/src/lib.rs:63`

**Issue.** `StoreEntry` has no schema and no grants. Every store gets the demo schema, and only `AppId(1)` is installed. An app with id 2 and `granted_databases: ["tasks"]` passes the broker check, but the store answers `Denied`. The results document does not say so.

**Evidence.** serve.rs:760-774 → AddApp → store_host.rs:263 → :277.

All places: lib.rs:63; store_host.rs:493-494

**Fix.** Pass schema and grants.

**Test.** Grant app 2 and expect `Granted`.

**At HEAD.** Fixed for package stores (e2d56e2)

### F-005 · Medium · A result above 64 KiB is dropped without an answer

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-sandbox` / R-09
- **Location:** `crates/frt-broker/src/store_host.rs:352`

**Issue.** A reply above 64 KiB is dropped silently. An app inserts about 400 tasks with 200-byte titles and runs query 0: `encode` fails, nothing is sent, and the app waits 30 s for `Timeout`. Rows are also collected without limit (`u64::MAX`, :308).

**Evidence.** wire.rs:122-130 `TooLarge` → `if let Ok` skipped → loop.rs:879 expires the call.

**Fix.** Reply `TooLarge`; limit bytes.

**Test.** 1,000 rows, expect an immediate answer.

**At HEAD.** Fixed (e2d56e2)

### F-006 · Medium · A granted app can be refused at random during the start

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `concurrency` / `sub:frt-broker+frt-sandbox` / R-06
- **Location:** `crates/frt-broker/src/store_host.rs:515`

**Issue.** `ctrl_channel` is set after `add_channel`. An app usually asks while the store is still opening, so `Hello` and `AddApp` already wait in FD 3. If the main thread is preempted after the eventfd write, the service thread handles `AddApp` first, does not recognise the control channel and replies `Denied`. A granted app is refused at random.

**Evidence.** loop.rs:456-461 → :764 → store_host.rs:431 (`None`) → :436 → serve.rs:587 → :883.

All places: store_host.rs:515-516

**Fix.** Know the id before the channel is added.

**Test.** Sleep between the two lines.

**At HEAD.** Code gone (e2d56e2)

### F-007 · Medium · Reading the output of one app blocks the whole broker

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-broker+frt-sandbox` / R-05
- **Location:** `crates/frt-broker/src/lib.rs:286`

**Issue.** `take_app_output` holds the process-table lock while it reads to EOF. If that app still runs and another one floods, the broker thread blocks in `stop_flooder_async`: all channels freeze and the flooder is not killed.

**Evidence.** lib.rs:286 → serve.rs:707 → process.rs:202.

All places: lib.rs:286-295

**Fix.** Take the pipes, unlock, then read.

**Test.** Read a live app's output while another floods.

**At HEAD.** Fixed (52dd43e)

### F-008 · Medium · All sandboxes end with the thread that started the broker

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-broker+frt-sandbox` / R-04
- **Location:** `crates/frt-broker/src/lib.rs:154`

**Issue.** Sandboxes are forked on the caller's thread with `--die-with-parent`, which follows the parent *thread*. If a short-lived thread calls `Broker::start`, all stores and apps get SIGKILL when it ends. Undocumented.

**Evidence.** lib.rs:170/201 → systemd.rs:329 → bwrap.rs `append_namespace_args`.

**Fix.** Spawn from a thread that lives as long as the broker.

**Test.** Start in a thread, join it, check the app lives.

**At HEAD.** Handled (comment and order in lib.rs:453-466)

### F-009 · Medium · Three checks of the test prove less than they say

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker+frt-sandbox` / R-04, R-08, R-11
- **Location:** `crates/frt-broker/tests/b1.rs:338`

**Issue.** (1) the `SO_PASSRIGHTS` test checks a fresh `ChannelPair`, not the broker's sockets. Using `service_to_service()` at process.rs:104/162 or serve.rs:777 passes every test here. (2) The header promises "< 5 ms max latency"; only p95 is asserted. (3) "Exact counts" is `> 400`.

**Evidence.** All places: tests/b1.rs:338, 330, 117

**Fix.** Read the option on the live sockets; assert max; compare exact counts.

**At HEAD.** (1) and (2) still present (tests/b1.rs:339, 331); (3) not checked

### F-010 · Low · Shutdown hides that a scope did not stop

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-broker+frt-sandbox` / R-07
- **Location:** `crates/frt-broker/src/process.rs:81`

**Issue.** `stop_all` ignores the error of `stop()`, including "scope did not finish stopping". Shutdown does not verify zero children.

**Evidence.** All places: process.rs:81,84

**Fix.** Return or log it.

**Test.** A scope that does not stop.

**At HEAD.** Logged (process.rs:446)

### F-011 · Low · A flooding store keeps running but is reported as stopped

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker+frt-sandbox` / R-05
- **Location:** `crates/frt-broker/src/serve.rs:678`

**Issue.** A flooding *store* is reported as `stopped_for_flood`, but only its listener closes. It keeps running, and later refusals are not counted.

**Evidence.** All places: serve.rs:678-684

**Fix.** Stop it or report honestly.

**Test.** A store stub that floods.

**At HEAD.** Still present (serve.rs:2248-2255)

### F-012 · Low · A signal is sent to a stored process number

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `concurrency` / `sub:frt-broker+frt-sandbox` / —
- **Location:** `crates/frt-broker/src/process.rs:31`

**Issue.** `kill_fast` sends SIGKILL to a stored PID, even after `wait_app` reaped the child. Hitting a reused PID needs the app to die between the drain and the kill, so it is very unlikely.

**Fix.** Pidfd.

**Test.** `kill_app_fast` after reaping must send nothing.

**At HEAD.** Code gone (52dd43e)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (A flooding app keeps the broker thread for itself)
- `sub:frt-broker+frt-sandbox`: F-002 (The store cannot open a database that exists already); F-004 (All stores get the demo schema and only one app); F-010 (Shutdown hides that a scope did not stop)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker+frt-sandbox`: F-003 (After an expired deadline, the broker loop spins); F-005 (A result above 64 KiB is dropped without an answer); F-008 (All sandboxes end with the thread that started the broker); F-011 (A flooding store keeps running but is reported as stopped)
- `dom:concurrency-perf`: F-006 (A granted app can be refused at random during the start); F-007 (Reading the output of one app blocks the whole broker); F-012 (A signal is sent to a stored process number)
- `dom:testing`: F-009 (Three checks of the test prove less than they say)

## 6. High-leverage tests to add

1. IPC frame flood next to an honest app, plus shutdown under flood (F-001).
2. Broker restart on the same `db_dir`, also with SIGKILL during the first start (F-002).
3. Store stopped for longer than the call deadline (F-003).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - "16/16 planted mistakes" in the commit title: no script or log to check.
- Handle leaks into children: none found. Sockets are CLOEXEC, and `frt-launch` closes the rest.
- Child death during the handoff: traced. EOF -> `scoped.stop()` -> start fails and everything stops. Death after the handoff is not reported by `Broker::start`.
- Whether one app can exhaust the store's file descriptors with repeated `RequestDatabase`: there is no limit per app, but I did not trace the rlimits.
