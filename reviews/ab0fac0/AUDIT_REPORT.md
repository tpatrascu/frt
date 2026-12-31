# Audit of `ab0fac0` · ui u1 implement phase B: retained element builders, BindingTable, WhenSlot, External3D and value diffing

Commit of 2026-12-26, range `ab0fac0^..ab0fac0`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 2 Medium, 1 Low

The builders keep their widgets, and a changed value reaches exactly the widget that shows it.

If the change alters the layout, neighbours that move are not drawn again, and their old pixels stay on the screen (F-001). A text field that is bound to a value also loses the connection to what the user has typed (F-002). F-001 is still in the code at HEAD.
A
B
C
D

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Layout changes leave old pixels of moved neighbours on screen | `crates/frt-ui/src/binding.rs:227` |
| F-002 | Medium | Bound text inputs ignore what the user has typed | `crates/frt-ui/src/binding.rs:872` |
| F-003 | Medium | The List element builder was never written | `crates/frt-ui/src/elements.rs:727` |
| F-004 | Low | A hidden When still takes the gap of its container | `crates/frt-ui/src/elements.rs:374` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/Cargo.toml` (5)<br>`crates/frt-ui/src/binding.rs` (939)<br>`crates/frt-ui/src/elements.rs` (734)<br>`crates/frt-ui/src/lib.rs` (11)<br>`crates/frt-ui/tests/toolkit.rs` (609) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "6. B — Retained element tree and binding table", as of ab0fac0^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) Declarative element builders matching [section 3.1 of the spec]: `Label`, `Checkbox`, `Button`, `Badge`, `TextInput`, `Row`, `Column`, `When`, `List`, `External3D`. | `sub:frt-ui` | Partial | F-003 | crates/frt-ui/src/elements.rs:62-725. No `List` builder; only `RawWidget`, crates/frt-ui/src/elements.rs:727-734 |
| R-02 | (step 1) The screen description function runs **once** to construct the retained Masonry widget tree and populate a flat `BindingTable` (indexed by `LiveQueryId`, `RowKey`, `ColumnMask`, and `FrameStateId`). | `sub:frt-ui` | Met | — | `build_ui` crates/frt-ui/src/elements.rs:49-53; indexes crates/frt-ui/src/binding.rs:628-641, 685-715 |
| R-03 | (step 1) Each binding records: - its source (`Column(col_bit)`, `FrameState(id)`, or pure derived function of columns/frame state), - its target `WidgetId` and setter, - its last applied value (for value diffing — skips calling Masonry mutators whenever `new == old`), - its work class (`PaintOnly`, `Layout`, or `Structure` for `When` sho | `sub:frt-ui` | Met | F-002 | crates/frt-ui/src/binding.rs:180-214, 620-625, 855-888. The compared value is wrong for text inputs |
| R-04 | (step 1) Handlers (e.g. `Checkbox::on_toggle`, `Button::on_click`) enqueue typed app commands into a `CommandOutbox` — they **never** mutate the bound widget property directly ([section 3.2]). | `sub:frt-ui` | Met | — | `dispatch_signals` crates/frt-ui/src/binding.rs:893-938 |
| R-05 | (step 1) Frame-state bindings (`cx.state(Hover)`, etc.) update the same binding table without touching any `LiveTable`. | `sub:frt-ui` | Met | — | crates/frt-ui/src/binding.rs:824-853 |
| R-06 | Verify `When::new(cond, \|\| Badge::new("Overdue"))`: toggling the condition inserts/removes or stashes/unstashes only that child widget (marking `Structure`), leaving all sibling widgets untouched. | `sub:frt-ui` | Partial | F-001, F-004 | crates/frt-ui/src/elements.rs:341-349 touches only the slot, but siblings that move are not redrawn |
| R-07 | Exit check: Changing column `done` runs only the `Checkbox` binding (`PaintOnly`, 0 layouts); changing `title` runs only the `Label` binding (`Layout`); changing `due` without crossing `is_overdue` skips `When` completely (0 layout, 0 paint); changing an unbound column runs 0 bindings and emits 0 `RequestRedraw` signals. Clicking a `Checkbox` emits the command and leaves `Checkbox.checked` unchanged until the next bundle flips `done`. | `sub:frt-ui` | Met | F-001 | tests/toolkit.rs:213-440 and 442-549 check it by counters, not by pixels |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show ab0fac0^:plans/ui_u1_plan.md`) | `sub:frt-ui` | Partial | — | No plan or spec text changed. The results document does not exist yet (written in d570f82). Its later section B claims nothing false that I found |

## 4. Canonical findings

### F-001 · High · Layout changes leave old pixels of moved neighbours on screen

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-06
- **Location:** `crates/frt-ui/src/binding.rs:227`

**Issue.** Only the old and new box of the changed widget become dirty. Take `Row[Label(title), Badge("Taken")]` where the title grows by 50 px. The badge moves 50 px right. Its old pixels beyond the new label stay, and its new right part is never drawn. The same happens below or beside a `When` that toggles. It stays wrong until something else redraws that area.

