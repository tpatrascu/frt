# Audit of `ef4c4f2` · sync spec: only the person in the row can approve, and the log ends the time

Commit of 2027-01-01, range `ef4c4f2^..ef4c4f2`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit adds three rules for joint approvals. Only the person in a row can write the answer, an app cannot answer for its user, and the log decides whether the time was over. Both findings are answered. One new rule is a little too open: any device of a member may end an approval as expired, and nobody checks whether the time is really over (F-001). That is still open, and approvals are not built.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Any member can end an approval before its time is over | `specs/frt_sync.md:347` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_sync.md` (4) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-002 of `2254ec2` (Medium) is corrected completely, for every way that the finding names: Any writer can give the approval of somebody else | Met | — | The first rule compares the person of the author with the row, for the answers and for the list of people (specs/frt_sync.md:345) |
| R-02 | F-005 of `2254ec2` (Medium) is corrected completely, for every way that the finding names: Two devices can disagree whether an approval came in time | Met | — | specs/frt_sync.md:347 defines the entry `expired`, and the first entry in the log counts on every device |
| R-03 | The new text fits the code of today and the rest of the specifications, or says clearly that it is not built, and no other passage contradicts it | Met | F-001 | No other passage contradicts the rules |

## 4. Canonical findings

### F-001 · Low · Any member can end an approval before its time is over

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `security` / `sub:docs` / R-03
- **Location:** `specs/frt_sync.md:347`

**Issue.** When the time has passed "on any device of a member", this device adds `expired`. A device with a wrong clock, or a hostile member who was not asked, can add it at once. The approval then fails, although the people who were asked still had time. The first rule protects the answers against everybody else, but this entry has no such rule.

**Evidence.** specs/frt_sync.md:347 allows every member and names no check by the home or by other devices.

**Fix.** Let the home compare `expired` with its own clock before it orders the entry, or allow it only to the people who take part.

**Test.** A member who was not asked adds `expired` one minute after the start of an approval of one day. The approval must go on.

**At HEAD.** Still present (specs/frt_sync.md:356).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (Any member can end an approval before its time is over)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- Nothing further.
