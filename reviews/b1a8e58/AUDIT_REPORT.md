# Audit of `b1a8e58` · ui u1 implement phase D: FrameDriver with pull-on-frame coalescing, 1-version/frame, 2ms budget and click-frame map

Commit of 2026-12-26, range `b1a8e58^..b1a8e58`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 4 Medium, 1 Low

All data of a frame has the same version, and a click is meant for the row that was visible when the user pressed.

The mapping of clicks fails for rows that are cut off at the edge: the click reaches a neighbour (F-001). After the focus moves, the old ring and caret stay on the screen (F-002). The part of F-002 that concerns the newly focused widget only is still open at HEAD.
A
B
C
D
E
F
G

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Remapped click hits the wrong row when the row is clipped | `crates/frt-ui/src/frame.rs:700` |
| F-002 | High | Old focus ring and caret stay on screen after focus moves | `crates/frt-ui/src/frame.rs:958` |
| F-003 | Medium | Failed bundle part leaves list and counter at different versions | `crates/frt-ui/src/frame.rs:832` |
| F-004 | Medium | Release reuses the press offset, so clicks get lost | `crates/frt-ui/src/frame.rs:724` |
| F-005 | Medium | Edit of an invisible overscan row redraws the whole layer | `crates/frt-ui/src/frame.rs:893` |
| F-006 | Medium | Signal queue grows without limit while no input arrives | `crates/frt-ui/src/frame.rs:760` |
| F-007 | Low | Click on empty space hits a row inserted later | `crates/frt-ui/src/frame.rs:719` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/src/frame.rs` (1120)<br>`crates/frt-ui/src/lib.rs` (9)<br>`crates/frt-ui/tests/toolkit.rs` (744) | R-01, R-02, R-03, R-04, R-05, R-06 |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "8. D — `FrameDriver`: pull-on-frame staging, single version and input mapping", as of b1a8e58^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) **Pull-on-frame coalescing:** - Receives `notify_changed()` from `FrameSource` (sent once per silence window, matching `Viewer::Changed`), marks `pending_data = true` and requests a frame. - Does **not** touch `LiveTable`s or Masonry until `on_frame(frame_no, display_time)` runs. - On `on_frame`, pulls one merged `Bundle` via `F | `sub:frt-ui` | Met | — | crates/frt-ui/src/frame.rs:570-573, 799-861. The plan also names `LocalViewTable`, which does not exist in any crate at this commit. |
| R-02 | (step 1) **One version per frame:** a `LiveTable` of tasks and a `LiveTable` (or `LocalViewTable`) of their `COUNT(*)` are always updated together from the same `Bundle.version` before any binding runs — they never disagree on any frame. | `sub:frt-ui` | Partial | F-003 | The version is checked before apply (crates/frt-ui/src/frame.rs:810-821), but a failed apply breaks it |
| R-03 | (step 1) **Click-to-displayed-frame mapping ([section 4.3, rule 4]):** - Retains a small ring buffer (last 8 frames) mapping `frame_no -> Vec<(RowKey, Rect)>` for interactive lists. - When `on_pointer_event(displayed_frame, event)` arrives, resolves row hit-testing against `displayed_frame`'s recorded row geometry (falling back to curren | `sub:frt-ui` | Broken | F-001, F-004, F-007 | crates/frt-ui/src/frame.rs:690-737 |
| R-04 | (step 1) **No change, no frame:** if a bundle's changes cancel out or touch no visible element (and no input/animation dirtied anything), `on_frame` returns `None` (0 redraws, 0 `LayerCommit`s). | `sub:frt-ui` | Partial | F-005 | Rows without a widget give `None`; overscan rows do not |
| R-05 | Exit check: Injecting 500 commits into a simulated `FrameSource` between two `on_frame` calls produces **exactly 1** `Take`, **1** bundle apply and **at most 1** frame commit. A task list and its count label always display matching totals on every single frame across 1,000 random mutations. A slow `FrameSource` (> 2 ms) lets input events proceed without blocking and delivers its bundle on the next frame. A click tagged with frame `N` hits the row that was at `(x, y)` in frame `N` even after frame `N + 1` moved that row. | `sub:frt-ui` | Met | — | crates/frt-ui/src/toolkit.rs:1068, 1160, 1318, 1427. The click test only shifts by whole rows. |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show b1a8e58^:plans/ui_u1_plan.md`) | `sub:frt-ui` | n/a | — | — |

## 4. Canonical findings

### F-001 · High · Remapped click hits the wrong row when the row is clipped

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/frame.rs:700`

**Issue.** The shift is the difference of two `y0` values, but these rects are clipped to the list's top edge. Row height 36: frame N shows row A at y=72. The list is then scrolled by 102 px, so A is at -30 with 6 px visible. The user clicks A's centre (y=90), tagged N. The shift is -72 instead of -102, so the event lands at y=18. That is row B (6..42), whose 18 px checkbox spans 15..33. `Toggle(F-002)` is sent, while the function returns A.

**Evidence.** resolve_row_hit (693) → current_row_rect (386-394) → crates/frt-ui/src/list.rs:696 `.max(list_rect.y0)` → dy (701) → translate_pointer_event (708)

All places: crates/frt-ui/src/frame.rs:700-708

**Fix.** Compute the shift from unclipped row rects.

**Test.** Scroll by a non-multiple of the row height, then click with the old frame number.

**At HEAD.** Fixed (crates/frt-ui/src/list.rs:1512 `row_places` is unclipped)

### F-002 · High · Old focus ring and caret stay on screen after focus moves

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / —
- **Location:** `crates/frt-ui/src/frame.rs:958`

