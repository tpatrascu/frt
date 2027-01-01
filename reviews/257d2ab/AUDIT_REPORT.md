# Audit of `257d2ab` · sync y3 phase E steps 2 to 6: devices connect with iroh

Commit of 2026-12-29, range `257d2ab^..257d2ab`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 1 Low

Devices connect directly over iroh with our own settings, and a length that is too large ends the connection before memory is reserved. A notice that a partner sends just before it closes could be lost (F-001), and after a change of network the port could change without anybody being told (F-002). Both were fixed in later commits. A stream of refusals still costs a hostile partner nothing (F-003).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The last message before a farewell can be thrown away | `crates/frt-net/src/node.rs:369` |
| F-002 | Medium | Opening the endpoint again can lose its port | `crates/frt-net/src/node.rs:803` |
| F-003 | Low | Zero lengths are free, unlimited and believed without a request | `crates/frt-net/src/wire.rs:251` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-net+frt-sim+frt-sync+tests-net` | `crates/frt-net/Cargo.toml` (6)<br>`crates/frt-net/examples/announce.rs` (63)<br>`crates/frt-net/examples/node.rs` (131)<br>`crates/frt-net/src/addresses.rs` (145)<br>`crates/frt-net/src/addresses_tests.rs` (123)<br>`crates/frt-net/src/announce.rs` (5)<br>`crates/frt-net/src/endpoint.rs` (234)<br>`crates/frt-net/src/endpoint_tests.rs` (160)<br>`crates/frt-net/src/lib.rs` (12)<br>`crates/frt-net/src/links.rs` (62)<br>`crates/frt-net/src/links_tests.rs` (25)<br>`crates/frt-net/src/node.rs` (890)<br>`crates/frt-net/src/node_tests.rs` (742)<br>`crates/frt-net/src/wake.rs` (180)<br>`crates/frt-net/src/wire.rs` (298)<br>`crates/frt-sim/src/net.rs` (2)<br>`crates/frt-sync/src/crypto.rs` (4)<br>`tests/net/announce.sh` (9)<br>`tests/net/node.sh` (168) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (1) | claims and pins |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/sync_y3_plan.md` (12)<br>`plans/sync_y3_results.md` (72)<br>`specs/frt_sync.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_y3_plan.md, section "9. E — iroh", as of 257d2ab^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **First: announcements.** Two programs in two network namespaces, with the settings of [D7]. If they do not find each other, or not with a longer interval, we write this small part ourselves: one signed UDP packet to a multicast address. Decide that before anything else is built on it. **Done: [we write it ourselves],** because  | `sub:frt-net+frt-sim+frt-sync+tests-net` | Met | — | crates/frt-net/src/announce.rs |
| R-02 | `node.rs`: `presets::Minimal`, `RelayMode::Disabled`, own `ALPN` (`frt/sync/1`), one more socket for each link-local IPv6 address, no `portmapper`, no report about the network, no proxy from the environment. | `sub:frt-net+frt-sim+frt-sync+tests-net` | Met | — | crates/frt-net/src/endpoint.rs:116-127, 185-202. The results name what iroh still does by itself |
| R-03 | **Only one function creates the endpoint.** A test checks its settings, and that `presets::N0` and the name `iroh.link` do not occur in our code. Another checks the enabled features with `cargo tree`. | `sub:frt-net+frt-sim+frt-sync+tests-net` | Met | — | crates/frt-net/src/endpoint_tests.rs:12, 82, 131. The exception for the mailbox is declared |
| R-04 | Announcements: every 1 s for the first 30 s after a start or a change of network, then every 30 s. **Done in step 1.** After sleep, call `Announcer::restart`. | `sub:frt-net+frt-sim+frt-sync+tests-net` | Met | — | crates/frt-net/src/node.rs:842-844 |
| R-05 | Addresses of the own contact: those of the interfaces, without Docker and other virtual ones, plus one that the user has entered. A new `Contact` only after they were stable for 5 s. | `sub:frt-net+frt-sim+frt-sync+tests-net` | Partial | F-002 | crates/frt-net/src/addresses.rs:96-105, 124-139; the port can change without need |
| R-06 | Streams as in [D4]: length, then the message. A length above `MAX_MESSAGE_BYTES` ends the connection before memory is reserved. | `sub:frt-net+frt-sim+frt-sync+tests-net` | Met | — | crates/frt-net/src/wire.rs:277-281, crates/frt-net/src/links.rs `offered`, crates/frt-net/src/node_tests.rs `a_length_that_is_too_large_ends_the_connection` |
| R-07 | Exit check: Two endpoints exchange 10,000 messages of 100 bytes to 4.5 MB while connections break at random. Each arrives complete and in order, or not at all. After killing one side, the other notices within 15 s. A partner that reads nothing costs at most its 4 MB. | `sub:frt-net+frt-sim+frt-sync+tests-net` | Partial | F-001 | Order and silence are tested. A partner that reads nothing costs 9 MB plus 2 MB instead of 4 MB (crates/frt-net/src/wire.rs:50), and the results say so |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 257d2ab^:plans/sync_y3_plan.md`) | `sub:frt-net+frt-sim+frt-sync+tests-net` | Partial | F-001 | Deviations are named, but the farewell does not hold as described |

## 4. Canonical findings

