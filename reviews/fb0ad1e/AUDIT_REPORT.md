# Audit of `fb0ad1e` · sandbox implement phase F: Broker B1, IPC store host, flood guard, and 16/16 planted mistakes

Commit of 2026-12-26, range `fb0ad1e^..fb0ad1e`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 10 Medium, 7 Low

The commit adds the first broker (`frt-broker`), the store host and the flood guard, and end to end tests for them. The normal path works by the code: the startup checks run first, stores and apps start in their sandboxes, and a granted app talks directly to the store. Two High findings remain outside the normal path. An app that floods its own channel holds the only thread of the broker (F-001), and a store cannot start a second time on its database (F-002). Calls never expire in the broker (F-003), and the store drops large results without an answer (F-006). Still open today are F-001, F-005, F-012 and F-014, most of F-015, and F-016 for the fixed configuration.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | One app that floods its channel holds the only broker thread | `crates/frt-broker/src/serve.rs:480` |
| F-002 | High | A store cannot start a second time on its database | `crates/frt-broker/src/store_host.rs:455` |
| F-003 | Medium | Calls never expire, so the app waits forever and the broker spins | `crates/frt-broker/src/serve.rs:382` |
| F-004 | Medium | Queries and commits of one app block the whole store service | `crates/frt-broker/src/store_host.rs:312` |
| F-005 | Medium | A granted app can use up all file descriptors of the store | `crates/frt-broker/src/serve.rs:777` |
| F-006 | Medium | A query result above 64 KiB gets no answer at all | `crates/frt-broker/src/store_host.rs:352` |
| F-007 | Medium | Every store gets the demo schema and serves only app 1 | `crates/frt-broker/src/lib.rs:63` |
| F-008 | Medium | A granted app can get `Denied` by chance during the start | `crates/frt-broker/src/store_host.rs:515` |
| F-009 | Medium | Reading the output of a running app can block the whole broker | `crates/frt-broker/src/lib.rs:286` |
| F-010 | Medium | All sandboxes die when the thread that called `Broker::start` ends | `crates/frt-broker/src/lib.rs:154` |
| F-011 | Medium | After every start, the store lets all apps wait five seconds | `crates/frt-broker/src/store_host.rs:487` |
| F-012 | Medium | The `SO_PASSRIGHTS` test never looks at a socket of the broker | `crates/frt-broker/tests/b1.rs:339` |
| F-013 | Low | The shutdown ignores that a scope has not stopped | `crates/frt-broker/src/process.rs:81` |
| F-014 | Low | A store that floods counts as stopped but keeps running | `crates/frt-broker/src/serve.rs:679` |
| F-015 | Low | Several tests check less than their names and comments say | `crates/frt-broker/tests/b1.rs:118` |
| F-016 | Low | Refused calls wait until the last app has started | `crates/frt-broker/src/lib.rs:229` |
| F-017 | Low | Large or duplicate app ids are not refused | `crates/frt-broker/src/serve.rs:347` |
| F-018 | Low | A temporary problem looks like a missing right | `crates/frt-broker/src/serve.rs:830` |
| F-019 | Low | The flood guard sends `SIGKILL` to a stored process number | `crates/frt-broker/src/process.rs:31` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-sandbox` | `crates/frt-broker/Cargo.toml` (11)<br>`crates/frt-broker/build.rs` (13)<br>`crates/frt-broker/interfaces/b1.frt` (49)<br>`crates/frt-broker/src/bin/frt-b1-app.rs` (373)<br>`crates/frt-broker/src/bin/frt-store-host.rs` (21)<br>`crates/frt-broker/src/lib.rs` (311)<br>`crates/frt-broker/src/process.rs` (238)<br>`crates/frt-broker/src/serve.rs` (892)<br>`crates/frt-broker/src/store_host.rs` (420)<br>`crates/frt-broker/tests/b1.rs` (425)<br>`crates/frt-broker/tests/layers.rs` (314)<br>`crates/frt-sandbox/src/bwrap.rs` (43)<br>`crates/frt-sandbox/src/listener.rs` (52) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13, R-14 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "10. F — Broker B1 and planted mistakes", as of fb0ad1e^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Define the minimal B1 `Broker` interface (`.frt` IDL compiled by `frt-ipc-gen`, subset of [broker section 5]): - `RequestDatabase(name: text) -> Granted(channel: handle<channel>) \| Denied` - And a minimal B1 `StoreControl` interface (broker -> store): `AddApp(app_id: u64, channel: handle<channel>) -> Ok \| Denied`, plus a minimal | `sub:frt-broker+frt-sandbox` | Met | F-006 | `crates/frt-broker/interfaces/b1.frt:38-49` has `RequestDatabase`, `AddApp`, `Query` and `Submit` with the demanded answers |
| R-02 | (step 2) Loads a `FixedConfig` (one store with database directory + schema + grants per app; one or more apps with binary path, `jit` flag, `Limits`, and granted databases). | `sub:frt-broker+frt-sandbox` | Partial | F-002, F-007 | `crates/frt-broker/src/lib.rs:63-70` has no schema and no grants of the store. A configured store starts only once on its directory |
| R-03 | (step 2) Runs `StartupChecks::run` (including `frt-escape --quick`) before launching any app or store. | `sub:frt-broker+frt-sandbox` | Met | — | `crates/frt-broker/src/lib.rs:155-161` runs `StartupChecks::run` before the first spawn |
| R-04 | (step 2) Launches the store and apps in their sandboxes (`frt.slice` scopes), keeping `SO_PASSRIGHTS = 0` on the broker's and store's socket ends. | `sub:frt-broker+frt-sandbox` | Met | F-010, F-012 | `crates/frt-broker/src/process.rs:104`, `crates/frt-broker/src/process.rs:162` and `crates/frt-broker/src/serve.rs:777` use `service_to_app()`. No test checks these sockets |
| R-05 | (step 2) Runs one `epoll` loop multiplexing all `Broker` IPC channels and all `SECCOMP_RET_USER_NOTIF` listener FDs (`listener.rs`): - Replies `-EPERM` to every refused syscall, tracks `(total, distinct_nrs)` per app, emits a warning when distinct refused calls exceed a threshold (default 8), and stops any app that floods refused syscall | `sub:frt-broker+frt-sandbox` | Partial | F-001, F-003, F-009, F-014, F-016 | One `epoll` loop serves channels and listeners (`crates/frt-broker/src/serve.rs:375-714`). App channels have no limit per pass, calls do not expire, and a flooding store is not stopped |
| R-06 | (step 2) On `RequestDatabase`: if granted by `FixedConfig`, creates `ChannelPair::service_to_app()`, sends the store end to the store via `StoreControl::AddApp`, and replies `Granted(app_end)` — then steps out of the way. If not granted, replies `Denied`. | `sub:frt-broker+frt-sandbox` | Partial | F-005, F-008, F-018 | `crates/frt-broker/src/serve.rs:758-836` does what the plan says, but without a limit per app and with a race in the store |
| R-07 | (step 2) On `Drop` / shutdown: stops every transient `.scope` unit and verifies zero child processes remain. | `sub:frt-broker+frt-sandbox` | Partial | F-001, F-013 | `crates/frt-broker/src/process.rs:79-86` stops all scopes and ignores every error. Only the test at `crates/frt-broker/tests/b1.rs:376-425` checks that nothing remains |
| R-08 | (step 3) **No-grant app:** asks for the database -> gets `Denied`; tries `frt-escape --full` -> 0 breakouts; broker records exact refused syscall counts and stays responsive. | `sub:frt-broker+frt-sandbox` | Partial | F-015 | `crates/frt-broker/tests/b1.rs:65-130`. The counts are only compared with 400, and nobody measures whether the broker stays responsive |
| R-09 | (step 3) **Granted app:** gets a direct channel to the sandboxed `frt-store`, runs queries and change batches, cannot read hidden columns/rows (`frt-store` + `fdb` enforce rights), and keeps talking to the store even while the broker is idle. | `sub:frt-broker+frt-sandbox` | Partial | F-002, F-004, F-006, F-011 | `crates/frt-broker/tests/b1.rs:133-189` passes by the code for a fresh database and small results |
| R-10 | (step 3) **Startup refusal:** broker refuses to start apps when given a broken launcher (simulating a sandbox regression that lets `frt-escape --quick` succeed) or a setuid `bwrap`. | `sub:frt-broker+frt-sandbox` | Met | F-015 | `crates/frt-broker/tests/b1.rs:192-259` covers a setuid `bwrap`, a broken launcher and a failing escape check. No case has a real gap in the sandbox |
| R-11 | (step 3) **Hostile refused-syscall flooder:** one app loops `socket()` continuously while a second honest app keeps getting timely `Broker` replies (< 5 ms). | `sub:frt-broker+frt-sandbox` | Partial | F-001, F-015 | `crates/frt-broker/tests/b1.rs:262-335` covers a flood of refused calls, with a limit on the 95th percentile and not on the maximum |
| R-12 | **Planted mistakes.** Build each into an isolated copy with its own `CARGO_TARGET_DIR` (plus an unaltered control copy). Every one must fail the tests: \| # \| Mistake \| \| --- \| --- \| \| 1 \| Omit `--unshare-net` in `bwrap` \| \| 2 \| Omit `--unshare-pid` in `bwrap` \| \| 3 \| Omit `--disable-userns` in `bwrap` \| \| 4 \| Omit `--cap-drop AL | `sub:frt-broker+frt-sandbox` | Unverified | F-012 | The commit contains no script, patch or log for the planted mistakes. The `SO_PASSRIGHTS` half of mistake 16 can only fail inside `ChannelPair` |
| R-13 | Exit check: All B1 end-to-end tests, `frt-escape --full`, `tests/layers.rs`, and the flooder test pass. All 16 planted mistakes are caught, and the unaltered control copy has zero findings. | `sub:frt-broker+frt-sandbox` | Unverified | — | The review was read only, so no test ran |
| R-14 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show fb0ad1e^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-broker+frt-sandbox` | Partial | F-015 | The commit changes no plan or spec and adds no results document. `plans/sandbox_broker_b1_results.md` came with `68bcc03` and reports "exact refused counts" as passed, although the test only checks `> 400` |

## 4. Canonical findings

### F-001 · High · One app that floods its channel holds the only broker thread

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-broker+frt-sandbox` / R-05, R-07, R-11
- **Location:** `crates/frt-broker/src/serve.rs:480`

