# Audit of `ab2a780` · sync y3: announcements of strangers no longer wake up the service

Commit of 2027-01-01, range `ab2a780^..ab2a780`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 4 Low

A filter in the kernel now drops announcements of strangers, and the service notices changes of the network without a clock that runs every 15 s. The filter is right, and all checks after it are still there. If the kernel refuses a new filter, the old one stays, and new partners are not heard (F-001, reproduced with the limit of older kernels). The new watcher of the network has no test (F-002), gives up silently after an error (F-003), and reacts to messages that change nothing (F-004).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | If the kernel refuses a new filter, new partners are not heard | `crates/frt-net/src/announce.rs:285` |
| F-002 | Low | The new watcher of the network has no test | `crates/frt-net/src/network.rs:94` |
| F-003 | Low | After an error, changes of the network are never noticed again | `crates/frt-net/src/network.rs:104` |
| F-004 | Low | Messages that change nothing cause a look at all interfaces, twice | `crates/frt-net/src/network.rs:99` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-net` | `crates/frt-net/Cargo.toml` (1)<br>`crates/frt-net/src/announce.rs` (63)<br>`crates/frt-net/src/announce_tests.rs` (44)<br>`crates/frt-net/src/lib.rs` (1)<br>`crates/frt-net/src/network.rs` (148)<br>`crates/frt-net/src/node.rs` (10) | R-01, R-02, R-03, R-04, R-05 |
| `sub:tests` | `crates/frt-broker/tests/sync.rs` (7)<br>`tests/kind/run.py` (12)<br>`tests/planted/mistakes.py` (2) | R-06 |
| `sub:docs` (low risk) | `Cargo.lock` (1)<br>`plans/known_issues.md` (10)<br>`plans/sync_y3_results.md` (11) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the message of the commit and from the known issue 4 that it changes (plans/known_issues.md at ab2a780^).

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The kernel lets only announcements of partners through | `sub:frt-net` | Met | — | crates/frt-net/src/announce.rs:248-278. Offset 17 is the first byte of the key, with the byte order of the kernel. Packets that are too short are dropped |
| R-02 | The filter follows when partners change | `sub:frt-net` | Partial | F-001 | announce.rs:529, :577 |
| R-03 | Everything that gets through is still checked | `sub:frt-net` | Met | — | whole key, network, rate and signature, as before |
| R-04 | The service notices changes of the network without the monitor of `netwatch` | `sub:frt-net` | Partial | F-002, F-003, F-004 | crates/frt-net/src/network.rs:94-119, with the same groups of messages as `netwatch` |
| R-05 | The new test fails without the filter (planted mistake 45) | `sub:frt-net` | Met | — | run: `the_kernel_drops_announcements_of_strangers` fails with mistake 45 and passes without it |
| R-06 | The energy test runs with announcements, and the measurement in `kind` also runs next to strangers | `sub:tests` | Met | — | crates/frt-broker/tests/sync.rs:490-505, tests/kind/run.py `rest`. The limit of 30 wakeups per minute can still be exceeded, which stays a known issue |

## 4. Canonical findings

### F-001 · Low · If the kernel refuses a new filter, new partners are not heard

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-net` / R-02
- **Location:** `crates/frt-net/src/announce.rs:285`

**Issue.** The comment says that it also works without the filter. That is true for a new socket. But if an existing filter cannot be replaced, the old one stays and drops the announcements of all partners that were added later. The error is ignored, so nobody hears of it.
The kernel refuses a filter if the memory for options of a socket is used up (`net.core.optmem_max`), and the old one counts too. With 20 KB, the value of kernels before about 6.8, a filter for 350 devices could be replaced by one of the same size, and one for 400 could not. With the 128 KB of this computer, 2,000 devices still worked.

**Evidence.** announce.rs:284-287 `let _ = match filter(known) { Some(program) => socket.attach_filter(&program), .. }`.

**Fix.** If attaching fails, detach the old filter.

**Test.** With a low `optmem_max`: a filter for A, then one for A, B and many others. An announcement of B must arrive.

**At HEAD.** Still present.

**Checked.** Reproduced in a network namespace with `optmem_max` of 20,480: with 802 partners, the one that was added last is not heard. With 702 and a small old filter, it is.

