# Audit of `c3fcc81` · ipc implement phase G: cross-process benchmarks, hot-path optimizations, results and spec updates

Commit of 2026-12-26, range `c3fcc81^..c3fcc81`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 4 Medium, 3 Low

The commit adds the measuring program `ipc_times`, packs Arrow columns directly into shared memory, sends calls directly from the calling thread, and writes `plans/ipc_results.md`. The packing code is correct as far as I could read it, and all planned cases are measured. The decision at the end is not supported. The hostile app does not flood, so the limit of 5 ms is not tested (F-001). Several measured values are above the limits of the plan, and the document still demands no change of the design (F-002). The direct sends also opened a race that discards replies which have already arrived (F-003). F-001, F-002, F-003, F-005, F-006, F-007 and F-008 are still open today. F-004 is mostly settled in the spec.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | The hostile app of the benchmark never floods, so the 5 ms limit is untested | `crates/frt-sim/examples/ipc_times.rs:660` |
| F-002 | Medium | The results demand no design change although several values exceed the limits | `plans/ipc_results.md:207` |
| F-003 | Medium | A failed direct send discards replies that have already arrived | `crates/frt-ipc/src/loop.rs:1283` |
| F-004 | Medium | Nothing prepares the reserve region that the spec and comments promise | `crates/frt-ipc/src/region.rs:317` |
| F-005 | Medium | The new packing code that hides `NULL` values has almost no tests | `crates/frt-ipc/src/arrow.rs:717` |
| F-006 | Low | A call after `close()` still reaches the service | `crates/frt-ipc/src/loop.rs:1233` |
| F-007 | Low | A channel that could not be registered keeps its socket open | `crates/frt-ipc/src/loop.rs:1684` |
| F-008 | Low | The results name commits that do not exist and wrong line counts | `plans/ipc_results.md:7` |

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
| R-01 | **Control round trip** (256 B message): back-to-back, after 2 ms idle, and after 16 ms idle (median and p99). | `sub:frt-ipc+frt-sim` | Met | — | crates/frt-sim/examples/ipc_times.rs:364-408; plans/ipc_results.md:134-140 |
| R-02 | **Region write + zero-copy Arrow read** (`BatchDesc` with `Utf8View`, numbers, bools and weights): 64 KiB and 1 MiB, into a new region vs a reused region, and with vs without `MAP_POPULATE`. | `sub:frt-ipc+frt-sim` | Met | — | crates/frt-sim/examples/ipc_times.rs:410-568; plans/ipc_results.md:142-155. The "1 MiB" batch has 916 KiB, and the document says so |
| R-03 | **Sealed buffer round trip:** 64 KiB, 1 MiB and 4 MiB (allocate, fill, unmap, seal, read in place). | `sub:frt-ipc+frt-sim` | Met | — | crates/frt-sim/examples/ipc_times.rs:570-613; plans/ipc_results.md:159-165 |
| R-04 | **20 concurrent apps** on one service `epoll` thread: 19 honest apps doing round trips while 1 hostile app floods calls, stalls reading and holds regions. Record median, p99 and longest latency of the 19 honest apps. | `sub:frt-ipc+frt-sim` | Partial | F-001 | 19 honest apps and a hostile one that holds regions exist (ipc_times.rs:910-963), but the hostile one does not flood (ipc_times.rs:660-706) |
| R-05 | **Idle wakeups:** 60 s with 20 open idle channels — verify 0 wakeups and 0 processor time. | `sub:frt-ipc+frt-sim` | Met | — | crates/frt-sim/examples/ipc_times.rs:751-787; plans/ipc_results.md:177-180 |
| R-06 | **Code size:** count lines of `frt-ipc` and `frt-ipc-gen`, and check against the spec's expectation (~1,500 lines for decoder and generator). | `sub:frt-ipc+frt-sim` | Partial | F-008 | plans/ipc_results.md:182-194; the numbers of `arrow.rs` and the total are wrong |
| R-07 | Write `ipc_results.md`, and correct [frt_ipc.md] wherever the implementation differed. | `sub:frt-ipc+frt-sim` | Partial | F-002, F-004, F-008 | Both documents are written, but the spec describes a prepared region that nothing prepares, and the decision does not follow from the numbers |
| R-08 | (step 8) an idle control round trip exceeds **0.5 ms p99** (or back-to-back exceeds 30 µs median), | `sub:frt-ipc+frt-sim` | Partial | F-002 | Back to back median 28.4 to 31.5 µs against 30 µs; idle p99 2.06 to 3.41 ms against 0.5 ms; not measured on an idle computer (plans/ipc_results.md:138-140) |
| R-09 | (step 8) packing and reading a 1 MiB batch in a reused region exceeds **0.5 ms**, | `sub:frt-ipc+frt-sim` | Partial | F-002 | 411.6 and 529.2 µs at load 5.1, 683.6 and 814.5 µs at load 7.6, against 0.5 ms (plans/ipc_results.md:154-155) |
| R-10 | (step 8) a hostile app can delay honest apps on the same service by more than **5 ms**, | `sub:frt-ipc+frt-sim` | Broken | F-001, F-002 | Longest honest call 8.21 and 15.98 ms against 5 ms, and that without a real flood (plans/ipc_results.md:173-174) |
| R-11 | (step 8) idle channels cause any wakeups, or | `sub:frt-ipc+frt-sim` | Met | — | plans/ipc_results.md:179-180 reports no wakeups; crates/frt-sim/examples/ipc_times.rs:751-787 measures it |
| R-12 | (step 8) any handle leaks over 100,000 connections. | `sub:frt-ipc+frt-sim` | Unverified | — | plans/ipc_results.md:205 claims it. `tests/leaks.rs` uses the raw `Socket` and not the `AppLoop` that this commit rewrote |
| R-13 | Exit check: every phase leaves all checks passing | `sub:frt-ipc+frt-sim` | Unverified | — | The audit is read only, so I ran no checks |
| R-14 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show c3fcc81^:plans/ipc_plan.md`) | `sub:frt-ipc+frt-sim` | Partial | F-001, F-002, F-004, F-008 | The document discloses the load, but it claims `Busy` and a flood that cannot occur, leaves out values above the limit, and names commits that do not exist |

## 4. Canonical findings

### F-001 · High · The hostile app of the benchmark never floods, so the 5 ms limit is untested

- **Severity / Confidence / Category / Slice / Req:** High / high / `test-gap` / `sub:frt-ipc+frt-sim` / R-04, R-10, R-14
- **Location:** `crates/frt-sim/examples/ipc_times.rs:660`

**Issue.** The plan demands a hostile app that "floods calls, stalls reading and holds regions". The app of the benchmark is slower than the honest ones.
- `flood_stall` sends one call and then sleeps 200 µs. The service closes the channel after about 38 replies of 32 KiB. The app then sleeps 50 ms, and the next one starts 150 ms later.
- `region_and_busy` makes 60 region calls one after the other. Then it sends 5 bursts of 40 tiny calls, 400 ms apart.
- This is a few hundred calls per second. The 19 honest apps together make about 8,000.
- The claimed `Busy` never occurs, because the service answers both methods at once and so never has 33 open calls.

A real flood does hurt (measured, see section 7). The service drains one channel without any limit before it turns to the next one. An app can finish call 1 and then send `Cancel` for call 1 in a tight loop from several threads. The service ignores each of these frames without a reply and without closing the channel. As long as the socket is not empty, all other apps of this service wait. The loop itself is from `a511f2e` ("ipc implement phase C: channel state machine, flow control and epoll loops"). This phase had the task to find it.

**Evidence.** The pauses are in ipc_times.rs:663-673 and 695-706, and the pause between two hostile processes in ipc_times.rs:938. `M_ECHO` and `M_BIG_REPLY` reply inside `on_call` (ipc_times.rs:218-223), so the check of the open calls (crates/frt-ipc/src/channel.rs:356) never fires. The comment in ipc_times.rs:662 and plans/ipc_results.md:169 claim the opposite. The drain loop in crates/frt-ipc/src/loop.rs:641-741 ends only at `WouldBlock`, end of file, an error or a close. A late `Cancel` becomes `IgnoredLateControl` (channel.rs:400-409). The result of the hostile process is ignored as well (ipc_times.rs:937, 956), so a child that ends early stays unnoticed.

**Fix.** Let the hostile app send without pauses from several threads for the whole run, once with calls whose replies it reads and once with late `Cancel` frames. Fail the run if it ends early. Then limit the number of frames that `run_service_loop` takes from one channel in each round; `epoll` reports the rest again.

**Test.** One process sends late `Cancel` frames from four threads for 3 s. The longest round trip of an honest process on the same service must stay below 5 ms.

**At HEAD.** Still present (crates/frt-sim/examples/ipc_times.rs:660-706 is unchanged; the drain loop is at crates/frt-ipc/src/loop.rs:780 and still has no limit).

### F-002 · Medium · The results demand no design change although several values exceed the limits

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:docs` / R-07, R-08, R-09, R-10, R-14
- **Location:** `plans/ipc_results.md:207`

