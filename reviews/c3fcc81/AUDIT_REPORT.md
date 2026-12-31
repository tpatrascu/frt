# Audit of `c3fcc81` · ipc implement phase G: cross-process benchmarks, hot-path optimizations, results and spec updates

Commit of 2026-12-26, range `c3fcc81^..c3fcc81`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 3 Medium, 1 Low

The measuring program covers all listed cases, and the packing of Arrow data without an intermediate copy was read through without finding a wrong result.

The test of the hostile app does not flood, so the exit check for honest apps (at most 5 ms) was neither met nor tested, and the missing limit of `a511f2e` F-002 stayed hidden (F-001). Sending directly from the calling thread opened a race that loses the last messages of a peer (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | The hostile app of the benchmark does not flood, and the 5 ms limit is missed | `crates/frt-sim/examples/ipc_times.rs:661` |
| F-002 | Medium | A failed direct send closes the channel before waiting messages are read | `crates/frt-ipc/src/loop.rs:1284` |
| F-003 | Medium | The spec promises a prepared region that nothing prepares | `crates/frt-ipc/src/region.rs:339` |
| F-004 | Medium | 700 new lines that hide `NULL` values come without a test | `crates/frt-ipc/src/arrow.rs:316` |
| F-005 | Low | `close()` can be overtaken by a later call | `crates/frt-ipc/src/loop.rs:1233` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc+frt-sim` | `crates/frt-ipc/src/arrow.rs` (729)<br>`crates/frt-ipc/src/loop.rs` (523)<br>`crates/frt-ipc/src/region.rs` (56)<br>`crates/frt-ipc/src/socket.rs` (16)<br>`crates/frt-sim/Cargo.toml` (7)<br>`crates/frt-sim/examples/ipc_times.rs` (974) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13, R-14 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |
| `sub:docs` (low risk) | `plans/ipc_results.md` (207)<br>`specs/frt_ipc.md` (28) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ipc_plan.md, section "11. G — Measure and decide", as of c3fcc81^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Control round trip** (256 B message): back-to-back, after 2 ms idle, and after 16 ms idle (median and p99). | `sub:frt-ipc+frt-sim` | Met | — | ipc_times.rs `child_control`; plans/ipc_results.md:201 |
| R-02 | **Region write + zero-copy Arrow read** (`BatchDesc` with `Utf8View`, numbers, bools and weights): 64 KiB and 1 MiB, into a new region vs a reused region, and with vs without `MAP_POPULATE`. | `sub:frt-ipc+frt-sim` | Met | — | ipc_times.rs `child_arrow` (the "1 MiB" case is really 916 KiB; the results say so) |
| R-03 | **Sealed buffer round trip:** 64 KiB, 1 MiB and 4 MiB (allocate, fill, unmap, seal, read in place). | `sub:frt-ipc+frt-sim` | Met | — | ipc_times.rs `child_buffer` |
| R-04 | **20 concurrent apps** on one service `epoll` thread: 19 honest apps doing round trips while 1 hostile app floods calls, stalls reading and holds regions. Record median, p99 and longest latency of the 19 honest apps. | `sub:frt-ipc+frt-sim` | Partial | F-001 | ipc_times.rs:661-705 |
| R-05 | **Idle wakeups:** 60 s with 20 open idle channels — verify 0 wakeups and 0 processor time. | `sub:frt-ipc+frt-sim` | Met | — | ipc_times.rs `run_idle_benchmark` (both loops in one process) |
| R-06 | **Code size:** count lines of `frt-ipc` and `frt-ipc-gen`, and check against the spec's expectation (~1,500 lines for decoder and generator). | `sub:frt-ipc+frt-sim` | Met | — | results section 6; `frt-ipc` total is 10,526 lines in the snapshot, not 10,497 |
| R-07 | Write `ipc_results.md`, and correct [frt_ipc.md] wherever the implementation differed. | `sub:frt-ipc+frt-sim` | Partial | F-003 | specs/frt_ipc.md:167 |
| R-08 | (step 8) an idle control round trip exceeds **0.5 ms p99** (or back-to-back exceeds 30 µs median), | `sub:frt-ipc+frt-sim` | Partial | F-001 | back-to-back median 28.4–31.5 µs at the limit; idle p99 2.06–3.41 ms against 0.5 ms, left as "Needs idle-machine re-run" |
| R-09 | (step 8) packing and reading a 1 MiB batch in a reused region exceeds **0.5 ms**, | `sub:frt-ipc+frt-sim` | Partial | — | medians 412 and 529 µs at load 5.1, 684 and 815 µs at load 7.6 (without / with `MAP_POPULATE` varies by run) |
| R-10 | (step 8) a hostile app can delay honest apps on the same service by more than **5 ms**, | `sub:frt-ipc+frt-sim` | Missing | F-001 | longest honest call 4.27 / 8.21 / 15.98 ms against 5 ms |
| R-11 | (step 8) idle channels cause any wakeups, or | `sub:frt-ipc+frt-sim` | Met | — | — |
| R-12 | (step 8) any handle leaks over 100,000 connections. | `sub:frt-ipc+frt-sim` | Met | — | — |
| R-13 | Exit check: every phase leaves all checks passing | `sub:frt-ipc+frt-sim` | Unverified | — | — |
| R-14 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show c3fcc81^:plans/ipc_plan.md`) | `sub:frt-ipc+frt-sim` | Partial | F-001, F-003 | A, C |

