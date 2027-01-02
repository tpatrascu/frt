# Audit of `bf54922` · ipc: two apps can neither close nor fill each other by accident or malice

Commit of 2027-01-01, range `bf54922^..bf54922`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium · 1 Low

Between two apps, a full socket now returns `Busy` for new calls and events, and whatever belongs to an open call waits for its turn. The receiver counts the credit of streams and limits its unread events, so a hostile app can no longer fill the memory of the other. The main points of F-006 and F-007 of `a511f2e` are corrected. Two parts stay open. An honest app that sends fast still never gets `Busy`, and its channel is closed instead F-001. `ServiceHandle::send_event` between two apps now loses the event without a sign F-002. Nothing uses channels between apps yet, so both have no effect today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | An honest app that sends fast is closed instead of getting `Busy` | `crates/frt-ipc/src/loop.rs:1926` |
| F-002 | Low | `ServiceHandle::send_event` between two apps loses events without a sign | `crates/frt-ipc/src/loop.rs:1043` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc` | `crates/frt-ipc/src/channel.rs` (90), `crates/frt-ipc/src/loop.rs` (224), `crates/frt-ipc/src/wire.rs` (17) | R-01 to R-04 |
| `sub:docs` | `specs/frt_ipc.md` (4) | R-01 to R-04 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-006 of `a511f2e` (High) is corrected completely, for every way that the finding names: A full socket between two apps closes the channel instead of returning `Busy` | Partial | F-002 | `queues_new()` separates the modes (crates/frt-ipc/src/channel.rs:43), and `send_event` returns `Busy` (channel.rs:780). One caller ignores it |
| R-02 | F-007 of `a511f2e` (High) is corrected completely, for every way that the finding names: A hostile peer app can fill the memory of the other app | Partial | F-001 | The memory is limited (`NoCredit` at channel.rs:501-504, `is_too_much` at crates/frt-ipc/src/loop.rs:1181). The honest sender that F-007 names is still closed |
| R-03 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | The credit of the client is never below that of the service, so no honest service is closed. Calls to an app close the channel in all modes (loop.rs:1932-1938), and no user sends any |
| R-04 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Partial | F-002 | The specification describes the new limits (specs/frt_ipc.md:117). plans/ipc_results.md:50 and plans/ipc_plan.md:172 still say that nothing is queued between apps. A `ServiceLoop` in the mode `AppToApp` with a full socket has no test |

## 4. Canonical findings

### F-001 · Medium · An honest app that sends fast is closed instead of getting `Busy`

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc` / R-02
- **Location:** `crates/frt-ipc/src/loop.rs:1926`

**Issue.** F-007 says that an honest sender never gets `Busy`, because a slow receiver looks fast. This is still so.
1. App A sends many events to app B, whose interface is busy for a moment.
2. The loop of B empties the socket at once into `EventInbox`. So the socket never fills, and A never gets `Busy`.
3. After 1 MiB of unread events or 64 handles, B closes the channel with `InboxFull`.
A has done nothing wrong and had no sign to send less. The specification describes the close, but gives a hostile app as its reason.

**Evidence.** crates/frt-ipc/src/loop.rs:1915-1930 (the event goes into the inbox, and the close follows), 1254-1260 (`push` only reports that there is too much), specs/frt_ipc.md:117.

**Fix.** Stop reading this channel while its inbox is full, and go on once the app has read some of it. Then the socket fills, and the sender gets `Busy`.

**Test.** Let an app send 4 MiB of events to another one that reads only after a second. The sender must see `Busy`, and after that every event must arrive.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:1915-1930).

### F-002 · Low · `ServiceHandle::send_event` between two apps loses events without a sign

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/loop.rs:1043`

**Issue.** `ChannelState::send_event` now returns `Busy` between two apps if the socket is full. The loop ignores this result for events that come from a `ServiceHandle`. The caller cannot learn that the event was dropped. For an event that is sent only once until the app reacts, such as `Changed`, nobody sends it again, so the other app keeps old data.

**Evidence.** crates/frt-ipc/src/loop.rs:1035-1044 (`let _ = ctx.send_event(..)`), crates/frt-ipc/src/channel.rs:780-782. For items of a stream, the handler learns of it through `on_unsent` (loop.rs:1031-1033).

**Fix.** Tell the handler about events that were not sent, as with `on_unsent`. Or keep a coalesced event until the socket has room.

**Test.** Fill the socket between a `ServiceLoop` in the mode `AppToApp` and its peer, call `send_event`, read everything, and expect the event or a report that it was not sent.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:1043).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ipc`: F-001 (An honest app that sends fast is closed instead of getting `Busy`); F-002 (`ServiceHandle::send_event` between two apps loses events without a sign)

## 6. High-leverage tests to add

- `reply_final` of a `ServiceLoop` in the mode `AppToApp` with a full socket. F-006 names this case, and the new tests use only `AppLoop` and `ChannelState`.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- Nothing.
