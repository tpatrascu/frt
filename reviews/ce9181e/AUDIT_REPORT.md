# Audit of `ce9181e` · shell: an app that nobody sees cannot fill the memory

Commit of 2027-01-01, range `ce9181e^..ce9181e`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The service now remembers at most 256 changed parts for each layer, and forgets layers that are gone. With more parts, it takes the whole picture as changed. A hidden or hostile app can no longer fill the memory, so F-004 of `3e7d07e` is corrected. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-shell` | `crates/frt-shell/src/service.rs` (53) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-004 of `3e7d07e` (High) is corrected completely, for every way that the finding names: One app can exhaust the UI service's memory | Met | — | `add_areas` (crates/frt-shell/src/service.rs:1128) limits each list, and crates/frt-shell/src/service.rs:1225-1228 drops layers that do not exist anymore. The number of layers and buffers was limited before |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | One area with the whole source covers all parts that it replaces, so nothing stays old on the screen |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `what_has_changed_does_not_grow_without_end` in crates/frt-shell/src/service.rs tests the limit. It calls only `add_areas` |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Hide a pane, send many commits that add and remove layers with new numbers, and check that `changed` and `moved` keep only the layers of the pane.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- The tests were not run, and the memory was not measured.
