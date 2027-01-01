# Audit of `75db1bc` · ui u1 implement phase C: virtualized KeyedList widget with recycling, focus pinning and key-anchored scroll

Commit of 2026-12-26, range `75db1bc^..75db1bc`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 7 Medium, 1 Low

The commit adds `KeyedList`: a list that has widgets only for the rows near the viewport, reuses them, and keeps its scroll position by key. The stated exit check is met, and rows that are inserted above do not move the view. The reuse of rows has two serious mistakes. Text that a user typed in one row can appear in another row and be saved there (F-001). A focused row outside the view misses updates and shows old data later (F-002). Rows that change their place in the sorting can make the view jump (F-003, F-005). All findings are still open today, except a part of F-004, and F-006 does no harm anymore.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Text typed in one row appears in another row and is saved there | `crates/frt-ui/src/list.rs:1310` |
| F-002 | High | A focused row outside the view misses updates and shows old data later | `crates/frt-ui/src/list.rs:1095` |
| F-003 | Medium | Rows that move past the window make the next scroll jump | `crates/frt-ui/src/list.rs:833` |
| F-004 | Medium | The Tab key follows the order of the slots, not of the rows | `crates/frt-ui/src/list.rs:301` |
| F-005 | Medium | If the top visible row moves, the whole view follows it | `crates/frt-ui/src/list.rs:1000` |
| F-006 | Medium | A `Reset` before a snapshot loses scroll position and focus | `crates/frt-ui/src/list.rs:990` |
| F-007 | Medium | A jump in the list runs the layout for each row and value | `crates/frt-ui/src/list.rs:1139` |
| F-008 | Medium | No test moves a row, types in a recycled row or compares pixels | `crates/frt-ui/tests/toolkit.rs:103` |
| F-009 | Medium | Rows allow only six fixed widgets and never see frame state | `crates/frt-ui/src/list.rs:372` |
| F-010 | Low | After clamping at the end, added rows move the view back | `crates/frt-ui/src/list.rs:1001` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/src/binding.rs` (6)<br>`crates/frt-ui/src/elements.rs` (9)<br>`crates/frt-ui/src/lib.rs` (4)<br>`crates/frt-ui/src/list.rs` (1355)<br>`crates/frt-ui/tests/toolkit.rs` (345) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "7. C — `KeyedList` widget", as of 75db1bc^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) **Data binding:** bound to a `LiveTable<R>` (by `LiveQueryId`) and a row-template closure built once per slot. | `sub:frt-ui` | Met | F-009 | The list is bound by `LiveQueryId`, and the template runs once per slot, crates/frt-ui/src/list.rs:546-593 and 1214-1240 |
| R-02 | (step 1) **Virtualization:** materializes row widgets only for the visible viewport plus overscan (configurable, default 1 screen above + 1 screen below, matching the 3-screen scrollable layer buffer of [section 5.2]). Rows outside that range have **no widgets** and cause **0 layout and 0 paint** when mutated! | `sub:frt-ui` | Met | — | `materialized_range`, crates/frt-ui/src/list.rs:957-970. Updates of other rows touch no widget, 850-853 |
| R-03 | (step 1) **Row-widget recycling & focused-row pinning:** - Row widgets live in a flat pool (`Vec<RowSlot>`). When a row scrolls out of the materialized window, its widget moves to the free list and is rebound to an entering row (updating only properties whose values differ from what the recycled widget last showed!). - **Exception:** if  | `sub:frt-ui` | Broken | F-001, F-002 | Pool and pinned focus exist, crates/frt-ui/src/list.rs:1095-1143. But the comparison uses the bound value and not what the widget shows, and a pinned row misses updates |
| R-04 | (step 1) **Key-anchored scroll position:** - Stores `ScrollAnchor { key: Option<R::Key>, offset_px: f64 }` rather than an absolute pixel offset from row 0. - After applying a bundle to `LiveTable`, resolves `anchor.key` via `LiveTable::position_of(key)` to recompute pixel offset so rows inserted or deleted above the viewport never jump w | `sub:frt-ui` | Partial | F-003, F-005, F-006, F-010 | `reconcile_anchor`, crates/frt-ui/src/list.rs:989-1023, is right for inserts and deletes above. It is wrong for moved rows, after a `Reset` and after clamping |
| R-05 | (step 1) **Dirty row propagation:** when `LiveTable::apply_bundle` reports `ChangedRow::Updated { key, columns }`: - If `key` is not in the materialized set -> do nothing (0 widget touches). - If `key` is materialized -> run only the row's bindings whose column mask intersects `columns`, and record that row's rect in `DirtyRectTracker`.  | `sub:frt-ui` | Partial | F-002, F-003 | The masks and dirty rectangles are right for rows in the window, crates/frt-ui/src/list.rs:846-869 and 1171-1196. Moves past the window and updates of a pinned row are lost |
| R-06 | Exit check: With 10,000 rows in a `LiveTable` and 29 visible (overscan ~90 materialized): updating 1,000 off-screen rows triggers **0 widget edits, 0 layouts, 0 paints**; inserting 500 rows above the viewport keeps the exact same visible keys at the exact same pixel offsets; scrolling through all 10,000 rows reuses the same small pool of row widgets without unbounded widget allocation; a focused row scrolled 5,000 rows away and back retains its focus and cursor. | `sub:frt-ui` | Met | F-007, F-008 | crates/frt-ui/tests/toolkit.rs:648-945 checks the stated cases |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 75db1bc^:plans/ui_u1_plan.md`) | `sub:frt-ui` | Met | — | The commit changes no plan, specification or results document |

