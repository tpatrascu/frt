# Audit of `a36bbf8` · ipc implement phase F: protocol sim, hostile peers, seccomp allowlist, leak test and mutation checks

Commit of 2026-12-26, range `a36bbf8^..a36bbf8`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 4 Medium, 2 Low

The commit adds the random protocol runs, the hostile peer processes, the test under the seccomp allowlist and the leak test. The changes to the library itself are small (`StagingSnapshot` and a lock for unit tests), and I found no defect in them. The suites use real child processes, a real filter and 100,000 real connections, but they prove less than the plan asks for. The random runs have no common service (F-001), and their model takes its numbers from the code under test and ignores the contents of messages (F-002). The sandbox test does not notice a refused call whose error is ignored, and the app loop already makes one (F-003). Several hostile peers pass even if their attack does nothing (F-004). All findings are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The random runs have no common service, although the plan asks for one | `crates/frt-sim/src/ipc_runs.rs:521` |
| F-002 | Medium | The model ignores contents and copies its numbers from the code under test | `crates/frt-sim/src/ipc_runs.rs:381` |
| F-003 | Medium | A refused system call whose error is ignored passes the sandbox test | `crates/frt-ipc/tests/sandbox_syscalls.rs:223` |
| F-004 | Medium | Several hostile peers pass even if their attack has no effect | `crates/frt-ipc/tests/hostile.rs:898` |
| F-005 | Low | The limits of the leak tests are wide enough to hide small leaks | `crates/frt-ipc/tests/leaks.rs:293` |
| F-006 | Low | Nobody can repeat the check with the 16 planted mistakes | `crates/frt-ipc/tests/hostile.rs:1` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc+frt-sim` | `crates/frt-ipc/src/arrow.rs` (5)<br>`crates/frt-ipc/src/buffer.rs` (2)<br>`crates/frt-ipc/src/lib.rs` (8)<br>`crates/frt-ipc/src/socket.rs` (5)<br>`crates/frt-ipc/src/staging.rs` (77)<br>`crates/frt-ipc/tests/hostile.rs` (970)<br>`crates/frt-ipc/tests/leaks.rs` (299)<br>`crates/frt-ipc/tests/sandbox_syscalls.rs` (717)<br>`crates/frt-sim/src/ipc_runs.rs` (1150)<br>`crates/frt-sim/src/main.rs` (12)<br>`crates/frt-sim/tests/ipc_codegen.rs` (7) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |

## 3. Requirement compliance matrix

Source: plans/ipc_plan.md, section "10. F — Prove that it holds", as of a36bbf8^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Random decoder fuzzing (`frt-sim --test ipc-decode`).** 1,000,000 random and single/multi-byte-mutated inputs across every generated test interface (including recursive `ColumnDesc` and `SampleV1`/`V2`/`V3`), with a counting allocator and strict canonicality check. | `sub:frt-ipc+frt-sim` | Partial | — | This commit does not change the test (`crates/frt-sim/src/ipc.rs`). As it stands since `73f6279`, it leaves out many decoders and tries fewer than a million random or altered inputs. See F-001 and F-002 in the report of `73f6279`. |
| R-02 | **Random protocol runs (`frt-sim --test ipc-runs`).** 10,000 seeded runs with honest and misbehaving clients against one service: concurrent calls, streams with random credit patterns, cancels racing with completions, coalesced events, region allocations/releases/resets/retirements, sealed buffers and sudden closes. Compare ever | `sub:frt-ipc+frt-sim` | Partial | F-001, F-002 | `crates/frt-sim/src/ipc_runs.rs:521` creates three separate pairs of states, and `:381` to `:410` ignore contents. The shrinker is connected (`:1139`). |
| R-03 | **Hostile peer processes (`tests/hostile.rs`).** Real child processes send bad headers, wrong versions, non-zero reserved/flag bits, 0-byte frames, >64 KiB frames, depth-9 payloads, `SCM_RIGHTS` FD floods, 100 calls without reading, 0-credit streams, unreleased regions past 64 MiB, mapped buffers during `Use`, concurrent staging | `sub:frt-ipc+frt-sim` | Partial | F-004 | `crates/frt-ipc/tests/hostile.rs:873` starts all 14 attacks beside one honest process, and `:898` kills 10 more. Several attacks do not check their own effect. |
| R-04 | **Sandbox allowlist test (`tests/sandbox_syscalls.rs`).** Spawns a child app client, installs a seccomp BPF allowlist containing only the 54 calls of [frt_sandbox.md#5] (forbidding `sendmsg`, `socket`, `setsockopt`, `getsockopt`, `memfd_create`), and exercises calls, streams, credits, cancels, region Arrow reads and sealed buffe | `sub:frt-ipc+frt-sim` | Partial | F-003 | `crates/frt-ipc/tests/sandbox_syscalls.rs:64` has exactly the 54 calls of the spec, and the child uses all channel features. The client still makes a call outside the list, and the test does not notice it. |
| R-05 | **100,000-connection leak test (`tests/leaks.rs`).** Opens, uses (including regions, buffers, malformed frames and `MSG_CTRUNC`), and closes 100,000 channels against one running service. Open handle count in `/proc/self/fd` must be identical before and after, and resident memory must not grow across the second half. | `sub:frt-ipc+frt-sim` | Met | F-005 | `crates/frt-ipc/tests/leaks.rs:271` and `:287` require equal handle counts. `MSG_CTRUNC` runs on a separate pair of sockets, because an app cannot send handles to the service. |
| R-06 | **Planted mistakes.** Build each into an isolated copy of the code with its own build directory (plus an unaltered control copy). Every one must fail the tests or random runs: \| # \| Mistake \| \| --- \| --- \| \| 1 \| Omit `SO_PASSRIGHTS = 0` on the service socket \| \| 2 \| Return on `MSG_CTRUNC` without closing the handles that did arr | `sub:frt-ipc+frt-sim` | Unverified | F-006 | The commit contains no patch, script or output for the 16 mistakes. The table comes later, in `c3fcc81`. |
| R-07 | Exit check: All 1,000,000 decoder runs, 10,000 protocol runs, hostile process tests, seccomp allowlist test, and 100,000-connection leak test pass. All 16 planted mistakes are found, and the unaltered control copy has zero findings. | `sub:frt-ipc+frt-sim` | Unverified | F-006 | All suites exist, but the commit records no result. I did not run anything. |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show a36bbf8^:plans/ipc_plan.md`) | `sub:frt-ipc+frt-sim` | Met | — | The commit changes no plan and no spec. The plan asks for the results document only in phase G. |

