# Audit of `a36bbf8` · ipc implement phase F: protocol sim, hostile peers, seccomp allowlist, leak test and mutation checks

Commit of 2026-12-26, range `a36bbf8^..a36bbf8`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 4 Medium, 3 Low

The changes to the library show no defect. The suites exist and run real child processes, a real filter and 100,000 real connections.

They prove less than the plan and the results claim. The random protocol runs use no shared service at all (F-001) and do not compare what is delivered (F-002), and several attacks would pass if they did nothing (F-003, F-004).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The random runs have no common service, although they should test one | `crates/frt-sim/src/ipc_runs.rs:521` |
| F-002 | Medium | The model does not compare what is delivered | `crates/frt-sim/src/ipc_runs.rs:381` |
| F-003 | Medium | A forbidden system call whose error is ignored passes | `crates/frt-ipc/tests/sandbox_syscalls.rs:223` |
| F-004 | Medium | Two attacks pass even if they do nothing | `crates/frt-ipc/tests/hostile.rs:898` |
| F-005 | Low | The 16 planted mistakes cannot be repeated | `crates/frt-ipc/tests/hostile.rs:1` |
| F-006 | Low | The flood never reaches the limit of open calls | `crates/frt-ipc/tests/hostile.rs:643` |
| F-007 | Low | Limits for leaks are wide enough to hide small ones | `crates/frt-ipc/tests/leaks.rs:293` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc+frt-sim` | `crates/frt-ipc/src/arrow.rs` (5)<br>`crates/frt-ipc/src/buffer.rs` (2)<br>`crates/frt-ipc/src/lib.rs` (8)<br>`crates/frt-ipc/src/socket.rs` (5)<br>`crates/frt-ipc/src/staging.rs` (77)<br>`crates/frt-ipc/tests/hostile.rs` (970)<br>`crates/frt-ipc/tests/leaks.rs` (299)<br>`crates/frt-ipc/tests/sandbox_syscalls.rs` (717)<br>`crates/frt-sim/src/ipc_runs.rs` (1150)<br>`crates/frt-sim/src/main.rs` (12)<br>`crates/frt-sim/tests/ipc_codegen.rs` (7) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |

## 3. Requirement compliance matrix

Source: plans/ipc_plan.md, section "10. F — Prove that it holds", as of a36bbf8^.

| Req ID | Requirement | Slice | Status | Findings |
| --- | --- | --- | --- | --- |
| R-01 | **Random decoder fuzzing (`frt-sim --test ipc-decode`).** 1,000,000 random and single/multi-byte-mutated inputs across every generated test interface (including recursive `ColumnDesc` and `SampleV1`/`V2`/`V3`), with a counting allocator and strict canonicality check. | `sub:frt-ipc+frt-sim` | Unverified | — |
| R-02 | **Random protocol runs (`frt-sim --test ipc-runs`).** 10,000 seeded runs with honest and misbehaving clients against one service: concurrent calls, streams with random credit patterns, cancels racing with completions, coalesced events, region allocations/releases/resets/retirements, sealed buffers and sudden closes. Compare ever | `sub:frt-ipc+frt-sim` | Partial | F-001, F-002 |
| R-03 | **Hostile peer processes (`tests/hostile.rs`).** Real child processes send bad headers, wrong versions, non-zero reserved/flag bits, 0-byte frames, >64 KiB frames, depth-9 payloads, `SCM_RIGHTS` FD floods, 100 calls without reading, 0-credit streams, unreleased regions past 64 MiB, mapped buffers during `Use`, concurrent staging | `sub:frt-ipc+frt-sim` | Partial | F-004, F-006 |
| R-04 | **Sandbox allowlist test (`tests/sandbox_syscalls.rs`).** Spawns a child app client, installs a seccomp BPF allowlist containing only the 54 calls of [frt_sandbox.md#5] (forbidding `sendmsg`, `socket`, `setsockopt`, `getsockopt`, `memfd_create`), and exercises calls, streams, credits, cancels, region Arrow reads and sealed buffe | `sub:frt-ipc+frt-sim` | Partial | F-003 |
| R-05 | **100,000-connection leak test (`tests/leaks.rs`).** Opens, uses (including regions, buffers, malformed frames and `MSG_CTRUNC`), and closes 100,000 channels against one running service. Open handle count in `/proc/self/fd` must be identical before and after, and resident memory must not grow across the second half. | `sub:frt-ipc+frt-sim` | Met | F-007 |
| R-06 | **Planted mistakes.** Build each into an isolated copy of the code with its own build directory (plus an unaltered control copy). Every one must fail the tests or random runs: \| # \| Mistake \| \| --- \| --- \| \| 1 \| Omit `SO_PASSRIGHTS = 0` on the service socket \| \| 2 \| Return on `MSG_CTRUNC` without closing the handles that did arr | `sub:frt-ipc+frt-sim` | Unverified | F-005 |
| R-07 | Exit check: All 1,000,000 decoder runs, 10,000 protocol runs, hostile process tests, seccomp allowlist test, and 100,000-connection leak test pass. All 16 planted mistakes are found, and the unaltered control copy has zero findings. | `sub:frt-ipc+frt-sim` | Unverified | F-005 |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show a36bbf8^:plans/ipc_plan.md`) | `sub:frt-ipc+frt-sim` | Met | — |

## 4. Canonical findings

