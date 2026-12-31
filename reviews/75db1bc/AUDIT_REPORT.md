# Audit of `75db1bc` · ui u1 implement phase C: virtualized KeyedList widget with recycling, focus pinning and key-anchored scroll

Commit of 2026-12-26, range `75db1bc^..75db1bc`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 3 Medium, 1 Low

The list creates widgets only for the rows near the viewport, and rows that are inserted above it do not move what the user sees.

Recycling has two serious mistakes. A row that is kept because it has the focus gets no more updates (F-001). Text that the user has typed can appear in another row (F-002). Both are still open at HEAD.
A
B
C
D
E
F

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A pinned focused row misses updates and later shows old data | `crates/frt-ui/src/list.rs:1095` |
| F-002 | High | Typed text appears in another row when a slot is reused | `crates/frt-ui/src/list.rs:1308` |
| F-003 | Medium | Rows that move past the viewport make the next scroll jump | `crates/frt-ui/src/list.rs:833` |
| F-004 | Medium | Tab key and screen readers follow pool order, not row order | `crates/frt-ui/src/list.rs:301` |
| F-005 | Medium | No test moves a row or checks the drawn pixels | `crates/frt-ui/tests/toolkit.rs:103` |
| F-006 | Low | Rows added at the end can move a clamped list | `crates/frt-ui/src/list.rs:999` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/src/binding.rs` (6)<br>`crates/frt-ui/src/elements.rs` (9)<br>`crates/frt-ui/src/lib.rs` (4)<br>`crates/frt-ui/src/list.rs` (1355)<br>`crates/frt-ui/tests/toolkit.rs` (345) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "7. C — `KeyedList` widget", as of 75db1bc^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) **Data binding:** bound to a `LiveTable<R>` (by `LiveQueryId`) and a row-template closure built once per slot. | `sub:frt-ui` | Met | — | crates/frt-ui/src/list.rs:546-593, 1214-1240 |
| R-02 | (step 1) **Virtualization:** materializes row widgets only for the visible viewport plus overscan (configurable, default 1 screen above + 1 screen below, matching the 3-screen scrollable layer buffer of [section 5.2]). Rows outside that range have **no widgets** and cause **0 layout and 0 paint** when mutated! | `sub:frt-ui` | Met | — | crates/frt-ui/src/list.rs:957-970, 1053-1057 |
| R-03 | (step 1) **Row-widget recycling & focused-row pinning:** - Row widgets live in a flat pool (`Vec<RowSlot>`). When a row scrolls out of the materialized window, its widget moves to the free list and is rebound to an entering row (updating only properties whose values differ from what the recycled widget last showed!). - **Exception:** if  | `sub:frt-ui` | Broken | F-001, F-002 | Pool and pinning exist (crates/frt-ui/src/list.rs:1095-1143), but a pinned row misses updates and typed text moves to other rows |
| R-04 | (step 1) **Key-anchored scroll position:** - Stores `ScrollAnchor { key: Option<R::Key>, offset_px: f64 }` rather than an absolute pixel offset from row 0. - After applying a bundle to `LiveTable`, resolves `anchor.key` via `LiveTable::position_of(key)` to recompute pixel offset so rows inserted or deleted above the viewport never jump w | `sub:frt-ui` | Partial | F-003, F-006 | crates/frt-ui/src/list.rs:972-1023. Works for inserts and removals above, not for moved rows |
| R-05 | (step 1) **Dirty row propagation:** when `LiveTable::apply_bundle` reports `ChangedRow::Updated { key, columns }`: - If `key` is not in the materialized set -> do nothing (0 widget touches). - If `key` is materialized -> run only the row's bindings whose column mask intersects `columns`, and record that row's rect in `DirtyRectTracker`.  | `sub:frt-ui` | Partial | F-001, F-003, F-004 | crates/frt-ui/src/list.rs:811-871, 1171-1196 |
| R-06 | Exit check: With 10,000 rows in a `LiveTable` and 29 visible (overscan ~90 materialized): updating 1,000 off-screen rows triggers **0 widget edits, 0 layouts, 0 paints**; inserting 500 rows above the viewport keeps the exact same visible keys at the exact same pixel offsets; scrolling through all 10,000 rows reuses the same small pool of row widgets without unbounded widget allocation; a focused row scrolled 5,000 rows away and back retains its focus and cursor. | `sub:frt-ui` | Met | F-005 | tests/toolkit.rs:647-954 for the stated cases |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 75db1bc^:plans/ui_u1_plan.md`) | `sub:frt-ui` | Partial | — | No plan or spec text changed; results document written later in d570f82. Its later section C does not mention the gaps below |

## 4. Canonical findings

### F-001 · High · A pinned focused row misses updates and later shows old data

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-03, R-05
- **Location:** `crates/frt-ui/src/list.rs:1095`

**Issue.** Focus is in row 10, and the user scrolls away. A bundle inserts any row and also sets `done` of row 10; a snapshot does the same. The user scrolls back, and row 10 still shows the old `done` until that column changes again.

**Evidence.** An insert forces the general path (817-821, 878-879) → `updated_cols` gets key 10 because it is in `key_to_slot` (1068-1071) → the pin branch only moves the slot (1096-1119) → bindings run only for `target_rows` (1148, 1172-1190), and row 10 is not in it → scrolling back passes `summary: None` (751), so `mask_opt` is `None` and nothing is applied.

All places: crates/frt-ui/src/list.rs:1095-1119, 1171-1176

**Fix.** Run `apply_slot_bindings` in the pin branch too, with the changed columns, or with all of them when `replaced`.

