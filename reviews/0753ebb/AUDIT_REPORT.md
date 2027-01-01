# Audit of `0753ebb` · ui u2: apps ask for changes before the frame begins

Commit of 2026-12-30, range `0753ebb^..0753ebb`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

Apps now ask the store when they hear of a change, and not when the frame begins. There is one question for each frame, and another one after it, so no change is lost. This is tested in three places. Only a pane that was hidden shows old rows for one more frame (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | A pane that returns first shows rows from when it was hidden | `crates/frt-ui/src/remote.rs:210` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:glue-bundle` | `crates/frt-app/examples/channel_times.rs` (15)<br>`crates/frt-app/src/live.rs` (51)<br>`crates/frt-app/tests/remote.rs` (63)<br>`crates/frt-shell/tests/frames.rs` (60)<br>`crates/frt-sim/src/ui.rs` (26)<br>`crates/frt-ui/src/frame.rs` (38)<br>`crates/frt-ui/src/remote.rs` (2)<br>`crates/frt-ui/tests/toolkit.rs` (4)<br>`crates/frt/src/pane.rs` (13)<br>`crates/frt/src/windows.rs` (7) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/app_a2_results.md` (2)<br>`plans/implementation_order.md` (2)<br>`plans/ui_u2_plan.md` (2)<br>`plans/ui_u2_results.md` (37)<br>`specs/frt_app.md` (2)<br>`specs/frt_design_v1.md` (8)<br>`specs/frt_ui.md` (10) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `Take` is sent together with the request for a frame, once per frame | `sub:glue-bundle` | Met | — | crates/frt-ui/src/remote.rs:210, crates/frt-app/src/live.rs, `ask`: nothing is sent while a question or an answer is open |
| R-02 | A change after the question is not lost | `sub:glue-bundle` | Met | — | `turn` asks again after each frame; `what_changes_after_the_question_is_in_the_frame_after_the_next` |
| R-03 | Batches go back to the store | `sub:glue-bundle` | Met | — | `ask` hands over `take_released`, and the next `Take` carries them |
| R-04 | A frame shows the newest rows that can be there | `sub:glue-bundle` | Partial | F-001 | not after a pane was hidden |

## 4. Canonical findings

### F-001 · Low · A pane that returns first shows rows from when it was hidden

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:glue-bundle` / R-04
- **Location:** `crates/frt-ui/src/remote.rs:210`

**Issue.** A pane in a hidden tab hears of a change and asks at once. It gets no frame, so the answer waits. When the tab returns an hour later, its first new picture shows the rows of an hour ago, and only the second one the present rows. Before this commit, the question was sent when the frame began, and the first picture was up to date. The batches of the old answer also stay in shared memory for this time.

**Evidence.** `turn` → `driver.ask` without a look at whether the pane is visible → `LiveQueries::ask` sends `Take` → `arrived` stays → the next `take` returns this old bundle first

**Fix.** Do not ask while the pane is hidden. Ask when it becomes visible.

**Test.** Hide a pane, change a row twice with a pause between, show it again, and look at the first picture.

**At HEAD.** The call is still there (crates/frt-ui/src/remote.rs:242).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:glue-bundle`: F-001 (A pane that returns first shows rows from when it was hidden)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by the orchestrator alone: the complete diff of the code, and the code that calls it or that it calls. Nothing was built or tested.

**Not verified:**

- The measured times, 0.07 ms instead of 0.28 ms.
- That a hidden pane is not given a frame was taken from the specification (specs/frt_ui.md, section 4.7), and not traced through the service.
