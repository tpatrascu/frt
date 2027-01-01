# Audit of `ab0fac0` · ui u1 implement phase B: retained element builders, BindingTable, WhenSlot, External3D and value diffing

Commit of 2026-12-26, range `ab0fac0^..ab0fac0`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 4 Medium, 2 Low

The commit adds the element builders, the `BindingTable`, `WhenSlot`, `External3D` and the `CommandOutbox`. The screen description runs once, and a changed column runs only the bindings that read it. Two serious mistakes remain. If a change alters the layout, widgets that move are not drawn again, so wrong pixels stay on the screen (F-001). A `TextInput` with a binding fights with the user who types in it (F-002). The plan also asks for a `List` builder, which is missing (F-005). Of all findings, only F-008 is completely fixed today, and F-006 is partly covered by later tests.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Widgets that move because of a layout change are not drawn again | `crates/frt-ui/src/binding.rs:227` |
| F-002 | High | A bound text input overwrites typed text and cannot be cleared | `crates/frt-ui/src/binding.rs:872` |
| F-003 | Medium | Every changed binding runs its own pass over the layout | `crates/frt-ui/src/binding.rs:877` |
| F-004 | Medium | Widgets keep showing a deleted row, and their handlers still send commands | `crates/frt-ui/src/binding.rs:867` |
| F-005 | Medium | The `List` element builder is missing | `crates/frt-ui/src/elements.rs:727` |
| F-006 | Medium | The tests check counters, but never the picture or text inputs | `crates/frt-ui/tests/toolkit.rs:217` |
| F-007 | Low | A hidden `When` still takes the gap of its container | `crates/frt-ui/src/elements.rs:419` |
| F-008 | Low | Keys from the query macro cannot be used for bindings | `crates/frt-ui/src/binding.rs:37` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/Cargo.toml` (5)<br>`crates/frt-ui/src/binding.rs` (939)<br>`crates/frt-ui/src/elements.rs` (734)<br>`crates/frt-ui/src/lib.rs` (11)<br>`crates/frt-ui/tests/toolkit.rs` (609) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "6. B — Retained element tree and binding table", as of ab0fac0^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) Declarative element builders matching [section 3.1 of the spec]: `Label`, `Checkbox`, `Button`, `Badge`, `TextInput`, `Row`, `Column`, `When`, `List`, `External3D`. | `sub:frt-ui` | Partial | F-005 | All builders except `List` are in crates/frt-ui/src/elements.rs:62-725. For a list there is only `RawWidget`, crates/frt-ui/src/elements.rs:727-734 |
| R-02 | (step 1) The screen description function runs **once** to construct the retained Masonry widget tree and populate a flat `BindingTable` (indexed by `LiveQueryId`, `RowKey`, `ColumnMask`, and `FrameStateId`). | `sub:frt-ui` | Met | F-008 | `build_ui` runs the description once, crates/frt-ui/src/elements.rs:49-53. The indexes are in crates/frt-ui/src/binding.rs:628-641 and 685-715. Generated keys do not fit without extra code |
| R-03 | (step 1) Each binding records: - its source (`Column(col_bit)`, `FrameState(id)`, or pure derived function of columns/frame state), - its target `WidgetId` and setter, - its last applied value (for value diffing — skips calling Masonry mutators whenever `new == old`), - its work class (`PaintOnly`, `Layout`, or `Structure` for `When` sho | `sub:frt-ui` | Partial | F-002 | Source, target, work class and last value are stored, crates/frt-ui/src/binding.rs:180-214 and 620-625. For a `TextInput` the last value is not what the widget shows |
| R-04 | (step 1) Handlers (e.g. `Checkbox::on_toggle`, `Button::on_click`) enqueue typed app commands into a `CommandOutbox` — they **never** mutate the bound widget property directly ([section 3.2]). | `sub:frt-ui` | Met | — | `dispatch_signals` only pushes into the outbox, crates/frt-ui/src/binding.rs:893-938 |
| R-05 | (step 1) Frame-state bindings (`cx.state(Hover)`, etc.) update the same binding table without touching any `LiveTable`. | `sub:frt-ui` | Met | — | `apply_frame_state_changes` needs no change of a `LiveTable`, crates/frt-ui/src/binding.rs:824-853 |
| R-06 | Verify `When::new(cond, \|\| Badge::new("Overdue"))`: toggling the condition inserts/removes or stashes/unstashes only that child widget (marking `Structure`), leaving all sibling widgets untouched. | `sub:frt-ui` | Partial | F-001, F-007 | `WhenSlot::set_visible` changes only its child, crates/frt-ui/src/elements.rs:341-349. Siblings that move because of it are not drawn again, and a hidden slot keeps its gap |
| R-07 | Exit check: Changing column `done` runs only the `Checkbox` binding (`PaintOnly`, 0 layouts); changing `title` runs only the `Label` binding (`Layout`); changing `due` without crossing `is_overdue` skips `When` completely (0 layout, 0 paint); changing an unbound column runs 0 bindings and emits 0 `RequestRedraw` signals. Clicking a `Checkbox` emits the command and leaves `Checkbox.checked` unchanged until the next bundle flips `done`. | `sub:frt-ui` | Met | F-006 | crates/frt-ui/tests/toolkit.rs:217-440 and 465-562 check every stated case with counters. They do not check pixels |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show ab0fac0^:plans/ui_u1_plan.md`) | `sub:frt-ui` | Met | — | The commit changes six code files and no plan, specification or results document |

