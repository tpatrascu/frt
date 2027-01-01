# Audit of `05b3a67` · add plans/implementation_order.md

Commit of 2026-12-27, range `05b3a67^..05b3a67`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 2 Low

The commit turns the order of work into a plan with milestones. The file was committed with markers of an unresolved conflict (F-001), and a finished step is listed as open (F-002). All of it is corrected by `e87dded`.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | File is committed with unresolved merge conflict markers | `plans/implementation_order.md:5` |
| F-002 | Low | S1 cleanup is listed as open although already done | `plans/implementation_order.md:41` |
| F-003 | Low | Y4 is missing from the store's serialization rule | `plans/implementation_order.md:229` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/implementation_order.md` (223) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | One clear order with the correct state of each step | `sub:docs` | Broken | F-001, F-002 | plans/implementation_order.md:5, plans/implementation_order.md:41 |
| R-02 | Rules for parallel work cover all steps that share files | `sub:docs` | Partial | F-003 | plans/implementation_order.md:229 |

## 4. Canonical findings

### F-001 · Medium · File is committed with unresolved merge conflict markers

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:docs` / R-01
- **Location:** `plans/implementation_order.md:5`

**Issue.** `<<<<<<< Updated upstream`, `=======` and `>>>>>>> Stashed changes` are in the file, with two versions of the introduction. The old one says the S1 checks are recorded; the new one lists S1 cleanup as the next step. A person or agent that follows the file cannot tell which one holds.

**Evidence.** plans/implementation_order.md:6 → plans/implementation_order.md:28 → plans/implementation_order.md:41

All places: plans/implementation_order.md:5 (also plans/implementation_order.md:14 and plans/implementation_order.md:18)

**Fix.** Resolve the conflict.

**Test.** A check that refuses conflict markers in commits.

**At HEAD.** Fixed (e87dded)

**Checked.** The markers are in lines 5, 14 and 18.

### F-002 · Low · S1 cleanup is listed as open although already done

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:docs` / R-01
- **Location:** `plans/implementation_order.md:41`

**Issue.** The tests, `is_known` and the idle test were finished by the parent commit 0c613bc. The link `store_s1_results.md#left-to-do` points to a heading that no longer exists. The point that was really open, the target of 8 ms, is missing from the table.

**Evidence.** plans/implementation_order.md:41 → plans/store_s1_results.md ("Final checks", "Open after verification")

All places: plans/implementation_order.md:41 (also plans/implementation_order.md:28 and plans/implementation_order.md:126)

**Fix.** Mark S1 as done and name the open target.

**Test.** A link checker for plans and specs.

**At HEAD.** Fixed (e87dded)

### F-003 · Low · Y4 is missing from the store's serialization rule

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `concurrency` / `sub:docs` / R-02
- **Location:** `plans/implementation_order.md:229`

**Issue.** The file says Y4 changes `frt-store/src/sync.rs`, but the rule "Never run two store-modifying steps concurrently" does not list Y4, and its own row names only S3b and Y5. Y4 could be started next to S5.

**Evidence.** plans/implementation_order.md:143 → plans/implementation_order.md:229 → plans/implementation_order.md:44

**Fix.** Add Y4 to the row.

**Test.** None needed.

**At HEAD.** Fixed (plans/implementation_order.md:216)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-001 (File is committed with unresolved merge conflict markers); F-002 (S1 cleanup is listed as open although already done)
- `dom:concurrency-perf`: F-003 (Y4 is missing from the store's serialization rule)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** nothing further.