**Test.** Pin row 10, apply insert + update of row 10, scroll back, compare every bound value with the table; repeat with a snapshot.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:1141-1163, 1216-1220)

### F-002 · High · Typed text appears in another row when a slot is reused

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/list.rs:1308`

**Issue.** Rows have an input bound to a column that is empty in most rows. The user types "call Bob" in row A, clicks elsewhere and scrolls. The slot is reused for row B, whose value is also "". It equals `last_value`, so B shows "call Bob". Enter there sends row B's key with A's text, so wrong data gets stored.

**Evidence.** Typing changes only the TextArea; `TextChange` only emits a command (910-915) → the unfocused slot is evicted (1120-1143) and rebound (1199-1212) → `apply_slot_bindings(.., None, ..)` (1245) → equal, skipped (1310) → `TextEnter` uses the new key (894, 916-920).

All places: crates/frt-ui/src/list.rs:1308-1313

**Fix.** On rebind, compare a text input with the text it shows, or always reset it.

**Test.** Exactly this sequence, with equal column values.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:1331)

### F-003 · Medium · Rows that move past the viewport make the next scroll jump

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-04, R-05
- **Location:** `crates/frt-ui/src/list.rs:833`

**Issue.** List sorted by a column that can change, scrolled to row 500. 100 rows from above the window get a sort value that puts them below it. Nothing visible moves, but all visible positions drop by 100. The next scroll by 1 px jumps by 100 rows.

**Evidence.** Only updates → keys not materialized and new positions outside the window (834-842) → `moved_any` is false → returns at 870 without `reconcile_anchor` → `scroll_y` and `row_index` are stale → `scroll_by` uses the stale `scroll_y` (735) → `capture_anchor_from_scroll_y` takes the key now at that position (979-980).

All places: crates/frt-ui/src/list.rs:833-844

**Fix.** Also compare the anchor's position with `fallback_index`, and reconcile if it differs.

**Test.** A row type with a changeable order key; move rows across the window, scroll by 1 px, expect the same keys shifted by 1 px.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:847-906)

### F-004 · Medium · Tab key and screen readers follow pool order, not row order

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-05
- **Location:** `crates/frt-ui/src/list.rs:301`

**Issue.** After scrolling by one row, the slot of row 0 holds the newest bottom row but is still the first child. Tab from the row above it leaves the list instead of reaching it, and screen readers read it first.

**Evidence.** Slots are rebound in place (1199-1212) → `children_ids` returns pool order → masonry update.rs:570-594 walks it for Tab, and accessibility.rs:112-120 for the tree.

All places: crates/frt-ui/src/list.rs:301-303

**Fix.** Return children sorted by row index and call `children_changed` when the order changes.

**Test.** Scroll by one row, press Tab through the list, expect row order.

**At HEAD.** Tab still present (crates/frt-ui/src/list.rs:340); screen reader order fixed (access.rs:61-96)

### F-005 · Medium · No test moves a row or checks the drawn pixels

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ui` / R-05, R-06
- **Location:** `crates/frt-ui/tests/toolkit.rs:103`

**Issue.** The order key is the fixed id, so the whole "moved" path (crates/frt-ui/src/list.rs:827-842) never runs. No test inserts or removes inside the window with dirty rects and compares with a full draw. The deleted-anchor test promises "exact previous y offset (24 px)" but only checks that key 1501 is visible somewhere. A, B and C pass unnoticed.

**Evidence.** `order_key_at` returns `key_at`; assertion at 795-799.

All places: crates/frt-ui/tests/toolkit.rs:103-105, 786-799

**Fix.** Use a changeable order key and assert exact offsets.

**Test.** See below.

**At HEAD.** Still present (crates/frt-ui/src/toolkit.rs:103-104; frt-sim/src/ui.rs:159-160 has the same fixed key)

### F-006 · Low · Rows added at the end can move a clamped list

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ui` / R-04
- **Location:** `crates/frt-ui/src/list.rs:999`

**Issue.** 100 rows, 10 visible, scrolled to the end (rows 90-99). Removing the last 5 clamps the view to 85-94. Adding 5 at the end later jumps back to 90-99.

**Evidence.** `scroll_y` is clamped, but the anchor keeps its old key and offset and returns → the next reconcile uses them again.

All places: crates/frt-ui/src/list.rs:999-1004

**Fix.** Capture the anchor again whenever the clamp changed `scroll_y`.

**Test.** This sequence.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:1042-1048)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ui`: F-001 (A pinned focused row misses updates and later shows old data); F-002 (Typed text appears in another row when a slot is reused)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ui`: F-003 (Rows that move past the viewport make the next scroll jump); F-004 (Tab key and screen readers follow pool order, not row order); F-006 (Rows added at the end can move a clamped list)
- `dom:testing`: F-005 (No test moves a row or checks the drawn pixels)

## 6. High-leverage tests to add

1. Random bundles (insert, remove, move, update, snapshot) with random scrolls and focus. After each step every materialized row's widgets equal the table, and visible keys and offsets equal a simple model.
2. The same run, comparing the dirty draw with a full draw.
3. Text typed in recycled rows never appears under another key.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - If the anchor row itself moves, the view follows it, possibly thousands of rows away (crates/frt-ui/src/list.rs:1000-1004). The plan's wording allows this, but it conflicts with "never jump what the user is looking at".
- Cost of a page jump: every slot and binding edit runs all Masonry passes on its own (crates/frt-ui/src/list.rs:1113, 1139, 1160, 1207, 1315), so many layouts per jump. Not measured, and the results document has no scroll timing.
- F-001 `Reset` followed by a snapshot loses scroll position and focus (crates/frt-ui/src/list.rs:990-995). I did not check when resets happen.
