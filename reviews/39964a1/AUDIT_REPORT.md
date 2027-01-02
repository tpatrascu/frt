# Audit of `39964a1` · ipc: what was sent right before a close still arrives

Commit of 2027-01-01, range `39964a1^..39964a1`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium · 2 Low

Messages that a peer sends right before it closes now arrive, and a service that closes a channel still sends its last replies for up to one second. All five cases of F-004 of `a511f2e` are closed. The new way of closing is also used when access is taken away. So an app can still get up to 1 MiB of waiting replies and up to 64 handles after the store has confirmed the revocation F-001. The broker also relied on the old error to notice that an app is gone F-002. One case of the new test does not test what its comment says F-003. All three are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | After a revocation, waiting replies still go to the app | `crates/frt-broker/src/store_host.rs:782` |
| F-002 | Low | A grant for one use is used up although the app is gone | `crates/frt-broker/src/serve.rs:2531` |
| F-003 | Low | The slow case never fills the socket | `crates/frt-ipc/src/loop.rs:2509` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc` | `crates/frt-ipc/src/channel.rs` (33), `crates/frt-ipc/src/loop.rs` (199), `crates/frt-ipc/src/socket.rs` (7) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-004 of `a511f2e` (High) is corrected completely, for every way that the finding names: Messages that a peer sends right before it closes are lost | Met | — | Sending to a peer that is gone no longer ends the reading (crates/frt-ipc/src/channel.rs:552, 597, 806). `close_channel` keeps the rest of the queue for a while (crates/frt-ipc/src/loop.rs:565-583) |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Partial | F-001, F-002 | The message is true, but two users of the changed functions relied on the old behaviour |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Partial | F-003 | The tests fail without the correction, except for the cases with `is_slow` (crates/frt-ipc/src/loop.rs:2497-2509) |

## 4. Canonical findings

### F-001 · Medium · After a revocation, waiting replies still go to the app

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-broker` / R-02
- **Location:** `crates/frt-broker/src/store_host.rs:782`

**Issue.** `StoreService::remove` closes the channels of an app that has lost its access. It uses `close_channel`, which now keeps the replies that wait and sends them for up to one second.
1. An app asks for many rows and reads slowly, so up to 1 MiB of replies and up to 64 handles of regions wait in the store.
2. The user revokes the access. The store removes the rights, calls `close_channel` and answers `Removed`.
3. The app now reads its socket and gets everything that waited, with the handles of the regions.
Before this commit, `close` dropped the queue. The specification says that only data that the app has already read cannot be taken back. The app gets only rows that it was allowed to read before.

**Evidence.** crates/frt-broker/src/store_host.rs:775-786 (`remove`), crates/frt-ipc/src/loop.rs:565-583 (the entry moves to `closing` and only waits to send), specs/frt_broker.md:224 and 233.

**Fix.** Add a second method that closes at once and drops the queue, and use it in `remove`.

**Test.** Fill the channel of an app that does not read, send `Remove`, and then read. Only what the socket had already taken may arrive.

**At HEAD.** Still present (crates/frt-broker/src/store_host.rs:803-814, crates/frt-ipc/src/loop.rs:569-587).

### F-002 · Low · A grant for one use is used up although the app is gone

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-broker` / R-02
- **Location:** `crates/frt-broker/src/serve.rs:2531`

**Issue.** `grant_channel` treats an error of `flush_app_channel` as the sign that the app is gone, and then does not record the channel. Since this commit, sending to a peer that is gone reports success. If an app ends just before the answer of the store arrives, the broker records the channel, and a grant with `GrantUntil::Once` is over. The app never got the channel, and after a restart it is denied.

**Evidence.** crates/frt-broker/src/serve.rs:2527-2545. `flush_app_channel` (serve.rs:836-849) returns false only for an error or a closed state. `flush_to_socket` now returns `Ok` for a peer that is gone (crates/frt-ipc/src/channel.rs:806).

**Fix.** Also check `is_peer_gone()` in `grant_channel` before `record_channel`.

**Test.** Give an app a grant for one use, end the app while the answer of the store is delayed, start it again, and expect that it gets the channel.

**At HEAD.** Still present (crates/frt-broker/src/serve.rs:2559-2577).

### F-003 · Low · The slow case never fills the socket

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-ipc` / R-03
- **Location:** `crates/frt-ipc/src/loop.rs:2509`

**Issue.** The comment says that with `is_slow` the service has replies that the socket cannot take. But the test makes three replies of 60,000 bytes, and they fit into the buffer of a socket, which has at least 212,992 bytes. So the service never waits to send in this test. This was the second case of F-004, and nothing tests it.

**Evidence.** crates/frt-ipc/src/loop.rs:2497 (comment), 2509-2515 (three calls of 60,000 bytes), 2484-2492 (the service returns the same bytes).

**Fix.** Send 12 calls instead of three, as the next test does, and check that something waits before the peer closes.

**Test.** With 12 calls, all of them must be counted although the peer reads nothing and then closes.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:2581).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker`: F-001 (After a revocation, waiting replies still go to the app); F-002 (A grant for one use is used up although the app is gone)
- `dom:testing`: F-003 (The slow case never fills the socket)

## 6. High-leverage tests to add

- Nothing beyond the tests in F-001, F-002 and F-003.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- The size of the buffer in F-003 comes from `/proc/sys/net/core/wmem_default` on this computer. The test was not run.
