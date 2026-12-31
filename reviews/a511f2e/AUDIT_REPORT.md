# Audit of `a511f2e` · ipc implement phase C: channel state machine, flow control and epoll loops

Commit of 2026-12-25, range `a511f2e^..a511f2e`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 5 High, 5 Medium, 1 Low

The protocol state of a channel is mostly right: call numbers, versions, credit arithmetic and late control messages behave as planned. The loops around it have five serious defects.

Two are still open today and matter most. One peer can keep the service thread busy without end (F-002), and messages that were sent right before a close are lost (F-004). Handles that outlive their loop write into a foreign file handle (F-001), also still open. F-003 and F-005 were corrected later.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A handle that outlives its loop writes into a foreign file handle | `crates/frt-ipc/src/loop.rs:165` |
| F-002 | High | One flooding peer keeps the service thread for itself | `crates/frt-ipc/src/loop.rs:641` |
| F-003 | High | Calls block forever once the loop has ended | `crates/frt-ipc/src/loop.rs:1267` |
| F-004 | High | Messages sent right before a close are lost | `crates/frt-ipc/src/loop.rs:628` |
| F-005 | High | Stream items without credit are thrown away without a sign | `crates/frt-ipc/src/loop.rs:826` |
| F-006 | Medium | A full socket between two apps closes the channel instead of returning `Busy` | `crates/frt-ipc/src/channel.rs:814` |
| F-007 | Medium | The state changes before a frame is checked, so a refused reply is lost | `crates/frt-ipc/src/channel.rs:665` |
| F-008 | Medium | A peer app can fill the memory with calls and events | `crates/frt-ipc/src/loop.rs:1552` |
| F-009 | Medium | A dropped stream keeps its slot until the deadline | `crates/frt-ipc/src/loop.rs:1322` |
| F-010 | Medium | Nobody wakes the app when its channel is closed | `crates/frt-ipc/src/loop.rs:1381` |
| F-011 | Low | An honest burst of large calls closes the own channel | `crates/frt-ipc/src/channel.rs:189` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc` | `crates/frt-ipc/src/channel.rs` (1123)<br>`crates/frt-ipc/src/lib.rs` (11)<br>`crates/frt-ipc/src/loop.rs` (2089)<br>`crates/frt-ipc/tests/idle.rs` (114) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13, R-14, R-15 |

## 3. Requirement compliance matrix

Source: plans/ipc_plan.md, section "7. C — Protocol state machine, flow control and `epoll` loops", as of a511f2e^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) **Handshake:** both sides enqueue `Hello { interface_version }` immediately on open. Any non-`Hello` before peer `Hello`, any second `Hello`, or `interface_version == 0` closes the channel. | `sub:frt-ipc` | Met | — | channel.rs:200-210, 322-348 |
| R-02 | (step 1) **Client calls:** strictly increasing `call` IDs (`1..=u32::MAX`); enforce `MAX_OPEN_CALLS = 32` locally too. | `sub:frt-ipc` | Met | — | channel.rs:539-546 |
| R-03 | (step 1) **Service calls:** track up to **32** active calls per channel; a 33rd valid `Call` gets an immediate `Reply(END \| ERROR, Busy)` without inserting into the active map. Duplicate or non-increasing `call` ID closes the channel. | `sub:frt-ipc` | Met | — | channel.rs:350-370 |
| R-04 | (step 1) **Cancels and credits:** `Cancel` or `Credit` for `call == 0` or `call > highest_seen_call` closes the channel; for a finished call (`<= highest_seen_call` and not active), ignore cleanly. `Cancel` on an active call triggers its cancel flag; the service always sends a terminal `Reply` (`END \| CANCELLED` unless a normal reply alr | `sub:frt-ipc` | Met | — | channel.rs:389-437; loop.rs:219-221 |
| R-05 | (step 1) **Streams:** track `credit: i64` per active stream (starting from `Call.credit`); pause producing items while `credit <= 0`; one item may overshoot remaining credit and deducts from the next `Credit` frame. | `sub:frt-ipc` | Partial | F-005 | credit arithmetic right (710-734); the cross-thread path loses items |
| R-06 | (step 1) **Coalesced events:** each `@coalesce` event has a single pending latch (`armed` / `sent`) so it is sent at most once until re-armed by the service (e.g. on `Take`), never queuing. | `sub:frt-ipc` | Met | — | channel.rs:750-764 (latch flaw in G) |
| R-07 | (step 1) **Outbound queue (service -> app):** non-blocking sends; on `EAGAIN`, buffer frames + `OwnedFd`s up to **1 MiB** total bytes and **64** queued FDs. Exceeding either closes the channel at once and drops all queued FDs. | `sub:frt-ipc` | Met | — | channel.rs:787-794 |
| R-08 | (step 1) **App-to-app mode:** no user-space outbound queue; `EAGAIN` on the 256 KiB socket buffer returns `Error::Busy` directly to the caller. | `sub:frt-ipc` | Broken | F-006 | only calls return `Busy` |
| R-09 | (step 1) **Deadlines:** each active server call carries an `Instant` deadline; expiration cancels it and replies `Reply(END \| ERROR, Timeout)`. | `sub:frt-ipc` | Partial | F-002, F-007 | not processed during a flood; none left after a failed reply |
| R-10 | (step 2) **Service thread:** one thread per service multiplexing all client channels via `epoll` (`EPOLLIN \| EPOLLRDHUP`, adding `EPOLLOUT` only while outbound frames are queued) plus one `eventfd2` for local replies/events/shutdown. `epoll_wait` timeout is computed from the nearest call deadline, or `-1` when no call is active — zero wa | `sub:frt-ipc` | Partial | F-002 | one peer can hold the thread |
| R-11 | (step 2) **Draining rule:** on every readable event, drain `recv_frame` until `EAGAIN` or `0` *before* acting on `EPOLLHUP`/`EPOLLRDHUP`, so final messages sent right before close are never dropped. | `sub:frt-ipc` | Broken | — | D |
| R-12 | (step 2) **App thread:** one thread per app handling its open channels with the same `epoll` + `eventfd2` pattern and calling a user-provided wake callback (for the UI thread). | `sub:frt-ipc` | Partial | F-008, F-010 | UI not woken on close; inbound calls dropped |
| R-13 | (step 2) **Broken channels:** on protocol error, peer close or reply-queue overflow, close the socket, cancel all active calls on that channel, wake waiters with `Error::Closed` and notify the service so it drops per-channel state. | `sub:frt-ipc` | Partial | F-003 | waiters hang on shutdown |
| R-14 | Exit check: Tests cover every rule in [section 5 of the spec]: 33rd call returns `Busy`, >1 MiB unread replies closes the channel without blocking the service, stream pauses at 0 credit and resumes on `Credit`, `Cancel` racing with normal completion leaves 0 open calls on both sides, expired deadline returns `Timeout`, coalesced event sends once until re-armed, app-to-app 256 KiB saturation returns `Busy`, and a message sent immediately before `close()` is still delivered. `tests/idle.rs` (same `/proc/self/task` check as `frt-store/tests/idle.rs`) measures **0 ns CPU and 0 wakeups** over 3 s (and 60 s under `--ignored`). | `sub:frt-ipc` | Partial | — | close-delivery tested only service to app, with one message; no flood or shutdown test. tests/idle.rs is sound |
| R-15 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show a511f2e^:plans/ipc_plan.md`) | `sub:frt-ipc` | Met | — | no document changed |

