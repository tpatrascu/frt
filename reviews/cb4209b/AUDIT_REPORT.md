# Audit of `cb4209b` · ui u1 implement phase E: LayerCommit, scrollable 3-screen list layer, External3D bounds, overlays and AccessKit gating

Commit of 2026-12-26, range `cb4209b^..cb4209b`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 4 High, 3 Medium, 2 Low

The commit lets `on_frame` return a `LayerCommit`. The base of the pane, every `KeyedList`, every `External3D` and every overlay get a layer of their own, and only changed layers are sent.
The simple case of the test works: a header above a list and a 3D view. Other layouts do not. Elements between two lists are in no layer at all (F-001), two of the three screens of a list are never drawn (F-002), and a hidden 3D view stays in front of the pane (F-004). Hover, focus and caret are mostly not drawn anymore (F-003).
Still open today: F-001, F-004, F-005, F-006, F-008, F-009, and parts of F-003. F-002 is fixed.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Elements between lists and 3D views are in no layer | `crates/frt-ui/src/layer.rs:563` |
| F-002 | High | Two of the three screens of a list layer are never drawn | `crates/frt-ui/src/layer.rs:386` |
| F-003 | High | Hover, lost focus and blinking caret are never drawn | `crates/frt-ui/src/frame.rs:1022` |
| F-004 | High | Hidden 3D view or list stays in front of the pane | `crates/frt-ui/src/layer.rs:238` |
| F-005 | Medium | Open overlay is drawn and sent again with every commit | `crates/frt-ui/src/layer.rs:506` |
| F-006 | Medium | Resize is lost for a list if other data comes in the same frame | `crates/frt-ui/src/frame.rs:970` |
| F-007 | Medium | Test for screen readers counts nodes but never reads them | `crates/frt-ui/tests/toolkit.rs:1921` |
| F-008 | Low | Pane that is filled by a list paints in every frame | `crates/frt-ui/src/layer.rs:195` |
| F-009 | Low | Transparent pane shows old rows behind the list | `crates/frt-ui/src/layer.rs:590` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/src/frame.rs` (301)<br>`crates/frt-ui/src/layer.rs` (591)<br>`crates/frt-ui/src/lib.rs` (5)<br>`crates/frt-ui/src/render.rs` (5)<br>`crates/frt-ui/tests/toolkit.rs` (318) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "9. E — `LayerCommit` output (`Pixels`, scrollable list layer, `External3D`, AccessKit)", as of cb4209b^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Write `layer.rs` emitting the exact layer structures of [section 5.1 of the spec]: ```text LayerCommit { frame: u64, changed: Vec<Layer>, removed: Vec<LayerId>, a11y: Option<TreeUpdate> } Layer { id, parent, order, position, clip, scroll_range, content } LayerContent = Pixels { size, rgba_buffer_id, changed_areas: Vec<Rect> } \|  | `sub:frt-ui` | Met | — | crates/frt-ui/src/layer.rs:49-85 has the structures of the spec |
| R-02 | (step 2) Base chrome layer (`Pixels` with `changed_areas` from `DirtyRectTracker`). | `sub:frt-ui` | Partial | F-001, F-003 | The base layer uses the dirty rects (crates/frt-ui/src/layer.rs:269-353), but its area is wrong for many layouts, and many repaints are missing |
| R-03 | (step 2) Scrollable `KeyedList` layer (`Pixels`, up to 3 screens tall, exposing `scroll_range` so U2's compositor can scroll it without waking the app, and only updating `changed_areas` for changed rows). | `sub:frt-ui` | Broken | F-002 | The buffer has three screens, but only the visible one is drawn (crates/frt-ui/src/layer.rs:376-396) |
| R-04 | (step 2) `External3D` placeholder widget: participates in Masonry layout/sizing, paints nothing on CPU, and emits a `Layer { content: Image { external_id }, position, clip }` at its exact window-space rect from `WidgetState::window_transform`! | `sub:frt-ui` | Partial | F-004 | The rect is right while the view is visible (crates/frt-ui/src/layer.rs:444-473) |
| R-05 | (step 2) Masonry overlay subwindows (popups/tooltips) emit their own `Pixels` layers in painter order. | `sub:frt-ui` | Met | — | crates/frt-ui/src/layer.rs:475-525 |
| R-06 | Only changed layers appear in `LayerCommit.changed`; unchanged frames emit no `LayerCommit` at all. `a11y` is `Some(TreeUpdate)` **only** when `access_tree_active == true`. | `sub:frt-ui` | Partial | F-005, F-008 | Layers without a change are left out, except for overlays. The tree for screen readers is only sent if it is wanted (crates/frt-ui/src/layer.rs:536-540) |
| R-07 | Exit check: A pane with header + 10,000-row `KeyedList` + `External3D` viewport emits all three layers with exact non-overlapping window coordinates; toggling one visible checkbox emits a `LayerCommit` containing **only** the list layer with a single row-sized `changed_area` rect; resizing updates `External3D`'s rect automatically; `a11y` is `None` until screen-reader mode is enabled, and then reflects every visible row's label and checkbox state. | `sub:frt-ui` | Partial | F-007 | crates/frt-ui/tests/toolkit.rs:1711 covers the layers, one changed row and the resize. It does not compare labels and states of the rows |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show cb4209b^:plans/ui_u1_plan.md`) | `sub:frt-ui` | Met | — | The commit changes neither the plan nor the specs. The results document came later with `d570f82` |

## 4. Canonical findings

### F-001 · High · Elements between lists and 3D views are in no layer

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-02
- **Location:** `crates/frt-ui/src/layer.rs:563`

**Issue.** The area of the base layer comes from the bounding box of all lists and 3D views. Nobody checks that they really fill this box. A column with a header, a list, a row with a text field and a 3D view at the bottom is such a case. The box reaches from the list to the lower edge, so the base layer is only the header. The text field is in no layer, and the user never sees it.
If there is a list at the left edge, a panel in the middle and a 3D view at the right edge, the box covers the whole pane. Then there is no base layer at all. Gaps between the children are never drawn either.

**Evidence.** crates/frt-ui/src/layer.rs:559-591, above all the union at 563-566 and the two early results at 571-577. crates/frt-ui/src/layer.rs:260-353 draws nothing outside of this area.

**Fix.** Make the base layer smaller only if the children fill their bounding box completely. Use the whole pane otherwise.

**Test.** Random layouts with two lists and a 3D view. All layers on top of each other have to show the same pixels as a full draw of the pane.

**At HEAD.** Still present (crates/frt-ui/src/layer.rs:654-686).

### F-002 · High · Two of the three screens of a list layer are never drawn

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/layer.rs:386`

**Issue.** The buffer of a list has up to three screens, so that the UI service can scroll it without the app. But only the rows of the visible screen are drawn, also at the first draw. `KeyedListWidget` itself cuts everything outside of the visible part. The layer still promises all rows of the reserve in its `scroll_range`. If the UI service scrolls, it shows empty pixels. The buffer also needs three times the memory for nothing. The test only checks its height.

**Evidence.** crates/frt-ui/src/layer.rs:375-396 draws up to `lh_visible`. crates/frt-ui/src/list.rs:260 sets the clip. crates/frt-ui/src/layer.rs:428-440 and crates/frt-ui/src/frame.rs:426-439 publish the size and the range.

**Fix.** Draw all rows that have a widget at their place in the content, without the clip of the list.

**Test.** The pixels of the second screen have to equal the same rows after scrolling there.

**At HEAD.** Fixed in `3f85235` (crates/frt-ui/src/pages.rs draws the reserve in pages).

### F-003 · High · Hover, lost focus and blinking caret are never drawn

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-02
- **Location:** `crates/frt-ui/src/frame.rs:1022`

**Issue.** Before this commit, `on_frame` drew everything if Masonry asked for a redraw and nothing was dirty. The commit removed this fallback and put nothing in its place. The pointer moves over a button while no element has the focus. Masonry paints the new look, but no rect is dirty, so no layer changes and `on_frame` returns `None`. `redraw` has already cleared the request, so the change is lost until something else draws this place.
The same happens if the app calls `focus_on`, if a click beside all elements takes the focus away, and with the timers of a caret.

**Evidence.** crates/frt-ui/src/frame.rs:1091-1121 only marks the element that has the focus now. crates/frt-ui/src/frame.rs:1022 clears the request, crates/frt-ui/src/layer.rs:289 and 395 find nothing, and crates/frt-ui/src/frame.rs:1044-1048 returns `None`.

**Fix.** Collect the boxes of the elements whose hover, press or focus has changed, old and new ones. Mark them in the right layer.

**Test.** Move the pointer over a button without a focus, and away again. Both times there has to be a commit, and the pixels equal a full redraw.

**At HEAD.** Partly fixed. `36ccfdc` marks a patch of 64 x 64 points around the pointer, and `3f85235` also marks it in lists (crates/frt-ui/src/frame.rs:984-992, 1318-1325). The element that the pointer or the focus has left and a call of `focus_on` are still not drawn (crates/frt-ui/src/frame.rs:1303-1308).

### F-004 · High · Hidden 3D view or list stays in front of the pane

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-04
- **Location:** `crates/frt-ui/src/layer.rs:238`

**Issue.** `When` is the element that shows and hides others. If its condition becomes false, the child is stashed, and it keeps its last size. `compose_frame` only looks at this size, so the layer stays active and never appears in `removed`. The 3D view or the list covers whatever comes in its place. The base layer also leaves out this area, so the new elements may not be drawn at all.
Example: a switch between a 3D view and a page with details. After the switch, the user still sees the 3D view.
There is a second error for the way back. `external_last_meta` is not cleared when a layer is removed. If a 3D view has no height for a while and then returns to the same place, it is active again, but it is not sent.

**Evidence.** crates/frt-ui/src/elements.rs:341-349 only stashes the child, and crates/frt-ui/src/elements.rs:381-384 skips its layout. crates/frt-ui/src/host.rs:600-605 returns the old rect. crates/frt-ui/src/layer.rs:238-256 uses it. crates/frt-ui/src/layer.rs:459 compares with the old entry.

**Fix.** Skip elements that are stashed. Remove the entry in `external_last_meta` together with the layer.

**Test.** Show, hide and show a 3D view in `When`. The layer has to be in `changed`, then in `removed`, then in `changed` again.

**At HEAD.** Still present (crates/frt-ui/src/layer.rs:334-352, crates/frt-ui/src/host.rs:753-759). After a resize, `external_last_meta` is cleared since `c09db6d`.

### F-005 · Medium · Open overlay is drawn and sent again with every commit

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-ui` / R-06
- **Location:** `crates/frt-ui/src/layer.rs:506`

**Issue.** Overlays have no check for changes. While a menu is open, every changed row below it also draws the whole menu and puts it into `changed`. The plan demands only changed layers there.

**Evidence.** crates/frt-ui/src/layer.rs:506-522 always calls `render_full` and always adds the layer.

**Fix.** Draw an overlay only if its content, its place or its size has changed.

**Test.** Open an overlay and toggle one row. `changed` may only contain the layer of the list.

**At HEAD.** Still present (crates/frt-ui/src/layer.rs:584-603).

### F-006 · Medium · Resize is lost for a list if other data comes in the same frame

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/frame.rs:970`

**Issue.** The lists are only synced after a resize if no data came in this frame. The pane grows from 280 to 1,000 px, and a bundle with only the counter arrives. `sync_ui` of the list ends at once, because there is nothing new for its table. `viewport_resized` is cleared all the same. The lower part of the list stays empty until its own table changes or somebody scrolls.

**Evidence.** crates/frt-ui/src/frame.rs:970-991 chooses one of the two ways. crates/frt-ui/src/frame.rs:367 is the early end.

**Fix.** Sync every list after a resize, whether there is data or not.

**Test.** Enlarge the pane and send a bundle with only the counter in the same frame. The list has to fill the pane.

**At HEAD.** Still present (crates/frt-ui/src/frame.rs:1170-1185, 443-445).

### F-007 · Medium · Test for screen readers counts nodes but never reads them

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ui` / R-07
- **Location:** `crates/frt-ui/tests/toolkit.rs:1921`

**Issue.** The plan demands that the tree shows the label and the checkbox state of every visible row. The test only checks that there are enough nodes and that every checkbox has some state. Wrong labels, swapped rows or the wrong state pass.

**Evidence.** crates/frt-ui/tests/toolkit.rs:1921-1945.

**Fix.** Compare the text and the state of every visible row with the table.

**Test.** Toggle one row and change one title with an active screen reader. Exactly these two nodes have to show the new values.

**At HEAD.** Still present in this test (crates/frt-ui/tests/toolkit.rs:1931-1968). I did not check whether the tests of `47f7c99` cover it elsewhere.

### F-008 · Low · Pane that is filled by a list paints in every frame

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-ui` / R-06
- **Location:** `crates/frt-ui/src/layer.rs:195`

**Issue.** If lists and 3D views fill the pane, there is no base layer, and its buffer is never drawn. `is_initialized` then stays false, so every call of `on_frame` runs a paint pass of Masonry, also for changes that nobody can see.

**Evidence.** crates/frt-ui/src/layer.rs:195-197 only looks at the base layer. crates/frt-ui/src/layer.rs:571-573 makes its area empty. crates/frt-ui/src/frame.rs:1011 uses the answer.

**Fix.** Remember that the first frame was drawn, whatever layers it had.

**Test.** A pane with only a list and a change in a row without a widget. `redraw_calls` has to stay the same.

**At HEAD.** Still present (crates/frt-ui/src/layer.rs:290-292, crates/frt-ui/src/frame.rs:1216).

### F-009 · Low · Transparent pane shows old rows behind the list

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-ui` / R-02
- **Location:** `crates/frt-ui/src/layer.rs:590`

**Issue.** If the base layer covers the whole pane, the rows of the list are drawn into it as well. Later changes of rows only go to the layer of the list. Without a clear colour, the layer of the list is transparent between the letters, so the old rows in the base layer shine through after scrolling.

**Evidence.** crates/frt-ui/src/layer.rs:317-330 draws the whole scene into the base layer. crates/frt-ui/src/frame.rs:399-424 sends the dirty rects of a list only to its own layer. `clear_color` may be `None` (crates/frt-ui/src/layer.rs:128, 366).

**Fix.** Leave out the areas of lists when the base layer is drawn.

**Test.** A pane without a clear colour, with a header, a list and a footer. After scrolling, all layers together have to equal a full draw.

**At HEAD.** Still present for a pane without a clear colour (crates/frt-ui/src/layer.rs:411-432).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ui`: F-001 (Elements between lists and 3D views are in no layer); F-003 (Hover, lost focus and blinking caret are never drawn); F-004 (Hidden 3D view or list stays in front of the pane)

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-005 (Open overlay is drawn and sent again with every commit); F-008 (Pane that is filled by a list paints in every frame)
- `sub:frt-ui`: F-006 (Resize is lost for a list if other data comes in the same frame); F-009 (Transparent pane shows old rows behind the list)
- `dom:testing`: F-007 (Test for screen readers counts nodes but never reads them)

Nothing to do at HEAD: F-002

## 6. High-leverage tests to add

- Replay `changed` and `removed` of many random frames into a small compositor. Its picture has to equal a full draw of the pane after every frame. This finds (F-001), F-003 and F-004.
- Two overlays that overlap. The order of their layers has to be the order of the host. The test at crates/frt-ui/tests/toolkit.rs:1970 opens only one.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-001, F-003, F-004 and F-006 were reproduced with the code of `d656ee4`, in temporary tests next to `crates/frt-ui/tests/toolkit.rs`:
- F-001: a column had a header, a list, a text field and a 3D view. The field was at y 218 to 250. The layers covered y 0 to 18, 18 to 218 and 250 to 480, so the field was in none of them.
- F-003: the pointer went to a wide button. 844 pixels differed from a full draw, because only the area around the pointer was drawn. After the pointer had left the button, 132 pixels were still wrong.
- F-004: a 3D view in `When` was hidden. The next commit had only the base layer in `changed` and nothing in `removed`, so the layer of the 3D view stayed. The label that took its place was below it.
- F-006: the pane grew from 280 to 1,000 px. Without other data, 28 rows were visible afterwards. With a change of the counter in the same frame, there were only 8.

**Not verified:**

- The buffer of an overlay has only the size of its border box (crates/frt-ui/src/layer.rs:482-500). The shadow of a menu would be cut off. No test has an overlay with a shadow, and I did not check whether a widget of Masonry uses one there.