**Issue.** The broker reads an app channel until it is empty, without a limit per pass. Only the seccomp listeners have a limit (`MAX_NOTIFS_PER_TICK`).
1. A hostile app finishes the handshake and then sends `Event` frames from several threads. It can also send `Cancel` frames for a call that has already ended.
2. The broker accepts these frames, ignores them and sends no answer. So the limit for outgoing messages never stops the app.
3. As long as the queue is not empty, the broker stays in the inner loop. Other apps get no answers, refused system calls of all apps stay unanswered, and the flood guard does not run.
4. `Broker::shutdown` and `Drop` queue a command and then join the thread. The broker does not read this command, so both can hang. `stop_all` comes after the join, so nothing ends the hostile app.

**Evidence.** `crates/frt-broker/src/serve.rs:480` (`while let`) → `crates/frt-ipc/src/channel.rs:494` (`Event` is accepted from every side) and `crates/frt-ipc/src/channel.rs:405-408` (late `Cancel`) → `crates/frt-broker/src/serve.rs:513` (`Ok(_) => {}`). The loop ends only at `crates/frt-broker/src/serve.rs:526-530`. Shutdown: `crates/frt-broker/src/serve.rs:167-172`, `crates/frt-broker/src/lib.rs:304-307`. The limit for listeners is at `crates/frt-broker/src/serve.rs:29`.

