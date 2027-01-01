# Audit of `d656ee4` · reviews: audits of ec19e30, d9d91c8 and fcb0fe6

Commit of 2027-01-01, range `d656ee4^..d656ee4`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Pass**

The commit adds the reports of `ec19e30`, `d9d91c8` and `fcb0fe6`, and changes nothing else. Their structure is complete, all seven locations exist in the commits that they name, and the facts that I compared with the code are right.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:reviews` | `reviews/d9d91c8/AUDIT_REPORT.md` (122), `reviews/ec19e30/AUDIT_REPORT.md` (98), `reviews/fcb0fe6/AUDIT_REPORT.md` (67) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Three reports are added, and nothing else changes | `sub:reviews` | Met | — | `git show --stat d656ee4`: 3 files, 287 insertions |
| R-02 | Each report has all seven sections, and summary, table and findings agree | `sub:reviews` | Met | — | compared by a script: numbers, severities, titles, and 7 locations |
| R-03 | What the findings say is true in the code | `sub:reviews` | Met | — | see section 7 |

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

This commit was audited directly by the orchestrator, because it is small. These statements of the reports were compared with the code of the commits that they are about, and are right:

- `netwatch` waits one hour (`third_party/netwatch/src/netmon/actor.rs:34`), and the test at `endpoint_tests.rs:105` reads only `Cargo.lock`.
- The planted mistakes end with number 45, and `a152c14` has no `sync_y3_results.md`.
- The places in `copies.rs:215` and `announce.rs:503-508`.
- The tree of `fcb0fe6` is the one that `git merge-tree` gives for its parents.
- There are 197 commits up to `ab2a780`.

**Not verified:**

- Numbers that come from logs of test runs which are not in the repository, for example the 13 failures in `d9d91c8`.
