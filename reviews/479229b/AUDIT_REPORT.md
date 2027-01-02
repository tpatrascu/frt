# Audit of `479229b` · ui: every element is in a layer, and no hidden one

Commit of 2027-01-01, range `479229b^..479229b`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High · 2 Medium · 1 Low

The base layer now covers everything that no list or 3D view covers. Hidden lists and 3D views lose their layer, and an unknown change draws the base layer again. The main cases of F-001, F-003 and F-004 of `cb4209b` are corrected. But a hidden list still takes part in clicks, so a click can press another button than the one below the pointer F-001. The new fallback also draws the whole base layer in most frames of a slow scroll F-002. Thin lines between two lists are still in no layer F-003, and unknown changes in rows are still lost F-004. All four findings are open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A hidden list redirects clicks to another element or drops them | `crates/frt-ui/src/list.rs:1527` |
| F-002 | Medium | Scrolling by less than a row draws the whole base layer | `crates/frt-ui/src/frame.rs:1252` |
| F-003 | Medium | A thin line between two lists is never visible | `crates/frt-ui/src/layer.rs:667` |
| F-004 | Low | An unknown change in a row is still lost | `crates/frt-ui/src/frame.rs:1252` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/src/frame.rs` (6), `crates/frt-ui/src/layer.rs` (80), `crates/frt-ui/tests/toolkit.rs` (46) | R-01 to R-05 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `cb4209b` (High) is corrected completely, for every way that the finding names: Elements between lists and 3D views are in no layer | Partial | F-003 | `fill` (crates/frt-ui/src/layer.rs:666) checks that the children cover the whole box. Gaps of up to 1.5 points are ignored |
| R-02 | F-003 of `cb4209b` (High) is corrected completely, for every way that the finding names: Hover, lost focus and blinking caret are never drawn | Partial | F-004 | crates/frt-ui/src/frame.rs:1252-1255 draws the base layer if nobody knows the place. Rows have their own pictures, which this does not reach |
| R-03 | F-004 of `cb4209b` (High) is corrected completely, for every way that the finding names: Hidden 3D view or list stays in front of the pane | Partial | F-001 | `place_of` (crates/frt-ui/src/layer.rs:660) skips hidden elements, and a 3D view that comes back is sent again. Clicks still use the hidden list |
| R-04 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Broken | F-001, F-002 | The message says that no hidden element is in a layer, which is true for the picture. The commit adds the cost of F-002 to each scroll |
| R-05 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Partial | F-001 | crates/frt-ui/src/layer.rs tests all places in a grid, and two tests in crates/frt-ui/tests/toolkit.rs cover the 3D view and the unknown change. No test hides a list |

## 4. Canonical findings

### F-001 · High · A hidden list redirects clicks to another element or drops them

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-03, R-04, R-05
- **Location:** `crates/frt-ui/src/list.rs:1527`

**Issue.** `row_places` ignores that the list is hidden. So `resolve_row_hit`, `current_row_rect` and `is_row` still find rows where now another page is.
Example: a `When` has replaced a list by a page with buttons. Another device deletes a row in the middle of the hidden list, and the rows below it move up by 36 points. Nothing visible changes, so no frame is committed, and the known places of the rows stay old. The pointer rests on a button, and the user clicks. The driver finds hidden row R at this place, sees that R has moved by 36 points, and moves the click with it. The click presses whatever is 36 points higher, for example another button.
If R itself was deleted, the click is lost. The same happens if the list was empty and has got rows while it was hidden.
Before this commit, the hidden list was still drawn in front of the page, so the page was not visible at all.

**Evidence.** `widget_window_rect` returns the last place of a hidden element (crates/frt-ui/src/host.rs:829). `reconcile_window` moves the slots of the hidden list and sets `needs_draw` (crates/frt-ui/src/list.rs:1093-1096, 1210-1226) → the fallback at crates/frt-ui/src/frame.rs:1252 does not apply → `compose_frame` skips the list (crates/frt-ui/src/layer.rs:334-342) → the commit is empty, so `on_frame` returns `None` before it stores new places. Then `on_pointer_event` (crates/frt-ui/src/frame.rs:925) computes a shift of 36 points and translates the event.

**Fix.** Return `None` from `row_places` if the list is hidden, as `place_of` does. Then `hits`, `current_row_rect`, `is_row` and `touch` all ignore it.

**Test.** Put a list and a column of buttons into two `When` elements with opposite conditions. Hide the list, delete a visible row in its middle, run a frame, and click a button. Exactly this button has to send its command.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:1527).

**Checked.** I ran this in a copy of `dfeb65f` outside the repository: a list and a page with six buttons, each in a `When`, and row 1 of the hidden list is deleted. Before that, each click reaches its button. Afterwards, a click on button 2 sends the command of button 1, a click on button 3 that of button 2, and so on up to the last one. The click on button 1 is lost.

### F-002 · Medium · Scrolling by less than a row draws the whole base layer

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-ui` / R-04
- **Location:** `crates/frt-ui/src/frame.rs:1252`