**Fix.** Read only a fixed number of frames per channel and pass. `epoll` is level triggered, so the rest comes back at once. Close the channel of an app that sends `Event`, because this interface has no events from apps.

**Test.** One app sends `Event` frames from eight threads. An honest app must still get answers within 5 ms, and `shutdown()` must return within 2 seconds.

**At HEAD.** Still present (`crates/frt-broker/src/serve.rs:2034`, in `read_app`).

### F-002 · High · A store cannot start a second time on its database

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-broker+frt-sandbox` / R-02, R-09
- **Location:** `crates/frt-broker/src/store_host.rs:455`

**Issue.** `run_serve` always calls `create_space(SPACE_ID)`. On a database from an earlier start, this space exists already, and the call fails.
1. `frt-store-host` ends with an error.
2. The handoff of the listener was successful before that, so `Broker::start` returns `Ok`.
3. The broker notices the closed channel and removes the store. From then on, every `RequestDatabase` gets `Denied`.
With `StdioMode::Null`, nobody sees the reason. The branch for an installed app at line 477 shows that reopening was intended. With `seed_demo`, the inserts would fail on a second start too.

**Evidence.** `crates/frt-broker/src/store_host.rs:455-457` → `crates/frt-store/src/own.rs:807-809` → `crates/frt-sync/src/ordered.rs:70-73` (`Error::Bug("space 7 exists")`) → `crates/frt-broker/src/serve.rs:635-650` → `crates/frt-broker/src/serve.rs:763-767`.

**Fix.** Create the space, set the role and insert the demo rows only if they are missing.

**Test.** Start the broker, commit one change, shut it down, start it again with the same `db_dir`, and read the change.

**At HEAD.** Fixed in `68bcc03` (it checks the role of the space first).

### F-003 · Medium · Calls never expire, so the app waits forever and the broker spins

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-sandbox` / R-05
- **Location:** `crates/frt-broker/src/serve.rs:382`