**Issue.** The plan says that the design has to change before broker B1 or store S2 if one of its limits is exceeded "on an idle computer". The document has no measurement on an idle computer. Its values at a load of 5 to 18 exceed three limits, and it still concludes "No design changes are required before broker B1 or store S2".
- Idle round trip: p99 of 2.06 to 3.41 ms against 0.5 ms.
- Delay of honest apps: up to 8.21 and 15.98 ms against 5 ms.
- Back to back: the table says 28.4 to 31.5 µs. The verdict drops the 31.5 and says "Pass (28.4 to 29.5 µs)" against a limit of 30 µs.
- 1 MiB in a reused region: the table has 411.6, 529.2, 683.6 and 814.5 µs against 500 µs. The verdict names only 411.6 and 684.

The document does disclose the load, marks two values with "Needs idle-machine re-run" and asks for the run. So nothing is hidden completely, but the gate of the plan was passed without a decision. Broker B1 phase C (`d891b06`) followed about one hour later.

**Evidence.** The limits are in plans/ipc_plan.md, section 11, step 8 (`c3fcc81^`). The values are in plans/ipc_results.md:138-140, 154-155 and 173-175, the verdicts in 200-203, the conclusion in 207, and the load in 125.

**Fix.** Run `ipc_times` on a quiet computer after F-001 is fixed, and replace the values. Name all values in the verdicts, and mark a limit as open or missed if it was not met.

