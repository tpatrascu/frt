# Audit of `3d5835f` · sim: the UI runs look at the rows and at the picture

Commit of 2027-01-01, range `3d5835f^..3d5835f`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The random runs now read the elements of each visible row and compare them with the model. They compute from the model which rows have to be visible and where. They also compare all layers together with one full redraw. F-001 of `36ccfdc` is corrected, and I found no defect. The cases that never occur in the runs, such as deleted rows, are F-003 of `36ccfdc` and not part of this commit.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/src/ui.rs` (240) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `36ccfdc` (High) is corrected completely, for every way that the finding names: Random runs never check what the rows show on the screen | Met | — | `check_rows` in crates/frt-sim/src/ui.rs reads the check mark, the title and the badge from the elements, and the expected keys and places from the model and the scroll offset. A list without rows fails. `check_picture` compares the pixels |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | The message is true. The due date is checked through its badge, and every edit of a due date in the runs changes the badge |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | A reused row with skipped bindings shows an old title, so `check_rows` fails. I followed this in the code and did not plant it |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Add steps that scroll by a part of a row, delete rows in the middle, and hide the list. They would find F-001 of `479229b` and F-002 of `479229b`.
- Count how many pictures were compared, and fail if there were none. `check_picture` returns early while the screen reader is active or a redraw is open.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- The random runs were not started.