**Issue.** The loop uses `next_deadline()` as the timeout of `epoll_wait`, but nobody calls `expire_deadlines()`. If a store does not answer `AddApp` for 30 seconds, two things happen:
- The timeout becomes 0. `epoll_wait` returns at once again and again, and the broker uses a whole core until the store answers.
- The app never gets `Timeout`, although the IPC specification says that every call has a time limit.
A store that is frozen can cause this, and also a store that is busy with calls of one app (F-004).

**Evidence.** `crates/frt-ipc/src/channel.rs:25` and `crates/frt-ipc/src/channel.rs:378` set a deadline of 30 seconds. `crates/frt-broker/src/serve.rs:382-398` turns a past deadline into 0. `expire_deadlines` is at `crates/frt-ipc/src/channel.rs:503`, and `frt-broker` has no call to it. The rule is at `specs/frt_ipc.md:116`.

**Fix.** Expire the calls of all channels in each pass and send the `Timeout` answers.

**Test.** Stop the store with `SIGSTOP`, request a database, and wait 35 seconds. The app must get `Timeout`, and the broker must use almost no CPU time.

**At HEAD.** Fixed in `52dd43e` (`expire_calls`).

### F-004 · Medium · Queries and commits of one app block the whole store service

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-broker+frt-sandbox` / R-09
- **Location:** `crates/frt-broker/src/store_host.rs:312`

**Issue.** The store runs every query to its end and waits for every commit inside `on_call`, on the only thread of its `ServiceLoop`. This loop also reads one channel until it is empty before it looks at the next one. An app can keep 32 calls open, and each query may take up to 2 seconds. While it refills its channel, the store answers nobody else, not even `AddApp` of the broker. A new app then waits for its database, and after 30 seconds F-003 follows.

**Evidence.** `crates/frt-broker/src/store_host.rs:312` (`next_batch`), `crates/frt-broker/src/store_host.rs:402` (`pending.wait()`), `crates/frt-ipc/src/loop.rs:641` (reads until `WouldBlock`), `crates/frt-store/src/grant.rs:73` (`query_ms`). `crates/frt-broker/src/store_host.rs:162-165` also raises the allowed rate to 10,000 batches per second.

**Fix.** Hand queries and commits to other threads and answer from there. Limit the frames per channel and pass.

**Test.** One channel sends slow queries without a pause. `AddApp` for a second channel must be answered within 100 ms.

**At HEAD.** Fixed in `5a9e716` (the store answers from other threads).

### F-005 · Medium · A granted app can use up all file descriptors of the store

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-broker+frt-sandbox` / R-06
- **Location:** `crates/frt-broker/src/serve.rs:777`

**Issue.** Each `RequestDatabase` creates a new channel, and the broker does not count them per app. The store keeps one file descriptor for each.
1. An app with a grant requests its database again and again and keeps its ends open. It may raise its own limit, because `prlimit64` is allowed.
2. The store keeps the limit that it has inherited, which is usually 1,024. No code raises or checks it.
3. When the table of the store is full, the kernel cuts off the next handle and sets `MSG_CTRUNC`. The store treats this as a malformed message and closes the channel to the broker.
4. The store then ends. The broker removes it, and all later requests get `Denied`. A restart of the broker does not help, because of F-002.
At this commit, only one app can have a store, so it harms only itself. The design gives one store to several apps.

