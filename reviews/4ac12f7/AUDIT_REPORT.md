# Audit of `4ac12f7` · app: a column can be called `value` or `row`

Commit of 2027-01-01, range `4ac12f7^..4ac12f7`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit gives the variables in the generated code a name that no column can have. Before, a column called `value` silently got the value of the column before it, and a column called `row` did not compile. Both work now, for the constructor and for the functions that set single columns. I found nothing wrong, and nothing is open.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app-macros` | `crates/frt-app-macros/src/schema.rs` (24) | R-01 to R-03 |
| `sub:frt-app` | `crates/frt-app/tests/names.sql` (11), `crates/frt-app/tests/queries.rs` (24) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `1b85cdf` (High) is corrected completely, for every way that the finding names: `NewX::new` stores the wrong value for a column named `value` | Met | — | crates/frt-app-macros/src/schema.rs:238 makes the names, and :271-278, :301 and :322 use them for both variables |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | The other function with a variable called `value` sets only one column, so nothing can be hidden there. Other generated code takes no names from columns as arguments |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | crates/frt-app/tests/queries.rs:385 uses columns called `value` and `row` with the same type as the column before them |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- Nothing further.