## 4. Canonical findings

### F-001 · Medium · The random runs have no common service, although the plan asks for one

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ipc+frt-sim` / R-02
- **Location:** `crates/frt-sim/src/ipc_runs.rs:521`

**Issue.** The plan wants honest and misbehaving clients "against one service". Here each `SimClient` owns its own `ChannelState` for the service, its own `RegionPool`, `BufferPool` and `StagingPool`. The three clients share only the simulated time. `ServiceLoop`, sockets and `epoll` are not used at all. So the check "honest client was disrupted by sibling traffic!" can never fail because of a sibling. A `ServiceLoop` that closes the wrong channel on overflow, or that lets one channel starve the others, passes all 10,000 runs.

**Evidence.** Fields of `SimClient` at `crates/frt-sim/src/ipc_runs.rs:136` to `:148` → `play_run` builds three of them at `:521` → each step works on `clients[idx]` only (`:557`) → the check for the honest clients is at `:1092` to `:1095`. The file never names `ServiceLoop`.

**Fix.** Run all clients of a run against one real `ServiceLoop` over sockets, or against one shared service object that owns all channels and pools.

**Test.** Plant the mistake "on overflow, close the channel with the lowest id" in `ServiceContext::flush_or_mark_closed`. The random runs must find it.

**At HEAD.** Still present (`crates/frt-sim/src/ipc_runs.rs:521`, the file is unchanged).

### F-002 · Medium · The model ignores contents and copies its numbers from the code under test

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ipc+frt-sim` / R-02
- **Location:** `crates/frt-sim/src/ipc_runs.rs:381`

