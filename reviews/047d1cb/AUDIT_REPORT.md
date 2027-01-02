# Audit of `047d1cb` · broker: expired grants are reported even if the timer fails

Commit of 2027-01-01, range `047d1cb^..047d1cb`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The list of grants that are over and the error of the timer now come next to each other, so the list is never lost. The loop sets the timer again if the kernel refuses after a jump of the clock. Publishing grants no longer fails because of the timer, and removing an app or installing an update takes the rights from the stores also after an error. F-004 of `9549a7e` is corrected in all three ways that it names. Only the helper function has a test, and the loop and the worker have none F-001.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | No test lets the timer fail in the running broker | `crates/frt-broker/src/serve.rs:1440` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/grants.rs` (19), `crates/frt-broker/src/install.rs` (15), `crates/frt-broker/src/serve.rs` (24), `crates/frt-broker/tests/state_and_grants.rs` (36) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-004 of `9549a7e` (High) is corrected completely, for every way that the finding names: A lost expiry now leaves the app its access until the next start | Met | — | `expire_and_sync_timer` returns both (crates/frt-broker/src/grants.rs:947-964), and `timer_set` always reports the list (crates/frt-broker/src/serve.rs:1440-1452). `Publish` uses the same way (serve.rs:1897-1905). `remove_app` and `accept` go on after an error (crates/frt-broker/src/install.rs:870-892, 997-1000) |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | There is no other user of the timer (serve.rs:1153, 1435, 1449). After a refusal, the timer is set again up to three times, with the grants checked each time |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Partial | F-001 | The changed test checks that the helper returns the list next to an error (crates/frt-broker/tests/state_and_grants.rs:1575-1586). Nothing tests the loop or the worker |

## 4. Canonical findings

### F-001 · Low · No test lets the timer fail in the running broker

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker` / R-03
- **Location:** `crates/frt-broker/src/serve.rs:1440`

**Issue.** The mistake of F-004 was in the callers, which dropped the list. The changed test calls only `handle_timer_read` with a timer that fails. If `timer_set` forgets the list or stops setting the timer again, no test fails. `Publish`, `remove_app` and `accept` have no test with such an error either, although F-004 asks for it.

**Evidence.** The only failing timer is in crates/frt-broker/tests/state_and_grants.rs:1578-1582. `timer_set` is called only in crates/frt-broker/src/serve.rs:1154 and 1436.

**Fix.** Let a test replace the function that sets the timer, or inject the error in `ExpiryTimer`.

**Test.** Let setting the timer fail once with `ECANCELED` in `Publish` and once in `RequestDatabase` while a grant is due. The store must lose the rights in both cases, and the next grant must still end in time.

**At HEAD.** Still present (crates/frt-broker/src/serve.rs, `timer_set`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (No test lets the timer fail in the running broker)

## 6. High-leverage tests to add

- Nothing beyond F-001.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- That the kernel refuses only once after a jump comes from my knowledge of `timerfd_settime`. It was not tried.
