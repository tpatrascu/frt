# Audit of `5dce8a8` · shell: a pane that was hidden while it drew goes on later

Commit of 2027-01-01, range `5dce8a8^..5dce8a8`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The service now gives all buffers back if it throws away what an app has drawn while nobody looked. So the app can draw again after the pane returns, and the path of F-003 of `3e7d07e` is closed. A rare case remains: if a frozen app finds the old frame and the request to redraw together, its full picture is thrown away, and it does not draw another one F-001. F-001 is still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | A full picture for an old frame number is thrown away for good | `crates/frt-shell/src/service.rs:1212` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-shell` | `crates/frt-shell/src/screen.rs` (1), `crates/frt-shell/src/service.rs` (11), `crates/frt-shell/tests/protocol.rs` (54) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-003 of `3e7d07e` (High) is corrected completely, for every way that the finding names: A pane hidden mid-frame stays frozen on its small picture | Partial | F-001 | `release_all` runs in `reduce` (crates/frt-shell/src/screen.rs:1220) and for late commits (crates/frt-shell/src/service.rs:1212). One order of events still ends with the small picture |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | The message describes the cause correctly. Each buffer goes back only once, because `waits_for` is emptied |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | F-001 | `what_is_drawn_while_nobody_looks_is_given_back` in crates/frt-shell/tests/protocol.rs covers a commit before and one after the reduction. It does not use a real `RemotePane` |

## 4. Canonical findings

### F-001 · Low · A full picture for an old frame number is thrown away for good

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-shell` / R-01, R-03
- **Location:** `crates/frt-shell/src/service.rs:1212`

**Issue.** The code assumes that a commit with an old frame number was drawn before the app read `Redraw`. That is not always so.
Example: an app is busy when its `Frame` arrives, and the user switches to another tab. The broker freezes the app after at most 100 ms, with the `Frame` still unread. After five minutes the service keeps only a small picture and sends `Redraw`. When the user returns, the app reads both events in one turn. It draws everything once, with the old number. The service throws this picture away. Nothing is dirty in the app anymore, so it asks for no frame. The pane shows the picture with half the resolution until something in it changes.

**Evidence.** `turn` reads all events first (crates/frt-ui/src/remote.rs, `turn` and line 287) → `on_frame` with the old number → crates/frt-shell/src/service.rs:1212 sees `frame <= it.asked` → crates/frt-shell/src/screen.rs:798 keeps the small picture → `frame_requested()` is false at crates/frt-ui/src/remote.rs:243. The freezing is described in specs/frt_broker.md:353-355.

**Fix.** Set `open.redraw` again for each commit that is thrown away. The app then draws once more with a newer number, so this cannot repeat.

**Test.** Use a real `RemotePane`, let it not run between `Frame` and `Redraw`, then run one turn, return to the tab, and expect a picture with full resolution.

**At HEAD.** Still present (crates/frt-shell/src/service.rs:1230).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-shell`: F-001 (A full picture for an old frame number is thrown away for good)

## 6. High-leverage tests to add

- The test named in F-001.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- The event that the pane has the focus again can also cause a new frame and hide F-001. Whether it arrives in the same turn depends on time.
