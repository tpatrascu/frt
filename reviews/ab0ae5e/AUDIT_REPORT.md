# Audit of `ab0ae5e` · reviews: audits of 22 commits, from d656ee4 to 7489f99

Commit of 2027-01-01, range `ab0ae5e^..ab0ae5e`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit adds the reports of 22 commits, from `d656ee4` to `7489f99`, and changes nothing else. Their structure is complete, all 85 locations exist in the commits that they name, and all 50 references to findings of other reports lead to a finding. The numbers in the message are right: 2 High, 27 Medium and 35 Low. Twelve of these findings were compared with the code, among them both High ones, and all twelve are right.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:reviews` | 22 files `reviews/*/AUDIT_REPORT.md` (+2584) | R-01 to R-04 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | 22 reports are added, and nothing else changes | Met | — | `git show --stat ab0ae5e`: 22 files, 2,584 insertions |
| R-02 | Each report has all seven sections, and verdict, numbers, table and findings agree | Met | — | compared by a script |
| R-03 | The message is true | Met | — | 64 findings with these severities. `321f4fd` F-001 and `fea2391` F-001 are the only High ones, and F-002 of `64e2a74` is F-010 today |
| R-04 | What the findings say is true in the code | Met | — | see section 7 |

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

This commit was audited directly by the orchestrator: all reports by a script, and these findings by reading the code of the audited commits. All of them are right.

| Report | Findings that were compared |
| --- | --- |
| `321f4fd` | F-001 (High): `add_lacking` begins with the author whose key comes first, and one author can fill the whole message. F-002: `check_author` comes before the gap is known. F-003: own envelopes come first |
| `fea2391` | F-001 (High): `run --data-dir ./data`, and then the path is used in the sandbox. F-002: only the first account gets `contact`. F-003: the server listens at `0.0.0.0`. F-006: a failed commit is neither printed nor counted |
| `f79b112` | F-001: `strangers` is checked before the handshake |
| `9de6646` | F-001: two different lists of members. F-003: `replaces` needs a higher number. F-006: nothing looks whether the shortened number is different |
| `3a85af3` | F-001: the copy in the test has a changed sum of the rows |

Nothing was built or run for this.

**Not verified:**

- The other 52 findings. They were only checked by the script.
- Runs that the reports describe, for example the 2,000 messages in `9de6646` F-001.