## 4. Canonical findings

### F-001 · High · Text typed in one row appears in another row and is saved there

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/list.rs:1310`

**Issue.** The rows have a text input that is bound to a note, and the note is empty in most rows.
1. The user types "call Bob" in row A and clicks somewhere else without pressing Enter.
2. The user scrolls. The slot of row A is free now, and the list reuses it for row B.
3. The note of row B is also empty. This equals the last bound value, so the list does not touch the input. Row B shows "call Bob".
4. If the user presses Enter there or types on, the command has the key of row B and the text of row A. Wrong data is stored.

**Evidence.** typing changes only the `TextArea`, and `TextChange` only emits a command (crates/frt-ui/src/list.rs:910-915) → `last_value` stays "" → without the focus, the slot is recycled (1120-1143) → it is bound to the next key (1198-1212) → `apply_slot_bindings` with `None` (1242-1252) → equal and skipped (1310-1313) → `TextEnter` uses the new `bound_key` (894, 916-920). Hiding a widget does not change its text (masonry text_area.rs:832-875).

**Fix.** When a slot gets another key, always set the text of its inputs, or compare with the text that the widget shows.

**Test.** Exactly this sequence with equal column values. Row B must show its own empty note.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:1233-1246 and 1331-1334).

### F-002 · High · A focused row outside the view misses updates and shows old data later

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-03, R-05
- **Location:** `crates/frt-ui/src/list.rs:1095`

**Issue.** The user has the focus in row 10 and scrolls far away. The list keeps the widgets of row 10. A bundle inserts any row and also sets `done` of row 10. Or a snapshot replaces the table. The list does not run the bindings of row 10. The user scrolls back, and row 10 shows the old values. They stay wrong until the same column changes again. A click on the old checkbox then sends the wrong command.

**Evidence.** an insert leads to the general path (crates/frt-ui/src/list.rs:817-821) → `updated_cols` contains the key, because the row has a slot → the branch for the pinned row only moves the slot (1095-1119) → bindings run only for `target_rows` (1148, 1171-1196), and row 10 is not among them → scrolling back calls `reconcile_window` with `summary: None` (751) → the key is still in `key_to_slot`, and the mask is `None`, so nothing is applied (1172-1178).

**Fix.** Call `apply_slot_bindings` in the branch for the pinned row too, with the changed columns, or with all of them after a snapshot.

**Test.** Pin row 10, apply one bundle with an insert and an update of row 10, scroll back, and compare all values with the table. Repeat it with a snapshot.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:1141-1165 and 1215-1230).

### F-003 · Medium · Rows that move past the window make the next scroll jump

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-04, R-05
- **Location:** `crates/frt-ui/src/list.rs:833`

**Issue.** A list is sorted by a column that can change, and the user looks at row 500. A bundle gives 100 rows from above the window a new sort value, so that they now come below it. The visible rows stay on the screen, but their positions drop by 100. The list does not notice this. When the user scrolls by 1 px, the view jumps by 100 rows.

**Evidence.** the bundle has only updates (crates/frt-ui/src/list.rs:817-821) → the rows have no slot, and their new positions are outside the window, so `moved_any` stays false (822-843) → return without `reconcile_anchor` (844-871) → `scroll_y` is out of date → `scroll_by` adds to it (735) → `capture_anchor_from_scroll_y` takes the key that is now at this place (978-986).

**Fix.** Compare the present position of the anchor with `fallback_index` too, and take the general path if it differs.

**Test.** Use a row type with a changeable sort column. Move rows from above the window to below it, scroll by 1 px, and expect the same keys, moved by 1 px.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:859-908).

### F-004 · Medium · The Tab key follows the order of the slots, not of the rows

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/list.rs:301`

