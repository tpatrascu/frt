# Audit of `b1a8e58` · ui u1 implement phase D: FrameDriver with pull-on-frame coalescing, 1-version/frame, 2ms budget and click-frame map

Commit of 2026-12-26, range `b1a8e58^..b1a8e58`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 8 Medium, 2 Low

The commit adds `FrameDriver`. For each frame it pulls at most one merged `GroupBundle`, applies it to all tables of the group, runs the bindings and draws the dirty rects. It also keeps the rows of the last 8 frames, so that a click hits the row that the user saw.
Merging of commits, the 2 ms budget and the check of versions work. The mapping of clicks fails for rows that are only partly visible (F-001), and it can lose a click or move it away from an overlay (F-006, F-010). After a change of the focus, old pixels stay on the screen (F-002).
An error in one part of a bundle leaves the tables of the group at different versions (F-003).
Still open today: F-002, F-003, F-009 and one part of F-001.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Click on a partly hidden row hits the next row or another element | `crates/frt-ui/src/frame.rs:700` |
| F-002 | High | Old focus ring, caret and hover stay on the screen after input | `crates/frt-ui/src/frame.rs:958` |
| F-003 | Medium | Error in one part leaves the tables of a group at different versions | `crates/frt-ui/src/frame.rs:832` |
| F-004 | Medium | `Reset` empties the list and loses scroll position and focus | `crates/frt-ui/src/frame.rs:832` |
| F-005 | Medium | Driver throws away copied text, cursor, input method and popups | `crates/frt-ui/src/frame.rs:953` |
| F-006 | Medium | Click is lost if the row moves between press and release | `crates/frt-ui/src/frame.rs:724` |
| F-007 | Medium | Larger pane shows an empty area until new data comes | `crates/frt-ui/src/frame.rs:634` |
| F-008 | Medium | Change in an invisible reserve row redraws the whole pane | `crates/frt-ui/src/frame.rs:902` |
| F-009 | Medium | Queue of signals grows without a limit while there is no input | `crates/frt-ui/src/frame.rs:760` |
| F-010 | Medium | Click on an overlay moves away with the row behind it | `crates/frt-ui/src/frame.rs:691` |
| F-011 | Low | Click on an empty place hits a row that came later | `crates/frt-ui/src/frame.rs:719` |
| F-012 | Low | Cancelled press keeps the shift for later moves | `crates/frt-ui/src/frame.rs:742` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/src/frame.rs` (1120)<br>`crates/frt-ui/src/lib.rs` (9)<br>`crates/frt-ui/tests/toolkit.rs` (744) | R-01, R-02, R-03, R-04, R-05, R-06 |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "8. D — `FrameDriver`: pull-on-frame staging, single version and input mapping", as of b1a8e58^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) **Pull-on-frame coalescing:** - Receives `notify_changed()` from `FrameSource` (sent once per silence window, matching `Viewer::Changed`), marks `pending_data = true` and requests a frame. - Does **not** touch `LiveTable`s or Masonry until `on_frame(frame_no, display_time)` runs. - On `on_frame`, pulls one merged `Bundle` via `F | `sub:frt-ui` | Met | — | `notify_changed` only sets a flag (crates/frt-ui/src/frame.rs:570-573), and `on_frame` makes at most one `take` (crates/frt-ui/src/frame.rs:799-861) |
| R-02 | (step 1) **One version per frame:** a `LiveTable` of tasks and a `LiveTable` (or `LocalViewTable`) of their `COUNT(*)` are always updated together from the same `Bundle.version` before any binding runs — they never disagree on any frame. | `sub:frt-ui` | Partial | F-003, F-004 | The versions are checked before any table changes (crates/frt-ui/src/frame.rs:810-821), and all tables are applied before the bindings run (864-874). An error in a later part and a `Reset` break the rule |
| R-03 | (step 1) **Click-to-displayed-frame mapping ([section 4.3, rule 4]):** - Retains a small ring buffer (last 8 frames) mapping `frame_no -> Vec<(RowKey, Rect)>` for interactive lists. - When `on_pointer_event(displayed_frame, event)` arrives, resolves row hit-testing against `displayed_frame`'s recorded row geometry (falling back to curren | `sub:frt-ui` | Partial | F-001, F-006, F-010, F-011, F-012 | The history of 8 frames and the shift are there (crates/frt-ui/src/frame.rs:680-750), but not correct in all cases |
| R-04 | (step 1) **No change, no frame:** if a bundle's changes cancel out or touch no visible element (and no input/animation dirtied anything), `on_frame` returns `None` (0 redraws, 0 `LayerCommit`s). | `sub:frt-ui` | Partial | F-008 | Rows without a widget give `None` (crates/frt-ui/src/frame.rs:893-898). Rows of the reserve do not |
| R-05 | Exit check: Injecting 500 commits into a simulated `FrameSource` between two `on_frame` calls produces **exactly 1** `Take`, **1** bundle apply and **at most 1** frame commit. A task list and its count label always display matching totals on every single frame across 1,000 random mutations. A slow `FrameSource` (> 2 ms) lets input events proceed without blocking and delivers its bundle on the next frame. A click tagged with frame `N` hits the row that was at `(x, y)` in frame `N` even after frame `N + 1` moved that row. | `sub:frt-ui` | Partial | F-001 | There is a test for each of the four parts (crates/frt-ui/tests/toolkit.rs:1068, 1160, 1318, 1427). The click test only moves rows by their whole height |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show b1a8e58^:plans/ui_u1_plan.md`) | `sub:frt-ui` | Met | — | The commit changes neither the plan nor the specs. The results document came later with `d570f82` |

## 4. Canonical findings

### F-001 · High · Click on a partly hidden row hits the next row or another element

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-03, R-05
- **Location:** `crates/frt-ui/src/frame.rs:700`

**Issue.** The shift of a click is the difference between the old and the new top edge of the row. Both rects are cut off at the edges of the list, so the hidden part of the row is missing in the shift.
Example with rows of 36 px and a list that begins at y 36 of the window: in frame N, row R is at y 108 to 144, and the user clicks its checkbox at y 126. Before the click arrives, the app scrolls by 102 px. Row R is now at y 6 to 42, and its cut rect is 36 to 42. The shift is -72 instead of -102, so the event lands at y 54. That is the checkbox of row R+1. The wrong row is toggled, while `on_pointer_event` returns R.
There is a second case at the bottom. Rows are inserted above R, and only 5 px of R are still visible. The shift is right, but the new point is below the list. The element there gets the click.

**Evidence.** crates/frt-ui/src/list.rs:696-697 cuts the rects. crates/frt-ui/src/frame.rs:373-394 uses them for the history and for the current place. crates/frt-ui/src/frame.rs:700-708 computes the shift, and nothing checks that the new point is inside of the list.

**Fix.** Compute the shift from rects that are not cut. Drop the click if the new point is outside of the visible part of the list.

**Test.** Scroll by 102 px with rows of 36 px, and click with the old frame number. Only a command for R may come, or none. Do the same with a row that is pushed halfway out at the bottom, with a button below the list.

**At HEAD.** Partly fixed in `9209d91` (`row_places` does not cut the rects, crates/frt-ui/src/list.rs:1512-1526). The new point can still be outside of the list, because only an overlap of the row with the list is checked (crates/frt-ui/src/frame.rs:579-585, 951-965).

### F-002 · High · Old focus ring, caret and hover stay on the screen after input

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / -
- **Location:** `crates/frt-ui/src/frame.rs:958`

**Issue.** After an input, only the box of the element that has the focus now becomes dirty. `on_frame` draws everything only if nothing at all is dirty.
The user moves from element A to element B with Tab. B is drawn again, but A keeps its ring or its caret in the pixels. The ring of a checkbox lies up to 3 px outside of its box, and the dirty rect is only 1 px larger than the box. So the new ring is cut off as well. In a text field, the inner `TextArea` has the focus, so the border of the field around it is not drawn again.
A change of the hover is lost in the same way while any element has the focus, or if a row changes in the same frame.

**Evidence.** crates/frt-ui/src/frame.rs:958-968 marks one rect, and crates/frt-ui/src/frame.rs:902-909 draws only the dirty rects. The ring is `bbox.inflate(2.0, 2.0)` with a stroke of 2 px in `pre_paint` of the checkbox of masonry 0.5.0. `mark_physical_rect` in crates/frt-ui/src/render.rs:133-135 adds 1 px.

**Fix.** Remember which elements had the focus, the hover and the press before the event. Mark the old and the new ones with their paint boxes, not with their border boxes.

**Test.** Two text fields and two checkboxes. Press Tab several times, and compare the buffer with a full redraw after each step.

**At HEAD.** Still present (crates/frt-ui/src/frame.rs:1303-1308). `take_touched` only covers overlays.

### F-003 · Medium · Error in one part leaves the tables of a group at different versions

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-02
- **Location:** `crates/frt-ui/src/frame.rs:832`

**Issue.** The parts of a bundle are applied one after the other, and `?` ends the frame at the first error. If the tasks are applied and the counter fails, the tasks have version 2 and the counter has version 1.
- `sync_ui` does not run in this frame. The next bundle overwrites `pending_summary`, so the rows that changed in version 2 keep their old labels.
- With a worker, the part that was already prepared is committed alone in the next frame. It is then shown as `displayed_version`.
- With `MismatchedVersion` or `UnknownQuery`, the bundle is dropped, and `pending_data` is already false. No table is told that it has missed something, so a later delta is accepted and the lost changes never come back.
- The driver never looks at `needs_snapshot`, and `FrameSource` has no way to ask for a snapshot.

**Evidence.** crates/frt-ui/src/frame.rs:808-821 drops the bundle. crates/frt-ui/src/frame.rs:832-843 and 781-793 stop in the middle. crates/frt-ui/src/frame.rs:308-309 overwrites the summary. crates/frt-app/src/table.rs:223-226 asks for a snapshot only in the table that failed.

**Fix.** Prepare all parts first, and commit them only if all are fine. After an error, all tables of the group need a snapshot, and the source has to hear about it.

**Test.** A bundle with a valid part for the tasks and a wrong part for the counter, with and without a worker. No later frame may show two versions, and after a snapshot all labels are right.

**At HEAD.** Still present (crates/frt-ui/src/frame.rs:1084-1096, 1113-1146).

### F-004 · Medium · `Reset` empties the list and loses scroll position and focus

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-ui` / R-02
- **Location:** `crates/frt-ui/src/frame.rs:832`