**Issue.** The plan wants every step compared with a reference model. The model misses these mistakes:
- A stream item or an event that is lost, doubled, reordered or changed on its way. The client side checks only that the call exists and is a stream, and items sent are never counted against items received.
- A wrong amount of credit. The model takes the first credit and every `delta` from the event that the service reports, not from what the client sent. If `send_credit` sent half the amount, both sides of the comparison would still agree.
- A wrong error. `ReplyError` accepts any error, so a call that ran out of time may end with `NotFound`.
- A protocol error that the third client reports. Its service is honest library code, so such an error is a defect, but the run accepts it.
- Acceptance of a `@since 2` field on a v1 channel. The comment names this case, but the bad packet always gets an extra byte too, and that byte alone closes the channel.

**Evidence.** `ReplyItem { call_id, .. }` at `crates/frt-sim/src/ipc_runs.rs:381`, `ReplyFinal { call_id, .. }` at `:389`, `Event { .. } => {}` at `:410`, the ignored error of the client at `:414` to `:421`. Credit: `i64::from(initial_credit)` at `:281` and `delta` at `:314`. Extra byte: `:1026`.

**Fix.** Keep a list of the expected frames for each call and for events when they are sent, and compare content and order on delivery. Record granted credit on the client side. Treat each protocol error that a client reports as a failure.

**Test.** Let `queue_frame` drop every tenth stream item, and in a second copy let `send_credit` send half of `delta`. Both must fail the runs.

**At HEAD.** Still present (`crates/frt-sim/src/ipc_runs.rs:381`, the file is unchanged).

### F-003 · Medium · A refused system call whose error is ignored passes the sandbox test

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ipc+frt-sim` / R-04
- **Location:** `crates/frt-ipc/tests/sandbox_syscalls.rs:223`

**Issue.** The filter answers every other call with `EPERM`, and nothing records it. The test sees a refused call only if the code under test checks the error. This already happens today: `AppLoop::spawn` gives its thread a name, the standard library sets the name with `prctl`, and `prctl` is not among the 54 calls. The standard library ignores the error, and the test passes. A later `let _ = setsockopt(..)` in the code for apps would pass in the same way, although the plan names this test as the answer to exactly that risk. In production the broker counts each of these calls as refused. The parent also accepts a child that did nothing: it checks only the exit code, and `sandboxed_app_child` returns early without the variable.

**Evidence.** Default action `SECCOMP_RET_ERRNO | EPERM` at `crates/frt-ipc/tests/sandbox_syscalls.rs:223` to `:228` → the filter is installed at `:524` → `AppLoop::spawn` at `:530` → `.name("frt-ipc-app")` at `crates/frt-ipc/src/loop.rs:1166`. The parent checks `output.status.success()` at `:703`. Today `crates/frt-broker/tests/b1.rs:181` has to exempt exactly `prctl`.

**Fix.** After the explicit probes, install a second filter that ends the process on any call outside the list. Remove the name of the app thread, or exempt `prctl` openly. Let the child print a line at its end, and require it in the parent.

**Test.** Add a `getsockopt` with an ignored result to `run_app_loop` in a copy. The sandbox test must fail.

**At HEAD.** Still present (`crates/frt-ipc/tests/sandbox_syscalls.rs:223`). Only the tests of the broker count refused calls.

### F-004 · Medium · Several hostile peers pass even if their attack has no effect

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ipc+frt-sim` / R-03
- **Location:** `crates/frt-ipc/tests/hostile.rs:898`

**Issue.** These parts of the suite do not show what they claim:
- `sigkill_victim`: The victims are killed after 5, 9, 13, 17 or 21 ms, not at random moments. Nothing shows that one of them got past the handshake, and the results of `kill` and `wait` are dropped. On a busy computer all ten can die before they send a byte.
- `zero_credit_stream`: `let _ = st.next_raw()` throws away the only evidence. If the service sent items without credit, the child would still succeed.
- `depth_9`: `encode_nested_node_raw(.., 9)` writes ten nested records, one for each depth from 9 down to 0. A decoder with the limit 9 instead of 8 passes. Only the unit test in `wire.rs` checks the exact limit.
- `flood_100_unread`: The comment promises `Busy` for the 33rd call. `M_BIG_REPLY` answers at once, so no call stays open and `Busy` never happens. No test with processes reaches it on a service.
- The honest client does 160 rounds and then ends. Nothing checks that the attacks run during these rounds, although the comment says "continuously throughout every attack".