## 4. Canonical findings

### F-001 · High · Widgets that move because of a layout change are not drawn again

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-03, R-06
- **Location:** `crates/frt-ui/src/binding.rs:227`

**Issue.** A binding marks only the old and the new box of its own widget as dirty. Other widgets that the new layout moves are not marked. Example: a `Row` has a `Label` for the title and a `Badge` to its right. A teammate makes the title 50 px longer. The badge moves 50 px to the right. Only the part of it that lies under the new box of the label is drawn again. The old right part of the badge stays on the screen, and its new right part is missing. The same happens to everything to the right of or below a `When` that appears or disappears. The picture stays wrong until something else redraws that area.

**Evidence.** `evaluate_candidates` (crates/frt-ui/src/binding.rs:877-882) → `apply_property_target` marks the old box (227-231) → `host.edit_widget` runs the layout at once, because Masonry's `edit_widget` calls `run_rewrite_passes` (masonry_core render_root.rs:842-856), so the siblings move → only the new box of the same widget is marked (293-297) → `rasterize_root_layer` passes these rectangles on (crates/frt-ui/src/render.rs:1129-1152), and `render_dirty` draws nothing else (429-525). The next commit `75db1bc` (virtualized KeyedList widget) marks the whole band of a row for exactly this reason (crates/frt-ui/src/list.rs:1329-1332). Nothing like it exists for the `BindingTable`.

**Fix.** After a change of the class `Layout` or `Structure`, mark the old and new boxes of all widgets that moved. It is simpler to mark the nearest ancestor whose own box stayed the same.

**Test.** Put a visible badge to the right of a bound label, change the length of the label, draw only the dirty rectangles, and compare the buffer with a full draw pixel by pixel.

**At HEAD.** Still present (crates/frt-ui/src/binding.rs:179-183 and 245-249). `sync_ui` passes only these rectangles (crates/frt-ui/src/frame.rs:446-453), and crates/frt-ui/src/layer.rs:385-427 draws only them.

### F-002 · High · A bound text input overwrites typed text and cannot be cleared

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui` / R-01, R-03
- **Location:** `crates/frt-ui/src/binding.rs:872`

**Issue.** The table compares a new value with the last value that the binding has set. A `TextInput` also changes its own text when the user types. So the comparison uses the wrong value.
1. The field shows "hello", and the caret is after "he". The user types "X". The app saves "heXllo", and the binding gets this value. It differs from "hello", so `reset_text` runs. The caret jumps to the end, and the next letter lands there. Letters that the user has typed since then are lost. A running input method loses its composition.
2. The field is bound to a draft that is "". The user types "Buy milk" and presses Enter, and the app sets the draft to "" again. This equals the last bound value, so the table skips it. The text stays in the field. For the same reason, an app cannot refuse an edit by keeping the old value.

**Evidence.** Typing changes the text inside Masonry's `TextArea` and only sends `TextAction::Changed` (masonry text_area.rs:710-716) → `dispatch_signals` only emits a command (crates/frt-ui/src/binding.rs:915-926) → `last_value` stays old → case 2 is skipped at 872-875, and case 1 runs `TextArea::reset_text` (273-280), which clears the composition and moves the caret to the end (masonry text_area.rs:334-352).

**Fix.** Compare the new value with the text that the widget shows now. Do not reset a focused field if the value is only the echo of an earlier edit of this user.

**Test.** Type in the middle of a bound field, send the same text back through a bundle, and check text and caret. Then type, press Enter, set the bound value to the old one, and expect the field to change.

**At HEAD.** Still present (crates/frt-ui/src/binding.rs:225-231 and 827). The template of the `frt` tool uses a fixed text for its field, so it does not show the problem.

### F-003 · Medium · Every changed binding runs its own pass over the layout

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/binding.rs:877`