**Issue.** `Change::Reset` means that the rows are gone and that a snapshot follows. The driver applies it like every other part, and the next frame shows the result. Until the snapshot comes, the list has no rows next to the old counter. The list also forgets its anchor, and the focused row loses its widget. After the snapshot, the list is at the top and the focus is gone. The app library promises that scroll position and focus stay and that the app notices nothing.

**Evidence.** crates/frt-app/src/bundle.rs:60-61 is the contract, and specs/frt_app.md:230 is the promise. crates/frt-app/src/table.rs:399 makes an empty table. crates/frt-ui/src/list.rs:990-995 resets the anchor, and crates/frt-ui/src/list.rs:1095 keeps a focused row only if the table still has it.

**Fix.** Keep the old rows on the screen after a `Reset`, and run `sync_ui` only when the snapshot is there.

**Test.** Scroll to row 500 and focus it. Send a `Reset`, make a frame, and send a snapshot with the same rows. Rows, offset and focus have to be the same as before.

**At HEAD.** The code of the driver is the same, but this case does not come anymore. The live queries of the app create a `Reset` only if the right to the rows is gone (crates/frt-app/src/live.rs:391-403), and then an empty list is right.

### F-005 · Medium · Driver throws away copied text, cursor, input method and popups

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-ui` / -
- **Location:** `crates/frt-ui/src/frame.rs:953`

**Issue.** After every input, the driver takes all signals of the host and only uses `Action`. `ClipboardStore`, `StartIme`, `EndIme`, `ImeMoved`, `SetCursor`, `NewSubwindow`, `RemoveSubwindow` and `UnhandledTextEvent` are dropped within the same call. An app that uses `FrameDriver` can never see them. The user copies text, and it never reaches the clipboard. A widget of Masonry asks for a popup, and its content is lost.

**Evidence.** crates/frt-ui/src/frame.rs:952-957 takes the signals. `dispatch_signals` ignores everything but `Action` (crates/frt-ui/src/list.rs:884-888). crates/frt-ui/src/host.rs:711-755 puts the other signals into the same queue.

**Fix.** Return the other signals to the caller, or keep their effect in the host.

**Test.** Copy text in a field through `on_text_event`. The caller of the driver has to get the text.

**At HEAD.** Fixed in `9209d91` (the host keeps the copied text, the place of the caret and unused keys) and in `0c38abc` (the host opens and closes overlays itself).

### F-006 · Medium · Click is lost if the row moves between press and release

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/frame.rs:724`

