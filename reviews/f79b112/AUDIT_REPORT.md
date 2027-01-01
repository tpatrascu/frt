# Audit of `f79b112` · server o1: room for 1,000 devices behind one router, and a reliable test of fair use

Commit of 2027-01-01, range `f79b112^..f79b112`. Line numbers refer to this commit unless noted. HEAD is `7489f99`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium · 3 Low

The main goal is reached: 1,000 devices behind one router can connect with the settings of the download, and again while their old connections are still open. But 128 connections from foreign devices in the same network still lock out the whole team (F-001), although a new test has a name that says otherwise. The test of fair use is much more reliable than before, but it still fails now and then on a busy computer, and it measures less (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | 128 foreign connections lock out the whole team behind the same router | `crates/frt-server/src/fair.rs:261` |
| F-002 | Low | The test of fair use still fails on a busy computer, and measures less than before | `crates/frt-server/tests/fair_use.rs:282` |
| F-003 | Low | The two settings for larger teams are not enough | `docs/server.md:110` |
| F-004 | Low | Nine accounts can now take all connections of the server | `crates/frt-server/src/config.rs:76` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:limits` | `crates/frt-server/src/config.rs`, `src/fair.rs`, `src/node.rs`, `tests/large_team.rs` (new), `docs/server.md` | R-01 to R-04 |
| `sub:fair-use-test` | `crates/frt-server/tests/fair_use.rs`, `tests/operation.rs`, `tests/program/mod.rs` (new) | R-05, R-06 |
| `sub:docs` | `plans/server_o1_plan.md`, `plans/server_o1_results.md` | R-07 |

All ten files together: +580 −342.

## 3. Requirement compliance matrix

Source: `plans/server_o1_plan.md`, `plans/server_o1_results.md` and the message of the commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | 1,000 devices behind one address can connect, and again while the old connections are still open | `sub:limits` | Met | F-004 | `config.rs:76`, `:87`, and `tests/large_team.rs:66` |
| R-02 | One address may open 50 connections per second | `sub:limits` | Met | F-003 | `config.rs:85-86`. Enough for 1,000 devices, not for the larger teams of the documentation |
| R-03 | Devices on no list: at most 128 for each address, so that one cannot take all 256 places | `sub:limits` | Partial | F-001 | `fair.rs:261-265`. The limit works, but it also refuses the devices that are on a list |
| R-04 | The settings of the download are enough for a full space | `sub:limits` | Met | — | `tests/large_team.rs` uses them |
| R-05 | The test of fair use no longer fails because of other programs | `sub:fair-use-test` | Partial | F-002 | 16 of 18 runs pass, see section 7 |
| R-06 | The limit is still 10% | `sub:fair-use-test` | Partial | F-002 | the number is the same, but it now measures less |
| R-07 | Plan and results say what was changed | `sub:docs` | Met | — | `plans/server_o1_results.md:110-131` |

## 4. Canonical findings

### F-001 · Medium · 128 foreign connections lock out the whole team behind the same router

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:limits` / R-03
- **Location:** `crates/frt-server/src/fair.rs:261`

**Issue.** The server knows only after the handshake whether a device is on a list. But it refuses before that, as soon as 128 connections from this address have shown no known key. So the limit for strangers also refuses every device of the team.

1. A team sits behind one router. Somebody else in the same network, for example a guest or a program on one computer, opens 128 connections with random keys and keeps them open.
2. A device of the team connects again, after sleep or an update of the server.
3. `try_accept_ip` returns `IpCapReached`, and the server refuses it. This goes on for as long as the 128 connections stay. They have no time limit, and the server itself keeps them alive.

It may not even need an attacker. A device stays a stranger until its next connection, also if it is put on a list meanwhile (`node.rs:297-303`). If 128 devices of a new team connect before the owner has registered the list, the owner behind the same router cannot register it anymore.

This was possible before, too, because the limit of 128 counted for everybody. But this commit wants to separate the two, and its test is called `strangers_cannot_take_the_connections_of_a_team_behind_the_same_router`. It only checks that the third stranger is refused, and not that a device of the team still gets in.

**Evidence.** My test with a real server and the default limits: without strangers, Bob connects. With 128 of them, he gets "the server refused to accept a new connection", also after 90 seconds, and the server still has all 128 connections.

**Fix.** Refuse strangers after the handshake, when the key is known, and not everybody before it. Limit only handshakes that are not finished, with a short time limit, and ask for `Incoming::retry` if there are many from one address. End the connection of a stranger after a minute without an accepted `Register`, and call `registered()` when a list is accepted.

**Test.** 128 strangers stay connected, and a device of the list connects from the same address. It must get in.

**At HEAD.** Still present.

### F-002 · Low · The test of fair use still fails on a busy computer, and measures less than before

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:fair-use-test` / R-05, R-06
- **Location:** `crates/frt-server/tests/fair_use.rs:282`, `crates/frt-server/tests/fair_use.rs:297`

**Issue.** The test has two checks that depend on how busy the computer is:

- **Line 297, the limit of 10%.** With a program on each of the 14 processors, one of three runs failed with +11.8%. With such a load, one call takes 3 to 4 ms instead of 1.2, so the middle value moves more by chance.
- **Line 282, whether the flood uses up its share.** Each of the eight tasks must have been refused at least once. In my first run, while another program was testing a server as well, this was not the case for one of them.

The new comparison also leaves something out. B is compared with itself while the same flood goes to a second server on the same computer. So everything that the flood costs in processor time and disk is subtracted. If a refused call became ten times as expensive for the server, this test would not notice it. It only finds cases in which B waits for A inside the server, such as a lock or a queue. This is what the planted mistake checks. The results say that the rest remains for phase G, but the plan's limit of 10% is not fully checked until then.

**Evidence.** The 18 runs in section 7. The results report 15 runs without a failure, also with all processors busy, from -7.4% to +5.7%.

**Fix.** If a run is above the limit, measure again, and fail only if it stays there. Check the share for all tasks of a server together, and not for each. For the cost of the flood, count the processor time of the server process for each refused call, which does not depend on other programs.

**Test.** Ten runs with all processors busy must pass, and the planted mistake must still be found in each run.

**At HEAD.** Still present.

### F-003 · Low · The two settings for larger teams are not enough

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:limits` / R-02
- **Location:** `docs/server.md:110`

**Issue.** The page names two lines for several large teams behind one router, or for one account with more than 1,000 devices. Both raise the number of open connections. The 50 new connections per second stay. After an update, 2,000 devices come back within 30 seconds, which is 67 per second. The 100 that may come at once are used up after about 6 seconds, and from then on about 17 per second are refused, 400 in all.

**Evidence.** 100 + 50 per second against 67 per second, with `new_conns_per_ip_sec` and `new_conns_per_ip_burst` (`config.rs:85-86`) and `MAX_RECONNECT_PAUSE_MS` (`crates/frt-box/src/lib.rs:37`). `fair_use_new_conns_per_ip_sec` exists (`config.rs:330`), but the page does not name it. The number that may come at once cannot be set. This was calculated and not run.

**Fix.** Add the third line to the page, or compute the speed from the number of connections.

**Test.** `tests/large_team.rs` with 2,000 devices and the lines of the page.

**At HEAD.** Still present.

### F-004 · Low · Nine accounts can now take all connections of the server

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `perf` / `sub:limits` / R-01
- **Location:** `crates/frt-server/src/config.rs:76`

**Issue.** One account may have 2,000 connections, and the server 16,384 (`config.rs:89`). Before, 64 accounts were needed to use them all, now it is nine. With about 0.13 MB for each connection, that is about 2 GB of memory, on a computer that the page calls "small". The service has no limit for its memory.

**Evidence.** The numbers are from `plans/server_o1_results.md:122`: 257 MB for 2,000 connections, in a debug build. `server.service` has no `MemoryMax`.

**Fix.** Say on the page how much memory several large teams need, and derive `max_total_connections` from the memory of the computer, or make it a setting.

**Test.** Nine accounts with all their connections, and then a device of a tenth one.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (128 foreign connections lock out the whole team behind the same router)
- `dom:testing`: F-002 (The test of fair use still fails on a busy computer, and measures less than before)
- `sub:limits`: F-003 (The two settings for larger teams are not enough)
- `dom:concurrency-perf`: F-004 (Nine accounts can now take all connections of the server)

## 6. High-leverage tests to add

1. **A device of the team against 128 strangers (F-001),** with a real server.
2. **2,000 devices with the settings of the page (F-003).**
3. **The cost of a flood for others (F-002):** the same flood from another computer, without comparing it to itself.

## 7. Validation results and unverified areas

This commit was audited directly by the orchestrator. The moved test code (`tests/program/mod.rs`) was compared with the old one line by line: only visibility and one comment have changed. My first suspicion, that a single device could now use up all connections of its account, is wrong: the server keeps at most four for each key (`node.rs:101-107`).

The checks ran with the code of `7489f99`, which changes only documents after this commit.

| Check | Result |
| --- | --- |
| `cargo clippy` for `frt-server` and `frt-box`, and `cargo fmt --check` | clean |
| `tests/large_team.rs` | passes: 1,000 devices have one change after 1.9 s. 165 MB with 1,000 connections, 254 MB with 2,000 |
| `tests/operation.rs`, `tests/server_protocol.rs`, `tests/crash_200_kills.rs` and `--lib` | 4, 6, 1 and 14 pass |
| My test for F-001 | shows what the finding says |

**The test of fair use, 18 runs.** The change is the time of B compared with the same flood against another server.

| Situation | Runs | Failed | Change |
| --- | --- | --- | --- |
| First run, while another program was testing a server | 1 | 1 (line 282) | not measured |
| Alone | 6 | 0 | -2.7% to +2.1% |
| Four at once | 8 | 0 | -1.7% to +2.5% |
| All 14 processors busy | 3 | 1 (line 297) | -2.6% to +11.8% |

**Not verified:**

- How much a flood slows down others on a server of its own, with the clients on other computers. The results leave it for phase G.
- Why one task was never refused in the first run. Its numbers were not kept.
- Whether other routers and real handshakes over slow lines come near 128 unfinished ones at once.
