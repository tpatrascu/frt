# Audit of `233bd30` · sync spec: say what a stolen device can do, and the way out

Commit of 2027-01-01, range `233bd30^..233bd30`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium · 1 Low

The commit adds the stolen device to the specification of the synchronization. It says that a stolen device has the key of its person, that removing only this device does not help, and that an owner has to remove the whole person. This describes the code correctly for a normal member. The way out does not work for the person who has the home, and that is usually the creator of the space (F-001). An older sentence still recommends what the new text calls useless (F-002). Both are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The way out after a theft does not work for the person with the home | `specs/frt_sync.md:440` |
| F-002 | Low | Section 9 still recommends removing only the stolen laptop | `specs/frt_sync.md:388` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_sync.md` (2) | R-01 to R-02 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-003 of `3719d76` (High) is corrected completely, for every way that the finding names: A stolen device keeps the key of its person | Partial | F-001 | specs/frt_sync.md:38 and :440 name the case and a way out, as the finding asks at least. Decisions that a thief makes as an owner are not named, and the way out fails for the person with the home |
| R-02 | The new text fits the code of today and the rest of the specifications, or says clearly that it is not built, and no other passage contradicts it | Partial | F-001, F-002 | The link to plans/ui_u2_plan.md is right. specs/frt_sync.md:388 contradicts the new row |

## 4. Canonical findings

### F-001 · Medium · The way out after a theft does not work for the person with the home

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-01, R-02
- **Location:** `specs/frt_sync.md:440`

**Issue.** The text says that an owner removes the person whose device was stolen. Every device refuses this if the home belongs to that person, and moving the home is not built. The creator of a space usually has the home, so this is the most common owner. The text also suggests two owners as the protection. But a thief with the device of an owner can remove the other owner first. The text does not say that the thief can make all decisions of an owner, although the finding names this.

**Evidence.** `RemoveMember` returns `IsHome` if the home belongs to the person (crates/frt-sync/src/governance.rs:597-599). Only the last owner is protected (:594-596), so an owner can remove another one. specs/frt_sync.md:388 says that the home and its person cannot be removed before the home has moved. Moving the home belongs to Y4.

**Fix.** Say in the row that the home has to move first, and that this comes with Y4. Say also that a thief with a device of an owner can remove the other owners, and that only a new space helps then.

**Test.** None in code. Check the row against the table of refusals in `apply_gov`.

**At HEAD.** Still present (specs/frt_sync.md:456, crates/frt-sync/src/governance.rs:609).

### F-002 · Low · Section 9 still recommends removing only the stolen laptop

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:388`

**Issue.** Section 9 says that members remove their own devices without an owner, "for example a stolen laptop". The new row in section 12 says that this does not help, because the thief can certify a new device. A reader of section 9 gets the wrong advice.

**Evidence.** specs/frt_sync.md:388 against :440.

**Fix.** Use a lost or broken laptop as the example, and refer to section 12 for a stolen one.

**Test.** None.

**At HEAD.** Still present (specs/frt_sync.md:403).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (The way out after a theft does not work for the person with the home)
- `sub:docs`: F-002 (Section 9 still recommends removing only the stolen laptop)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- Nothing further.
