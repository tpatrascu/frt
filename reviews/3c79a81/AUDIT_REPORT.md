# Audit of `3c79a81` · sync plan

Commit of 2026-12-23, range `3c79a81^..3c79a81`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 4 Medium, 2 Low

The commit plans step Y1 and corrects the rule for the outbox from `3719d76`: only the log decides, and a blocked change keeps its number. This part is right. The new check for old copies trusts every partner, so one broken or hostile device can stop a space on all others (F-001). It also mistakes a planned move of the home for a split history (F-002). F-001 and F-004 are fixed in the code, and F-002 in the specification. F-005 is still open, and F-003 is open for a partner that does not come back.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | One wrong hash from any partner stops the space | `specs/frt_sync.md:87` |
| F-002 | Medium | A planned move of the home looks like a split history | `specs/frt_sync.md:87` |
| F-003 | Medium | The home can wait for lost entries without an end | `plans/sync_two_stores_plan.md:211` |
| F-004 | Medium | The only record of a conflict disappears with its log entry | `specs/frt_sync.md:170` |
| F-005 | Medium | A blocked change can apply together with its replacement | `specs/frt_sync.md:204` |
| F-006 | Low | The random runs never plan an error of the database | `plans/sync_two_stores_plan.md:220` |
| F-007 | Low | The smallest page size of fdb is 8 KiB and not 16 KiB | `plans/sync_two_stores_plan.md:127` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/sync_two_stores_plan.md` (286)<br>`specs/frt_design_v1.md` (12)<br>`specs/frt_store.md` (2)<br>`specs/frt_sync.md` (45) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | only the log decides | `sub:docs` | Met | F-005 | specs/frt_sync.md:196-198; plans/sync_two_stores_plan.md:154-159 |
| R-02 | old copies detected without new harm | `sub:docs` | Partial | F-001, F-002, F-003 | The checks find old copies (specs/frt_sync.md:87), but they do new harm |
| R-03 | planted mistakes all found by random runs | `sub:docs` | Partial | F-006 | 15 mistakes are listed with a clear rule (plans/sync_two_stores_plan.md:234), but the planned runs cannot show number 10 |

## 4. Canonical findings

### F-001 · High · One wrong hash from any partner stops the space

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:87`

**Issue.** A device stops the synchronization of a space as soon as a partner sends another hash for the same log number. Nobody has to prove that his hash is right. One broken or hostile device, also of a reader, therefore stops every device that it meets. Repairing comes only in Y4. A partner that only claims to have a longer log stops the home too, because the home then gives out no more numbers.

**Evidence.** specs/frt_sync.md:87 → plans/sync_two_stores_plan.md:208 (`HistoriesDiffer`), :209 (`RowsDiffer`), :210 (`NumberUsedTwice`) → :214 (a stopped space can only be read, repair in Y4). For the home: :211 (no numbers until it has the entries). Section 12 of the specification does not name this attack.

**Fix.** Stop only if something that the home has signed contradicts the own history. The home waits only for entries whose existence is proven the same way.

**Test.** A reader sends a `Have` with a random hash, and one with log number one million. All other devices must go on, and the home must still give out numbers.

**At HEAD.** Fixed in `9f6b7db` (only checkpoints and batches signed by the home count, specs/frt_sync.md:90).

### F-002 · Medium · A planned move of the home looks like a split history

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:87`

**Issue.** The comparison of the hashes ignores the term. If a new home begins without the last entries of the old one, its next entries have the same numbers and other hashes. A device that still has the old entries then meets the new home and stops with an error. But the rules for the move say that exactly these entries become open again.

**Evidence.** specs/frt_sync.md:87 (a difference stops the space) against :210 (entries of the old home that the new one lacks become unconfirmed again). Example: the old home ended at 105, the new one begins after 103. Both have another entry 104.

**Fix.** Compare only entries of the same term. Say what a device does with entries of an older term that the new home does not have.

**Test.** Move the home while a third device has two more entries. The space must go on, and these two changes must be sent again.

**At HEAD.** Fixed in the specification by `40873bb` (specs/frt_sync.md:244, :252-258). It is not built yet, and the home of a space cannot move.

### F-003 · Medium · The home can wait for lost entries without an end

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-02
- **Location:** `plans/sync_two_stores_plan.md:211`

**Issue.** A home that has lost entries gives out no numbers until it has them again. The plan does not say what happens if the partner that had reported them is gone. It can have returned to an older copy itself, or be off for weeks. Nobody in the space gets a confirmation meanwhile.

**Evidence.** plans/sync_two_stores_plan.md:211. plans/sync_two_stores_results.md:206 at today's state describes that the random runs later met this case.

**Fix.** Only the last statement of each partner counts, and only while it is connected or for a fixed time. Then the home stops with an error that the user sees.

**Test.** The home and the only partner with the lost entries both return to older copies. Then connect them again. The home must give out numbers.

**At HEAD.** Partly fixed in `b535dbe` (the last statement of each device counts). If the partner disconnects, its statement stays until a restart (crates/frt-sync/src/exchange.rs:225-227, :568). The results name this (plans/sync_two_stores_results.md:174).

### F-004 · Medium · The only record of a conflict disappears with its log entry

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:docs` / R-01
- **Location:** `specs/frt_sync.md:170`