**Test.** Let `ipc_times` compare its own values with the limits of the plan, print a verdict for each, and end with an error if one is missed.

**At HEAD.** Still present (plans/ipc_results.md is unchanged since this commit, so the quiet run was never recorded).

### F-003 · Medium · A failed direct send discards replies that have already arrived

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-ipc+frt-sim` / -
- **Location:** `crates/frt-ipc/src/loop.rs:1283`

**Issue.** Calls, credit and cancels are now sent on the thread of the caller. If such a send fails because the peer has closed, the caller closes the shared state at once. Frames that still wait in the socket are then lost. This breaks the rule in the comment of the module (loop.rs:8-10) that all readable frames are read before the end of the connection counts.
1. A service sends the last reply for call A, or the last items of a stream and its end, and closes the channel.
2. Before the thread `frt-ipc-app` has run, another thread starts call B, or the reader of the stream grants credit.
3. `sendto` fails with `EPIPE`, and the state becomes closed.
4. The thread `frt-ipc-app` reads the reply for A, but the closed state refuses it. Call A ends with `Closed`, although its reply was there.

If call A was a write, the app now believes that its result is unknown. Before this commit the sends ran on the thread of the loop after it had read all ready channels of the round, so the window was tiny. Now it is the whole time until that thread wakes up.

**Evidence.** loop.rs:1283-1289, 1339-1346, 1411-1415 and 1438-1442 call `flush_to_socket`, which closes the state on an error (crates/frt-ipc/src/channel.rs:821-823). `close` clears all open calls (channel.rs:293-307). `on_frame` returns the error at once if the state is closed (channel.rs:317-319). The loop then stops to read (loop.rs:1633-1636), and `close_app_channel` gives `Closed` to every waiting call (loop.rs:1467-1474).

**Fix.** Do not close the state when a direct send fails. Mark only the sending side as dead, wake the loop with `SyncChannel`, and let it read everything before it closes the channel.

**Test.** Hold the thread of the loop. Let the service reply to call A and close. Start call B on a second thread, then release the loop. Call A must get its reply.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:1362, 1452, 1523 and 1550; the refused frame is at loop.rs:1680).

### F-004 · Medium · Nothing prepares the reserve region that the spec and comments promise

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-ipc+frt-sim` / R-07, R-14
- **Location:** `crates/frt-ipc/src/region.rs:317`

