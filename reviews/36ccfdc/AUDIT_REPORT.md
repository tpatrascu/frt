# Audit of `36ccfdc` · ui u1 implement phase F: 2000 random ui-runs, expanded bwrap sandbox test and 16/16 planted mistakes

Commit of 2026-12-26, range `36ccfdc^..36ccfdc`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 2 Medium

The commit adds random runs of the user interface to `frt-sim`, extends the sandbox test, and repairs one error of `FrameDriver` that the runs have found.
The sandbox test is good. The random runs compare the `LiveTable` with the model, but never what the elements of a row show (F-001), and important cases never occur (F-003). So they cannot find most of the errors of `b1a8e58` and `cb4209b`. The repair of the pointer events only marks a small patch and covers only some cases (F-002).
All three findings are still open today, F-002 in part.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Random runs never check what the rows show on the screen | `crates/frt-sim/src/ui.rs:409` |
| F-002 | Medium | Repair for pointer events misses lists, old places and wide elements | `crates/frt-ui/src/frame.rs:853` |
| F-003 | Medium | Random runs never delete rows, scroll by pixels or see an error | `crates/frt-sim/src/ui.rs:568` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+glue+frt-ui` | `crates/frt-sim/Cargo.toml` (3)<br>`crates/frt-sim/src/main.rs` (12)<br>`crates/frt-sim/src/ui.rs` (1146)<br>`Cargo.toml` (1)<br>`crates/frt-ui/src/frame.rs` (30)<br>`crates/frt-ui/tests/sandbox.rs` (303)<br>`crates/frt-ui/tests/toolkit.rs` (10) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "10. F — Prove that it holds", as of 36ccfdc^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) visible rows and their properties equal the reference `BTreeMap` at `Bundle.version`, | `sub:frt-sim+glue+frt-ui` | Missing | F-001 | crates/frt-sim/src/ui.rs:409-433 reads the values from the `LiveTable`, not from the elements |
| R-02 | (step 1) list count equals the count label on every frame, | `sub:frt-sim+glue+frt-ui` | Partial | F-003 | The real label is compared with the list (crates/frt-sim/src/ui.rs:359-380), but not after every frame |
| R-03 | (step 1) off-screen-only frames produce `None` (0 layout, 0 paint, 0 `LayerCommit`), | `sub:frt-sim+glue+frt-ui` | Partial | F-003 | crates/frt-sim/src/ui.rs:574-616 checks it for rows without a widget. Rows of the reserve never occur |
| R-04 | (step 1) scroll anchor stays pinned across inserts above, | `sub:frt-sim+glue+frt-ui` | Partial | F-003 | crates/frt-sim/src/ui.rs:734-806 compares keys and offsets before and after the insert. The list is always at a whole row there |
| R-05 | (step 1) focused row widget survives scrolling away and back. | `sub:frt-sim+glue+frt-ui` | Met | — | crates/frt-sim/src/ui.rs:823-890 checks the widget and the focus |
| R-06 | **Sandbox test (`tests/sandbox.rs`).** Runs the full headless toolkit (`MasonryHost` + `KeyedList` + `vello_cpu` + IME) inside minimal `bwrap` (no `/etc/fonts`, no `/usr/share/fonts`, no `/proc`, no `/home`, no GPU). | `sub:frt-sim+glue+frt-ui` | Met | — | crates/frt-ui/tests/sandbox.rs:312-329 checks that fonts, `/proc` and `/home` are missing, and the hashes are compared with a run outside of the sandbox |
| R-07 | **Planted mistakes.** Build each into an isolated copy with its own `CARGO_TARGET_DIR` (plus an unaltered control copy). Every one must fail the tests or random runs: \| # \| Mistake \| \| --- \| --- \| \| 1 \| Skip old-vs-new value equality check before calling Masonry widget mutators \| \| 2 \| Call `RenderRoot::redraw()` even when no vi | `sub:frt-sim+glue+frt-ui` | Unverified | — | The commit has no script, patch or log for the 16 mistakes. `d570f82` adds a table to plans/ui_u1_results.md that names the test for each of them |
| R-08 | Exit check: All 2,000 `ui-runs`, `tests/ime.rs`, `tests/toolkit.rs` and `tests/sandbox.rs` pass. All 16 planted mistakes are caught, and the unaltered control copy has zero findings. | `sub:frt-sim+glue+frt-ui` | Unverified | — | I run nothing. Only the message of the commit and the later results document say that all runs pass |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 36ccfdc^:plans/ui_u1_plan.md`) | `sub:frt-sim+glue+frt-ui` | Met | — | The commit changes neither the plan nor the specs. The results document came later with `d570f82` |

## 4. Canonical findings

### F-001 · High · Random runs never check what the rows show on the screen

- **Severity / Confidence / Category / Slice / Req:** High / high / `test-gap` / `sub:frt-sim+glue+frt-ui` / R-01
- **Location:** `crates/frt-sim/src/ui.rs:409`