**Evidence.** evaluate_candidates crates/frt-ui/src/binding.rs:876-882 → apply_property_target 248-254 → `edit_widget` runs layout at once (masonry_core render_root.rs:851-853) and siblings move → only the target's box is marked 293-297 → `rasterize_root_layer` crates/frt-ui/src/render.rs:1129-1151 draws only these rects. The next commit marks the whole row band in lists for exactly this reason (crates/frt-ui/src/list.rs:1329-1332); `BindingTable` has nothing like it.

All places: crates/frt-ui/src/binding.rs:227-231 and 293-297

**Fix.** For `Layout` and `Structure`, mark the boxes of all widgets that moved, or the old and new box of the nearest ancestor whose size stayed the same.

**Test.** Change a label's width with a visible badge to its right, then compare the dirty draw with a full draw pixel for pixel.

**At HEAD.** Still present (crates/frt-ui/src/binding.rs:170-250, called from crates/frt-ui/src/frame.rs:446-453; crates/frt-ui/src/layer.rs:385 uses only these rects)

### F-002 · Medium · Bound text inputs ignore what the user has typed

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/binding.rs:872`

**Issue.** `last_value` is the last value the binding set, but a `TextArea` changes its own text.
(1) Input bound to a draft state "". The user types "Buy milk" and presses Enter, and the app sets the draft to "". "" == "" is skipped, so the field cannot be cleared.
(2) Title "A". The user types "B", then "C". The bundle with "AB" arrives, `reset_text("AB")` deletes the "C" and moves the caret to the end.

**Evidence.** Masonry text_area.rs:711-715 changes the text and emits `Changed` → dispatch_signals crates/frt-ui/src/binding.rs:915-920 only emits a command → `last_value` stays old → 872 skips, or 278 overwrites.

All places: crates/frt-ui/src/binding.rs:872-883 and 273-280

**Fix.** Compare with the text the widget shows now, and do not reset a focused input with an echo of an earlier edit. Drafts belong to U3, but this binding is already offered here.

**Test.** Both sequences above.

**At HEAD.** Still present (crates/frt-ui/src/binding.rs:827, 225-231)

### F-003 · Medium · The List element builder was never written

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ui` / R-01
- **Location:** `crates/frt-ui/src/elements.rs:727`

**Issue.** The plan names `List` among the builders, and spec 3.1 shows a row template made of the same elements. 75db1bc does not close this. `KeyedList::new` returns a controller plus a raw widget, and its `RowSlotBuilder` is a second, smaller set of builders. A row cannot contain `Column`, a `When` with anything but a fixed badge, or a frame-state binding: every builder drops the state as `_fs` (75db1bc crates/frt-ui/src/list.rs:384, 407, 429, 447, 486). So a hover or selection style in a row is impossible.

**Evidence.** `RawWidget::build` crates/frt-ui/src/elements.rs:730-733 registers nothing in the `BindingTable`.

All places: crates/frt-ui/src/elements.rs:727-734; lib.rs:15-18

**Fix.** Let row templates use `Element`, with row-relative bindings, or change plan and spec.

**Test.** A list row with a frame-state binding that updates without a bundle.

**At HEAD.** Still present (crates/frt-ui/src/elements.rs:771; no `List` in frt-ui)

### F-004 · Low · A hidden When still takes the gap of its container

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ui` / R-06
- **Location:** `crates/frt-ui/src/elements.rs:374`

**Issue.** The comment says a hidden child takes 0 space. In `Row[A, When(false), B]` B is 8 px too far right, because Flex adds a gap per child.

**Evidence.** WhenSlot measures 0 → masonry flex.rs:716 counts all children → 1146-1147 adds the gap after each.

All places: crates/frt-ui/src/elements.rs:374-378, 419-420, 641, 719

**Fix.** Leave hidden slots out of the gaps, or correct the comment.

**Test.** Compare B's position with and without the hidden `When`.

**At HEAD.** Still present (crates/frt-ui/src/elements.rs:463-464)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ui`: F-001 (Layout changes leave old pixels of moved neighbours on screen); F-003 (The List element builder was never written)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ui`: F-002 (Bound text inputs ignore what the user has typed); F-004 (A hidden When still takes the gap of its container)

## 6. High-leverage tests to add

1. Random tree of rows, columns, labels and `When`: after every binding change, dirty draw equals full draw.
2. `TextInput` with binding and handlers: type, echo, reject, clear. `Button` and `TextInput` elements have no test in toolkit.rs.
3. `When` between two siblings: positions and pixels after show and hide.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - F-001 removed row leaves its bindings with the old values (crates/frt-ui/src/binding.rs:867-869), and its handlers still send commands. Neither plan nor spec says what should happen.
- Whether a changed label inside a hidden `When` causes a needless layout and frame.
