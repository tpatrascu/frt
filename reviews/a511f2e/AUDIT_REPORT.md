# Audit of `a511f2e` · ipc implement phase C: channel state machine, flow control and epoll loops

Commit of 2026-12-25, range `a511f2e^..a511f2e`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 7 High, 5 Medium, 2 Low

The commit adds the protocol state of a channel (`ChannelState`) and the two `epoll` threads around it (`ServiceLoop` and `AppLoop`). The pure protocol rules are mostly right: handshake, call numbers, credit arithmetic, late `Cancel` and `Credit`, and the limits of the outbound queue. The loops have seven serious defects. Handles that outlive their loop write into a foreign file descriptor (F-001). One flooding peer keeps the whole thread busy (F-002). Calls hang for ever when the loop ends (F-003). Messages sent right before a close are lost in several common cases (F-004). Stream items from other threads disappear (F-005). Channels between two apps do not follow the rule of the plan on either side (F-006, F-007). F-003, F-005 and F-011 were fixed later. All others are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A handle that outlives its loop writes into a foreign file descriptor | `crates/frt-ipc/src/loop.rs:165` |
| F-002 | High | One flooding peer keeps the thread of the service for itself | `crates/frt-ipc/src/loop.rs:641` |
| F-003 | High | Calls hang for ever once the `AppLoop` has ended | `crates/frt-ipc/src/loop.rs:1273` |
| F-004 | High | Messages that a peer sends right before it closes are lost | `crates/frt-ipc/src/loop.rs:418` |
| F-005 | High | Stream items sent from another thread vanish when the credit is used up | `crates/frt-ipc/src/loop.rs:838` |
| F-006 | High | A full socket between two apps closes the channel instead of returning `Busy` | `crates/frt-ipc/src/channel.rs:814` |
| F-007 | High | A hostile peer app can fill the memory of the other app | `crates/frt-ipc/src/loop.rs:1538` |
| F-008 | Medium | `AppLoop` accepts calls of its peer and never answers them | `crates/frt-ipc/src/loop.rs:1552` |
| F-009 | Medium | A reply that is too large removes the call, and the client waits for ever | `crates/frt-ipc/src/channel.rs:665` |
| F-010 | Medium | An honest burst of large calls closes the own channel of the app | `crates/frt-ipc/src/channel.rs:789` |
| F-011 | Medium | The UI thread is not woken when its channel closes | `crates/frt-ipc/src/loop.rs:1381` |
| F-012 | Medium | A dropped stream keeps its call open until the deadline | `crates/frt-ipc/src/loop.rs:1322` |
| F-013 | Low | A call with a handle closes the channel of the app | `crates/frt-ipc/src/channel.rs:825` |
| F-014 | Low | A failed handshake looks like an old interface version | `crates/frt-ipc/src/loop.rs:1264` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc` | `crates/frt-ipc/src/channel.rs` (1123)<br>`crates/frt-ipc/src/lib.rs` (11)<br>`crates/frt-ipc/src/loop.rs` (2089)<br>`crates/frt-ipc/tests/idle.rs` (114) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13, R-14, R-15 |

## 3. Requirement compliance matrix

Source: plans/ipc_plan.md, section "7. C — Protocol state machine, flow control and `epoll` loops", as of a511f2e^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) **Handshake:** both sides enqueue `Hello { interface_version }` immediately on open. Any non-`Hello` before peer `Hello`, any second `Hello`, or `interface_version == 0` closes the channel. | `sub:frt-ipc` | Met | — | crates/frt-ipc/src/channel.rs:200-210 queues `Hello`, 322-348 refuses everything else before it, a second one and version 0 |
| R-02 | (step 1) **Client calls:** strictly increasing `call` IDs (`1..=u32::MAX`); enforce `MAX_OPEN_CALLS = 32` locally too. | `sub:frt-ipc` | Met | F-010 | crates/frt-ipc/src/channel.rs:539-554 |
| R-03 | (step 1) **Service calls:** track up to **32** active calls per channel; a 33rd valid `Call` gets an immediate `Reply(END \| ERROR, Busy)` without inserting into the active map. Duplicate or non-increasing `call` ID closes the channel. | `sub:frt-ipc` | Met | — | crates/frt-ipc/src/channel.rs:350-370; `ServiceLoop` sends the `Busy` reply at loop.rs:687-689 |
| R-04 | (step 1) **Cancels and credits:** `Cancel` or `Credit` for `call == 0` or `call > highest_seen_call` closes the channel; for a finished call (`<= highest_seen_call` and not active), ignore cleanly. `Cancel` on an active call triggers its cancel flag; the service always sends a terminal `Reply` (`END \| CANCELLED` unless a normal reply alr | `sub:frt-ipc` | Partial | F-008, F-009 | The checks are right (crates/frt-ipc/src/channel.rs:389-437). A reply that is too large removes the call without a terminal reply, and `AppLoop` never answers a call |
| R-05 | (step 1) **Streams:** track `credit: i64` per active stream (starting from `Call.credit`); pause producing items while `credit <= 0`; one item may overshoot remaining credit and deducts from the next `Credit` frame. | `sub:frt-ipc` | Partial | F-005 | The credit arithmetic is right (crates/frt-ipc/src/channel.rs:719-734). `ServiceHandle::send_stream_item` loses items instead of pausing (loop.rs:826-839) |
| R-06 | (step 1) **Coalesced events:** each `@coalesce` event has a single pending latch (`armed` / `sent`) so it is sent at most once until re-armed by the service (e.g. on `Take`), never queuing. | `sub:frt-ipc` | Met | F-009 | crates/frt-ipc/src/channel.rs:750-764. The latch stays set if the frame is refused |
| R-07 | (step 1) **Outbound queue (service -> app):** non-blocking sends; on `EAGAIN`, buffer frames + `OwnedFd`s up to **1 MiB** total bytes and **64** queued FDs. Exceeding either closes the channel at once and drops all queued FDs. | `sub:frt-ipc` | Met | — | crates/frt-ipc/src/channel.rs:787-798, 292-307 |
| R-08 | (step 1) **App-to-app mode:** no user-space outbound queue; `EAGAIN` on the 256 KiB socket buffer returns `Error::Busy` directly to the caller. | `sub:frt-ipc` | Broken | F-006, F-007 | Only outgoing calls return `Busy` (crates/frt-ipc/src/channel.rs:600-613). Replies, events, `Credit` and `Cancel` close the channel, and the receiving side has no limit |
| R-09 | (step 1) **Deadlines:** each active server call carries an `Instant` deadline; expiration cancels it and replies `Reply(END \| ERROR, Timeout)`. | `sub:frt-ipc` | Partial | F-002, F-008, F-009 | crates/frt-ipc/src/channel.rs:503-525 is right, but it does not run during a flood, never runs in `AppLoop`, and finds nothing after a refused reply |
| R-10 | (step 2) **Service thread:** one thread per service multiplexing all client channels via `epoll` (`EPOLLIN \| EPOLLRDHUP`, adding `EPOLLOUT` only while outbound frames are queued) plus one `eventfd2` for local replies/events/shutdown. `epoll_wait` timeout is computed from the nearest call deadline, or `-1` when no call is active — zero wa | `sub:frt-ipc` | Partial | F-002 | Mask, `EPOLLOUT`, `eventfd` and timeout are as planned (crates/frt-ipc/src/loop.rs:156-185, 606-614). One channel can hold the thread |
| R-11 | (step 2) **Draining rule:** on every readable event, drain `recv_frame` until `EAGAIN` or `0` *before* acting on `EPOLLHUP`/`EPOLLRDHUP`, so final messages sent right before close are never dropped. | `sub:frt-ipc` | Partial | F-004 | The simple case works (crates/frt-ipc/src/loop.rs:638-752). Frames are dropped after a failed send and after `ECONNRESET` |
| R-12 | (step 2) **App thread:** one thread per app handling its open channels with the same `epoll` + `eventfd2` pattern and calling a user-provided wake callback (for the UI thread). | `sub:frt-ipc` | Partial | F-008, F-011 | The thread and the callback exist (crates/frt-ipc/src/loop.rs:1430-1576). The callback runs only for events, and calls from a peer are ignored |
| R-13 | (step 2) **Broken channels:** on protocol error, peer close or reply-queue overflow, close the socket, cancel all active calls on that channel, wake waiters with `Error::Closed` and notify the service so it drops per-channel state. | `sub:frt-ipc` | Partial | F-003, F-011 | Close, waiters and `on_closed` work while the loop runs (crates/frt-ipc/src/loop.rs:715-723, 1381-1401). At the end of `AppLoop`, waiters are not woken |
| R-14 | Exit check: Tests cover every rule in [section 5 of the spec]: 33rd call returns `Busy`, >1 MiB unread replies closes the channel without blocking the service, stream pauses at 0 credit and resumes on `Credit`, `Cancel` racing with normal completion leaves 0 open calls on both sides, expired deadline returns `Timeout`, coalesced event sends once until re-armed, app-to-app 256 KiB saturation returns `Busy`, and a message sent immediately before `close()` is still delivered. `tests/idle.rs` (same `/proc/self/task` check as `frt-store/tests/idle.rs`) measures **0 ns CPU and 0 wakeups** over 3 s (and 60 s under `--ignored`). | `sub:frt-ipc` | Partial | F-004, F-006 | Every listed case has a test. The one for the last message covers one reply from service to app only, and the one for app to app covers only calls. tests/idle.rs is sound |
| R-15 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show a511f2e^:plans/ipc_plan.md`) | `sub:frt-ipc` | Met | — | The commit changes no plan, spec or results document |