**Issue.** `evaluate_candidates` applies each changed value with its own call of `edit_widget`. Each call runs all rewrite passes of Masonry, including the layout. If one bundle changes 20 bound labels, the layout runs 20 times instead of once. Only the last result is ever shown.

**Evidence.** loop in crates/frt-ui/src/binding.rs:864-886 → `apply_property_target` → `MasonryHost::edit_widget` (crates/frt-ui/src/host.rs:609-618) → `run_rewrite_passes` (masonry_core render_root.rs:842-856). The project later measured 87 to 134 µs for the bindings of a single changed title (plans/ui_u1_results.md, section 1, case 1b). The cost grows with the number of changed values, and the whole frame has 2 ms.

**Fix.** Apply all changed values of a bundle inside one `edit_widget` call on the root, so that the passes run once at the end.

**Test.** Change 20 bound labels in one bundle and expect exactly one layout pass in `host.stats()`.

**At HEAD.** Still present (crates/frt-ui/src/binding.rs:819-841, crates/frt-ui/src/host.rs:763-772).

### F-004 · Medium · Widgets keep showing a deleted row, and their handlers still send commands

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-ui` / R-03
- **Location:** `crates/frt-ui/src/binding.rs:867`

**Issue.** A detail view shows one task through `Binding::row`. A teammate deletes the task, or a `Reset` empties the table. The binding finds no row and returns `None`. The loop then continues silently. Title, checkbox and badge keep the old values, and a click still sends a command for a row that no longer exists. Neither the app nor the user learns about it. Plan and specification do not say what should happen, so my confidence is only medium.

**Evidence.** the evaluation of `Binding::row` ends with `table.get(&key)?` (crates/frt-ui/src/binding.rs:483-487) → `let Some(new_val) = … else { continue; }` (867-869) → the handlers stay registered, and `dispatch_signals` does not ask whether the row exists (893-938).

**Fix.** Define what an element shows without its row, for example the initial value or a disabled state. Count this case in the statistics, so that it is not silent.

**Test.** Bind a label and a checkbox to a row, delete the row, and expect the defined state and no command after a click.

**At HEAD.** Still present (crates/frt-ui/src/binding.rs:822-824).

### F-005 · Medium · The `List` element builder is missing

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ui` / R-01
- **Location:** `crates/frt-ui/src/elements.rs:727`

**Issue.** The plan names `List` among the builders. Specification 3.1 shows a list as an element whose row template consists of the same elements. The commit has only `RawWidget`, which puts a finished widget into the tree and registers nothing in the `BindingTable`. The next commit does not close the gap: `KeyedList` is a separate controller with its own small set of row builders (see `75db1bc`, virtualized KeyedList widget, finding F-009 there).

**Evidence.** `RawWidget::build` (crates/frt-ui/src/elements.rs:730-733); the exports in crates/frt-ui/src/lib.rs:13-16 have no `List`.

**Fix.** Add a `List` element whose rows use the normal elements. Otherwise change plan and specification, and say why.

**Test.** Build a screen with a list only from elements, and check that its rows follow a bundle.

**At HEAD.** Still present (crates/frt-ui/src/elements.rs:771). `Cx::list` in crates/frt/src/pane.rs returns a `RawWidget` too.