**Evidence.** `crates/frt-broker/src/serve.rs:758-836` (no count) → `crates/frt-broker/src/store_host.rs:264-268` → `crates/frt-ipc/src/socket.rs:547-548` (`HandlesTruncated`) → `crates/frt-ipc/src/loop.rs:731-738` → `crates/frt-broker/src/store_host.rs:440-446`. The allowed call is at `crates/frt-sandbox/src/profiles.rs:518`.

**Fix.** Allow a small fixed number of open channels per app and database, in the broker and in the store. A handle that does not fit should fail only this one call.

**Test.** An app requests the same database 2,000 times and keeps all channels. It must get a refusal at the limit, and a second channel to the store must still work.

**At HEAD.** Still present (`crates/frt-broker/src/serve.rs:2367-2384` and `crates/frt-broker/src/store_host.rs:889-909` have no limit, and each request now takes two channels). Since `3b541c8`, the broker starts a store again when an app needs it.

### F-006 · Medium · A query result above 64 KiB gets no answer at all

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-sandbox` / R-01, R-09
- **Location:** `crates/frt-broker/src/store_host.rs:352`

**Issue.** The store ignores the error when an answer is too large to encode. It sends nothing. The app waits 30 seconds and then gets `Timeout`. During this time, the call takes one of the 32 places of the channel. About 400 tasks with titles of 200 bytes are enough. The query also runs with a limit of `u64::MAX` bytes, so the store first collects the whole result in memory.

**Evidence.** `crates/frt-broker/src/store_host.rs:352-354` and `crates/frt-broker/src/store_host.rs:421-423` (`if let Ok(..)` without another branch), limit in `crates/frt-ipc/src/wire.rs:97` and `crates/frt-ipc/src/wire.rs:126-128`, budget in `crates/frt-broker/src/store_host.rs:308`.

**Fix.** Answer with an error if the encoding fails, and give the query the size of one message as its limit.

**Test.** Insert 1,000 tasks with long titles and query all of them. The app must get an error at once, and the next small query must work.

**At HEAD.** Fixed in `e2d56e2` (it answers `TooLarge`).

### F-007 · Medium · Every store gets the demo schema and serves only app 1

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-broker+frt-sandbox` / R-02
- **Location:** `crates/frt-broker/src/lib.rs:63`

**Issue.** The plan demands a `FixedConfig` with the schema of the store and the grants per app. `StoreEntry` has neither. Schema, package and grant are constants in the store host, and only `DEMO_APP_ID` (1) is installed. If a configuration grants the database to app 2, the broker accepts the request, but the store answers `Denied`. Nothing tells the user that the configuration does not work.

**Evidence.** `crates/frt-broker/src/lib.rs:63-70`, `crates/frt-broker/src/store_host.rs:47-142` and `crates/frt-broker/src/store_host.rs:493-494`. Path of the request: `crates/frt-broker/src/serve.rs:760-774` → `crates/frt-broker/src/store_host.rs:263` → `crates/frt-broker/src/store_host.rs:277`.

**Fix.** Pass schema and grants to the store host, or refuse a configuration with another app id.

**Test.** Grant the database to app 2 and expect `Granted`, and the rows that its grant allows.

**At HEAD.** Fixed in `e2d56e2` for stores of packages.

### F-008 · Medium · A granted app can get `Denied` by chance during the start

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `concurrency` / `sub:frt-broker+frt-sandbox` / R-06
- **Location:** `crates/frt-broker/src/store_host.rs:515`

**Issue.** `run_serve` gives the control channel to the service thread and stores its number only afterwards. Apps usually ask while the store still opens, so `AddApp` already waits in the socket. If the main thread is interrupted between the two lines, the service thread reads `AddApp` first. It does not recognise the control channel and answers `Denied`. The app is refused, although it has the grant. If the channel closes in this moment, the store misses that and never ends.

**Evidence.** `crates/frt-broker/src/store_host.rs:515-516` → `crates/frt-broker/src/store_host.rs:430-437` (`ctrl_channel.get()` is `None`) → `crates/frt-broker/src/serve.rs:587-596` → `send_broker_denied`. For the missed close: `crates/frt-broker/src/store_host.rs:440-446`.

**Fix.** Let the handler itself remember the first channel as the control channel.