## 4. Canonical findings

### F-001 · High · A handle that outlives its loop writes into a foreign file descriptor

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-ipc` / R-10
- **Location:** `crates/frt-ipc/src/loop.rs:165`

**Issue.** `ServiceShared` and `AppShared` keep the `eventfd` as a bare `RawFd`. The `Poller` that owns it lives in the thread of the loop and closes it when the thread ends. `ServiceHandle`, `AppChannel` and `AppStream` can live longer.
1. A worker thread keeps a clone of `ServiceHandle`.
2. The `ServiceLoop` is dropped. Its `eventfd`, for example number 9, is closed.
3. The process opens a file or a socket, which gets number 9.
4. The worker calls `reply_final`. `signal_eventfd` writes the 8 bytes `01 00 00 00 00 00 00 00` into that file or socket.
This can damage a file without any error. The same happens with `AppChannel::close` after the `AppLoop` is gone. The command also stays in a queue that nobody reads. A socket from a late `add_channel` therefore stays open, and its peer never sees the end.

**Evidence.** loop.rs:287 and 1134 (`wake_fd: RawFd`), 548 and 1160 (copied from the `Poller`), 556 and 1167 (the `Poller` moves into the thread), 579-584 → thread ends → `OwnedFd` closes → 464-477 → 294-299 → 165-168 `libc::write`.

**Fix.** Share the `eventfd` as `Arc<OwnedFd>`. Add a closed flag under the lock of the queue, so that `push` refuses commands after the end.

**Test.** Drop the loop, open temporary files until the old number is used again, call `reply_final` and `AppChannel::close`, and check that the files are still empty.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:167-169, 318, 334-339, 625, 1183-1194).

### F-002 · High · One flooding peer keeps the thread of the service for itself

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-ipc` / R-09, R-10
- **Location:** `crates/frt-ipc/src/loop.rs:641`

