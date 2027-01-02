# Audit of `7f00ec2` · sync: the slowest case of catching up is really measured

Commit of 2027-01-01, range `7f00ec2^..7f00ec2`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit corrects a measurement. Each change now comes to the home alone, and the measurement checks that each one has a batch of its own. The numbers in the documents agree with each other, and the text says that the old value was wrong. One sentence names the wrong rows of the table (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The text says that other rows were measured again than the table | `plans/sync_y2_results.md:203` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/examples/times.rs` (85) | R-01 to R-03 |
| `sub:docs` | `plans/sync_y2_results.md` (7), `plans/sync_y3_results.md` (2), `specs/frt_sync.md` (2) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `431d5b9` (High) is corrected completely, for every way that the finding names: The benchmark for single batches measures 20 batches, not 10,000 | Met | — | crates/frt-sim/examples/times.rs:551 compares the number of batches with the number that is expected |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | The factor of four and the 73 % follow from the numbers in plans/sync_y2_results.md:196-201 |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Partial | F-001 | The check would fail with the old way of sending. One sentence about the table is wrong |

## 4. Canonical findings

### F-001 · Low · The text says that other rows were measured again than the table

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-03
- **Location:** `plans/sync_y2_results.md:203`

**Issue.** The text says "The last two rows were measured again". The rows with the remark "measured again" are the fourth and the fifth of seven. The last two rows are about 1,000 and 10,000 own changes and are old. A reader takes old numbers for new ones.

**Evidence.** plans/sync_y2_results.md:196-199 against :203.

**Fix.** Write "The two rows with this remark were measured again".

**Test.** None.

**At HEAD.** Still present (plans/sync_y2_results.md:203).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-001 (The text says that other rows were measured again than the table)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- Nothing further.