**Test.** Put a pause between the two lines in a test build and request a database during the start.

**At HEAD.** Fixed in `e2d56e2` (the handler notes the channel when it connects).

### F-009 · Medium · Reading the output of a running app can block the whole broker

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-broker+frt-sandbox` / R-05
- **Location:** `crates/frt-broker/src/lib.rs:286`

**Issue.** `take_app_output` holds the lock of the process table while it reads the output of the app to its end. If the app still runs, this lasts until it ends. If this app or another one floods in the meantime, the broker thread needs the same lock to kill it, and it blocks. Then no channel is served, and the flooding app goes on. The tests call this function only after the app has ended, but nothing says that this is necessary.

**Evidence.** `crates/frt-broker/src/lib.rs:286-295` → `crates/frt-broker/src/serve.rs:707` → `crates/frt-broker/src/process.rs:200-204`.

**Fix.** Take the two pipes out of the table, release the lock, and then read.

**Test.** Read the output of an idle app on one thread while another app floods. The flooding app must be killed, and a third app must get its answers.

**At HEAD.** Fixed in `52dd43e`.

### F-010 · Medium · All sandboxes die when the thread that called `Broker::start` ends

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-sandbox` / R-04
- **Location:** `crates/frt-broker/src/lib.rs:154`

**Issue.** `Broker::start` starts all sandboxes on the thread of the caller, with `--die-with-parent`. For the kernel, the parent is the thread and not the process. If a program calls `Broker::start` on a thread that ends soon, the kernel kills all stores and apps at that moment. The `Broker` value is still valid, and no error appears. The documentation does not mention this.

**Evidence.** `crates/frt-broker/src/lib.rs:170` and `crates/frt-broker/src/lib.rs:201` → `crates/frt-sandbox/src/systemd.rs:329` (`cmd.spawn()` on the same thread) → `crates/frt-sandbox/src/bwrap.rs:261` (`--die-with-parent`). `systemd-run --scope` replaces itself with `bwrap`, so `bwrap` is the direct child.

**Fix.** Start all sandboxes from a thread that lives as long as the broker.

**Test.** Call `Broker::start` on a new thread, join it, and check that the app still runs.

**At HEAD.** Fixed in `3b541c8` for stores and apps that start on demand (`crates/frt-broker/src/reconcile.rs:335` keeps the thread). With a `FixedConfig`, `crates/frt-broker/src/lib.rs:241` still uses the thread of the caller.

### F-011 · Medium · After every start, the store lets all apps wait five seconds

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-broker+frt-sandbox` / R-09
- **Location:** `crates/frt-broker/src/store_host.rs:487`

**Issue.** Before it serves the first call, `run_serve` waits until `is_quiet()` is true, for at most 5 seconds. With the settings of the store host, this cannot happen in time. After a write, the housekeeping waits 10 seconds, and `is_quiet()` is false as long as it waits for a moment in time. The start always writes, so the wait always takes the full 5 seconds. The comment says that this is for the tests of an idle store.

**Evidence.** `crates/frt-broker/src/store_host.rs:486-490`, `crates/frt-broker/src/store_host.rs:167` (`housekeeping_pause` of 10 seconds), `crates/frt-store/src/housekeeping.rs:420-433` (`sleep.until(due)`), `crates/frt-store/src/housekeeping.rs:304-310` (`until.is_none()`).

**Fix.** Serve at once. The test for an idle store can wait itself.

**Test.** Measure the time from `Broker::start` to the first answer of a query. It must be below 1 second.

**At HEAD.** Fixed in `68bcc03`.

### F-012 · Medium · The `SO_PASSRIGHTS` test never looks at a socket of the broker

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker+frt-sandbox` / R-04, R-12
- **Location:** `crates/frt-broker/tests/b1.rs:339`

**Issue.** The test creates its own `ChannelPair::service_to_app()` and tries to send a handle over it. It starts no broker. If the broker used `service_to_service()` for an app, a store or a database channel, no test would fail. The tests in the sandbox cannot notice it either, because the system call filter of the apps blocks `sendmsg` first. So the second half of planted mistake 16 is only caught if somebody makes it inside `ChannelPair`.

