# Audit of `3c79a81` · sync plan

Commit of 2026-12-23, range `3c79a81^..3c79a81`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 2 Medium, 2 Low

The plan for Y1 corrects the rule for the outbox from `3719d76`. Its check for old copies reacts to any partner without a proof, so that one hostile reader could stop a space (F-001, corrected since). A blocked change cannot be withdrawn, and it can apply later together with its replacement (F-003, still open).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A `Have` without proof can stop a space | `specs/frt_sync.md:87` |
| F-002 | Medium | The home can wait for ever for lost entries | `plans/sync_two_stores_plan.md:211` |
| F-003 | Medium | A blocked change can apply together with its replacement | `specs/frt_sync.md:204` |
| F-004 | Low | The planned mistakes cannot all be found | `plans/sync_two_stores_plan.md:220` |
| F-005 | Low | The smallest page size is wrong | `plans/sync_two_stores_plan.md:127` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/sync_two_stores_plan.md` (286)<br>`specs/frt_design_v1.md` (12)<br>`specs/frt_store.md` (2)<br>`specs/frt_sync.md` (45) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | only the log decides | `sub:docs` | Met | F-003 | specs/frt_sync.md:167-174 |
| R-02 | old copies detected without new harm | `sub:docs` | Partial | F-001, F-002 | specs/frt_sync.md:87 |
| R-03 | planted mistakes all found by random runs | `sub:docs` | Missing | F-004 | plans/sync_two_stores_plan.md:220,234 |

## 4. Canonical findings

### F-001 · High · A `Have` without proof can stop a space

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:87`

**Issue.** Any partner's unproven `Have` with a wrong hash stops the space, with repair only in Y4. A claimed longer log makes the home stop giving out numbers. One hostile reader can freeze a space.

**Evidence.** All places: specs/frt_sync.md:87; plans/sync_two_stores_plan.md:208,211

**Fix.** React only to home-signed proof.

**Test.** Spoofed `log_number` and hash.

**At HEAD.** Fixed (specs/frt_sync.md:90).

### F-002 · Medium · The home can wait for ever for lost entries

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-02
- **Location:** `plans/sync_two_stores_plan.md:211`

**Issue.** The home gives out no numbers until it has the missing entries. If the partner that had them loses them too, it waits forever.

**Fix.** Only each partner's latest statement counts.

**Test.** Home and partner both return to old copies.

**At HEAD.** Fixed; phase E met this case.

### F-003 · Medium · A blocked change can apply together with its replacement

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:docs` / R-01
- **Location:** `specs/frt_sync.md:204`

**Issue.** Users are told to answer a blocked change with a new one, while the first stays in flight, and "user withdraws" was removed. If the old value returns, both apply. The commit's own model saw 672 of 10,000 runs where such a change applied.

**Fix.** Let an unsent change become an empty one with the same number.

**Test.** Blocked insert, replacement, restored value.

**At HEAD.** Still present (specs/frt_sync.md:230).

### F-004 · Low · The planned mistakes cannot all be found

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:docs` / R-03
- **Location:** `plans/sync_two_stores_plan.md:220`

**Issue.** Random steps contain no database failure, so mistake 10 cannot show. Mistake 14 is harmless with fdb. The exit check cannot be met as written.

**Evidence.** All places: plans/sync_two_stores_plan.md:220,234,247,251

**Fix.** Inject failures.

**At HEAD.** Fixed.

### F-005 · Low · The smallest page size is wrong

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:docs` / —
- **Location:** `plans/sync_two_stores_plan.md:127`

**Issue.** Calls 16 KiB fdb's smallest page size. fdb allows 8 KiB, with a 2,016-byte key limit, so a legal text could fail on one device.

**At HEAD.** Fixed by 48e6c11.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (A `Have` without proof can stop a space)

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-002 (The home can wait for ever for lost entries); F-005 (The smallest page size is wrong)
- `dom:architecture`: F-003 (A blocked change can apply together with its replacement)
- `dom:testing`: F-004 (The planned mistakes cannot all be found)

## 6. High-leverage tests to add

1. A reader sends a `Have` with a wrong hash and a longer log. Nobody may stop.
2. Insert a change that is blocked, replace it, then bring the old value back. Only one of the two may apply.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** the Python model and fdb test program are not in the repository, so their numbers cannot be reproduced.