**Issue.** The loop reads from one channel until the socket is empty. There is no limit on frames, bytes or time. A test with real processes confirms it: honest calls had to wait for up to 2.6 s (see section 7). An app can send frames that cost it nothing: `Cancel` for a finished call is ignored, and an `Event` from an app is ignored too. As long as the app sends as fast as the service reads, the service never leaves this channel. Small frames work best, because sending them costs the app less than reading them costs the service. During that time no other app gets an answer, no deadline expires, no command from `ServiceHandle` is processed, and `ServiceLoop::shutdown` waits in `join`. `AppLoop` has the same loop, so a hostile app on an app to app channel can freeze the channel thread of the other app.

**Evidence.** loop.rs:641 `while let Some(entry)` → 642 `recv_into` → 649 `to_vec` → channel.rs:405-409 `IgnoredLateControl` or 494-498 `Event` → loop.rs:707-712 does nothing → 641. The only exits are 715-740. Commands follow at 756, deadlines at 878. App side: 1460-1569.

**Fix.** Give each channel a budget of frames and bytes per round. `epoll` is level triggered, so the rest is reported again. Close on `EPOLLHUP` only after the socket is really empty.

**Test.** Two threads flood one channel with `Cancel` for a finished call. An echo on a second channel, a deadline of 100 ms and `shutdown` must all finish in time.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:780 and 1661).

