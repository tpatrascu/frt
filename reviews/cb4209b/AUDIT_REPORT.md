# Audit of `cb4209b` · ui u1 implement phase E: LayerCommit, scrollable 3-screen list layer, External3D bounds, overlays and AccessKit gating

Commit of 2026-12-26, range `cb4209b^..cb4209b`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 3 High, 3 Medium, 1 Low

A list has a layer of its own, three screens high, so that it can scroll without a new frame of the app.

Three requirements of this phase are not met. Elements between two lists are in no layer at all (F-001), hover and press are never drawn (F-002), and two of the three screens in the buffer stay empty (F-003). F-001 is still in the code at HEAD.
A
B
C
D
E
F
G

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Elements between two lists are in no layer | `crates/frt-ui/src/layer.rs:563` |
| F-002 | High | Hover, press and lost focus are never drawn | `crates/frt-ui/src/frame.rs:1022` |
| F-003 | High | Two of three screens in the list buffer are never drawn | `crates/frt-ui/src/layer.rs:376` |
| F-004 | Medium | Hidden 3D view stays on screen | `crates/frt-ui/src/layer.rs:248` |
| F-005 | Medium | Resize together with other data leaves the list too short | `crates/frt-ui/src/frame.rs:970` |
| F-006 | Medium | Open overlay is redrawn and sent with every commit | `crates/frt-ui/src/layer.rs:506` |
| F-007 | Low | Pane filled by a list is never initialized | `crates/frt-ui/src/layer.rs:195` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/src/frame.rs` (301)<br>`crates/frt-ui/src/layer.rs` (591)<br>`crates/frt-ui/src/lib.rs` (5)<br>`crates/frt-ui/src/render.rs` (5)<br>`crates/frt-ui/tests/toolkit.rs` (318) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "9. E — `LayerCommit` output (`Pixels`, scrollable list layer, `External3D`, AccessKit)", as of cb4209b^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Write `layer.rs` emitting the exact layer structures of [section 5.1 of the spec]: ```text LayerCommit { frame: u64, changed: Vec<Layer>, removed: Vec<LayerId>, a11y: Option<TreeUpdate> } Layer { id, parent, order, position, clip, scroll_range, content } LayerContent = Pixels { size, rgba_buffer_id, changed_areas: Vec<Rect> } \|  | `sub:frt-ui` | Met | — | crates/frt-ui/src/layer.rs:49-85 |
| R-02 | (step 2) Base chrome layer (`Pixels` with `changed_areas` from `DirtyRectTracker`). | `sub:frt-ui` | Broken | F-001, F-002 | crates/frt-ui/src/layer.rs:559-591 |
| R-03 | (step 2) Scrollable `KeyedList` layer (`Pixels`, up to 3 screens tall, exposing `scroll_range` so U2's compositor can scroll it without waking the app, and only updating `changed_areas` for changed rows). | `sub:frt-ui` | Broken | F-003 | crates/frt-ui/src/layer.rs:386-396 |
| R-04 | (step 2) `External3D` placeholder widget: participates in Masonry layout/sizing, paints nothing on CPU, and emits a `Layer { content: Image { external_id }, position, clip }` at its exact window-space rect from `WidgetState::window_transform`! | `sub:frt-ui` | Partial | F-004 | The rect is right while visible |
| R-05 | (step 2) Masonry overlay subwindows (popups/tooltips) emit their own `Pixels` layers in painter order. | `sub:frt-ui` | Met | — | crates/frt-ui/src/layer.rs:475-525 |
| R-06 | Only changed layers appear in `LayerCommit.changed`; unchanged frames emit no `LayerCommit` at all. `a11y` is `Some(TreeUpdate)` **only** when `access_tree_active == true`. | `sub:frt-ui` | Partial | F-006, F-007 | Accessibility gating is right (536-540) |
| R-07 | Exit check: A pane with header + 10,000-row `KeyedList` + `External3D` viewport emits all three layers with exact non-overlapping window coordinates; toggling one visible checkbox emits a `LayerCommit` containing **only** the list layer with a single row-sized `changed_area` rect; resizing updates `External3D`'s rect automatically; `a11y` is `None` until screen-reader mode is enabled, and then reflects every visible row's label and checkbox state. | `sub:frt-ui` | Partial | — | crates/frt-ui/src/toolkit.rs:1711 checks the 3-screen buffer size and `scroll_range`, not the content; the accessibility part counts nodes and never compares label texts |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show cb4209b^:plans/ui_u1_plan.md`) | `sub:frt-ui` | n/a | — | — |

## 4. Canonical findings

### F-001 · High · Elements between two lists are in no layer

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-02
- **Location:** `crates/frt-ui/src/layer.rs:563`

**Issue.** The chrome rect comes from the bounding box of all lists and 3D views, without checking that they fill it. Column [Label A, List A, Label B, List B], full width: the box reaches from List A to the bottom, so chrome is only the band of Label A. Label B is never drawn. The same happens to a panel below a 3D view that sits beside a taller list, and to any gap between children.

**Evidence.** compose_frame:260 → compute_chrome_rect:574-576 → chrome buffer has only the header band

All places: crates/frt-ui/src/layer.rs:563-577

**Fix.** Shrink chrome only if the children tile the box exactly; otherwise use the pane.

**Test.** Two lists with a label between, the label's pixels are in some layer.

**At HEAD.** Still present (crates/frt-ui/src/layer.rs:654-686)

### F-002 · High · Hover, press and lost focus are never drawn

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-02
- **Location:** `crates/frt-ui/src/frame.rs:1022`

**Issue.** This commit removed the fallback that marked everything dirty when only Masonry asked for a redraw. If nothing is focused, hovering a button gives an empty dirty set, so no layer changes and `on_frame` returns `None`. `redraw()` has already cleared `needs_redraw`, so the change is lost.

**Evidence.** on_pointer_event → drain (1091-1121 marks only a focused widget) → on_frame:1022 → crates/frt-ui/src/layer.rs:289, 395 empty → 1046 `None`

All places: crates/frt-ui/src/frame.rs:1022-1049

**Fix.** Collect rects of repainted widgets, or fall back to a full redraw.

**Test.** Hover a button without focus, expect a commit whose pixels equal a full redraw.

**At HEAD.** Partly fixed (crates/frt-ui/src/frame.rs:987-991, 64x64 px around the pointer)

### F-003 · High · Two of three screens in the list buffer are never drawn

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/layer.rs:376`

**Issue.** The buffer is three screens tall, but only rows 0..`lh_visible` are rasterized, even on the first draw. The widget also clips its rows to the viewport (crates/frt-ui/src/list.rs:260). Still, `scroll_range` promises the whole materialized range. A compositor that scrolls without the app shows empty pixels. The buffer's top is also `current_y`, not `min_y`.

**Evidence.** compose_frame:386-393 → render_dirty on the viewport only → Layer with size (lw, lh_buffer) and scroll_range (428-440)

All places: crates/frt-ui/src/layer.rs:376-396

**Fix.** Draw all materialized rows at content offsets.

**Test.** The pixels of the second screen equal the same rows after scrolling there.

**At HEAD.** Fixed (scrolling reworked in 3f85235, pages.rs)

### F-004 · Medium · Hidden 3D view stays on screen

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-04
- **Location:** `crates/frt-ui/src/layer.rs:248`

**Issue.** `When::new(cond, || External3D::new(..))` goes to false. The child is stashed, but it keeps its last size, and nothing here checks for stashing. The image layer stays active, is never in `removed`, and covers the UI.

**Evidence.** crates/frt-ui/src/elements.rs:341-349 set_stashed → 381-384 layout skips the child → host.widget_window_rect returns the old rect → crates/frt-ui/src/layer.rs:451 next_active

All places: crates/frt-ui/src/layer.rs:248-256

**Fix.** Skip stashed widgets and clear their `external_last_meta`. Without the latter, a view that returns with the same rect is not sent again (459).

**Test.** Show, hide, show.

**At HEAD.** Still present (crates/frt-ui/src/layer.rs:344-350, host.rs:754-759)

### F-005 · Medium · Resize together with other data leaves the list too short

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / —
- **Location:** `crates/frt-ui/src/frame.rs:970`

**Issue.** The viewport is only synchronized if no data was applied. After a resize from 280 to 1,000 px, a bundle without a part for the list makes `sync_ui` return early (367), and `viewport_resized` is cleared. Rows below the old overscan stay blank until the list changes or is scrolled.

**Evidence.** All places: crates/frt-ui/src/frame.rs:970-991

**Fix.** Synchronize the viewport of every list whenever the flag is set.

**Test.** Enlarge the pane with a count-only bundle in the same frame.

**At HEAD.** Still present (crates/frt-ui/src/frame.rs:1170-1185)

### F-006 · Medium · Open overlay is redrawn and sent with every commit

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-ui` / R-06
- **Location:** `crates/frt-ui/src/layer.rs:506`

**Issue.** Overlays have no dirty check. While a tooltip is open, one checkbox change also rasterizes the whole overlay and lists it in `changed`.

**Evidence.** All places: crates/frt-ui/src/layer.rs:506-522

**Fix.** Compare scene and rect with the last ones.

**Test.** Overlay open, toggle a row, expect only the list layer.

**At HEAD.** Still present (crates/frt-ui/src/layer.rs:584-603)

### F-007 · Low · Pane filled by a list is never initialized

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-ui` / R-06
- **Location:** `crates/frt-ui/src/layer.rs:195`

**Issue.** If lists fill the pane, chrome is never drawn and `is_initialized()` stays false. Each `on_frame` runs a paint pass, also for off-screen edits.

**Evidence.** All places: crates/frt-ui/src/layer.rs:195-197, 571-573

**Fix.** Track initialization per active layer.

**Test.** List-only pane, off-screen edit, `redraw_calls == 0`.

**At HEAD.** Still present (crates/frt-ui/src/layer.rs:290-292)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ui`: F-001 (Elements between two lists are in no layer); F-002 (Hover, press and lost focus are never drawn); F-003 (Two of three screens in the list buffer are never drawn)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ui`: F-004 (Hidden 3D view stays on screen); F-005 (Resize together with other data leaves the list too short)
- `dom:concurrency-perf`: F-006 (Open overlay is redrawn and sent with every commit); F-007 (Pane filled by a list is never initialized)

## 6. High-leverage tests to add

1. Random layouts: composing all layers equals a full draw of the pane.
2. Compare every row in the list buffer with a full draw, not only the visible ones.
3. Show/hide sequences for 3D views: `changed` and `removed` replayed give the visible set.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - None beyond the above.