### F-001 · Medium · The random runs have no common service, although they should test one

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-sim` / R-02
- **Location:** `crates/frt-sim/src/ipc_runs.rs:521`

**Issue.** The plan wants honest and misbehaving clients "against one service". Here, each `SimClient` owns its own service state, region pool and buffer pool, and `ServiceLoop`, sockets and `epoll` are never used. So "honest client was disrupted by sibling traffic" can never fail because of a sibling. A `ServiceLoop` that closes the wrong channel on overflow passes all 10,000 runs.

**Evidence.** `play_run` creates three independent clients (`:521`) → only the time is shared. Every frame uses `HandleSet::new()`, so no handle crosses the protocol either.

**Fix.** Run all clients against one real `ServiceLoop`, or one shared service that depends only on the seed.

**Test.** Plant "overflow closes the lowest channel". The runs must find it.

**At HEAD.** Still present (the file is unchanged).

### F-002 · Medium · The model does not compare what is delivered

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim` / R-02
- **Location:** `crates/frt-sim/src/ipc_runs.rs:381`

**Issue.** The contents of items, replies and events are dropped, and items sent are not counted against items received. `ReplyError` accepts any error. A protocol error of the third client is ignored, although its service is honest library code. If a stream item were lost after `send_stream_item` returned `Ok(true)`, the run would pass.

**Evidence.** `ReplyItem { call_id, .. }`, `ReplyFinal { call_id, .. }` and `Event { .. } => {}` in `:381` to `:410`.

**Fix.** Keep the expected items for each call and compare them on delivery. Treat every error of a client as a failure.

**Test.** Drop every tenth item in `queue_frame`.

**At HEAD.** Still present.

### F-003 · Medium · A forbidden system call whose error is ignored passes

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ipc` / R-04
- **Location:** `crates/frt-ipc/tests/sandbox_syscalls.rs:223`

**Issue.** The filter answers `EPERM`, and nothing records it. That already happens: `AppLoop::spawn` names its thread, which calls `prctl`, and `prctl` is not among the 54 calls. A later `let _ = setsockopt(..)` in the code for apps would pass too, although this test is the plan's answer to that risk.

**Evidence.** Default action `SECCOMP_RET_ERRNO | EPERM` (`:223`) → `Builder::name("frt-ipc-app")` (`src/loop.rs:1166`). At HEAD, `crates/frt-broker/tests/b1.rs:182` has to exempt exactly this call.

**Fix.** After the explicit probes, install a stricter filter that ends the process, and drop the name of the thread or exempt it openly.

**Test.** A `getsockopt` with an ignored result must fail the test.

**At HEAD.** Still present here. The test of the broker counts refused calls.

### F-004 · Medium · Two attacks pass even if they do nothing

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ipc` / R-03
- **Location:** `crates/frt-ipc/tests/hostile.rs:898`

**Issue.** The results of `kill` and `wait` are dropped, and nothing shows that a victim got past the handshake before it was killed. In `zero_credit_stream`, `let _ = st.next_raw()` throws away the only evidence. If the service sent items without credit, the test would still pass.

**Evidence.** `:903` to `:905`, `:817` and `:683`.

**Fix.** Let each victim report that it is in the middle of a call, then kill it and require signal 9. Require that the stream ends as cancelled without an item.

**Test.** Remove the check of the credit. The suite must fail.

**At HEAD.** Still present.

### F-005 · Low · The 16 planted mistakes cannot be repeated

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-ipc` / R-06, R-07
- **Location:** `crates/frt-ipc/tests/hostile.rs:1`

**Issue.** The title of the commit names mutation checks, but there is no patch, script or output in it. The results that follow in `c3fcc81` claim 16 of 16, and cite commit `6f4f281`, which does not exist in this repository.

**Fix.** Keep the patches and a script in the repository, as `tests/planted` does for later steps.

**At HEAD.** Still missing for IPC.

### F-006 · Low · The flood never reaches the limit of open calls

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-ipc` / R-03
- **Location:** `crates/frt-ipc/tests/hostile.rs:643`

**Issue.** The comment says that 100 calls lead to `Busy` for the 33rd. `M_BIG_REPLY` answers at once, so no call stays open, and no test with processes reaches `Busy`.

**Evidence.** `on_call` → `reply_final` (`:184`) ends the call before the next one is read.

**Fix.** Add a method that keeps its calls open, and require `Busy` for the 33rd.

**At HEAD.** Still present.

### F-007 · Low · Limits for leaks are wide enough to hide small ones

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-ipc` / R-05
- **Location:** `crates/frt-ipc/tests/leaks.rs:293`

**Issue.** "Must not grow" became 2 MiB for 50,000 connections, about 42 bytes each, so a forgotten map entry passes. The margin for handles in `src/socket.rs:723` went from 16 to 128. Its comment refers to `leaks.rs` for exactness, but that test never sends handles with a bad header or a wrong count.

**Fix.** Lower the limit, since the results report 0 KiB, and move the loop from `socket.rs` to a test binary of its own that requires equality.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:testing`: F-001 (The random runs have no common service, although they should test one)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-002 (The model does not compare what is delivered); F-004 (Two attacks pass even if they do nothing); F-005 (The 16 planted mistakes cannot be repeated); F-006 (The flood never reaches the limit of open calls); F-007 (Limits for leaks are wide enough to hide small ones)
- `dom:security`: F-003 (A forbidden system call whose error is ignored passes)

## 6. High-leverage tests to add

1. Random runs over one real `ServiceLoop` with several sockets, comparing every delivered frame.
2. A run in the sandbox in which any refused call fails the test.
3. A hostile peer that sends valid late `Credit` frames without a pause while the delays of an honest client are measured.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** The reported counts and the 16 of 16. Whether the killed victims reach the handshake within 5 to 21 ms. The million inputs for the decoder come from phase B.