## 4. Canonical findings

### F-001 · High · A handle that outlives its loop writes into a foreign file handle

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-ipc` / R-10
- **Location:** `crates/frt-ipc/src/loop.rs:165`

**Issue.** Cloneable handles keep the eventfd as a bare `RawFd`. After the loop ends, the fd is closed and its number reused. A late worker reply then writes the 8 bytes `01 00..00` into an unrelated file or socket. A late `add_channel` also parks its socket in a dead queue, so the peer never sees EOF.

**Evidence.** Drop → `shutdown_inner` (579) → thread returns, `Poller` dropped → clone calls `reply_final` (464) → `push` → `libc::write(old number)`.

All places: loop.rs:165-168, 286-299, 1133-1145

**Fix.** Share `Arc<OwnedFd>` plus a closed flag checked under the queue lock.

**Test.** Drop the loop, open files until the number is reused, call `reply_final`, assert the file is unchanged.

**At HEAD.** Still present (loop.rs:167, 318-338, 625, 1183-1193).

### F-002 · High · One flooding peer keeps the service thread for itself

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-ipc` / R-10, R-09
- **Location:** `crates/frt-ipc/src/loop.rs:641`

**Issue.** The drain has no limit per channel. An app that keeps sending `Cancel` for a finished call (ignored, no reply, no cost) keeps the socket non-empty. The service thread then never leaves this channel: no other app, deadline, worker reply or shutdown is handled.