### F-003 · High · Calls hang for ever once the `AppLoop` has ended

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-ipc` / R-13
- **Location:** `crates/frt-ipc/src/loop.rs:1273`

**Issue.** `call_unary`, `call_stream`, `grant_credit` and `cancel` put a command into a queue and wait for the answer without a time limit. Two sequences never get one:
1. A thread calls `call_unary` on a clone of `AppChannel` after the `AppLoop` was dropped. The handshake result is still stored as `Ok`, so the call goes into a queue that nobody reads.
2. The command stands behind `Shutdown` in the same queue, or arrives after the last read of the queue. The loop leaves with `break` and drops the command together with its waiter.
The calling thread is blocked until the process ends. If it is the UI thread, the app is frozen.

**Evidence.** 1273 (`handshake.wait()` is `Ok`) → 1277 `push` → 1284 `waiter.wait()` → 954-962 has no time limit. 1755-1758 breaks out of `for cmd in pending`. 1764-1767 completes only the waiters of registered channels. `grant_credit` and `cancel` wait at 1364 and 1377, `call_stream` at 1309.

**Fix.** Set a closed flag under the lock of the queue, and complete every queued waiter with `Error::Closed` before the thread ends.

**Test.** Call `call_unary` during and after `shutdown` from a second thread, and expect `Closed` within one second.

**At HEAD.** Fixed in `c3fcc81`. Calls now check the socket under the lock of the entry (crates/frt-ipc/src/loop.rs:1341), and closing completes the waiters under the same lock (1571-1586).

### F-004 · High · Messages that a peer sends right before it closes are lost

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ipc` / R-11, R-14
- **Location:** `crates/frt-ipc/src/loop.rs:418`

**Issue.** The plan says that final messages are never dropped. The loops remove a channel at the first failed send, even if unread frames are still in the socket. Five cases lose messages:
1. An app sends call 1 and call 2 and closes. The handler answers call 1. The send fails because the peer is gone, and the channel is removed. Call 2, for example a `Submit`, never reaches the handler.
2. Frames are waiting to be sent, so `EPOLLOUT` is armed. The peer sends its last reply and closes. The loop flushes before it reads, the send fails, and the reply is lost. `AppLoop` does the same.
3. The peer sends and closes before the loop processes `AddChannel`. Sending `Hello` fails, and the socket is dropped unread.
4. The peer closes while its own receive queue still holds frames. Linux then reports `ECONNRESET` once, before the queued messages. `recv_into` turns this into `Closed`, and the loop stops reading.
5. On the sending side, `close_channel` clears the outbound queue. If the socket was full, a handler that calls `reply_final` and then `close_channel` gets `Ok(true)`, but the reply is never sent.
The other side sees `Closed` instead of the result or the reason. It cannot know whether its change was applied.