## 4. Canonical findings

### F-001 · High · The hostile app of the benchmark does not flood, and the 5 ms limit is missed

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-ipc+frt-sim` / R-04, R-10
- **Location:** `crates/frt-sim/examples/ipc_times.rs:661`

**Issue.** The hostile app does not flood. `flood_stall` sleeps 200 µs after each call, and each wave is followed by a 150 ms pause. `region_and_busy` sends 40 calls, then sleeps 400 ms. That is a few hundred calls/s, against about 8,000/s from the 19 honest apps. The claimed `Busy` case (comment at :662, plans/ipc_results.md:169) cannot occur: `M_ECHO` and `M_BIG_REPLY` (:218, :221) reply inside `on_call`, so `active_inbound` never reaches 32.
Failure scenario: an app finishes call 1, then several of its threads send `Cancel(call=1)` in a tight loop. No reply is sent, so there is no overflow and no close. The service stays on this channel as long as the socket is non-empty, and the other apps wait.

**Evidence.** loop.rs:641 `while let Some(entry) = channels.get(&cid)` leaves only on WouldBlock, EOF, error or close, with no budget per channel → channel.rs:406 `IgnoredLateControl` → next recv. The unbounded drain is older (phase C); this phase had to detect it.
Even the paced run exceeded 5 ms twice. plans/ipc_results.md:207 still concludes "No design changes are required", blaming VM load.

All places: crates/frt-sim/examples/ipc_times.rs:661-705

**Fix.** Limit frames per channel per wakeup (level-triggered epoll resumes the rest). Make the hostile child send without pauses from several threads. Fail the run if the hostile child exits early (:956 ignores its status).

**Test.** One child loops on late `Cancel`; an honest child's longest round trip must stay under 5 ms.

**At HEAD.** Still present (loop.rs:780; ipc_times.rs:670, 705; results unchanged)

### F-002 · Medium · A failed direct send closes the channel before waiting messages are read

- **Severity / Confidence / Category / Slice / Req:** Medium / medium-high / `concurrency` / `sub:frt-ipc+frt-sim` / —
- **Location:** `crates/frt-ipc/src/loop.rs:1284`

**Issue.** Caller threads now send directly. If that send fails because the peer has closed, the shared state is closed before the loop thread has read the frames still in the socket. This breaks the rule "drain all readable frames before acting on HUP".
Failure scenario: a service sends the last stream item and END, then closes. The app thread calls `grant_credit` for an earlier item before `frt-ipc-app` has run. The app gets `Closed` instead of the last item and END. The same loses the pending reply of call 1 when a second thread starts call 2.

**Evidence.** `grant_credit` → `flush_to_socket` → EPIPE → `state.close(PeerClosed)` → loop thread receives the queued frame → `on_frame` returns `Err` because closed (channel.rs:317) → `close_app_channel` → inbox gets `Error(Closed)`.
Before this commit, commands ran on the loop thread after all ready sockets of that round were drained. The window was the time between `epoll_wait` and the command; now it is the whole wakeup latency of the loop thread.

All places: crates/frt-ipc/src/loop.rs:1284, 1340, 1411, 1438

**Fix.** On a failed send, do not close the state. Mark "send side dead", push `SyncChannel`, and let the loop drain first.

**Test.** Hold the loop thread, let the peer send item + END and close, call `grant_credit`, then expect item and END.

**At HEAD.** Still present (loop.rs:1362, 1452, 1523, 1550; channel.rs:317)

### F-003 · Medium · The spec promises a prepared region that nothing prepares

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-ipc+frt-sim` / R-07, R-14
- **Location:** `crates/frt-ipc/src/region.rs:339`

