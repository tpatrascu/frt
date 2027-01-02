# Audit of `8c85adc` · shell: a title never shows the name of another app

Commit of 2027-01-01, range `8c85adc^..8c85adc`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The desktop can give a buffer back while it still shows it. Another strip could then be painted into it, so a title showed the name of another app. Now a strip never gets a buffer that another strip of the window uses. F-002 of `3e7d07e` is corrected, and I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-shell` | `crates/frt-shell/src/screen.rs` (17), `crates/frt-shell/src/typing.rs` (2), `crates/frt-shell/tests/protocol.rs` (90) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-002 of `3e7d07e` (High) is corrected completely, for every way that the finding names: A pane title can show another app's name | Met | — | crates/frt-shell/src/screen.rs:1067-1076 collects the buffers of all other strips, and `paint` (crates/frt-shell/src/screen.rs:1142-1144) skips them |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | Prompts, popups and dragged names have buffer maps of their own, so they cannot meet the strips of the window |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `a_title_never_gets_the_name_of_another_app` in crates/frt-shell/tests/protocol.rs repeats the moves because the order of the map is random |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Compare the picture of each title with its expected text after random moves of tabs between panes of the same width.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- The tests were not run.
