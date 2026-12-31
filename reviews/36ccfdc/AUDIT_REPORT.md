# Audit of `36ccfdc` · ui u1 implement phase F: 2000 random ui-runs, expanded bwrap sandbox test and 16/16 planted mistakes

Commit of 2026-12-26, range `36ccfdc^..36ccfdc`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 1 Medium, 1 Low

The commit adds 2,000 random runs of the interface and extends the test of the sandbox.

The random runs compare the state of the widgets with itself, but never with the rows of the model (F-001). The mistakes found in phases B to E therefore pass all 2,000 runs. The list of the 16 planted mistakes is only in the message of the commit.
A
B
C

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Random runs never compare the displayed rows with the model | `crates/frt-sim/src/ui.rs:409` |
| F-002 | Medium | Pointer repaint fix misses lists and the old hover place | `crates/frt-ui/src/frame.rs:850` |
| F-003 | Low | Random scrolls and stale clicks use only whole rows | `crates/frt-sim/src/ui.rs:739` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+glue+frt-ui` | `crates/frt-sim/Cargo.toml` (3)<br>`crates/frt-sim/src/main.rs` (12)<br>`crates/frt-sim/src/ui.rs` (1146)<br>`Cargo.toml` (1)<br>`crates/frt-ui/src/frame.rs` (30)<br>`crates/frt-ui/tests/sandbox.rs` (303)<br>`crates/frt-ui/tests/toolkit.rs` (10) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "10. F — Prove that it holds", as of 36ccfdc^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) visible rows and their properties equal the reference `BTreeMap` at `Bundle.version`, | `sub:frt-sim+glue+frt-ui` | Partial | F-001 | crates/frt-sim/src/ui.rs:393-433 |
| R-02 | (step 1) list count equals the count label on every frame, | `sub:frt-sim+glue+frt-ui` | Met | — | crates/frt-sim/src/ui.rs:359-380 reads the real label |
| R-03 | (step 1) off-screen-only frames produce `None` (0 layout, 0 paint, 0 `LayerCommit`), | `sub:frt-sim+glue+frt-ui` | Partial | — | crates/frt-sim/src/ui.rs:576-579 only picks the last row without a widget; overscan rows and rows above are never tried |
| R-04 | (step 1) scroll anchor stays pinned across inserts above, | `sub:frt-sim+glue+frt-ui` | Partial | — | crates/frt-sim/src/ui.rs:735-803; always whole-row offsets, so the pixel part of the anchor is 0 |
| R-05 | (step 1) focused row widget survives scrolling away and back. | `sub:frt-sim+glue+frt-ui` | Met | — | crates/frt-sim/src/ui.rs:823-889 |
| R-06 | **Sandbox test (`tests/sandbox.rs`).** Runs the full headless toolkit (`MasonryHost` + `KeyedList` + `vello_cpu` + IME) inside minimal `bwrap` (no `/etc/fonts`, no `/usr/share/fonts`, no `/proc`, no `/home`, no GPU). | `sub:frt-sim+glue+frt-ui` | Met | — | sandbox.rs:312-329, 367-463 |
| R-07 | **Planted mistakes.** Build each into an isolated copy with its own `CARGO_TARGET_DIR` (plus an unaltered control copy). Every one must fail the tests or random runs: \| # \| Mistake \| \| --- \| --- \| \| 1 \| Skip old-vs-new value equality check before calling Masonry widget mutators \| \| 2 \| Call `RenderRoot::redraw()` even when no vi | `sub:frt-sim+glue+frt-ui` | Unverified | — | No script, patches or log; only the commit message says 16/16 |
| R-08 | Exit check: All 2,000 `ui-runs`, `tests/ime.rs`, `tests/toolkit.rs` and `tests/sandbox.rs` pass. All 16 planted mistakes are caught, and the unaltered control copy has zero findings. | `sub:frt-sim+glue+frt-ui` | Unverified | — | Same reason |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 36ccfdc^:plans/ui_u1_plan.md`) | `sub:frt-sim+glue+frt-ui` | n/a | — | — |

## 4. Canonical findings

### F-001 · High · Random runs never compare the displayed rows with the model

- **Severity / Confidence / Category / Slice / Req:** High / high / `test-gap` / `sub:frt-sim+glue+frt-ui` / R-01
- **Location:** `crates/frt-sim/src/ui.rs:409`

**Issue.** The check takes keys from the list but reads their values with `live.get(&key)`, i.e. from the `LiveTable`. No label, badge or pixel of a row is ever read. It also does not check which keys should be visible; an empty list passes. If a recycled slot kept its old title, all 2,000 runs would pass. Only the checkbox of a clicked row is tested indirectly (951-956).

**Evidence.** check_invariants:409 visible_rows_in_viewport → 414 live.get → compare with model

All places: crates/frt-sim/src/ui.rs:409-433

**Fix.** Read checkbox, label and badge from the row's widgets, and compute the expected keys from model and scroll offset.

**Test.** Plant "skip label bindings when a slot is recycled"; `ui-runs` must fail.

**At HEAD.** Still present (no row widget is read in crates/frt-sim/src/ui.rs)

### F-002 · Medium · Pointer repaint fix misses lists and the old hover place

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+glue+frt-ui` / —
- **Location:** `crates/frt-ui/src/frame.rs:850`

**Issue.** The fix marks too little:
- `Move` never sets `resolved_hit`, so hovering a list row marks the chrome tracker (878), not the list. After a checkbox click, the hover ring stays when the pointer leaves.
- Only 64x64 px around the new position is marked. A widget further away keeps its ring, and a wide button is redrawn in part.
- If a redraw was already pending (850), nothing is marked. This is always so for remapped clicks whose synthetic move changed the hover.

**Evidence.** Move → resolved_hit None → self.dirty → crates/frt-ui/src/layer.rs:296-311 clips it away → `None`

All places: crates/frt-ui/src/frame.rs:850-881

**Fix.** Mark the rects of the widgets that lost and gained hover, press or focus, in the right tracker.

**Test.** Click a row's checkbox, move away, compare the list buffer with a full redraw.

**At HEAD.** Partly fixed (lists are marked at crates/frt-ui/src/frame.rs:1318-1325; the 64x64 px and `was_dirty` limits remain at 984-991)

### F-003 · Low · Random scrolls and stale clicks use only whole rows

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:frt-sim+glue+frt-ui` / R-04
- **Location:** `crates/frt-sim/src/ui.rs:739`

**Issue.** Every scroll goes through `scroll_list_to_row`, and stale clicks follow a scroll by exactly two rows. The clipped-row error (`b1a8e58` F-001) cannot occur here.

**Evidence.** All places: crates/frt-sim/src/ui.rs:739, 811, 895, 916

**Fix.** Use `scroll_list_by` with random pixels, and shift rows by data too.

**Test.** As described.

**At HEAD.** Not checked

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:testing`: F-001 (Random runs never compare the displayed rows with the model)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sim+glue+frt-ui`: F-002 (Pointer repaint fix misses lists and the old hover place)
- `dom:testing`: F-003 (Random scrolls and stale clicks use only whole rows)

## 6. High-leverage tests to add

1. Widget and pixel comparison after each step, against a fresh full draw.
2. Off-screen edits for overscan rows and rows above the viewport.
3. Random pointer moves with pending redraws.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - That all 16 mistakes were caught and 2,000 runs passed: not run (read-only), and the commit has no evidence.