**Issue.** After input, only the newly focused widget's rect is marked dirty. The full redraw runs only if nothing is dirty. Clicking from text field A to B redraws B only, so A's caret and border stay in the pixels. The same happens to hover changes while anything is focused, or when a row changes in the same frame.

**Evidence.** on_pointer_event → drain_commands_and_dirty_focused (959-967) → on_frame: `dirty` not empty (902) → only that rect is drawn (911)

All places: crates/frt-ui/src/frame.rs:958-968, 902-909

**Fix.** Mark the old and new rects of every widget whose focus, hover or active state changed.

**Test.** Two text inputs, click A then B, compare the buffer with a full redraw.

**At HEAD.** Still present for the old focus (crates/frt-ui/src/frame.rs:1303-1308; only 64x64 px around the pointer is added at 987-991)

### F-003 · Medium · Failed bundle part leaves list and counter at different versions

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-02
- **Location:** `crates/frt-ui/src/frame.rs:832`

**Issue.** Parts are applied one by one, and `?` returns at the first error. If the task part succeeds and the count part fails (e.g. `UnknownRow`), the task table is at V2 and the count table at V1.
- Scrolling then shows V2 rows beside a V1 label.
- The next bundle overwrites `pending_summary` (309), so V2's changed rows are never rebound.
- With a worker, the part that did start preparing is committed alone on the next frame (771-797) and shown as `displayed_version`.
- The failed table needs a snapshot (table.rs:223-226), but the driver never reads `needs_snapshot`, and `FrameSource` has no way to ask for one.

**Evidence.** All places: crates/frt-ui/src/frame.rs:832-843, 781-793

**Fix.** Apply all or nothing (prepare all, then commit), and request a snapshot for the group on error.

**Test.** Valid task part plus invalid count part, then a frame, a scroll and another bundle.

**At HEAD.** Still present (crates/frt-ui/src/frame.rs:1084-1096, 1135-1146)

### F-004 · Medium · Release reuses the press offset, so clicks get lost

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/frame.rs:724`

**Issue.** Up uses the offset computed at Down. Down on row A in frame N gives no offset. A bundle then inserts a visible row above A, which moves down 36 px. Up, still tagged N, is delivered at the old y. The captured checkbox is not hovered, so no command is sent, yet the function returns row A.

**Evidence.** Up branch (724-735) → Masonry checkbox needs `is_active && is_hovered`

All places: crates/frt-ui/src/frame.rs:724-737

**Fix.** Resolve and remap Up by its own frame number.

**Test.** Insert a row between Down and Up.

**At HEAD.** Fixed (crates/frt-ui/src/frame.rs:932-967)

### F-005 · Medium · Edit of an invisible overscan row redraws the whole layer

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ui` / R-04
- **Location:** `crates/frt-ui/src/frame.rs:893`

**Issue.** An overscan row (one screen above and below) has a widget, so its edit sets `needs_redraw` but marks nothing dirty. `on_frame` then marks everything dirty, rasterizes the full pane and commits a frame. The test uses only row 400, which has no widget.

**Evidence.** crates/frt-ui/src/list.rs:857 → 1319-1323 (dirty `None`) → host.needs_redraw → crates/frt-ui/src/frame.rs:905

All places: crates/frt-ui/src/frame.rs:893-909

**Fix.** Do not treat a redraw without a visible rect as full damage.

**Test.** Edit the first row below the viewport, expect `None`.

**At HEAD.** Fixed since cb4209b

### F-006 · Medium · Signal queue grows without limit while no input arrives

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-ui` / —
- **Location:** `crates/frt-ui/src/frame.rs:760`

**Issue.** Every widget edit queues a `RequestRedraw` (host.rs:705-709). `on_frame` never drains the queue; only pointer and text events do. A window that receives updates without input grows until the next input event.

**Evidence.** All places: crates/frt-ui/src/frame.rs:760-950 (only drain is at 953)

**Fix.** Drain in `on_frame`, or do not queue `RequestRedraw`.

**Test.** 10,000 visible edits without input, `host.signals().len()` stays bounded.

**At HEAD.** Still present (crates/frt-ui/src/frame.rs:1295 is the only drain)

### F-007 · Low · Click on empty space hits a row inserted later

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/frame.rs:719`

**Issue.** If no row was at the point in frame N, the event passes unchanged and hits a row that arrived in N+1.

**Evidence.** All places: crates/frt-ui/src/frame.rs:719-722

**Fix.** Drop Down if a row is there now but was not in frame N.

**Test.** One-row list, click below it, insert a row first.

**At HEAD.** Fixed (crates/frt-ui/src/frame.rs:974-979)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ui`: F-001 (Remapped click hits the wrong row when the row is clipped); F-002 (Old focus ring and caret stay on screen after focus moves); F-005 (Edit of an invisible overscan row redraws the whole layer)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ui`: F-003 (Failed bundle part leaves list and counter at different versions); F-004 (Release reuses the press offset, so clicks get lost); F-007 (Click on empty space hits a row inserted later)
- `dom:concurrency-perf`: F-006 (Signal queue grows without limit while no input arrives)

## 6. High-leverage tests to add

1. Random fractional scrolls, inserts and deletes between Down and Up. The command must name the row seen in the tagged frame, or there is none.
2. After random focus, hover and data steps, the buffer equals a full redraw.
3. Fail part k of n, with and without a worker. No frame may show two versions.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Which frame number a UI service would send for frames where `on_frame` returned `None`. An unknown number falls back to the newest snapshot (664), not the nearest older one.
