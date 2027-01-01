# Audit of `213d039` · plans: accept the decisions of O1, three of them with changes

Commit of 2026-12-29, range `213d039^..213d039`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium

The commit accepts the decisions of O1 and changes three: open registration as a setting, deleting the oldest pieces instead of refusing new ones, and a log of connections. The new rule for a full mailbox lets one member block it for everybody (F-001). It was built like that.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Protected pieces of one member can block the mailbox | `plans/server_o1_plan.md:186` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/implementation_order.md` (2)<br>`plans/server_o1_plan.md` (47) | R-01, R-02, R-03, R-04 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Accepted decisions are recorded everywhere | `sub:docs` | Met | — | plans/server_o1_plan.md, plans/implementation_order.md |
| R-02 | A hostile member cannot make the mailbox useless for a space | `sub:docs` | Broken | F-001 | plans/server_o1_plan.md:177, 185, 186 |
| R-03 | The changes are in steps, attacks and planted mistakes | `sub:docs` | Met | — | phases A, B and E, mistakes 15 and 17 |
| R-04 | References are valid | `sub:docs` | Met | — | 66 links and anchors, none broken |

## 4. Canonical findings

### F-001 · Medium · Protected pieces of one member can block the mailbox

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-02
- **Location:** `plans/server_o1_plan.md:186`

**Issue.** Since this change, contacts, receipts, name cards and wrapped keys are never deleted early, and `Full` is answered when they alone exceed the limit. Nothing limits how many of these one member can store. Whoever fills 1 GB with such pieces removes all changes of the others first, and then nobody can store anything for up to 30 days. The limit per hour only makes it slower: with the 100 MB that `d54b1a4` chose, it takes about ten hours. The plan says that this limit stops such a member.

**Evidence.** D8, plans/server_o1_plan.md:177 ("while protecting latest-only metadata") → number 5, line 186 ("only if protected streams alone would exceed the quota") → no limit for each sender in number 4, line 185

**Fix.** A small limit of protected bytes and streams for each sender, and room that is reserved for wrapped keys.

**Test.** A hostile member fills its limit with protected pieces. A change and a wrapped key of somebody else must still be stored.

**At HEAD.** Still present, see `d54b1a4` F-001.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (Protected pieces of one member can block the mailbox)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by the orchestrator alone, because it is small: the complete diff, the places that it refers to, and all links and anchors in the changed documents, which a script checked. Nothing was built or tested.

**Not verified:**

- Whether the duties for connection data that the plan names are complete. That is a legal question.