### F-001 · Medium · The last message before a farewell can be thrown away

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-net+frt-sim+frt-sync+tests-net` / R-07
- **Location:** `crates/frt-net/src/node.rs:369`

**Issue.** A device is removed. Its partner sends the notice and `LAST`, waits for "all read", and closes. The receiver confirms as soon as the notice is in the `heard` queue, not when the worker has handled it. If the worker is busy at that time, for example in `look()` or `open_again()`, both queues are ready afterwards, and `select!` picks one at random. If `Closed` comes first, the notice is dropped, although the sender believes that it was read. The device only learns of its removal at a later connection.

**Evidence.** crates/frt-net/src/wire.rs:297 (`Arrived` queued) → :254-256 (`stop(ALL_READ)`) → the sender's `close` :151-157 → crates/frt-net/src/node.rs:666-669 (`Input::Closed`) → :654-656 → crates/frt-net/src/links.rs:1115-1121 (`remove_link` releases messages in `Reading`) → `arrived` :724 finds nothing (`reading` :1309) → crates/frt-net/src/node.rs:697 removes the bytes.

All places: crates/frt-net/src/node.rs:369-370

**Fix.** Handle everything in `heard` before an `Input::Closed`.

**Test.** Hold the worker while a partner sends a notice and closes, repeat 100 times, and expect `Deliver` before `Lost` each time.

**At HEAD.** Fixed (crates/frt-net/src/node.rs:396, `hear_the_rest` :729)

**Checked.** Both queues are arms of the same `select!` (node.rs:369-370), which picks at random if both are ready. Today `hear_the_rest` handles everything that has arrived before it handles the end.

### F-002 · Medium · Opening the endpoint again can lose its port

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-net+frt-sim+frt-sync+tests-net` / R-05
- **Location:** `crates/frt-net/src/node.rs:803`

**Issue.** A cable or Wi-Fi brings a new link-local address while a partner does not answer. Closing the endpoint may take about 3 s, but it is cancelled after 1 s, so the old sockets can still have the port. `open` tries the wanted port exactly once and then takes a random one. All contacts and an address that the user has entered for the router now name a dead port. `Node::port` still returns the old one, and there is no event for the change.

**Evidence.** crates/frt-net/src/node.rs:804 (`timeout(CLOSING, ..)`, 1 s at :54) → crates/frt-net/src/endpoint.rs:163-171 (`wanted.take()` only counts in the first attempt) → crates/frt-net/src/node.rs:813. The documentation of iroh-1.7.0 `Endpoint::close` (src/endpoint.rs:1776-1796) names 3 s for failed connections, and says that sockets close only after all clones are dropped.

All places: crates/frt-net/src/node.rs:803-808

**Fix.** Let the close go on in the background, try the same port for a few seconds, and report a port that has changed.

**Test.** Open again with a partner that is frozen, and expect the same port.

**At HEAD.** Fixed (crates/frt-net/src/endpoint.rs:183 `open_again`, `Event::Port` in crates/frt-net/src/node.rs)

**Checked.** `open` tries the wanted port only in the first of five attempts (endpoint.rs:163-171). Today `open_again` keeps trying the same port for a while. The time that iroh needs to close was taken from the reviewer and not measured.

### F-003 · Low · Zero lengths are free, unlimited and believed without a request

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `security` / `sub:frt-net+frt-sim+frt-sync+tests-net` / R-06
- **Location:** `crates/frt-net/src/wire.rs:251`

**Issue.** A partner, or a stranger during an open invitation, sends a stream of zero bytes. Every four bytes become a message to the worker. The rules never hear of it, so it counts for no limit and does not end the connection. One core stays busy as long as the partner likes (a stranger: 10 s for each connection). The first zero also gives the host `Event::Refused`, although this side never asked to join.

**Evidence.** crates/frt-net/src/wire.rs:244-253 (the loop goes on after `REFUSED`) → crates/frt-net/src/node.rs:701-708 (repetitions are ignored, `links` is not told).

All places: crates/frt-net/src/wire.rs:251-253

**Fix.** Stop reading the stream after a refusal, close the connection at the second one, and only report it if this side has asked.

**Test.** 1,000,000 zeros from a listed partner end its connection, and no `Refused` appears.

**At HEAD.** Partly fixed: unasked refusals are ignored (crates/frt-net/src/links.rs:844), but the unlimited loop is still present (crates/frt-net/src/wire.rs:266)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (The last message before a farewell can be thrown away)
- `sub:frt-net+frt-sim+frt-sync+tests-net`: F-002 (Opening the endpoint again can lose its port)
- `dom:security`: F-003 (Zero lengths are free, unlimited and believed without a request)

## 6. High-leverage tests to add

1. Notice, `LAST` and close against a worker that is held up, repeated many times (finding F-001).
2. `open_again` with a frozen partner and with a changed link-local list: same port, no lost link, no entry left in `open`, `dials` or `rooms`. Today only tests/net/node.sh reaches this code, and it needs root.
3. A hostile sender on real streams: zeros, `LAST` followed by data, one byte per second after a granted length, and 8 streams that never finish. Check time, memory, and that another partner goes on.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- crates/frt-net/src/wake.rs:68: if the clock is set again between `read` and `arm`, `timerfd_settime` can answer `ECANCELED`, as I remember the kernel code. `next` would then fail, and crates/frt-net/src/node.rs:392 would switch off the detection of sleep for good. The window is microseconds, and I did not check the kernel source.
- crates/frt-net/src/node.rs:600-613: a connection that is given up inside `act` reports `Lost` at once, while `Reached` for the same connection can still be in the outer list. I found no realistic list of actions with more than 9 MB.
- Real sleep, real Wi-Fi and the extra addresses that iroh tells others: not checked, as the results also say.