**Evidence.** `crates/frt-broker/tests/b1.rs:338-373`. Places without a test: `crates/frt-broker/src/process.rs:104`, `crates/frt-broker/src/process.rs:162`, `crates/frt-broker/src/serve.rs:777`.

**Fix.** Read `SO_PASSRIGHTS` from the real sockets of a running broker and store, for example with a function for tests.

**Test.** Replace each of the three calls with `service_to_service()`. Each change must make a test fail.

**At HEAD.** Still present (`crates/frt-broker/tests/b1.rs:340`).

### F-013 · Low · The shutdown ignores that a scope has not stopped

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-broker+frt-sandbox` / R-07
- **Location:** `crates/frt-broker/src/process.rs:81`

**Issue.** The plan demands that the shutdown verifies that no child process remains. `stop_all` ignores the result of every `stop()`, also the error for a scope that does not end in time. `shutdown()` returns nothing. So a process can go on after the shutdown, and the caller does not learn about it.

**Evidence.** `crates/frt-broker/src/process.rs:79-86`, the error comes from `crates/frt-sandbox/src/systemd.rs:366-420`.

**Fix.** Collect the errors, print them, and return them from `shutdown()`.

**Test.** Use a scope whose stop fails, and expect an error from `shutdown()`.

**At HEAD.** Partly fixed in `52dd43e` (`crates/frt-broker/src/process.rs:445-447` prints the error).

### F-014 · Low · A store that floods counts as stopped but keeps running

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker+frt-sandbox` / R-05
- **Location:** `crates/frt-broker/src/serve.rs:679`

**Issue.** If a store exceeds the limit for refused calls, the broker sets `stopped_for_flood` and closes the listener. It kills only apps. The store runs on, and `store_stats` reports that it was stopped. After that, refused calls are no longer counted.

**Evidence.** `crates/frt-broker/src/serve.rs:678-684` and `crates/frt-broker/src/serve.rs:696-699`.

**Fix.** Stop the store too, or report in its own field that only the listener was closed.

**Test.** Start a replacement for the store that floods. After the report, its process must be gone.

**At HEAD.** Still present (`crates/frt-broker/src/serve.rs:2251-2258`).

### F-015 · Low · Several tests check less than their names and comments say

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker+frt-sandbox` / R-08, R-09, R-10, R-11, R-14
- **Location:** `crates/frt-broker/tests/b1.rs:118`

**Issue.**

- The test with "exact counts" in its name only checks that the numbers are above 400. It also does not measure whether the broker stays responsive during `frt-escape --full`.
- The flood test promises a maximum latency below 5 ms. It checks the median and the 95th percentile. Nothing checks that the 100 calls of the honest app overlap with the flood.
- The refusal test never uses a launcher with a real gap in the sandbox. One case fails at the handoff, the other uses `/usr/bin/false`. The list of apps is empty, so the test does not show that no app starts.
- `frt-b1-app` checks that a row has four columns, but the query selects exactly four. It never tries to read a hidden column.

**Evidence.** `crates/frt-broker/tests/b1.rs:117-120`, `crates/frt-broker/tests/b1.rs:302` and `crates/frt-broker/tests/b1.rs:329-332`, `crates/frt-broker/tests/b1.rs:216-241`, `crates/frt-broker/src/bin/frt-b1-app.rs:78`.

**Fix.** Compare the counts with the list of refused calls. Check the maximum. Build a launcher without one layer, and let the escape check find the gap. Submit a change that uses a hidden column.

**Test.** The corrected tests themselves.

**At HEAD.** The first three points are still present (`crates/frt-broker/tests/b1.rs:119`, `crates/frt-broker/tests/b1.rs:219-241` and `crates/frt-broker/tests/b1.rs:331`). The fourth was not checked.

### F-016 · Low · Refused calls wait until the last app has started

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-broker+frt-sandbox` / R-05
- **Location:** `crates/frt-broker/src/lib.rs:229`

**Issue.** The broker answers refused system calls only after all stores and apps have started. An app that sets the name of a thread calls `prctl`, which is refused. It then stands still until the last app runs. Each start can take up to 10 seconds if the handoff is slow.

**Evidence.** `crates/frt-broker/src/lib.rs:200-229` (`BrokerLoop::spawn` comes after the loop of `spawn_app`), `crates/frt-broker/src/process.rs:182` (10 seconds).

**Fix.** Start the loop first and add each process to it.

