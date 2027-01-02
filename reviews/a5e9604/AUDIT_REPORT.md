# Audit of `a5e9604` · ipc: a handle that outlives its loop writes into no foreign file

Commit of 2027-01-01, range `a5e9604^..a5e9604`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

Every handle of a loop now shares the file descriptor of the `eventfd` and a queue that is closed when the loop ends. A command that comes later reaches nobody, its caller gets an error at once, and nothing is written into a foreign file. This closes F-001 of `a511f2e` in `frt-ipc` in every way that it names. The broker has a loop of its own with the same mistake in a smaller window F-001, and that is still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The broker can still write its wake-up into a foreign file | `crates/frt-broker/src/serve.rs:551` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc` | `crates/frt-ipc/src/loop.rs` (199) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `a511f2e` (High) is corrected completely, for every way that the finding names: A handle that outlives its loop writes into a foreign file descriptor | Met | — | `Commands` shares `Arc<OwnedFd>` and the queue (crates/frt-ipc/src/loop.rs:165-212). Both loops call `end()` (loop.rs:1029-1031, 1899-1901). Unread commands are answered (loop.rs:381-385, 1260-1264) |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | The message speaks only of the loops of `frt-ipc`. No caller of `push` holds the lock of an entry, so the new lock cannot block for ever. `AppChannelEntry::close` (loop.rs:1217-1233) still answers everybody who waits |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `handles_that_outlive_their_loop_reach_nobody` (loop.rs:2289). Its checks fail if the queue stays open after the loop |

## 4. Canonical findings

### F-001 · Low · The broker can still write its wake-up into a foreign file

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `concurrency` / `sub:frt-broker` / -
- **Location:** `crates/frt-broker/src/serve.rs:551`

**Issue.** `SharedControl` of the broker has the mistake that this commit removes from `frt-ipc`. It keeps a bare `RawFd`. The window is small and exists only while the broker ends.
1. A thread calls `SharedControl::push`. It queues the command and releases the lock.
2. The loop reads `Shutdown`, closes the queue and drops its `wakefd`.
3. Another thread opens a file or a socket and gets the same number.
4. The first thread writes 8 bytes into it.

**Evidence.** crates/frt-broker/src/serve.rs:537 (`wake_fd: RawFd`), 543-557 (the write happens after the lock), 609 (only the number is copied), 977 (the loop owns `wakefd`). `LoopControl` holds the `SharedControl` in other threads and lives longer than the loop.

**Fix.** Share the descriptor as `Arc<OwnedFd>`, or use the new `Commands` here too.

**Test.** End the loop, open files until one gets the old number, let a `push` go on that was stopped between the queue and the write, and check that the file is empty.

**At HEAD.** Still present (crates/frt-broker/src/serve.rs:552, 559-572, 1014).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (The broker can still write its wake-up into a foreign file)

## 6. High-leverage tests to add

- Let a handler panic while another thread waits for a call. A loop that ends by a panic never calls `Commands::end`.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- The race of F-001 was followed in the code and not tried.
