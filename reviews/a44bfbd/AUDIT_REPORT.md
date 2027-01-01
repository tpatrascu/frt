# Audit of `a44bfbd` · reviews: audits of 123 commits

Commit of 2027-01-01, range `a44bfbd^..a44bfbd`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit adds the audit reports of 123 commits and changes nothing else. With them, all 185 commits up to `dfdd960` have a report, as the message says. All have the same seven sections, and their findings agree with their tables. Seven locations in six reports lead to a file or line that does not exist in the audited commit (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Seven locations in six reports lead nowhere | `reviews/b1a8e58/AUDIT_REPORT.md:46` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:reviews` | `123 files reviews/<commit>/AUDIT_REPORT.md` (14094) | R-01, R-02, R-03, R-04 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Every commit up to `dfdd960` has a report in the folder with its name | `sub:reviews` | Met | — | 185 commits, 185 folders, each named after an existing commit and with this commit in its title |
| R-02 | Each report is complete and agrees with itself | `sub:reviews` | Met | — | seven sections in each file, no ID twice. IDs without a finding of their own all name findings of other reports |
| R-03 | Locations of findings exist | `sub:reviews` | Partial | F-001 | 3,196 locations. Those that are missing in the audited commit are marked with "At HEAD" or belong to fdb and other libraries, except for seven |
| R-04 | Nothing outside of `reviews/` is changed, and nothing private is in the reports | `sub:reviews` | Met | — | list of changed files; no address of the user and no path in the home folder |

## 4. Canonical findings

### F-001 · Low · Seven locations in six reports lead nowhere

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:reviews` / R-03
- **Location:** `reviews/b1a8e58/AUDIT_REPORT.md:46`

**Issue.** These locations do not exist in the audited commit, and the text does not say that they belong to a later one. Whoever corrects the findings or repeats a check does not find the code.

| Report and line | Says | Should probably be |
| --- | --- | --- |
| `b1a8e58`:46, `d570f82`:107 | `crates/frt-ui/src/toolkit.rs:1068` | `crates/frt-ui/tests/toolkit.rs:1068` |
| `cb4209b`:48 | `crates/frt-ui/src/toolkit.rs:1711` | `crates/frt-ui/tests/toolkit.rs:1711` |
| `76def4c`:31 | `crates/frt-store/src/live.rs:724` | `crates/frt-sim/src/live.rs:724` |
| `4fcbf0d`:33 | `crates/frt-shell/src/clock.rs:72-79` | The file has 52 lines |
| `69d719b`:41 and :56 | `plans/broker_b3_results.md:80` and `:67` | The file was only added later |

**Evidence.** `git show b1a8e58:crates/frt-ui/src/toolkit.rs` does not exist, while line 1068 of `crates/frt-ui/tests/toolkit.rs` is the test that the report means. The same for the others.

**Fix.** Correct the paths, and mark the two locations of `69d719b` as later evidence.

**Test.** The script of this audit (sections, IDs, locations) could run before reports are committed.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:reviews`: F-001 (Seven locations in six reports lead nowhere)

## 6. High-leverage tests to add

A check that each location of a report exists in the audited commit, unless its line says that it means another one.

## 7. Validation results and unverified areas

This commit was audited by the orchestrator with a script over all 123 reports. Every location that the script could not find was then looked at in its context. The orchestrator also writes these reports, so this is a check of form and not an independent opinion on their contents.

**Not verified:**

- Whether the findings in the 123 reports are right. They were not audited a second time.
- Short locations without a folder, such as `tests/b2.rs:339`, were only looked at where the whole path could not be derived.