**Issue.** `Up` only uses the shift that `Down` has computed. The user presses on a checkbox in frame N, so the shift is 0. Then a bundle inserts a visible row above, and the row moves down by 36 px. `Up` still belongs to frame N, but it arrives at the old place. The checkbox sends its action only if the pointer is over it, so no command comes. `on_pointer_event` returns the row all the same.

**Evidence.** crates/frt-ui/src/frame.rs:724-737 uses `active_pointer_remap` and the history only for the return value. The checkbox of masonry 0.5.0 needs `is_active` and `is_hovered` for `Up`.

**Fix.** Map `Up` and `Move` with their own frame number, as `Down` does.

**Test.** Press in frame N, insert a visible row above, and release with the number of frame N. Exactly one command for the row has to come.

**At HEAD.** Fixed in `9209d91` (every pointer event is mapped with its own frame, crates/frt-ui/src/frame.rs:932-969).

### F-007 · Medium · Larger pane shows an empty area until new data comes

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / -
- **Location:** `crates/frt-ui/src/frame.rs:634`

**Issue.** After a resize, the pane is drawn again, but no list hears about it. Lists only read their height when data of their table changes or somebody scrolls. If the pane grows from 400 to 1,000 px, there are rows only for the old height and one more screen. The rest stays empty. Near the end of the list, the area below the last row stays empty as well, although there are more rows above. Rows that became visible are missing in the history, so clicks on them are not mapped.