### F-002 · Low · The new watcher of the network has no test

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-net` / R-04
- **Location:** `crates/frt-net/src/network.rs:94`

**Issue.** `network.rs` replaces a library with 148 lines of our own, with `unsafe` code and its own treatment of errors. Nothing tests it directly, and there is no planted mistake. The test of the filter uses only IPv4 within this computer.

**Evidence.** No file with tests belongs to `network.rs`. Only `tests/net/node.sh` runs it, and somebody has to start that by hand.

**Fix.** Tests in a network namespace for a new address, a new route, and more messages than fit. Repeat the test of the filter with `::1`.

**Test.** See the fix.

**At HEAD.** Still present.

### F-003 · Low · After an error, changes of the network are never noticed again

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-net` / R-04
- **Location:** `crates/frt-net/src/network.rs:104`

**Issue.** If reading fails with anything but a full buffer, `watch` ends. Both the node and the announcer then go on without it, until the service starts again. Nobody is told, although an error at the start is reported. Without this watcher, ending a connection at once (`e0bf7de`, `12063b3`) does not work anymore. The monitor of `netwatch` opened its socket again after such an error.

**Evidence.** network.rs:104 and :109 `return` → `next` gives `None` → crates/frt-net/src/node.rs:416 and announce.rs:570 `changes = None`. `netwatch` 0.20.3, `netmon/linux.rs`, `RouteMonitor::new`: a loop with a pause of 1 to 30 s.

**Fix.** Open the socket again after a pause, look at the state once, and report the error.

**Test.** Close the socket from outside, or let `recv` fail once. The next change must still be noticed.

**At HEAD.** Still present.

### F-004 · Low · Messages that change nothing cause a look at all interfaces, twice

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `perf` / `sub:frt-net` / R-04
- **Location:** `crates/frt-net/src/network.rs:99`

**Issue.** Each message leads to a wait of 250 ms and a complete look at all interfaces, once in the node and once in the announcer. A router that renews IPv6 addresses causes such a message each time, although nothing is new. `netwatch` ignored addresses that it already knew. This costs wakeups, which this commit wants to save. The network in `kind` probably has no such router, so the measurement does not show it.

**Evidence.** network.rs:99-111: any message → `sleep(SETTLE)` → `State::new()`. Two watchers: node.rs `run` and announce.rs `run`. `netwatch` 0.20.3, `netmon/linux.rs`: `addr_cache`.

**Fix.** Read the messages and ignore addresses that are known, or share one watcher.

**Test.** Count wakeups while the same address is renewed every few seconds.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-net`: F-001 (If the kernel refuses a new filter, new partners are not heard); F-003 (After an error, changes of the network are never noticed again)
- `dom:testing`: F-002 (The new watcher of the network has no test)
- `dom:concurrency-perf`: F-004 (Messages that change nothing cause a look at all interfaces, twice)

## 6. High-leverage tests to add

1. The filter is replaced while `optmem_max` is low (F-001).
2. 10,000 changes of routes within a second. The service must notice the last one and need little time.
3. A stranger sends 1,000 announcements per second with the key of a partner and a wrong signature. Measure the wakeups, and whether the real partner is still found.

## 7. Validation results and unverified areas

This commit was audited by one independent reviewer and by the orchestrator, who both read the complete diff and the code around it. The orchestrator then checked every finding in the code. Everything was built from a clean copy of `ab2a780`, outside of the repository, without optimization. All 100 tests of `frt-net` and all 33 checks of `tests/net/node.sh` pass. F-001 was reproduced. Of the tests in `sync` of `frt-broker`, 16 passed, and the 2 slow ones were not run. `a_service_that_was_taken_over_cannot_start_stores_all_the_time` failed without optimization in 13 of 14 runs, mostly with "no answer within 5s". On the state before these nine commits (`9336009`) it failed in 5 of 10 runs. Built again with optimization, it passed 6 of 6 times at `ab2a780`.

Its cause is older than this commit: `read_sync` (crates/frt-broker/src/serve/sync.rs:351) reads from the service until nothing is left, without a limit. During a failing run, this thread of the broker used a whole processor for it. This is F-010 in the report of `5f38a7e`, which said that it had not been measured. It is not counted again here. The commits since then changed neither this loop nor the hostile service of the test.

**Not verified:**

- All measured wakeups, and the energy test of 12 minutes. By the results, it ran before the filter was added.
- F-004 with a real router.
- Why the test fails more often at `ab2a780` than at `9336009` without optimization (13 of 14 and 5 of 10). It can be chance, as the numbers are small.