**Issue.** The commit removes the only call of `ensure_reserve` from `begin_batch`. That is right for the speed of a single batch, but nothing else calls it now. Plan phase D and the sentence that this commit writes into the spec still say that the store keeps one prepared region. Every new region is now created without its pages while the store writes a batch. In addition, `RegionMap::insert` still maps with `MAP_POPULATE`. This is exactly the combination that the results of this commit measure as slow: 2.5 to 3.8 ms instead of 0.16 to 0.25 ms for a small first batch. No test notices it. The comment in region.rs:974 still says "moves to reserve region 2", but the test passes without a reserve.

**Evidence.** `ensure_reserve` (region.rs:317-333) has no caller in the snapshot. `begin_batch` creates the region with `prefault = false` (region.rs:518). `insert` uses `populate = true` (region.rs:847-853). The claims are in region.rs:6 and specs/frt_ipc.md:167, and the measured values in plans/ipc_results.md:148-149.

**Fix.** Call `ensure_reserve` at an idle moment of the service, or remove the claims. Make mapping without `MAP_POPULATE` the default of `insert`.

**Test.** Fill the first region, let the service become idle, and assert that a prepared region exists before the next `begin_batch`.

**At HEAD.** Mostly fixed in `5a9e716` ("store s2 phase D: regions and channels"). specs/frt_ipc.md:174 now says that the store does not use the reserve yet, and crates/frt-store/src/client.rs:95 maps without `MAP_POPULATE`. The comment in crates/frt-ipc/src/region.rs:6 is still wrong, and `ensure_reserve` (region.rs:354) still has no caller.

### F-005 · Medium · The new packing code that hides `NULL` values has almost no tests

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ipc+frt-sim` / R-02
- **Location:** `crates/frt-ipc/src/arrow.rs:717`

**Issue.** About 700 new lines decide which bytes of a batch an app may see. They repeat the work of the old `stage_*` functions, which nested columns still use. The commit adds no test for them. I found no wrong output by reading, but the existing tests would miss these mistakes:
- Texts of at most 12 bytes sit inside the view itself. If a column has only such texts, the branch in arrow.rs:715-730 writes them. Remove `slot.fill(0)` for `NULL` there, and a short secret behind a `NULL` reaches the app. All tests still pass, because every text in the test for hidden bytes is longer than 12 bytes.
- Bits of `Boolean` and of the validity are copied as whole bytes if the slice starts at a multiple of 8. A missing mask of the last byte would publish bits of hidden rows. No test uses such a slice.
- Views with more than one data buffer (`buf_idx`) are never packed in a test.
- `LargeUtf8`, `LargeBinary` and `FixedSizeBinary` are never packed in a test.

**Evidence.** The untested paths are arrow.rs:544-552, 715-730, 756-765, 788-793, 838-861 and 951-997. The tests use one batch with 4 rows and no slice (1766-1870), one slice `(1, 2)` with long texts, `Int64` and a list (2009-2112), and empty batches (2115). The benchmark never compares contents.

**Fix.** Add a test with random types, slices and `NULL` masks that packs each batch with the direct path and with `stage_array`, and compares the descriptors and bytes.

**Test.** Pack a `Utf8View` column with only short texts, one of them behind a `NULL`, and a `Boolean` column sliced at row 8 with hidden rows after it. Scan the whole region for the hidden bytes and bits.

**At HEAD.** Still present (the branch is at crates/frt-ipc/src/arrow.rs:747; the only later change of the file, in `5a9e716`, adds no test for it).

### F-006 · Low · A call after `close()` still reaches the service

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc+frt-sim` / -
- **Location:** `crates/frt-ipc/src/loop.rs:1233`