**Issue.** The plan (phase D) and the spec text edited here say the store keeps one prefaulted reserve region. After this commit nothing calls `ensure_reserve`, tests included. Every further standard region is created unprefaulted on the hot path. `RegionMap::insert` (:847-853) still defaults to `MAP_POPULATE`, which this commit's own results measure at 2.5–3.8 ms for such a region.

**Evidence.** `begin_batch` → `pick_or_create_standard_region` step 4 → `PoolRegion::create(.., prefault = false)`; app: `insert` → `insert_with_populate(.., true)`.

All places: crates/frt-ipc/src/region.rs:339-370 (`ensure_reserve` removed from `begin_batch`), specs/frt_ipc.md:167

**Fix.** Call `ensure_reserve` from an idle point, or drop the claim and make lazy mapping the default.

**Test.** After filling the first region, assert that a prepared region exists before the next `begin_batch`.

**At HEAD.** Resolved as a decision in the spec (specs/frt_ipc.md:174, "The store does not use it yet"); frt-store maps lazily. The module comment region.rs:6 is still wrong.

### F-004 · Medium · 700 new lines that hide `NULL` values come without a test

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ipc+frt-sim` / —
- **Location:** `crates/frt-ipc/src/arrow.rs:316`

**Issue.** About 700 lines re-implement the NULL and slice sanitizing beside the old `stage_*` code, which nested columns still use. The commit adds no `#[test]`, here or for the new multi-threaded send path. I found no wrong output by reading.
Uncovered: the all-inline view branch (:717-724). Existing tests always include a string over 12 bytes, so they take the other branch.
Failure scenario: remove `slot.fill(0); continue;` at :722. A secret of up to 12 bytes behind a NULL then enters the app's region and all arrow tests still pass. Also without a hidden-byte test: Boolean, `FixedSizeBinary`, `LargeUtf8`, `LargeBinary`.

**Evidence.** All places: crates/frt-ipc/src/arrow.rs:316-1006

**Fix.** Property test over random type, slice and null mask: the direct path and `stage_array` must give identical descriptors and bytes.

**At HEAD.** Still present (branch at arrow.rs:747; same test functions)

**Checked.** The existing test for hidden bytes always has a visible text of more than 12 bytes, so the branch at `:717` never runs with a `NULL`.

### F-005 · Low · `close()` can be overtaken by a later call

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc+frt-sim` / —
- **Location:** `crates/frt-ipc/src/loop.rs:1233`

**Issue.** `close()` is only queued, while calls now bypass the queue. `ch.close(); ch.call_unary(write)` on one thread can still reach and execute in the service. Before, FIFO order guaranteed `Closed` without sending.
Also, if registration fails (:1693), the socket stays in the shared entry, so the peer sees no close until every `AppChannel` clone is dropped.

**Evidence.** All places: crates/frt-ipc/src/loop.rs:1233, 1256

**Fix.** Take the socket or set a closing flag under the entry lock in `close()`, and on failed registration.

**Test.** Call after `close()`; the service must record no call.

**At HEAD.** Call bypass still present; registration part not checked

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ipc+frt-sim`: F-001 (The hostile app of the benchmark does not flood, and the 5 ms limit is missed)

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-002 (A failed direct send closes the channel before waiting messages are read)
- `sub:frt-ipc+frt-sim`: F-003 (The spec promises a prepared region that nothing prepares); F-005 (`close()` can be overtaken by a later call)
- `dom:testing`: F-004 (700 new lines that hide `NULL` values come without a test)

## 6. High-leverage tests to add

1. Sustained late-`Cancel` flood against an honest app (F-001).
2. Reply/END followed by close, racing with `grant_credit` or a second call (F-002).
3. Differential test direct vs staged packing, with a scan for hidden bytes (F-004).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Whether one sender thread is enough to keep the service from reaching WouldBlock (F-001); several threads should be.
- All numbers in the results document.