**Evidence.** Case 1: 675 → 344-345 → 423-424 → channel.rs:821-824 → loop.rs:440-444 removes the entry → 641 ends. Case 2: 628-636, and 1453-1455 in `AppLoop`. Case 3: 767-772 and 1596-1601. Case 4: socket.rs:498 → loop.rs:727-729 and 1560-1562. Case 5: 409-415 → channel.rs:297.

**Fix.** After a failed send, mark the channel as not writable and keep reading until the real end. After `ECONNRESET`, read again. Flush once more, or wait for a short time, before a local close.

**Test.** Send `Hello`, call 1 and call 2 through a raw socket and close it. `on_call` must run twice. Repeat this with a full outbound queue, with a close before `add_channel`, and with unread data in the closing socket.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:364-370, 508-535, 772-780, 1649, 1801-1806; socket.rs:504).

**Checked.** Reproduced for the first case with a socket pair: after two messages and a close, the reply to the first one fails with `EPIPE`, and the second message can still be read afterwards. The case of `ECONNRESET` was reproduced for `f9bf045` F-001.

### F-005 · High · Stream items sent from another thread vanish when the credit is used up

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ipc` / R-05
- **Location:** `crates/frt-ipc/src/loop.rs:838`

**Issue.** `ServiceHandle::send_stream_item` returns nothing. The loop calls `ctx.send_stream_item` later. If the stream has no credit, this returns `Ok(false)`, and the loop drops the payload and its handles. The plan says that the producer has to pause. A worker thread sends ten items with credit for three, and then `reply_final`. The client receives three items and a clean end. It takes an incomplete result for a complete one. Neither the worker nor the `ServiceHandler` learns about it.

**Evidence.** 492-505 → 826-839, `let _ = ctx.send_stream_item(...)` → channel.rs:725-727 returns `Ok(false)` → `payload` and `handles` are dropped → 802 `reply_final` ends the stream.

**Fix.** Keep the items of a stream in a bounded queue until credit arrives, or report each refused item to the producer.

**Test.** A worker thread sends ten items of 200 bytes with 100 bytes of credit, while the client grants credit step by step. All ten must arrive in order.

**At HEAD.** Fixed in `5a9e716`. The loop hands a refused item back through `ServiceHandler::on_unsent` (crates/frt-ipc/src/loop.rs:929-932). The handler has to implement it, because the default does nothing.

### F-006 · High · A full socket between two apps closes the channel instead of returning `Busy`

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-ipc` / R-08, R-14
- **Location:** `crates/frt-ipc/src/channel.rs:814`

**Issue.** In the mode `AppToApp` only outgoing calls are sent directly. Every other frame goes through `queue_frame` and `flush_to_socket`. If the socket is full, `flush_to_socket` returns `Err(Busy)`, and both loops treat every error as a broken channel.
1. App A fills the 256 KiB with four large calls, because app B is slow.
2. App A cancels one stream or grants credit for it.
3. The flush fails, and `AppLoop` closes the channel. All open calls end with `Closed`, while `cancel` itself returns `Ok`.
An app that serves with `ServiceLoop` has the same problem: `reply_final` and `send_event` return `Ok(true)`, and the channel is gone. So normal backpressure destroys the channel. The comment of `flush_to_socket` says that the refused frame is removed from the queue, but the code leaves it there. A direct user of `ChannelState` that repeats after `Busy` would send the frame twice.

**Evidence.** channel.rs:633, 651, 669, 757 → `queue_frame` without a limit (787) → `flush_to_socket` 814-818 `Err(Error::Busy)` without `pop_front` → loop.rs:423-424 `flush_res.is_err()` → 440-444. App side: 1729-1732 and 1747-1750 → 1409-1413 → 1426.

**Fix.** Send all kinds of frames directly in this mode, and return `Busy` to the caller without a change of state. The loops must not treat `Busy` as a close.