**Issue.** When the user scrolls, the app only moves the elements of the rows. Masonry asks for a redraw because of that. No row is new, so no list has to be drawn and nothing is dirty. The fallback takes this for an unknown change and draws the whole base layer.
Before this commit, such a frame cost no pixels and no commit. Now it happens in most frames of a slow scroll, because a row has 36 points. If the lists do not fill a side of the pane, the base layer has the size of the pane. The project measured about 15 ms for a full 4K pane, and the limit is 2 ms. The next frame also has to wait until the desktop gives the large buffer back.

**Evidence.** `Event::Scrolled` → `follow` (crates/frt-ui/src/list.rs:1512) → `scroll_to_px` → `set_slot_y` → `request_compose` (crates/frt-ui/src/list.rs:233-240) → `host.needs_redraw()`. `moved()` is 0 after `follow`, and no `row_index` changes, so `needs_draw()` is false (crates/frt-ui/src/list.rs:1575-1581) → `mark_full` at crates/frt-ui/src/frame.rs:1254.

**Fix.** Let the list say that only its rows have moved, and leave such requests out of `wants_redraw`.

**Test.** Draw a list, finish its reserve, call `follow` with an offset of 10 points, and expect that the next frame draws 0 pixels.

**At HEAD.** Still present (crates/frt-ui/src/frame.rs:1253). `b3a21ee` only removed the case of the screen reader.

**Checked.** I ran this in the same copy, with a pane of 400 x 480 points, a list, and a label above and below it. The list follows in 12 steps of 5 points. In 11 of them, all 192,000 pixels of the pane are drawn. Only the step that brings a new row draws 14,400.

### F-003 · Medium · A thin line between two lists is never visible

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-01
- **Location:** `crates/frt-ui/src/layer.rs:667`

**Issue.** `fill` ignores gaps of up to 1.5 points because of rounding. A divider of one point between two lists, or between a list and a 3D view, is such a gap. The box counts as full, so the base layer leaves it out, and the divider is in no layer. This is the rest of F-001.

**Evidence.** with children at x 0 to 200 and 201 to 401, the edges 200 and 201 are 1 point apart and get no cell (crates/frt-ui/src/layer.rs:674) → `fill` returns true → `compute_chrome_rect` returns only the header, or nothing.

**Fix.** Allow only gaps that are smaller than one physical pixel, or look for elements in the gap before it is ignored.

**Test.** Put a colored box with a width of 1 point between two lists below a header, and compare all layers together with a full redraw.

**At HEAD.** Still present (crates/frt-ui/src/layer.rs:667).

### F-004 · Low · An unknown change in a row is still lost

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-ui` / R-02
- **Location:** `crates/frt-ui/src/frame.rs:1252`

**Issue.** The fallback only draws the base layer. If the unknown change is inside of a row, the picture of this row stays old. It also does nothing if something else is dirty in the same frame. F-003 names the caret as an example, and a field in a row has one too.

**Evidence.** crates/frt-ui/src/frame.rs:1252-1255 marks only `self.dirty`. The pages of a list draw only renewed rows, and `Looks` compares only the states of elements in rows. Nothing in `crates` runs the timers of Masonry today, so the caret does not blink yet.

**Fix.** Renew all visible rows too in the fallback, after F-002 is fixed.

**Test.** Change the text of a label in a row through `edit_widget`, draw a frame, and compare with a full redraw.

**At HEAD.** Still present (crates/frt-ui/src/frame.rs:1253).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ui`: F-001 (A hidden list redirects clicks to another element or drops them)

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-002 (Scrolling by less than a row draws the whole base layer)
- `sub:frt-ui`: F-003 (A thin line between two lists is never visible); F-004 (An unknown change in a row is still lost)

## 6. High-leverage tests to add

- The tests named in F-001 and F-002.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing was built or run.

Tests for F-001 and F-002 were run in a copy of `dfeb65f` outside the repository, with `cargo test -p frt-ui --test toolkit`. Both show what the findings describe.

**Not verified:**

- The time of F-002 was not measured. The number of 15 ms comes from plans/ui_u1_results.md.
