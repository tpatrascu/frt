# Audit of `12063b3` · sync y3: end all connections to others when an own address is gone

Commit of 2027-01-01, range `12063b3^..12063b3`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 1 Low

If an address of this computer that leads to others is gone, all connections to others end and begin anew. This closes the gap that `e0bf7de` had left. No automatic test covers it: with the new rule switched off, all tests still pass (F-001). And the rule also applies to addresses that no connection uses, so a temporary IPv6 address that expires cuts healthy connections for about a second (F-002, reproduced).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | No automatic test notices if the new rule is missing | `crates/frt-net/src/node.rs:527` |
| F-002 | Low | An address that nobody uses cuts all connections when it disappears | `crates/frt-net/src/addresses.rs:121` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-net` | `crates/frt-net/examples/node.rs` (8)<br>`crates/frt-net/src/addresses.rs` (8)<br>`crates/frt-net/src/node.rs` (20)<br>`crates/frt-net/src/wire.rs` (11)<br>`tests/kind/run.py` (13)<br>`tests/net/node.sh` (10) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/sync_y3_results.md` (6) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as the plan has no limit for this.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | All connections to others end if an address of this computer is gone | `sub:frt-net` | Met | F-001, F-002 | crates/frt-net/src/node.rs:840-848, :853-857 |
| R-02 | Except for the addresses of containers | `sub:frt-net` | Partial | F-002 | crates/frt-net/src/addresses.rs:121-126, with a list of names that does not know all of them |
| R-03 | Connections within this computer stay | `sub:frt-net` | Met | — | crates/frt-net/src/wire.rs:193-200 |
| R-04 | The network script also notices a connection that says nothing | `sub:frt-net` | Met | — | `goes_on` in tests/net/node.sh, with the new line `silent` of crates/frt-net/examples/node.rs |

## 4. Canonical findings

### F-001 · Medium · No automatic test notices if the new rule is missing

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-net` / R-01
- **Location:** `crates/frt-net/src/node.rs:527`

**Issue.** The only command for tests always passes `has_gone = false`, `addresses::outside` and `is_inside` have no test, and there is no planted mistake. So the whole correction can be removed by accident without a failure. The results say openly that only the measurement in `kind` shows it, but somebody has to start that by hand.

**Evidence.** node.rs:527 `give_up_without(&usable, false)`. node.rs:855 is the only place that sets it.

**Fix.** Let `Command::Have` pass the flag, test `outside` and `is_inside` with made-up interfaces, and add a planted mistake.

**Test.** Two nodes, `Have` with the address still there but `has_gone` set. The connection must end, and one within this computer must stay.

**At HEAD.** Still present (node.rs, `Command::Have`).

**Checked.** With `has_gone` set to `false` in a copy of the repository, all 100 tests of `frt-net` and 33 of 33 checks of `tests/net/node.sh` still pass.

### F-002 · Low · An address that nobody uses cuts all connections when it disappears

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-net` / R-01, R-02
- **Location:** `crates/frt-net/src/addresses.rs:121`

**Issue.** `outside` contains every address of each interface that is not virtual, also temporary, expired and link-local ones. If one of them disappears, all connections to others end, whether they used it or not:
- A temporary IPv6 address reaches its end. With privacy addresses this happens about once a day.
- The cable is unplugged while everything goes over Wi-Fi.
- An interface disappears that `is_virtual` does not know, such as `tap0`, `vmnet1`, `cali…` or `zt…`.

The connection is cut, and what was on its way may be lost. `OwnAddresses` leaves out temporary addresses on purpose ("They change every day"), so it does not change, the failures are not forgotten, and the next attempt has to wait.

**Evidence.** addresses.rs:121-126 filters only by `is_up`, `is_virtual` and loopback → node.rs:855 `has_gone` → :842 every link that is not inside → `cut`.

**Fix.** Leave out addresses that are temporary or no longer preferred, unless a path uses them. Add the missing names to `is_virtual`, and forget the failures after the service itself has ended a connection.

**Test.** A unit test for `outside` with a temporary address that disappears, and with `tap0`.

**At HEAD.** Still present.

**Checked.** Reproduced in two network namespaces: two nodes talk over IPv4. An IPv6 address of one of them, which nobody uses, expires after 15 s. The connection ends at this moment, and nothing arrives for 1.2 s. With `has_gone` switched off, it stays.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (No automatic test notices if the new rule is missing)
- `sub:frt-net`: F-002 (An address that nobody uses cuts all connections when it disappears)

## 6. High-leverage tests to add

1. An address that nobody uses is added and removed every 5 s while a large copy is on its way. The copy must arrive.
2. A connection with paths over IPv4 and IPv6 loses one of its addresses. Limit the longest silence, in `tests/net/node.sh` and not only in `kind`.

## 7. Validation results and unverified areas

This commit was audited by one independent reviewer and by the orchestrator, who both read the complete diff and the code around it. The orchestrator then checked every finding in the code. Everything was built from a clean copy of `ab2a780`, outside of the repository, without optimization. All 100 tests of `frt-net` and all 33 checks of `tests/net/node.sh` pass. F-002 was reproduced, and F-001 was confirmed with a changed copy.

**Not verified:**

- The 64 moves in `kind` with 0.1 to 3.8 s.
- Why iroh stays silent for so long after it has dropped a path.