**Issue.** `children_ids` returns the slots in the order in which they were created. After scrolling, a slot of an early row holds a row from far below, but it is still the first child. Example: rows 0 to 57 fill the first 58 slots. The user scrolls down by 30 rows, and row 58 gets the slot of row 0. Tab from row 57 then goes to row 59. Shift and Tab from row 1 goes to row 58. Screen readers read the rows in the same wrong order.

**Evidence.** recycled slots stay at their place in the pool (crates/frt-ui/src/list.rs:1198-1212) → `children_ids` (301-303) → Masonry walks the children in this order for Tab (masonry_core update.rs:554-608) and for the accessibility tree (accessibility.rs:112-120). Checkbox and text input accept the focus.

**Fix.** Return the children sorted by the index of their row, and tell Masonry when the order changes.

**Test.** Scroll by 30 rows, press Tab through the list, and expect the order of the rows.

**At HEAD.** Tab is still wrong (crates/frt-ui/src/list.rs:339-341). Screen readers were fixed in `47f7c99`, which describes the rows in their order (crates/frt-ui/src/access.rs:61-96).

### F-005 · Medium · If the top visible row moves, the whole view follows it

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-ui` / R-04
- **Location:** `crates/frt-ui/src/list.rs:1000`

**Issue.** A list is sorted by votes, and the top visible row is at position 500. A teammate gives this row many votes, and it moves to position 0. The list takes it as the anchor and scrolls to position 0. Everything that the user was reading disappears, because of a change in one row. The wording of the plan allows this. But specification 3.3 wants the opposite, namely that changes of teammates do not move what the user is looking at. So my confidence is medium.

**Evidence.** the row has a slot and another position, so `moved_any` is true (crates/frt-ui/src/list.rs:827-832) → `reconcile_anchor` computes `scroll_y` from the new position of the anchor (999-1004). The other visible rows are in `visible_candidates`, but they are used only after a deletion (1006-1014).

**Fix.** If the anchor itself has changed its place, use the next visible row that did not move.

**Test.** Move the top visible row to position 0, and expect the other visible rows at their old places.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:1042-1049).

### F-006 · Medium · A `Reset` before a snapshot loses scroll position and focus

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-ui` / R-04
- **Location:** `crates/frt-ui/src/list.rs:990`

**Issue.** The specification of this time says that an app loads a snapshot after a `Reset` and "keeps scroll position and focus" (specs/frt_app.md:230). `Change::Reset` empties the table, and the snapshot follows later. If the list is synchronized in between, it forgets its anchor, goes to row 0, and recycles the focused row. The snapshot then shows the start of the list.

**Evidence.** crates/frt-app/src/table.rs:399-405 makes an empty table with `replaced` → `reconcile_anchor` sets `scroll_y` to 0 and the anchor to its default (crates/frt-ui/src/list.rs:990-995) → `table.contains` is false for the focused row, so it is recycled (1095, 1120-1143) → the snapshot finds no anchor.

**Fix.** Keep the anchor, the offset and the focused key while the table is empty, and use them for the next snapshot.

**Test.** Scroll to row 500, apply `Reset` and synchronize, apply the snapshot and synchronize, and expect the same top row.

**At HEAD.** The code is the same (crates/frt-ui/src/list.rs:1033-1038). It does no harm now, because crates/frt-app/src/live.rs:400 sends `Reset` only when the right to the rows is gone.

### F-007 · Medium · A jump in the list runs the layout for each row and value

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-ui` / R-06
- **Location:** `crates/frt-ui/src/list.rs:1139`

**Issue.** The list hides, shows and fills each slot with separate calls of `edit_widget`. Each call runs all rewrite passes, and the layout of the list goes over all slots. If the user jumps to another place, about 88 rows are replaced. That is one call to hide and one to show each row, and one more for each value that differs. So one jump runs the layout hundreds of times, where once would be enough.

**Evidence.** crates/frt-ui/src/list.rs:1139-1142 (hide), 1207-1211 (show), 1315-1324 (each value) → `MasonryHost::edit_widget` → `run_rewrite_passes` (masonry_core render_root.rs:842-856) → layout over all slots (258-270). `ab0fac0` (retained element builders, BindingTable) has the same mistake for single bindings, finding F-003 there.

**Fix.** Make all changes of one `reconcile_window` inside a single `edit_widget` call on the list.

**Test.** Jump by 5,000 rows, and expect a small fixed number of layout passes in `host.stats()`.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:1184-1187, 1241-1245 and 1336).

### F-008 · Medium · No test moves a row, types in a recycled row or compares pixels

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ui` / R-04, R-05, R-06
- **Location:** `crates/frt-ui/tests/toolkit.rs:103`