**Evidence.** crates/frt-ui/src/frame.rs:634-643 only marks pixels. crates/frt-ui/src/frame.rs:865-874 calls `sync_ui` only after new data. crates/frt-ui/src/list.rs:804 and 935-951 read the height, and crates/frt-ui/src/list.rs:676 uses the old one for the visible rows.

**Fix.** Sync all lists in the next frame after a resize.

**Test.** Enlarge the pane from 400 to 1,000 px without new data. The list has to have rows down to the lower edge.

**At HEAD.** Fixed in `cb4209b` (`viewport_resized`), except for the case in F-006 of that commit.

### F-008 · Medium · Change in an invisible reserve row redraws the whole pane

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ui` / R-04
- **Location:** `crates/frt-ui/src/frame.rs:902`

**Issue.** The list keeps widgets for one screen above and below the visible rows. If such a row changes, its widget changes too, and Masonry asks for a redraw. No rect is dirty, because nobody can see the row. `on_frame` then marks everything as dirty, draws the whole pane and commits a frame. The plan demands `None` if no visible element has changed. The test only changes row 400, which has no widget.

**Evidence.** crates/frt-ui/src/list.rs:1315-1324 passes no dirty rect for an invisible row. crates/frt-ui/src/frame.rs:893-909 falls back to `mark_full`. The test is at crates/frt-ui/tests/toolkit.rs:1533.

**Fix.** Do not treat a redraw without a dirty rect as a change of the whole pane. Visual changes of Masonry need their own dirty rects, see F-002.

**Test.** Change the first row below the visible part. `on_frame` has to return `None` with 0 pixels.

**At HEAD.** Fixed in `cb4209b` (the fallback is gone, which causes F-003 of that commit).

### F-009 · Medium · Queue of signals grows without a limit while there is no input

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-ui` / -
- **Location:** `crates/frt-ui/src/frame.rs:760`

**Issue.** Every change of a widget puts a `RequestRedraw` into the queue of the host. `on_frame` never empties this queue. Only pointer and text events do. A window that only shows live data, for example a dashboard, needs more memory with every changed label. The next input then has to go through all of them.

**Evidence.** crates/frt-ui/src/host.rs:609-618 and 705-709 add the signals. The only call of `take_signals` in the driver is at crates/frt-ui/src/frame.rs:953.

