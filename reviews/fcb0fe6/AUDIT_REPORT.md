# Audit of `fcb0fe6` · Merge branch 'audit-unreviewed-commits'

Commit of 2027-01-01, range `fcb0fe6^..fcb0fe6`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The merge contains exactly both sides: `ec19e30` and the 12 reports of `d9d91c8`. There were no conflicts in the files, but there is one in what they say: the list of known issues says that there are none, while a report next to it describes a test that fails most of the time without optimization (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The known issues say that there are none, but a test fails most of the time | `plans/known_issues.md:7` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:merge` | `12 files reviews/<commit>/AUDIT_REPORT.md` (994) from `d9d91c8`, next to the 33 files of `ec19e30` | R-01, R-02 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The merge contains both sides and nothing else | `sub:merge` | Met | — | `git merge-tree --write-tree ec19e30 d9d91c8` gives the same tree as the commit |
| R-02 | Both sides fit together | `sub:merge` | Partial | F-001 | only documents are affected. No code comes from `d9d91c8` |

## 4. Canonical findings

### F-001 · Low · The known issues say that there are none, but a test fails most of the time

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:merge` / R-02
- **Location:** `plans/known_issues.md:7`

**Issue.** The file is for failures that were seen and are not explained or not corrected yet. Since `ec19e30` it says "There are none at the moment". The report of `ab2a780` that comes with this merge describes one: `a_service_that_was_taken_over_cannot_start_stores_all_the_time` failed in 13 of 14 runs without optimization. Somebody who runs `cargo test -p frt-broker` sees this failure and finds nothing in the list.

**Evidence.** plans/known_issues.md:3 and :7, against reviews/ab2a780/AUDIT_REPORT.md:124.

**Fix.** Add the test to the known issues, with a link to F-010 of `5f38a7e`, or correct `read_sync`.

**Test.** The test itself, 20 times without optimization.

**At HEAD.** This commit is HEAD.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-001 (The known issues say that there are none, but a test fails most of the time)

## 6. High-leverage tests to add

None for the merge itself.

## 7. Validation results and unverified areas

This commit was audited by one independent reviewer (effort xhigh), and the orchestrator repeated the comparison of the trees. Nothing was built, because the code is the same as in `ec19e30`.

**Not verified:**

- Nothing else.
