# Audit of `3288941` · broker: an app that floods its channel holds up nobody

Commit of 2027-01-01, range `3288941^..3288941`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The single thread of the broker now reads at most a fixed number of frames from an app, a store or the sync service before it goes on. An app that sends events is closed, because the interface of the broker has none from apps. After a process has ended, the broker still reads what was left in the socket, up to 4096 frames. F-001 of `fb0ad1e` and F-001 of `80a0a79` are both corrected. Some of the covered cases have no test F-001.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | No test freezes a hidden app that floods | `crates/frt-broker/tests/state_and_grants.rs:1838` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/serve.rs` (89), `crates/frt-broker/src/serve/sync.rs` (35), `crates/frt-broker/tests/state_and_grants.rs` (72) | R-01 to R-04 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `fb0ad1e` (High) is corrected completely, for every way that the finding names: One app that floods its channel holds the only broker thread | Met | — | `read_app` has a limit and says whether more is left (crates/frt-broker/src/serve.rs:2076-2105). Events from apps close the channel (serve.rs:2094) |
| R-02 | F-001 of `80a0a79` (High) is corrected completely, for every way that the finding names: A flooding app can hold the loop and avoid being frozen | Met | — | Deadlines and the freezing of hidden apps are handled in each round again, because no read can take the whole round (serve.rs:2076, 2126) |
| R-03 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | `MAX_LAST_FRAMES` (serve.rs:61, 2266-2268) is far above what fits into the buffer of a socket, so the last messages of an honest process are not lost. `AppChannel` has no way to send events, so no honest app is refused |
| R-04 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Partial | F-001 | `an_app_that_floods_its_channel_holds_up_nobody` (crates/frt-broker/tests/state_and_grants.rs:1838) covers other apps, the shutdown and events only |

## 4. Canonical findings

### F-001 · Low · No test freezes a hidden app that floods

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker` / R-04
- **Location:** `crates/frt-broker/tests/state_and_grants.rs:1838`

**Issue.** F-001 of `80a0a79` says that a hidden app avoids being frozen by flooding. The new test never hides the app, so this way has no test. The limits for a store and for the sync service have none either.

**Evidence.** The test checks another app, the shutdown and events from apps. `read_store` (crates/frt-broker/src/serve.rs:2126) and the last frames of stores and of the sync service (serve.rs:2267-2268) are not covered.

**Fix.** Add one test for the hidden app and one for a store that floods.

**Test.** Hide an app that floods its channel without a pause, and expect the phase `Frozen` within the usual time.

**At HEAD.** Still present (crates/frt-broker/tests/state_and_grants.rs:1840).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (No test freezes a hidden app that floods)

## 6. High-leverage tests to add

- Nothing beyond F-001.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- Nothing.