**Fix.** Do not queue `RequestRedraw` and `RequestAnimFrame`, because flags are enough for them.

**Test.** 10,000 visible changes without input. `host.signals().len()` has to stay small.

**At HEAD.** Still present (crates/frt-ui/src/host.rs:933-942 adds them, and crates/frt-ui/src/frame.rs:1294-1295 is the only place that takes them).

### F-010 · Medium · Click on an overlay moves away with the row behind it

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/frame.rs:691`

**Issue.** `on_pointer_event` looks for a row at the point of the click, and it does not check whether an overlay is in front of the list. If the row behind the overlay has moved since the displayed frame, the click moves with it and leaves the overlay. If this row is gone, the click is dropped. So a click on an entry of a menu above a live list can hit something else or do nothing. The host supports overlays since phase A, and `cb4209b` makes them visible.

**Evidence.** crates/frt-ui/src/frame.rs:691-718 only looks at `hit_history`. crates/frt-ui/src/host.rs:639-648 adds overlays.

**Fix.** Ask the host first whether an overlay is at this point, and deliver the event without a shift then.

**Test.** Open an overlay with a button above a row, move the row by two places, and click with the old frame number. The button has to get the click.

**At HEAD.** Fixed in `0c38abc` (`overlay_at` comes first, crates/frt-ui/src/frame.rs:927-931).

### F-011 · Low · Click on an empty place hits a row that came later

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/frame.rs:719`

**Issue.** If there was no row at this point in frame N, the event goes on without a change. A row that came in frame N+1 gets the click, although the user has never seen it there.

**Evidence.** crates/frt-ui/src/frame.rs:719-722.

**Fix.** Drop `Down` if there is a row now but there was none in the displayed frame.

**Test.** A list with one row. Click below it with the number of frame N, after a second row was added. No command may come.

**At HEAD.** Fixed in `9209d91` (crates/frt-ui/src/frame.rs:973-979).

### F-012 · Low · Cancelled press keeps the shift for later moves

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/frame.rs:742`

**Issue.** `Cancel` and `Leave` go through the last branch and do not clear `active_pointer_remap`. After a cancelled press on a row that had moved, all later moves arrive at the wrong place. The hover is then on another row until the next click.

**Evidence.** crates/frt-ui/src/frame.rs:738-742 uses the shift for moves, and only `Down` and `Up` clear it (crates/frt-ui/src/frame.rs:704-725).

**Fix.** Clear the shift for `Cancel` too.

**Test.** `Down` with a shift, `Cancel`, then `Move`. The hover has to be on the row below the pointer.

**At HEAD.** Fixed in `9209d91` (the field is gone).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ui`: F-001 (Click on a partly hidden row hits the next row or another element); F-002 (Old focus ring, caret and hover stay on the screen after input)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ui`: F-003 (Error in one part leaves the tables of a group at different versions); F-004 (`Reset` empties the list and loses scroll position and focus)
- `dom:concurrency-perf`: F-009 (Queue of signals grows without a limit while there is no input)

Nothing to do at HEAD: F-005, F-006, F-007, F-008, F-010, F-011, F-012

## 6. High-leverage tests to add

- Random scrolls by single pixels, inserts and deletes between press and release. Every command names the row that the user saw in the frame of the event, or there is no command.
- After random steps with focus, hover and data, the buffer equals a full redraw.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-001, F-002 and F-003 were reproduced with the code of `d656ee4`, in temporary tests next to `crates/frt-ui/tests/toolkit.rs`:
- F-001, second case: a list of 350 px had a button below it. A new row pushed row 80 halfway out at the bottom, and then came a click on its checkbox, with the number of the older frame. `on_pointer_event` returned row 80, but the command of the button below the list was sent.
- F-002: two checkboxes in an empty pane. After the first Tab, 312 pixels differed from a full draw, and 524 after the second.
- F-003: a bundle had a valid change of a title and a wrong change of the counter. After the error, the tasks had version 2 and the counter version 1. After the next bundle, which changed another row, the table had "new title", and the row still showed the old one.

**Not verified:**

- The budget test uses a simulated source. `FrameDriver` itself does not measure the time, so a real source that ignores the budget would block the frame. At this commit there is no other source.
