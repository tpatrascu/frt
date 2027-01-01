# Audit of `0322483` · plans: a device that comes back believes only the home

Commit of 2027-01-01, range `0322483^..0322483`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium · 1 Low

The plan now says that a returning device believes a copy only if it is the state that the home has signed. That closes the hole of the audit. But two parts of the new text do not work as written: the list of changes that did not apply cannot be part of a signed state while each device deletes from it at another time (F-001), and the rows are replaced before the copy is checked (F-002). Both are cheap to correct now, and expensive once phase E is built.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Honest copies differ from the signed state, because receipts arrive at different times | `plans/sync_y4_plan.md:207` |
| F-002 | Medium | The rows of a wrong copy are visible before it is refused | `plans/sync_y4_plan.md:213` |
| F-003 | Low | A line of the table can no longer happen | `plans/sync_y4_plan.md:222` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:plan` | `plans/sync_y4_plan.md` (+5 −5) | R-01 to R-04 |

## 3. Requirement compliance matrix

Source: the message of the commit, the finding F-001 of `0aede16`, and the other parts of `plans/sync_y4_plan.md`.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | A copy must be the state that the home has signed, including what did not apply | `sub:plan` | Partial | F-001 | line 214 |
| R-02 | Nothing of a refused copy stays | `sub:plan` | Broken | F-002 | line 213 against line 227 |
| R-03 | Own changes are decided only after the check | `sub:plan` | Met | F-003 | lines 214 and 215 |
| R-04 | A copy is not older than what the device has seen | `sub:plan` | Met | — | line 214, last sentence |

## 4. Canonical findings

### F-001 · Medium · Honest copies differ from the signed state, because receipts arrive at different times

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:plan` / R-01
- **Location:** `plans/sync_y4_plan.md:207`

**Issue.** `frt_not_applied` becomes part of the state that the home signs. But an entry is deleted once its author has confirmed it, and this is known from receipts. These do not come through the log, and arrive at each device at another time (phase D).

1. The home signs the checkpoint for entry 1,000. Its list still has change 7 of Bob.
2. Eva has the same log and the receipt of Bob already, so she has deleted change 7.
3. Dan comes back and asks Eva. Her list has another sum, so the copy "is not what the home has signed". Dan refuses it, and tells the user that Eva has sent a wrong copy.

The same happens the other way round. With many devices, hardly any copy would be accepted.

**Evidence.** Line 207 puts the list into `state`, lines 118 and 207 delete from it when the author has confirmed, and lines 192 and 193 say how others learn that. `specs/frt_sync.md:169` has the same rule.

**Fix.** Delete only by something that is in the log, so that all devices do it at the same entry. For example: the home writes an entry that says up to which number each author has confirmed, or the list keeps the numbers as long as the log keeps the entries.

**Test.** Random runs in which two devices with the same log number compare their `state` after each receipt.

**At HEAD.** Still present. Phase E is not built yet.

### F-002 · Medium · The rows of a wrong copy are visible before it is refused

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:plan` / R-02
- **Location:** `plans/sync_y4_plan.md:213`

**Issue.** Point 6 writes the differences into the real tables in portions, and the space can be read meanwhile. Only point 7 compares the state, with "the rows after the replacement". So a reader who gives a copy with changed rows gets them into the tables, the apps show them, and live queries report them. If the copy is then refused, the right rows are gone until another partner is there. The exit check says the opposite: "nothing of them stays".

**Evidence.** Lines 213 and 214 against line 227. The copy already lies complete in the tables `join_<space>_…` (line 212), and everything that the hash needs is there.

**Fix.** Compute the state from the tables `join_<space>_…`, and compare it with the checkpoint before the first difference is written. The sum after the replacement can stay as a second check.

**Test.** A reader gives a copy with one changed row. A live query over the table must never see it, and the rows must be the same as before.

**At HEAD.** Still present. Phase E is not built yet.

### F-003 · Low · A line of the table can no longer happen

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `architecture` / `sub:plan` / R-03
- **Location:** `plans/sync_y4_plan.md:222`

**Issue.** The last line of the table is about a copy from somebody who joined later and does not know which changes did not apply. But `frt_not_applied` is part of each snapshot and of the signed state, so everybody who can give an accepted copy knows it. Either the line is dead, and with it `unknown_results` and its text for the user, or there is a case in which the signed list is not complete, and then the plan has to say which one.

**Evidence.** Line 207 against line 222.

**Fix.** Delete the line, or name the case. This depends on how F-001 is corrected.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:architecture`: F-001 (Honest copies differ from the signed state, because receipts arrive at different times), F-002 (The rows of a wrong copy are visible before it is refused), F-003 (A line of the table can no longer happen)

## 6. High-leverage tests to add

1. Two honest devices with the same log number and different receipts must have the same `state` (F-001).
2. A live query during a refused copy must see nothing (F-002).

## 7. Validation results and unverified areas

This commit was audited directly by the orchestrator, because it is small. The changed lines were compared with the rest of the plan and with the code for joining at this commit. Nothing was built, because only a plan changes.

**Not verified:**

- Whether phase E will be built as written. The findings are about the text.