**Evidence.** `while let Some(entry)` → `recv_into` → `IgnoredLateControl` (channel.rs:405) → loop. Exit only on `WouldBlock`, close or error.

All places: loop.rs:641-741 (app side 1460-1569)

**Fix.** frame/byte budget per channel per round (epoll is level-triggered); drain fully only after HUP.

**Test.** Two flooding threads; an honest echo and a 100 ms deadline must finish in time.

**At HEAD.** Still present (loop.rs:780).

**Checked.** Measured outside of the repository on this computer with a `SOCK_SEQPACKET` pair: with two sending threads and 2 µs of work for each frame, the reader saw no empty queue for 2.9 s of a 3 s run, and with four threads for 0.6 to 1.5 s.

### F-003 · High · Calls block forever once the loop has ended

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-ipc` / R-13
- **Location:** `crates/frt-ipc/src/loop.rs:1267`

**Issue.** `call_unary`, `call_stream`, `grant_credit` or `cancel` on an `AppChannel`/stream that outlives its `AppLoop` blocks forever. The same happens to commands queued behind `Shutdown`.

**Evidence.** Handshake slot still `Ok` → `push` to a dead queue → `Waiter::wait` (954) has no timeout. `break` at 1757 drops queued waiters without completing them.

All places: loop.rs:1267-1285, 1354-1378, 1755-1758

**Fix.** Closed flag under the lock; complete all queued waiters with `Closed` on exit.

**Test.** Call after and during `shutdown()` returns `Closed` within 1 s.

**At HEAD.** Fixed (calls check `entry.socket`, loop.rs:1341).

### F-004 · High · Messages sent right before a close are lost

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ipc` / R-11
- **Location:** `crates/frt-ipc/src/loop.rs:628`

**Issue.** Messages sent right before `close()` are dropped in four cases:
1. App sends calls 1 and 2, then closes. The inline reply to 1 gets EPIPE, the channel is removed, and call 2 (for example a `Submit`) is never read.
2. `EPOLLOUT` is handled before reading, with the same result.
3. App closes before `AddChannel` runs: the Hello flush fails and everything queued is lost.
4. The peer closes with unread data: Linux reports ECONNRESET once before the queued messages, and it is mapped to `Closed`.

**Evidence.** 675 → `reply_final` (334) → `flush_to_socket` `Closed` (channel.rs:821) → remove (440) → `while let` ends.

All places: loop.rs:628-636, 418-446, 767-773; socket.rs:498

**Fix.** On a send failure mark "write dead" and keep reading to EOF; read again after ECONNRESET.

**Test.** Hello + 2 calls + close; `on_call` must run twice, in all four variants.

**At HEAD.** Still present (loop.rs:509-535, 773-780; `register`).

**Checked.** Reproduced for the first case with a socket pair: after two messages and a close, the reply to the first one fails with `EPIPE`, and the second message can still be read afterwards. The case of `ECONNRESET` was reproduced for `f9bf045` F-001.

### F-005 · High · Stream items without credit are thrown away without a sign

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ipc` / R-05
- **Location:** `crates/frt-ipc/src/loop.rs:826`

**Issue.** `ServiceHandle::send_stream_item` returns nothing. Without credit the loop gets `Ok(false)` and discards payload and handles. A worker sends 10 items with credit for 3, then `reply_final`: the client sees 3 items and a clean end.

**Evidence.** 838 `let _ =` → channel.rs:725-727.

All places: loop.rs:826-839, 492-505

**Fix.** Queue per stream until credit arrives, or report back.

**Test.** Worker-thread stream with small credit delivers every item in order.

**At HEAD.** Fixed by reporting (`on_unsent`, loop.rs:929-932).

### F-006 · Medium · A full socket between two apps closes the channel instead of returning `Busy`

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ipc` / R-08
- **Location:** `crates/frt-ipc/src/channel.rs:814`

**Issue.** On a full app-to-app socket, `grant_credit`, `cancel` and every service-side reply/event close the channel instead of returning `Busy`. The caller even gets `Ok`, while all pending calls fail with `Closed`. Contrary to its comment, `flush_to_socket` does not pop the frame.

**Evidence.** All places: channel.rs:814-818; loop.rs:423-445, 1408-1427, 1729-1750

**Fix.** Direct send for all kinds in this mode; `Busy` must not close.