**Test.** Fill the socket of an app to app channel, then call `cancel` and `grant_credit`. Both must return `Busy`, and the open calls must still get their replies after the peer has read.

**At HEAD.** Still present (channel.rs:814-818 is unchanged; crates/frt-ipc/src/loop.rs:513-535, 1523-1526, 1607-1621). No program uses `AppToApp` yet.

### F-007 · High · A hostile peer app can fill the memory of the other app

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-ipc` / R-08
- **Location:** `crates/frt-ipc/src/loop.rs:1538`

**Issue.** The spec limits both sides of an app to app channel with the socket buffer of 256 KiB. `AppLoop` empties this buffer at once and keeps everything in queues without a limit. A hostile peer app has three ways:
1. It sends events of 64 KiB. Each one goes into `EventInbox`, which has no limit.
2. It answers one stream call with items without end. The client never compares them with the credit that it granted, so `StreamInbox` grows.
3. It sends calls. From the 33rd on, each one puts a `Busy` reply into the outbound queue. This queue has no limit in the mode `AppToApp`, and `AppLoop` does not flush it here.
The app that receives this runs out of memory. An honest sender never gets `Busy` either, because a slow receiver looks fast.

**Evidence.** 1538-1548 → 1016-1020. 1499-1509 → 986-990, and channel.rs:481-492 has no check of credit. channel.rs:356-369 → 787 skips the limit → 795-797 → loop.rs:1552 `Ok(_) => {}`.

**Fix.** Limit both inboxes, and close the channel or stop reading when one is full. Count the received bytes of a stream against the granted credit. Refuse calls in `AppLoop`.

**Test.** A raw peer sends 100,000 events, items and calls that nobody reads. The memory of the process must stay below a fixed limit.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:1705-1709, 1739-1743, 1746). No program uses `AppToApp` yet.

### F-008 · Medium · `AppLoop` accepts calls of its peer and never answers them

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc` / R-04, R-09, R-12
- **Location:** `crates/frt-ipc/src/loop.rs:1552`

**Issue.** `ChannelState::on_frame` accepts a `Call` in every mode and stores it as an active call. `AppLoop` ignores the event `IncomingCall`. It never calls `expire_deadlines`, and it waits without a timeout. The peer gets no reply and no `Timeout`, and its `call_unary` blocks for ever. Two apps that both use `AppLoop` on an `AppToApp` channel run into this at the first call. From the 33rd call on, the `Busy` reply is queued but not sent.

**Evidence.** channel.rs:371-387 → loop.rs:1552 `Ok(_) => {}`. 1439 waits with `-1`. `expire_deadlines` is called only at 882. The caller waits at 1284 without a time limit.

**Fix.** Answer an incoming call in `AppLoop` at once with an error, or close the channel as a protocol violation. If apps should serve calls in this loop, add a handler and the deadlines.

**Test.** Connect two `AppLoop` with an app to app pair and call once. The call must end with an error within a second.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:1635, 1746).

### F-009 · Medium · A reply that is too large removes the call, and the client waits for ever

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc` / R-04, R-06, R-09
- **Location:** `crates/frt-ipc/src/channel.rs:665`

**Issue.** `send_reply_final` removes the call from `active_inbound` before it encodes the frame. With a payload above 65,520 bytes, `queue_frame` returns `TooLarge`. The call is gone, so a following `send_reply_error` returns `Ok(false)` and sends nothing, and no deadline is left. The client waits without an end and loses one of its 32 slots. Through `ServiceHandle::reply_final` even the error is dropped. Two more places change the state too early: `send_stream_item` takes the credit, and `send_event` sets the latch of a coalesced event, which then is never sent again. The generated encoders limit the size, so only code that sends raw bytes reaches this.

**Evidence.** 665 `remove` → 669 `queue_frame` → 786 `TooLarge` → 678-680 `Ok(false)`. loop.rs:802 `let _ =`. Credit: 730-732. Latch: 754-757.

**Fix.** Encode and check the frame first, and change the state afterwards. Answer an oversized reply with the error `TooLarge`.

**Test.** Reply with 70,000 bytes, then call `send_reply_error`. The client must receive an error, and both sides must have 0 open calls.

**At HEAD.** Still present (crates/frt-ipc/src/channel.rs is unchanged).

### F-010 · Medium · An honest burst of large calls closes the own channel of the app

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc` / R-02
- **Location:** `crates/frt-ipc/src/channel.rs:789`

