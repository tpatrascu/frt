# Audit of `5ac76a0` · reviews: 85 commits audited again, by reviewers with more effort

Commit of 2027-01-01, range `5ac76a0^..5ac76a0`. Line numbers refer to this commit unless noted. HEAD is `7489f99`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium · 4 Low

85 reports are replaced by new ones. All of them have the right structure, and all 461 locations exist in the commits that they name. All 65 serious findings (Critical and High) were now compared with the code, and also 30 of the 396 others. Every serious finding describes a real defect, and all 29 that are called "still present" were present. But one that is called "Fixed" is only half fixed (F-001): a device that was removed from a space keeps its rows, although the specification says that it deletes them. Six more entries have a wrong or outdated state, and some severities do not fit. Of the 29, main has corrected five since then, so 24 are open today. Section 7 lists them.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | "A removed device never deletes its copy" is called fixed, but only half of it is | `reviews/64e2a74/AUDIT_REPORT.md:250` |
| F-002 | Low | Five more findings have a wrong or outdated state | `reviews/3c79a81/AUDIT_REPORT.md:52` |
| F-003 | Low | The same defect has two severities, and some severities do not fit | `reviews/d6b1819/AUDIT_REPORT.md:43` |
| F-004 | Low | The reference in `3a85af3` now leads to another finding | `reviews/64e2a74/AUDIT_REPORT.md:1` |
| F-005 | Low | Two paragraphs are there twice | `reviews/9f6b7db/AUDIT_REPORT.md:82` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:reviews` | 85 files `reviews/*/AUDIT_REPORT.md` (+7319 −4455) | R-01 to R-05 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | 85 reports are replaced, and nothing else changes | `sub:reviews` | Met | — | `git show --stat 5ac76a0` |
| R-02 | Each report is complete, and its parts agree | `sub:reviews` | Met | F-005 | numbers, severities, verdicts and tables compared by a script |
| R-03 | What the findings say is true in the code | `sub:reviews` | Partial | F-001, F-002, F-003 | all 65 serious findings and 30 others compared with the code of `d656ee4`, see section 7 |
| R-04 | The message says which numbers have changed | `sub:reviews` | Partial | F-004 | one of two cases is named |
| R-05 | "Today" means `d656ee4` | `sub:reviews` | Met | F-002 | the findings that later commits in `main` have corrected are still called present, as the message says |

## 4. Canonical findings

### F-001 · Medium · "A removed device never deletes its copy" is called fixed, but only half of it is

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:reviews` / R-03
- **Location:** `reviews/64e2a74/AUDIT_REPORT.md:250`, `reviews/64e2a74/AUDIT_REPORT.md:237`

**Issue.** F-011 of `64e2a74` (High) has two parts:

1. Nothing deletes the rows when a device learns that it was removed.
2. If the process dies while it is deleting, the rest stays.

Only the second part is fixed. When Bob is removed from a space, his computer shows that, but it keeps all rows until Bob himself leaves the space. `specs/frt_sync.md` says: "The removed device deletes the space's rows in 5,000-row portions … when it learns about it". The plan demands the same, and the finding is High for exactly this reason.

Whoever works through the open findings skips this one, and it is in no other report.

**Evidence.** In `d656ee4`, `received_removal()` only sets `removed_by` and reports an event (`crates/frt-store/src/sync.rs:1512-1527`). Rows are deleted only by `leave`. It has two callers in the broker, the method for the user and `stop_looking`. The comment on `was_removed` in `crates/frt-broker/src/sharing.rs` says "The rows stay". The report names the saved record in `own.rs:1252`, which is the second part. It is the same in `7489f99`.

**Fix.** Call it "partly fixed" in the report. Then decide which one is right: either the device deletes the rows, or the specification says that they stay until the user leaves. The code looks as if that was intended.

**Test.** Remove a device that is connected. After the notice, its tables must have no rows of this space, or the specification must say otherwise.

**At HEAD.** Still present, in the report and in the code.

### F-002 · Low · Five more findings have a wrong or outdated state

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:reviews` / R-03, R-05
- **Location:** `reviews/3c79a81/AUDIT_REPORT.md:52`, `reviews/a9aac48/AUDIT_REPORT.md:113`

**Issue.**

- **`3c79a81` F-001** (one wrong hash stops the space) is called "Fixed in `9f6b7db`". F-001 of `9f6b7db`, which is Critical, says the opposite: a genuine signature from another space could still do it. Only `7d30eae` has corrected it.
- **`a9aac48` F-005** (overlapping queries let the log grow) is called "Still present". `0c21eca` corrected it five days earlier. The report relied on an old sentence in `specs/frt_store.md:391`, which is still there. Line 475 of the same file says the opposite.
- **`64e2a74` F-007** (a finished join ends with an error) is called "first in 431d5b9". That commit only tries again for about a second, and then still returns the error. `f92446a` fixed it.
- **`fb0ad1e` F-002** (a store cannot start a second time) is called fixed. The demo rows, which the finding names as well, still fail at the second start. Only tests use them.
- **`75db1bc` F-008** says that no test compares a partly drawn list with a complete one. `3f85235` has added such a test with 140 random steps. What is still missing: rows that move, pinned rows that change, and typing in a recycled row.

**Evidence.** Each was read in the code: `exchange.rs:698-712` in `d656ee4`; `own.rs:1041-1057` and `:1100-1106` with the comments of `drop_index` and `checkpoint`; `join.rs:596-630` in `431d5b9`; `seed_demo_rows` in `crates/frt-broker/src/store_host.rs:227`; and `a_list_looks_the_same_wherever_the_user_has_moved_it` in `crates/frt-shell/tests/remote.rs:390`.

**Fix.** Correct the five lines, and the sentence in `specs/frt_store.md:391`.

**At HEAD.** Still present.

### F-003 · Low · The same defect has two severities, and some severities do not fit

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:reviews` / R-03
- **Location:** `reviews/d6b1819/AUDIT_REPORT.md:43`, `reviews/36ccfdc/AUDIT_REPORT.md:44`

**Issue.**

- Two defects are in two reports with different severities: F-001 and F-003 of `9f6b7db` are Critical, and the same ones are F-001 and F-002 of `d6b1819` with High. Nothing connects them. So the 65 serious findings contain at least two twice.
- **`36ccfdc` F-001** is High because nothing checks what the rows show. Since `3f85235`, a test compares the pixels of a list. Medium fits better.
- **`0b60cd0` F-003** is Medium, but no code in `frt-ui`, `frt-app` or `frt-shell` uses slanted text. Low fits better.
- **`7a92874` F-001** says that one app "can use up the memory of the computer". The store runs with a limit of 1 GiB. More likely, the store of this database is ended for all its apps. High can stay.

**Evidence.** The titles and traces of the four reports, and the limit in `crates/frt-sandbox/src/lib.rs:74-78`. How the kernel counts these pages was not tried out.

**Fix.** Name the other finding in each of the pairs, and correct the three entries.

**At HEAD.** Still present.

### F-004 · Low · The reference in `3a85af3` now leads to another finding

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:reviews` / R-04
- **Location:** `reviews/64e2a74/AUDIT_REPORT.md:1`

**Issue.** The numbers of the findings have changed, and the message of this commit names one case: F-003 of `a3cd554`. There is another one. `3a85af3` says that it corrects F-002 of `64e2a74`. F-002 there is now about two removals at nearly the same time. What `3a85af3` corrects is F-010 now. Whoever looks up what is still open will think that the two removals are corrected.

**Evidence.** All references to findings in messages of commits were compared with the titles before and after this commit. `3a85af3` and `6c492ae` are the only ones whose number now has another meaning. The 30 references between the reports lead to the right findings.

**Fix.** Add a line to the report of `64e2a74`: F-010 was F-002 before `5ac76a0`, and `3a85af3` corrects it.

**At HEAD.** Still present.

### F-005 · Low · Two paragraphs are there twice

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:reviews` / R-02
- **Location:** `reviews/9f6b7db/AUDIT_REPORT.md:82`, `reviews/9f6b7db/AUDIT_REPORT.md:125`

**Issue.** The texts after **Checked.** of F-001 and F-003 are repeated word by word in the same line. Nothing in them is wrong.

**Evidence.** A script looked for repeated sentences in all 85 reports. These two are the only real ones.

**Fix.** Delete the second copy in both lines.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:reviews`: F-001 ("A removed device never deletes its copy" is called fixed, but only half of it is), F-002 (Five more findings have a wrong or outdated state), F-003 (The same defect has two severities, and some severities do not fit), F-004 (The reference in `3a85af3` now leads to another finding), F-005 (Two paragraphs are there twice)

## 6. High-leverage tests to add

1. A script that runs before each commit of reports: does each location exist, do summary and findings agree, and does each reference between reports and from messages lead to a finding with the same subject?
2. For each finding that is called "Fixed": the test that the finding proposes. Without one, the state is only an opinion. F-001 would have been noticed this way.

## 7. Validation results and unverified areas

The reports were first checked by scripts. Then two reviewers and the orchestrator compared all serious findings, and a random sample of 30 others, with the code of `d656ee4`. That is the state that the reports call HEAD. The orchestrator checked again each answer that was not simply "right", except for the notes on 7a92874 F-001 and 9f6b7db F-008, of which only parts were checked again. Nothing was run for this.

| Check | Result |
| --- | --- |
| Structure: seven sections, numbers, severities, verdicts | no problem in 85 reports |
| Locations | 461, all files and lines exist |
| References between reports | 30, all lead to the right finding |
| 29 serious findings called "still present" | all 29 were present |
| 6 serious findings called partly fixed or mitigated | all 6 right |
| 30 serious findings called "fixed" | 26 right, 4 only partly (F-001, F-002) |
| 16 Medium findings called "still present" | 14 right, 1 outdated, 1 wrong (F-002) |
| 8 Medium findings called "fixed" | all 8 right |
| 6 Low findings called "still present" | all 6 right |

The severities changed from 4 Critical, 48 High, 155 Medium and 118 Low to 4, 61, 220 and 176.

**The 65 serious findings today (`7489f99`)**

| State | Findings |
| --- | --- |
| Open in the code (17) | `5c73eee` F-001, `75db1bc` F-001 and F-002, `7a92874` F-001, `9f6b7db` F-005, F-007 and F-008, `a511f2e` F-001, F-002, F-004, F-006 and F-007, `ab0fac0` F-001 and F-002, `cb4209b` F-001 and F-004, `fb0ad1e` F-001 |
| Open in the code, mostly visible or slow (3) | `0b60cd0` F-001, `b1a8e58` F-002, `d570f82` F-001 |
| Open in a test or benchmark (2) | `36ccfdc` F-001, `c3fcc81` F-001 |
| Open in a specification, not built yet (2) | `2254ec2` F-001, `3719d76` F-003 |
| Partly open (6) | `64e2a74` F-011, `9f6b7db` F-004, `926696b` F-001, `431d5b9` F-001, `b1a8e58` F-001, `cb4209b` F-003 |
| Only open for the demo rows of tests (1) | `fb0ad1e` F-002 |
| Corrected after this commit's "today" (7) | `9f6b7db` F-001, `d6b1819` F-001 and `3c79a81` F-001 by `7d30eae`; `9f6b7db` F-003 and `d6b1819` F-002 by `802c72a`; `a3cd554` F-002 by `6c492ae`; `64e2a74` F-010 by `3a85af3` and `8f078cd` |
| Already fixed (27) | all others |

Three notes for whoever fixes them:

- `a511f2e` F-006 and F-007 cannot happen today, because no program uses channels between two apps.
- `0b60cd0` F-001 has a second cause: `crates/frt-ui/src/remote.rs:687` drops the fonts for other scripts. The proposed fix alone helps emoji, but not Chinese or Japanese text.
- `9f6b7db` F-008: the new list of names (`cards`) has the same limit of 4,096.

**Not verified:**

- 366 of the 396 Medium and Low findings. They were only checked by scripts. In the sample of 30, two had a wrong or outdated state.
- How long a frame takes with a new glyph (`d570f82` F-001). The path in the code is right, but nobody has measured it here.
- The two fixes inside `fdb` (`6cc6b18` F-002 and `b971f57` F-001). Only the tests and the code in FRT were read.
- The sentence that 90 older commits still have their earlier reports. 115 reports are unchanged, and three of them name the higher effort. The repository does not say how the others were made.
- Whether findings of the earlier reports were dropped rightly. The new reports give a reason for each, and these reasons were not checked.
