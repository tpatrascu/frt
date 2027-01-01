# Audit of `0f345f7` · sync y3: a test about ports waits until the port is free

Commit of 2027-01-01, range `0f345f7^..0f345f7`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The test now waits until the port is really free before it opens it again. The wait has a limit, and the next test still checks the case that the port is taken for a moment. The new check needs IPv6, which the test did not need before (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The test fails on a computer without IPv6 | `crates/frt-net/src/endpoint_tests.rs:66` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-net` | `crates/frt-net/src/endpoint_tests.rs` (10) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The test waits until the port is free, but not forever | `sub:frt-net` | Partial | F-001 | crates/frt-net/src/endpoint_tests.rs:64-72 |
| R-02 | It still checks that the same port is used again, and not one that somebody has | `sub:frt-net` | Met | — | endpoint_tests.rs:58-59, :73-74 |
| R-03 | A port that is still taken for a moment is checked by the next test | `sub:frt-net` | Met | — | `a_port_that_is_still_taken_for_a_moment_is_used_again` at :78, with `open_again` |

## 4. Canonical findings

### F-001 · Low · The test fails on a computer without IPv6

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-net` / R-01
- **Location:** `crates/frt-net/src/endpoint_tests.rs:66`

**Issue.** The port counts as free only if `::1` can be bound too. Without IPv6, as in many containers, that always fails. So the test waits for its whole time and then fails with "nobody gives it back". The service itself does not need IPv6.

**Evidence.** endpoint_tests.rs:64-67 `is_ok()` for both → :70 the limit `BUSY`. crates/frt-net/src/endpoint.rs treats the socket for IPv6 as optional.

**Fix.** Only `AddrInUse` means that the port is taken.

**Test.** The tests of `endpoint` in a network namespace with `net.ipv6.conf.all.disable_ipv6=1`.

**At HEAD.** Still present.

**Checked.** Reproduced in such a network namespace: the test fails at line 70 with "nobody gives it back".

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The test fails on a computer without IPv6)

## 6. High-leverage tests to add

The same test 100 times next to all other tests of the crate.

## 7. Validation results and unverified areas

This commit was audited by one independent reviewer and by the orchestrator, who both read the complete diff and the code around it. The orchestrator then checked every finding in the code. Everything was built from a clean copy of `ab2a780`, outside of the repository, without optimization. Both tests about ports passed 12 times in a row, and all 100 tests of `frt-net` pass.

**Not verified:**

- That the test failed in one of four runs before.
