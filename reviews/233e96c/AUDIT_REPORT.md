# Audit of `233e96c` · broker: a revocation that was not saved is saved later

Commit of 2027-01-01, range `233e96c^..233e96c`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium

If the state cannot be written, a revocation now stays in the memory of the worker. Revoking again writes the file or fails, and every other save writes it too. F-003 of `9549a7e` is corrected for callers of the broker. But the settings page ignores the error and now shows the access as gone, although the file still has it F-001. So the user does not know that they have to try again. This is still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The settings show access as revoked although it was not saved | `crates/frt-broker/src/install.rs:845` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/grants.rs` (5), `crates/frt-broker/src/install.rs` (38), `crates/frt-broker/tests/b2.rs` (40) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-003 of `9549a7e` (High) is corrected completely, for every way that the finding names: Revoking again after a failed write reports success, and the grant returns at the next start | Met | — | `finish_revoke` looks the grant up in its own state and remembers that the file is behind (crates/frt-broker/src/install.rs:824-857). A store that starts meanwhile does not get the rights back |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Partial | F-001 | The message is true. But the page of the settings relied on the state that the commit now changes after an error |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `a_revocation_that_was_not_saved_is_saved_later` (crates/frt-broker/tests/b2.rs:883) checks both ways, a store that starts in between, and the next start of the broker |

## 4. Canonical findings

### F-001 · Medium · The settings show access as revoked although it was not saved

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker` / R-02
- **Location:** `crates/frt-broker/src/install.rs:845`

**Issue.** The page of the settings drops the error of `revoke` and asks for the grants again. Its comment says that the page then shows what is true. Before this commit, a grant that could not be removed from the file stayed on the page, and the user could click again. Now it disappears.
1. The disk is full. The user revokes the access of an app in the settings.
2. Saving fails, and the broker returns an error. The page ignores it.
3. The page reads the grants from the state of the worker, where the grant is already gone. The user believes that it is done.
4. The user restarts the computer before anything else was saved. At the next start, the app has its access again.
The user cannot try again either, because the page no longer shows the grant. If a caller does try again and it works, `Shell.revoke` answers `NotFound`, because it looks at the result of the event loop, which is empty by then.

**Evidence.** crates/frt-broker/src/install.rs:844-852 (the state changes after the error), 548-555 (`grant_infos` reads this state), crates/frt-shell/src/ask.rs:175-179 (`_ = client.revoke(grant)`), crates/frt-broker/src/shell.rs:726-732 (`NotFound` for an empty result), crates/frt-broker/src/install.rs:265-276 (`revoke` returns the result of the loop).

**Fix.** Show the error on the page, and say that the access can come back after a restart. Let `revoke` return what the worker has done, and let the worker try to save again after a while and when the broker ends.

**Test.** Block the file of the state, revoke through the interface of the shell, and expect that the page shows an error. Free the file, revoke again, and expect `Ok`.

**At HEAD.** Still present (crates/frt-broker/src/install.rs:845-852, crates/frt-shell/src/ask.rs:175-179, crates/frt-broker/src/shell.rs:726-732).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker`: F-001 (The settings show access as revoked although it was not saved)

## 6. High-leverage tests to add

- Nothing beyond F-001.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Nothing was built or run.

**Not verified:**

- Nothing.