**Issue.** A change that conflicts at its place in the log leaves the outbox. Its result is then only in the log entry. This entry is deleted once all devices have it. If the app of the author was closed, the user never sees that the change was refused. The design promises that a change is never dropped silently.

**Evidence.** specs/frt_sync.md:170 (out of the outbox, state = conflict) → :144-145 (`state` is in the outbox, `applied` in the log) → :292 (the log is shortened once every device has the entries) against :206 (the user sees a conflict with both values) and specs/frt_design_v1.md, section 11.5, step 6. In a space with two devices, this takes one message.

**Fix.** Keep refused own changes in a table of their own until the user has seen them.

**Test.** Ana's change conflicts while her app is closed. All devices confirm the entry. When Ana opens the app, she must see the conflict with both values.

**At HEAD.** Fixed in `cf395c1` (`frt_refused`, specs/frt_sync.md:164).

### F-005 · Medium · A blocked change can apply together with its replacement

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `architecture` / `sub:docs` / R-01
- **Location:** `specs/frt_sync.md:204`

**Issue.** The user sees that a change will probably not apply, and can react with a new one. The first change stays on its way, and the commit removes the possibility to withdraw it. If the old value returns before the home gives it a number, both changes apply.

**Evidence.** specs/frt_sync.md:204 and :198 (672 of 10,000 runs had such a change that applied in the end). The commit removes "user withdraws" from the diagram in specs/frt_design_v1.md. Example: a new project "Plan" is blocked because the name is taken. The user makes "Plan 2". Then the other project gets another name, and both projects exist.

**Fix.** A user can withdraw a change that was not sent yet. It keeps its number, but becomes empty.

**Test.** Insert a row that is blocked by a unique name, add a replacement, and then free the name. Only one of the two rows may exist if the user has withdrawn the first.

**At HEAD.** Still present (specs/frt_sync.md:230).

### F-006 · Low · The random runs never plan an error of the database

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:docs` / R-03
- **Location:** `plans/sync_two_stores_plan.md:220`

**Issue.** Mistake 10 records a problem of the device as "does not apply". The steps of the random runs contain no error of the database, so this mistake cannot show. The exit check of phase F cannot be met as it is written.

**Evidence.** plans/sync_two_stores_plan.md:220 (list of steps) against :234 (every mistake within 1,000 runs) and :247 (mistake 10).

**Fix.** Let random runs fail a read, a write or a commit.

**Test.** Plant mistake 10. The random runs must find it within 1,000 runs.

**At HEAD.** Fixed (`Faulty` in crates/frt-sim/src/store.rs fails single calls).

### F-007 · Low · The smallest page size of fdb is 8 KiB and not 16 KiB

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:docs` / -
- **Location:** `plans/sync_two_stores_plan.md:127`

**Issue.** The plan derives the limit for an index key from a smallest page size of 16 KiB. fdb allows 8 KiB, and then a key has at most 2,016 bytes. A device with such pages would refuse a text that others accept.

**Evidence.** plans/sync_two_stores_plan.md:127. fdb at `0f5f564`, src/page/mod.rs:16: `MIN_PAGE_SIZE` is 8192.

**Fix.** Fix the page size for all databases of the runtime, or use the limit for 8 KiB.

**Test.** Insert the longest allowed text into an indexed column of a database with 8 KiB pages.

**At HEAD.** Fixed in `48e6c11` (the plan names all three limits).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-003 (The home can wait for lost entries without an end)
- `dom:architecture`: F-005 (A blocked change can apply together with its replacement)

Nothing to do at HEAD: F-001, F-002, F-004, F-006, F-007

## 6. High-leverage tests to add

- Random runs in which one of the partners lies about its hash, its log number and its `seen` list. All honest devices must end equal and without an error (F-001).

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The model in Python with 9,143, 9,521 and 3,480 runs is not in the repository. Its numbers cannot be repeated.