**Issue.** The sort key of the test rows is their id, which never changes. So the code for moved rows never runs, and F-003 and F-005 pass unnoticed. No test updates a pinned row (F-002) or types in a row that is recycled later (F-001). The test for a deleted anchor promises the exact old offset of 24 px, but it only checks that key 1,501 is visible somewhere. No test compares a dirty draw of the list with a full draw.

**Evidence.** `order_key_at` returns `key_at` (crates/frt-ui/tests/toolkit.rs:103-105); comment and assertion at 786-799; the focus test (830-945) applies no bundle while the row is away.

**Fix.** Add a sort column that can change, and check exact offsets.

**Test.** Apply random bundles of inserts, deletes, moves, updates and snapshots, mixed with scrolls, focus and typing. After each step, all values, keys and offsets equal a simple model, and the dirty draw equals a full draw.

**At HEAD.** Still present (crates/frt-ui/tests/toolkit.rs:103-105). The random runs have the same fixed key (crates/frt-sim/src/ui.rs:159-161).

### F-009 · Medium · Rows allow only six fixed widgets and never see frame state

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ui` / R-01
- **Location:** `crates/frt-ui/src/list.rs:372`

**Issue.** Specification 3.1 builds rows from the normal elements, and a binding may read frame state such as hover. `RowSlotBuilder` is a second, smaller set of builders. A row is one flat line of widgets. It cannot contain a `Column`, a nested `Row`, or a `When` with anything but a badge of fixed text. Every builder ignores the frame state, so a row cannot show hover, selection or a drag.

**Evidence.** the parameter is named `_fs` and unused in crates/frt-ui/src/list.rs:384, 407, 429, 447 and 486. `KeyedList` also has no call for changes of the frame state.

**Fix.** Let the row template use `Element` with bindings relative to the row, and run them for changed frame state too. This also closes finding F-005 of `ab0fac0` (retained element builders, BindingTable).

**Test.** A list row with a binding to a frame state changes its look without a bundle.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:423, 446, 468, 486 and 525).

### F-010 · Low · After clamping at the end, added rows move the view back

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ui` / R-04
- **Location:** `crates/frt-ui/src/list.rs:1001`

**Issue.** A list has 100 rows, the view shows 10 of them, and the user is at the end with rows 90 to 99. Rows 95 to 99 are deleted, so the view shows 85 to 94. Later, five rows are added at the end. The view jumps to 90 to 99, although nothing above it has changed.

**Evidence.** `scroll_y` is clamped, but the function returns with the old anchor key and offset (crates/frt-ui/src/list.rs:1000-1005) → the next call computes the position from them again.

**Fix.** Capture the anchor again whenever clamping has changed `scroll_y`.

**Test.** This sequence. The visible keys stay 85 to 94 after the rows are added.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:1043-1048).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ui`: F-001 (Text typed in one row appears in another row and is saved there); F-002 (A focused row outside the view misses updates and shows old data later); F-009 (Rows allow only six fixed widgets and never see frame state)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ui`: F-003 (Rows that move past the window make the next scroll jump); F-004 (The Tab key follows the order of the slots, not of the rows); F-005 (If the top visible row moves, the whole view follows it); F-006 (A `Reset` before a snapshot loses scroll position and focus); F-007 (A jump in the list runs the layout for each row and value); F-010 (After clamping at the end, added rows move the view back)
- `dom:testing`: F-008 (No test moves a row, types in a recycled row or compares pixels)

## 6. High-leverage tests to add

- The random test under F-008 would find (F-001), F-002, F-003, F-005 and F-010 at once.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-001 and F-002 were reproduced with the code of `d656ee4`, in temporary tests next to `crates/frt-ui/tests/toolkit.rs`:
- F-001: "call Bob" was typed in row 3, the field lost the focus, and the list went to row 1,000. Row 1,003 then showed "call Bob", while its note in the table was empty. The test did not press Enter there, so the wrong command itself rests on reading the code.
- F-002: row 3 had the focus and was out of view. One bundle changed its title and inserted another row. Back at the start of the list, the row still showed "old title", while the table had "new title".

**Not verified:**

- F-007: I counted the calls in the code and did not measure the time of a jump.
- F-006: At this commit nothing outside the simulation sends a `Reset`. I rely on the specification and on the comment in crates/frt-app/src/bundle.rs:60 for the order of events.
