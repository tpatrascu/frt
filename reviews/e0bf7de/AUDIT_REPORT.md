# Audit of `e0bf7de` · sync y3: end a connection at once when its address is gone

Commit of 2027-01-01, range `e0bf7de^..e0bf7de`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium

The service ends a connection as soon as the address that it uses is gone, and the next attempt does not count as one after a failure. For connections with one path this is right, and the test shows it. A connection with a second path, for example with IPv6, is kept and can stay silent for up to 18.5 s (F-001). `12063b3` corrects this.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A connection with a second path is kept and can stay silent | `crates/frt-net/src/wire.rs:185` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-net` | `crates/frt-net/src/addresses.rs` (9)<br>`crates/frt-net/src/node.rs` (28)<br>`crates/frt-net/src/node_tests.rs` (23)<br>`crates/frt-net/src/wire.rs` (18)<br>`tests/net/node.sh` (29)<br>`tests/planted/mistakes.py` (2) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/known_issues.md` (6)<br>`plans/sync_y3_results.md` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the message of the commit and from the known issue 2 that it removes (plans/known_issues.md at e0bf7de^).

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The connections of an address end as soon as it is gone | `sub:frt-net` | Partial | F-001 | crates/frt-net/src/node.rs:832-841, :845, and crates/frt-net/src/wire.rs:181-189 |
| R-02 | The next attempt does not have to wait as after a failure | `sub:frt-net` | Met | — | `network_changed` forgets failures if the addresses that others are told have changed |
| R-03 | Connections that can still work stay | `sub:frt-net` | Met | — | crates/frt-net/src/addresses.rs:113 contains all addresses, also those of this computer alone. node_tests.rs:767 checks both |
| R-04 | The new test fails without the correction (planted mistake 44) | `sub:frt-net` | Met | — | run: `a_connection_ends_at_once_with_its_address` fails with mistake 44 and passes without it |

## 4. Canonical findings

### F-001 · Medium · A connection with a second path is kept and can stay silent

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-net` / R-01
- **Location:** `crates/frt-net/src/wire.rs:185`

**Issue.** `can_use` is satisfied if any path still has an own address. If a connection also has a path with IPv6 and only the IPv4 address disappears, it stays open. iroh can then need up to 18.5 s until something arrives again, as the author measured afterwards. So the known issue was removed although this case was still open.

**Evidence.** wire.rs:185 `paths.iter().any(..)` → `give_up_without` (node.rs:832) keeps the link. The message of `12063b3` describes the measurement.

**Fix.** Done in `12063b3`: all connections to others end if an address that leads to others is gone.

**Test.** A connection with paths over IPv4 and IPv6. Remove the IPv4 address and limit the longest silence.

**At HEAD.** Fixed in `12063b3` (node.rs:840-848).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

Nothing to do at HEAD: F-001

## 6. High-leverage tests to add

Paths over IPv4 and IPv6 at once, of which one disappears. This is the case that only the measurement in `kind` shows so far.

## 7. Validation results and unverified areas

This commit was audited by one independent reviewer and by the orchestrator, who both read the complete diff and the code around it. The orchestrator then checked every finding in the code. Everything was built from a clean copy of `ab2a780`, outside of the repository, without optimization. All 100 tests of `frt-net` pass, and `tests/net/node.sh` passes with 33 of 33 checks, among them the new case `renumbered`.

**Not verified:**

- The measured 1.2 to 2.1 s. `tests/kind` was not run.
- The silence of 18.5 s. It was taken from the message of `12063b3`.