**Evidence.** `crates/frt-ipc/tests/hostile.rs:903` to `:905`, `:684`, `:51` to `:62` with `:601`, `:643` with `:184` to `:187`, `:446` with `:866`.

**Fix.** Let each victim report that it is in the middle of a stream, then kill it after a random delay and require signal 9. Require `Cancelled` without an item in `zero_credit_stream`. Send nine records, and also eight that must be accepted. Add a method that keeps its calls open. Let the honest client run until the parent tells it to stop.

**Test.** Remove the check `call.credit <= 0` in `send_stream_item` and run only `tests/hostile.rs`. It must fail.

**At HEAD.** Still present (`crates/frt-ipc/tests/hostile.rs:898`, the file is unchanged).

### F-005 · Low · The limits of the leak tests are wide enough to hide small leaks

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-ipc+frt-sim` / R-05
- **Location:** `crates/frt-ipc/tests/leaks.rs:293`

**Issue.** The plan says that memory "must not grow" in the second half. The test allows 2 MiB for 50,000 connections, which is about 42 bytes for each. A map entry that the service forgets for each connection can pass. The later results report a growth of 0 KiB, so the limit does not need to be this wide. The commit also raises the margin in the unit test for handles from 16 to 128, and its comment says that `tests/leaks.rs` checks the exact number. That is true only for `MSG_CTRUNC`. `leaks.rs` never sends handles with a bad header, a wrong count, an empty packet or a packet that is too long.

**Evidence.** `rss_after <= rss_mid + 2048` at `crates/frt-ipc/tests/leaks.rs:293`. `after <= before + 128` at `crates/frt-ipc/src/socket.rs:722`, with the comment at `:718` to `:720`. The malformed frame at `leaks.rs:181` to `:185` has no handles.

**Fix.** Lower the limit to about 256 KiB. Move the loop of the unit test into a test binary of its own, and require equal counts there.

**Test.** Keep one 32 byte entry for each closed channel in `ServiceLoop`. The leak test must fail.

**At HEAD.** Still present (`crates/frt-ipc/tests/leaks.rs:293`, `crates/frt-ipc/src/socket.rs:728`).

### F-006 · Low · Nobody can repeat the check with the 16 planted mistakes

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-ipc+frt-sim` / R-06, R-07
- **Location:** `crates/frt-ipc/tests/hostile.rs:1`

**Issue.** The title of the commit names "mutation checks", but the commit contains no patch, no script and no output for them. The results in `c3fcc81` claim 16 of 16 and name the commit `6f4f281`, which does not exist in this repository. So nobody can confirm the claim or repeat the check after a later change.

**Evidence.** The commit changes only 11 source and test files. `plans/ipc_results.md:94` at HEAD has the claim. `tests/planted/mistakes.py` came later, for the sync service.

**Fix.** Keep the 16 patches and a small script in the repository, and run them as `tests/planted` does.

**Test.** The script itself: each patch must make at least one named test fail, and the unchanged copy must pass.

**At HEAD.** Still missing for IPC.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:testing`: F-001 (The random runs have no common service, although the plan asks for one)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-002 (The model ignores contents and copies its numbers from the code under test); F-003 (A refused system call whose error is ignored passes the sandbox test); F-004 (Several hostile peers pass even if their attack has no effect); F-005 (The limits of the leak tests are wide enough to hide small leaks); F-006 (Nobody can repeat the check with the 16 planted mistakes)

## 6. High-leverage tests to add

- Random runs over one real `ServiceLoop` with several sockets, in which every delivered frame is compared with what was sent (F-001, F-002).
- The app client under a filter that ends the process on the first call outside the list (F-003).

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- I ran nothing. The reported counts, times and the result 16 of 16 are claims of the later results document.
- Whether the killed victims reach the handshake within 5 to 21 ms on the computer of the author.