**Issue.** `AppChannel::close` only puts a command into the queue of the loop. Calls no longer use this queue. So `ch.close(); ch.call_unary(write)` on one thread can send the call before the loop has handled the close. The service executes the write, and the app gets `Closed`. Before this commit both went through the same queue, so the call after the close was never sent.

**Evidence.** `close` pushes `AppCmd::CloseChannel` (loop.rs:1233-1235). `call_unary` takes the lock, finds the socket still there and sends directly (loop.rs:1256-1290). Before the commit, `call_unary` pushed `AppCmd::CallUnary` into the same queue.

**Fix.** Set a flag in the shared entry under its lock in `close`, and refuse every later send if it is set.

**Test.** Hold the loop, call `close` and then `call_unary`. The service must not see a call.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:1311-1313; `start_unary` at 1323 does not check for a requested close either).

### F-007 · Low · A channel that could not be registered keeps its socket open

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc+frt-sim` / -
- **Location:** `crates/frt-ipc/src/loop.rs:1684`

**Issue.** If the first flush or `poller.add` fails while the loop adds a channel, the loop marks the handshake as failed but leaves the socket in the shared entry. The peer sees no end of the connection until the app drops every `AppChannel` of it. Before this commit the loop owned the socket and dropped it at this point.

**Evidence.** Both error branches in loop.rs:1684-1708 set the handshake to `Closed` and return `false`, but neither takes `entry.socket` nor closes the state.

**Fix.** Take the socket out of the entry and close the state in both branches.

**Test.** Close the peer before `add_channel`, keep the `AppChannel`, and assert that the number of open handles falls back to the value before.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:1789-1821).

### F-008 · Low · The results name commits that do not exist and wrong line counts

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:docs` / R-06, R-07, R-14
- **Location:** `plans/ipc_results.md:7`

**Issue.** The document names the commits `ef892c8`, `14c8609`, `9f6e5f8`, `775a9a7`, `250d017` and `6f4f281` for the phases A to F. None of them exists in the repository. The real ones are `f9bf045`, `73f6279`, `a511f2e`, `7a92874`, `106b6e4` and `a36bbf8`. So nobody can look up what a phase changed. The line counts of `arrow.rs` are also those of an earlier state.

**Evidence.** plans/ipc_results.md:7, 20, 39, 58, 69 and 81; `git cat-file` knows none of the six names. `arrow.rs` has 2,154 lines (1,746 and 408 of tests), not 2,125 (line 189). The total is 10,526, not 10,497 (line 190). The other counts are right.

**Fix.** Write the real commits and counts into the document.

**Test.** A small check that every commit named under `plans/` exists.

**At HEAD.** Still present (plans/ipc_results.md is unchanged).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:testing`: F-001 (The hostile app of the benchmark never floods, so the 5 ms limit is untested)
- `dom:architecture`: F-002 (The results demand no design change although several values exceed the limits)

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-003 (A failed direct send discards replies that have already arrived)
- `sub:frt-ipc`: F-004 (Nothing prepares the reserve region that the spec and comments promise); F-006 (A call after `close()` still reaches the service); F-007 (A channel that could not be registered keeps its socket open); F-008 (The results name commits that do not exist and wrong line counts)
- `dom:testing`: F-005 (The new packing code that hides `NULL` values has almost no tests)

## 6. High-leverage tests to add

- All important tests are named in the findings (F-001), F-003 and F-005.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

For F-001, the missing flood was tried. A hostile process and an honest one used the same `ServiceLoop` for 3 seconds, built from the code of `c3fcc81` in a copy outside of the repository. Two runs each:

- Without a flood, the longest honest call took 0.32 and 0.35 ms.

- With one thread that sends late `Cancel` frames, it took 232 and 596 ms.

- With four such threads, it took 1.9 and 2.6 s, and an honest app got only 47 and 49 calls through instead of more than 1,300.

- With one thread that sends ignored events of 64 KiB, it took 1.1 and 1.4 ms. Large frames are therefore no good way to flood.

- The code of `d656ee4` gives the same picture: 156 and 228 ms with one thread, 1.4 and 3.0 s with four.

**Not verified:**

- All measured numbers, and whether the checks and `tests/leaks.rs` ran again after the rewrite of `AppLoop`. The document does not say it, and I ran nothing.