**Issue.** The plan demands that the visible rows and their properties equal the reference. The check takes the keys from the list, but it reads the values with `live.get` from the `LiveTable` and compares them with the model. It never reads a checkbox, a title, a badge or a pixel. A reused row with the title of another row, a binding that never runs or an old hover passes all 2,000 runs.
The check also does not compute which rows have to be visible. A list without any row passes as well. Only the checkbox of a clicked row is checked indirectly, through its command.

**Evidence.** crates/frt-sim/src/ui.rs:409-433. A change of a visible row does not even need a commit to pass (crates/frt-sim/src/ui.rs:721-731).

**Fix.** Compute the expected keys and places from the model and the scroll offset. Compare checkbox, title, due date and badge of every visible row with the model. Compare the pixels with a full redraw from time to time.

**Test.** Plant a mistake that skips the bindings of a reused row. `ui-runs` has to fail.

**At HEAD.** Still present (crates/frt-sim/src/ui.rs:394-434).

### F-002 · Medium · Repair for pointer events misses lists, old places and wide elements

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+glue+frt-ui` / -
- **Location:** `crates/frt-ui/src/frame.rs:853`

**Issue.** The new block marks a place as dirty if a pointer event makes Masonry ask for a redraw. It marks too little:
- `Move` never sets `resolved_hit`. A hover over a list marks the base layer, where the list is not drawn. So the hover of a row never appears, and the one after a click stays.
- Without a row, only 64 x 64 points around the pointer are marked. A wide button gets its new border only in this patch. An element that the pointer has left quickly keeps its hover.
- If a redraw was already asked for, nothing is marked. The second move in a frame is lost. The same happens to a mapped click, because its additional move already asks for a redraw.
- `Leave` has no position. The hover at the edge of the pane stays after the pointer has left the pane.

**Evidence.** crates/frt-ui/src/frame.rs:849-881. Only the branches for `Down` and `Up` set `resolved_hit` (crates/frt-ui/src/frame.rs:800, 834). crates/frt-ui/src/layer.rs:294-311 drops rects outside of the base layer.

**Fix.** Compare hover, press and focus before and after the event, and mark the boxes of all elements that differ in the layer that shows them.

**Test.** Click the checkbox of a row, move the pointer away in two steps within one frame, and let it leave the pane. The buffers have to equal a full redraw after each frame.

**At HEAD.** Partly fixed in `3f85235` (lists are marked too, crates/frt-ui/src/frame.rs:1318-1325). The patch of 64 x 64 points, the condition `!was_dirty` and the missing `Leave` are still there (crates/frt-ui/src/frame.rs:984-992).

### F-003 · Medium · Random runs never delete rows, scroll by pixels or see an error

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+glue+frt-ui` / R-02, R-03, R-04
- **Location:** `crates/frt-sim/src/ui.rs:568`

**Issue.** The runs leave out the cases in which the errors of the phases C to E are:
- No row is ever deleted. So the anchor and the focused row never vanish.
- Every scroll goes to a whole row, and the old clicks only follow a scroll by two rows. The error with partly hidden rows (F-001 of `b1a8e58`) cannot appear.
- Changes outside of the visible part only use rows without a widget, never rows of the reserve.
- Many commits at once only change the first row or add rows.
- There is no large update with a worker, no `Reset`, no wrong part and no overlay.
- The plan demands the checks after every frame. They do not run after clicks, text input and the switch of the screen reader, and not after the frames in the middle of a step.

**Evidence.** crates/frt-sim/src/ui.rs:576-580, 654, 739, 811, 852, 895, 916. Steps without a check end at 967, 1119 and 1141. Frames without a check are at 740-747, 853-860 and 1049-1057.

**Fix.** Put `on_frame` and the checks into one function that every step uses. Add deletes, scrolls by random pixels, changes in the reserve, errors, a worker and overlays.

**Test.** Plant the error of F-001 of `b1a8e58` again. `ui-runs` has to find it.

**At HEAD.** Still present (crates/frt-sim/src/ui.rs:804, 876, 917, 940, 960 and 981 only scroll to rows, and no step deletes a row).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:testing`: F-001 (Random runs never check what the rows show on the screen)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ui`: F-002 (Repair for pointer events misses lists, old places and wide elements)
- `dom:testing`: F-003 (Random runs never delete rows, scroll by pixels or see an error)

## 6. High-leverage tests to add

- After every step, compare the elements of all visible rows with the model, and the pixels of all layers with a fresh full draw.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

The third error of F-002, the element that the pointer has left, was reproduced with the code of `d656ee4`. The numbers are in the report of `cb4209b`, for the finding about hover and focus.

**Not verified:**

- The 2,000 runs and the 16 planted mistakes. I may not run anything, and the repository has no log of them.
- The sandbox test does not check directly that there is no graphics device. `/dev` only contains `null` there, so none can be reached.