**Issue.** The limit of 1 MiB protects a service from a slow app. The code also applies it to the mode `AppToService`. There, `start_call` does not return `Busy` when the queue is full, but closes the channel. An app may have 32 open calls of 64 KiB, which is 2 MiB. If the service is busy for a moment, the socket takes about three of them and the queue sixteen. The next call closes the channel, and all open calls end with `Closed`. The app does not know which of its changes were applied, although it kept to every limit of the spec.

**Evidence.** 189-198 sets the limit for all modes except `AppToApp`. 539 allows 32 calls → 553 `queue_frame` → 790-792 `close(OutboundOverflow)` → loop.rs:1652-1661 → 1392-1398 completes all waiters with `Closed`.

**Fix.** Check the free space in `start_call`, and return `Busy` without a change of state if the frame does not fit.

**Test.** Send 32 calls of 64 KiB to a service whose handler sleeps for 200 ms. Each call must succeed or return `Busy`, and the channel must stay open.

**At HEAD.** Still present (crates/frt-ipc/src/channel.rs:787-793).

### F-011 · Medium · The UI thread is not woken when its channel closes

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ipc` / R-12, R-13
- **Location:** `crates/frt-ipc/src/loop.rs:1381`

**Issue.** `on_wake` runs only when an event arrives. A UI thread that sleeps until the callback and then uses `try_recv_event` never learns that the service has closed the channel. `try_recv_event` also returns `None` in both cases, for an empty and for a closed channel. The app keeps showing old data and does not ask the broker for a new channel.

**Evidence.** The only call of `on_wake` is 1549. `close_app_channel` (1381-1401) marks the inbox as closed without it. 1028-1030 ignores the closed flag.

**Fix.** Call `on_wake` after each close by the other side, and let `AppChannel` tell whether it is closed.

**Test.** Close the service side, and expect the callback and a closed state without a further call.

**At HEAD.** Fixed in `67ab1ae`, which wakes the app on a close and adds `AppChannel::is_closed` (crates/frt-ipc/src/loop.rs:1316, 1770-1778).

### F-012 · Medium · A dropped stream keeps its call open until the deadline

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc` / R-04
- **Location:** `crates/frt-ipc/src/loop.rs:1322`

**Issue.** `AppStream` has no `Drop`. If an app leaves a stream early without `cancel`, for example with `?` or `break`, the service is not told. The call stays open on both sides, the service keeps its query, and the items go into an inbox that nobody reads. The slot is free again only at the deadline, which is 30 s by default and can be much longer for live streams. After 32 such streams every call of the channel returns `Busy`.

**Evidence.** 1322-1329 has no `Drop`. The waiter stays in `entry.waiters` (1694-1696), and the call stays in `active_outbound` until a terminal reply (channel.rs:459-480). channel.rs:539 then returns `Busy`.

**Fix.** Send `Cancel` in `Drop` if the stream is not finished.

**Test.** Open and drop 40 streams with little credit. A unary call afterwards must succeed at once.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:1477). `crates/frt-broker/src/store_host.rs:573` sets deadlines far in the future today, so such a slot stays used for long.