**Test.** Start a fast app and then one that delays its handoff. The fast app must finish first.

**At HEAD.** Still present for a `FixedConfig` (`crates/frt-broker/src/lib.rs:273` and `crates/frt-broker/src/lib.rs:303`).

### F-017 · Low · Large or duplicate app ids are not refused

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker+frt-sandbox` / R-02, R-05
- **Location:** `crates/frt-broker/src/serve.rs:347`

**Issue.** The broker puts the app id into the lower 62 bits of the `epoll` token, but it uses the full id as the key of its table. An app with an id of 2^62 or more is never found again. Its messages stay unread, and `epoll_wait` returns at once forever. Two apps with the same id overwrite each other in the tables for channels and processes.

**Evidence.** `crates/frt-broker/src/serve.rs:347-349`, `crates/frt-broker/src/serve.rs:470-480`, `crates/frt-broker/src/process.rs:47-49`.

**Fix.** Refuse such a configuration in `Broker::start`, or use a running number in the token.

**Test.** `Broker::start` with the id 2^62 and with two equal ids must return an error.

**At HEAD.** Fixed in `88caf52` (running numbers).

### F-018 · Low · A temporary problem looks like a missing right

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker+frt-sandbox` / R-06
- **Location:** `crates/frt-broker/src/serve.rs:830`

**Issue.** `Denied` means that the app has no right to the database. The broker also sends it if 32 requests to the store are already open, if it cannot create a socket, and if the store has just ended. The app cannot know that a second attempt would help.

**Evidence.** `crates/frt-broker/src/serve.rs:777-785`, `crates/frt-broker/src/serve.rs:830-834`, `crates/frt-broker/src/serve.rs:639-648`.

**Fix.** Add a second answer for temporary problems.

**Test.** Send 33 requests to a store that does not answer. The last one must not get `Denied`.

**At HEAD.** Fixed in `3b541c8` (`Unavailable`).

### F-019 · Low · The flood guard sends `SIGKILL` to a stored process number

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `concurrency` / `sub:frt-broker+frt-sandbox` / -
- **Location:** `crates/frt-broker/src/process.rs:31`

**Issue.** `kill_fast` uses the number that the broker noted at the start. `wait_app` may already have collected the ended process. The kernel can then give the number to another process of the user, and the signal would hit that one. This needs an app that ends between the last refused call and the kill, and a number that is used again at once. So it is very unlikely.

**Evidence.** `crates/frt-broker/src/process.rs:30-32`, `crates/frt-broker/src/process.rs:59-64` (`try_wait`), `crates/frt-broker/src/process.rs:72-76`.

**Fix.** Use a pidfd, or do not send the signal once the process has been collected.

**Test.** Collect an ended app with `wait_app` and then call `kill_app_fast`. It must send nothing.

**At HEAD.** The code is gone since `52dd43e`, which ends processes through their cgroups.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (One app that floods its channel holds the only broker thread)
- `sub:frt-broker`: F-013 (The shutdown ignores that a scope has not stopped)

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-005 (A granted app can use up all file descriptors of the store)
- `dom:testing`: F-012 (The `SO_PASSRIGHTS` test never looks at a socket of the broker); F-015 (Several tests check less than their names and comments say)
- `sub:frt-broker`: F-014 (A store that floods counts as stopped but keeps running); F-016 (Refused calls wait until the last app has started)

Nothing to do at HEAD: F-002, F-003, F-004, F-006, F-007, F-008, F-009, F-010, F-011, F-017, F-018, F-019

## 6. High-leverage tests to add

- Start the broker twice on the same `db_dir`, once after a clean shutdown and once after `SIGKILL` during the first start (F-002).
- Flood the app channel next to an honest app, and call `shutdown()` during the flood (F-001).
- Stop the store for longer than the time limit of a call (F-003).

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

The broker of this commit was not run. The same kind of loop in `ServiceLoop`, which also reads one channel until it is empty, was measured: one hostile app made another one wait for up to 3 seconds (see section 7 in the report of `c3fcc81`).

**Not verified:**

- I could not check the claim "16/16 planted mistakes" in the title. The repository has no script or log for it.
- I did not run the tests, so R-13 is open.
- I followed the code of F-001 completely, but I did not measure how long an app can keep its queue filled without a gap.