### F-006 · Medium · The tests check counters, but never the picture or text inputs

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ui` / R-06, R-07
- **Location:** `crates/frt-ui/tests/toolkit.rs:217`

**Issue.** No test compares a dirty draw with a full draw, so F-001 passes unnoticed. The tests look only at the number of dirty pixels. `TextInput`, `Button`, `Binding::query`, `combine_with_state` and the text targets of checkbox, badge and button have no test at all, so F-002 passes too. Removed rows and snapshots are not tested either, which hides (F-004). `When` is tested only from hidden to visible, and no test checks that the siblings stay untouched.

**Evidence.** crates/frt-ui/tests/toolkit.rs:324-328, 356-358 and 388-412. The file has three tests (217, 465, 565).

**Fix.** Add a helper that compares the dirty draw with a full draw after every step, and use it in all tests of bindings.

**Test.** A random tree of rows, columns, labels and `When`. After each random change, the dirty draw equals the full draw.

**At HEAD.** Partly fixed. `Binding::query` is used in crates/frt-ui/tests/toolkit.rs:993, and `Button` and `TextInput` occur in crates/frt-shell/tests/menus.rs and readers.rs. I found no comparison of pixels for bindings in crates/frt-ui/tests.

### F-007 · Low · A hidden `When` still takes the gap of its container

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ui` / R-06
- **Location:** `crates/frt-ui/src/elements.rs:419`

**Issue.** The comments say that a hidden `When` takes no space. In a `Row` with the children A, `When(false)` and B, B is 8 px too far to the right. The container adds its gap after every child, also after one of size 0.

**Evidence.** `WhenSlot::measure` returns 0 (crates/frt-ui/src/elements.rs:375-377) → Masonry's `Flex` counts all children for the gaps (masonry flex.rs:716) and adds the gap after each (1146-1147).

**Fix.** Leave hidden slots out of the gaps, or correct the comments at 316-318 and 419-420.

**Test.** Compare the position of B with and without the hidden `When`.

**At HEAD.** Still present (crates/frt-ui/src/elements.rs:419-421).

### F-008 · Low · Keys from the query macro cannot be used for bindings

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:frt-ui` / R-02
- **Location:** `crates/frt-ui/src/binding.rs:37`

**Issue.** `Binding::row` and `apply_table_changes` need a key that implements `ToRowKeyId`. The commit implements it only for a few simple types. The macro of `frt-app` creates its own key type for each query, and this type does not implement the trait. So a screen with a generated query does not compile until the author writes the implementation by hand.

**Evidence.** bounds in crates/frt-ui/src/binding.rs:471 and 736; implementations in 41-75; generated key type in crates/frt-app-macros/src/query.rs:719-720.

**Fix.** Let the macro write the implementation.

**Test.** Compile a screen that binds a row of a generated query.

**At HEAD.** Fixed in `baefa46` (the trait moved to `frt-app`, and the macro implements it for each key).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ui`: F-001 (Widgets that move because of a layout change are not drawn again); F-002 (A bound text input overwrites typed text and cannot be cleared); F-005 (The `List` element builder is missing)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ui`: F-003 (Every changed binding runs its own pass over the layout); F-004 (Widgets keep showing a deleted row, and their handlers still send commands); F-007 (A hidden `When` still takes the gap of its container)
- `dom:testing`: F-006 (The tests check counters, but never the picture or text inputs)

Nothing to do at HEAD: F-008

## 6. High-leverage tests to add

- A `When` between two siblings in a `Row` and in a `Column`: check positions and pixels after show and after hide.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-001 and F-002 were reproduced with the code of `d656ee4`, in temporary tests next to `crates/frt-ui/tests/toolkit.rs`:
- F-001: a label with a longer text moved the badge to its right. Only the area up to x = 143 was drawn again. Compared with a full draw, 904 pixels were wrong, between x = 150 and x = 197.
- F-002, case 1: after typing "X" into "he|llo", the same text came back from the table, and then "Y" was typed. The field had "heXlloY" instead of "heXYllo".
- F-002, case 2: the field was bound to "", and "Buy milk" was typed. After a snapshot in which the value was still "", the field kept "Buy milk".

**Not verified:**

- F-003: I did not measure how long many bound labels take. The time per label comes from the later results document.