### F-013 · Low · A call with a handle closes the channel of the app

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc` / R-02
- **Location:** `crates/frt-ipc/src/channel.rs:825`

**Issue.** `ChannelMode::AppToService` is documented as never sending handles, but `start_call` and `send_call_direct` accept them. The kernel or the sandbox refuses the send with `EPERM`. The state treats this like a broken socket and closes the channel. One wrong call ends all other open calls with `Closed`, and nothing tells the developer why.

**Evidence.** 528-553 and 592-600 have no check. 808 `send_raw` does not look at `allow_send_handles`, unlike socket.rs:328 → socket.rs:429 `HandlesNotAllowed` → 825-828 `close(IoError)`, and 618-621 for direct calls.

**Fix.** Refuse handles in the modes of apps with `Error::Invalid` before the state changes.

**Test.** Call with one handle on an app channel. It must return an error, and the next call must succeed.

**At HEAD.** Still present (crates/frt-ipc/src/channel.rs is unchanged).

### F-014 · Low · A failed handshake looks like an old interface version

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc` / R-13
- **Location:** `crates/frt-ipc/src/loop.rs:1264`

**Issue.** If the channel closes before the handshake, `negotiated_version` returns 0. The generated client compares this number with the version of a method. For every method or field from version 2 on, the app gets `NotSupported` instead of `Closed`. It may then switch to an old way for good, although the channel was only closed.

**Evidence.** 1264 `unwrap_or(0)` → crates/frt-ipc-gen/src/emit.rs:1045 and 1051 return `CallError::NotSupported` before `call_unary` could return `Closed` (loop.rs:1273-1275).

**Fix.** Let `negotiated_version` return a `Result`, and return `Closed` from the generated client.

**Test.** Drop the service side before the handshake, and call a method from version 2. The result must be `Closed`.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:1399).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (A handle that outlives its loop writes into a foreign file descriptor); F-002 (One flooding peer keeps the thread of the service for itself)
- `sub:frt-ipc`: F-004 (Messages that a peer sends right before it closes are lost); F-006 (A full socket between two apps closes the channel instead of returning `Busy`)
- `dom:security`: F-007 (A hostile peer app can fill the memory of the other app)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ipc`: F-008 (`AppLoop` accepts calls of its peer and never answers them); F-009 (A reply that is too large removes the call, and the client waits for ever); F-010 (An honest burst of large calls closes the own channel of the app); F-012 (A dropped stream keeps its call open until the deadline); F-013 (A call with a handle closes the channel of the app); F-014 (A failed handshake looks like an old interface version)

Nothing to do at HEAD: F-003, F-005, F-011

## 6. High-leverage tests to add

- A small model test of `ChannelState`: a duplicate and a smaller call number close the channel, 65 queued handles close it, and a `Credit` for a future call closes it. No test of this commit covers these rules of R-03, R-04 and R-07.
- A service thread with one flooding, one silent and one honest channel. It checks echo time, deadlines, commands from `ServiceHandle` and `shutdown`.
- A close at every point of a conversation, in both directions. Every completely sent frame must reach the handler or the waiter.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

The kernel behaviour behind F-004 was tried with a pair of `SOCK_SEQPACKET` sockets. After the peer had sent two messages and closed, the first read returned message 1, a send failed with `EPIPE`, and message 2 could still be read. When the peer closed with unread data in its own queue, the first read returned `ECONNRESET`, and the two messages came after it.

F-002 was measured. A hostile process and an honest one used the same `ServiceLoop` for 3 seconds, built from the code of `c3fcc81` in a copy outside of the repository. Two runs each:

- Without a flood, the longest honest call took 0.32 and 0.35 ms.

- With one thread that sends late `Cancel` frames, it took 232 and 596 ms.

- With four such threads, it took 1.9 and 2.6 s, and an honest app got only 47 and 49 calls through instead of more than 1,300.

- With one thread that sends ignored events of 64 KiB, it took 1.1 and 1.4 ms. Large frames are therefore no good way to flood.

- The code of `d656ee4` gives the same picture: 156 and 228 ms with one thread, 1.4 and 3.0 s with four.

**Not verified:**

- Nothing further.