**Test.** Saturate, then `grant_credit` returns `Busy` and the channel survives.

**At HEAD.** Still present (loop.rs:509-535, 1523-1526).

### F-007 · Medium · The state changes before a frame is checked, so a refused reply is lost

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc` / R-04, R-09
- **Location:** `crates/frt-ipc/src/channel.rs:665`

**Issue.** State changes before the frame is validated. `reply_final` with a payload over 64 KiB removes the call, then returns `TooLarge`. `reply_error` then returns `Ok(false)`, no deadline is left, and the client waits forever. Stream credit and the coalesced latch are lost the same way. Generated encoders cap the size, so this needs a raw-API caller.

**Evidence.** All places: channel.rs:665-669, 730-732, 754-757

**Fix.** Encode first, then change state.

**Test.** Oversized reply, then `reply_error` reaches the client.

**At HEAD.** Still present (channel.rs unchanged).

### F-008 · Medium · A peer app can fill the memory with calls and events

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-ipc` / R-12, R-09
- **Location:** `crates/frt-ipc/src/loop.rs:1552`

**Issue.** `AppLoop` accepts inbound `Call`s from a peer app, then ignores them: no reply and no timeout (it never calls `expire_deadlines`). From the 33rd call on, `Busy` frames pile up unflushed and unlimited in app-to-app mode. Events fill an unbounded inbox too, so a hostile peer app can exhaust memory.

**Evidence.** All places: loop.rs:1552, 1439, 1016-1020; channel.rs:356-369, 787

**Fix.** Refuse calls, bound the inbox, check credit on receipt.

**Test.** Peer sends 1M calls/events; memory stays bounded.

**At HEAD.** Still present (loop.rs:1094; `Ok(_) => {}`).

### F-009 · Medium · A dropped stream keeps its slot until the deadline

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc` / R-04
- **Location:** `crates/frt-ipc/src/loop.rs:1322`

**Issue.** Dropping an unfinished `AppStream` sends no `Cancel`. The slot stays used until the server deadline (30 s, or longer if raised). 32 dropped streams make every call `Busy`.

**Evidence.** All places: loop.rs:1322-1329

**Fix.** Cancel in `Drop`.

**Test.** Open and drop 40 streams, then a call succeeds.

**At HEAD.** Still present (no `Drop` for `AppStream`).

### F-010 · Medium · Nobody wakes the app when its channel is closed

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ipc` / R-12
- **Location:** `crates/frt-ipc/src/loop.rs:1381`

**Issue.** `on_wake` runs only for events. A UI that sleeps until woken and uses `try_recv_event` never learns that the channel died.

**Evidence.** All places: loop.rs:1381-1401, 1549

**Fix.** Wake on close and expose `is_closed`.

**At HEAD.** Fixed (loop.rs:1772-1777, `is_closed`).

### F-011 · Low · An honest burst of large calls closes the own channel

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-ipc` / R-07
- **Location:** `crates/frt-ipc/src/channel.rs:189`

**Issue.** The 1 MiB rule also applies to `AppToService`. An honest burst of about 20 calls of 64 KiB to a busy service closes the app's own channel, leaving earlier results unknown.

**Evidence.** All places: channel.rs:189-198, 787-793

**Fix.** Return `Busy` there.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (A handle that outlives its loop writes into a foreign file handle); F-002 (One flooding peer keeps the service thread for itself); F-003 (Calls block forever once the loop has ended)
- `sub:frt-ipc`: F-004 (Messages sent right before a close are lost); F-005 (Stream items without credit are thrown away without a sign); F-006 (A full socket between two apps closes the channel instead of returning `Busy`); F-010 (Nobody wakes the app when its channel is closed)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ipc`: F-007 (The state changes before a frame is checked, so a refused reply is lost); F-009 (A dropped stream keeps its slot until the deadline)
- `dom:security`: F-008 (A peer app can fill the memory with calls and events)
- `dom:architecture`: F-011 (An honest burst of large calls closes the own channel)

## 6. High-leverage tests to add

1. Flood fairness: one or two flooding peers against echo, deadline, worker reply and shutdown.
2. Close at every point, app to service: every fully sent message reaches `on_call`.
3. Lifetime: every handle method after and during loop shutdown returns, and no foreign fd is written.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Kernel behaviour in D (EPIPE, ECONNRESET before queued data) is from knowledge of af_unix, not executed.
- That a real sender sustains the flood in B was reasoned, not measured.
