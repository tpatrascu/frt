# Audit of `5967ef5` · shell: a huge row no longer ends the UI service

Commit of 2027-01-01, range `5967ef5^..5967ef5`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Pass**

The height of a row is now limited twice: a pane with a row above 16,384 is refused, and the picture of the gray lines is never higher than two heights of the list. So its size no longer depends on a number of the app.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:shell` | `crates/frt-shell/src/pane.rs` (6), `src/screen.rs` (3), `tests/scrolling.rs` (46) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | A row can be as high as the largest window at most | `sub:shell` | Met | — | `crates/frt-shell/src/pane.rs:21`, `:250`, also for values that are not a number |
| R-02 | The picture is never higher than the pane, plus one row | `sub:shell` | Met | — | `screen.rs:971-974`. The place of a layer is cut to its pane before that |
| R-03 | An app with a huge row ends nothing for others | `sub:shell` | Met | — | `tests/scrolling.rs:261`: three values are refused, the largest allowed one is shown, and another app can still draw |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond those that are there.

## 7. Validation results and unverified areas

This commit was audited directly by the orchestrator, because it is small. With the limit of a row set back to the old value, and also without the limit in the picture, `a_huge_row_does_no_harm` fails (tried with the code of `9de6646` in a copy). Each of the two parts is tested alone.

The values that are not a number are refused as well, because a range never contains them.

**Not verified:**

- If a list is shorter than one row, the lines are painted again for each new height (`screen.rs:975` compares `row`). The picture is one pixel wide and has at most twice the height of the list, so I do not count this as a finding.
- The limits for the size of popups were not followed to the end.
