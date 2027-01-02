# Audit of `dfeb65f` · reviews/REMEDIATION_STATE.md update

Commit of 2027-01-02, range `dfeb65f^..dfeb65f`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium · 2 Low

The commit adds the state of the remediation: 911 findings with severity, status and evidence. As a list it is exact. All findings of the reports are in it, the numbers in its table are right, and every commit, file and test that it names exists.

What it says about single findings is not always true. Two High findings count as done although the problem is still there (F-001). 16 more are `VERIFIED`, 13 of them High, although a part above Low is still open (F-002). In the other direction, some findings are still open in the list although they were corrected before, among them one High one (F-003). So 13 of the old High findings are open, and not 12: the 12 of the list without `bc42a75` F-002, and with `64e2a74` F-011 and `1b85cdf` F-002.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Two High findings are called done, but the problem is still there | `reviews/REMEDIATION_STATE.md:82` |
| F-002 | Medium | 16 corrected findings still have an open part that the list does not name | `reviews/REMEDIATION_STATE.md:43` |
| F-003 | Low | Some findings are still open in the list although they are done | `reviews/REMEDIATION_STATE.md:118` |
| F-004 | Low | For many rows, nobody can see what was checked | `reviews/REMEDIATION_STATE.md:43` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:reviews` | `reviews/REMEDIATION_STATE.md` (+944) | R-01 to R-05 |

## 3. Requirement compliance matrix

Source: derived from the message and the head of the file, as no plan covers it.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | Every finding of every report is in the list once, with its severity and title | Met | — | compared by a script: 911 rows, none missing or unknown |
| R-02 | The numbers in the table are right | Met | — | counted by a script: 7 Critical, 103 High, 412 Medium, 389 Low |
| R-03 | What is named as evidence exists: commits on `main`, files in these commits, tests | Met | F-004 | compared by a script. 14 rows name no commit |
| R-04 | `VERIFIED` and `ALREADY_RESOLVED` are true | Partial | F-001, F-002 | see section 7 |
| R-05 | What is open is `PENDING` | Partial | F-003 | Nothing was found that is open and missing. Some rows are open although they are done |

## 4. Canonical findings

### F-001 · Medium · Two High findings are called done, but the problem is still there

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:reviews` / R-04
- **Location:** `reviews/REMEDIATION_STATE.md:82`, `reviews/REMEDIATION_STATE.md:113`

**Issue.**

- `64e2a74` F-011, "A removed device never deletes its copy", is `ALREADY_RESOLVED`. Only the half about the key is done. A device that learns of its removal keeps all rows until its user leaves the space. `specs/frt_sync.md:403` says that it deletes them at once. F-001 of `5ac76a0` has found the same, and is `PENDING` in the same list (row 532).
- `1b85cdf` F-002, "Read, SQL, then delete needs an update right nobody lists", is `VERIFIED`. The command that the finding names still gets `Denied` in every installed app.

The work is paused with the goal to finish all Critical and High findings, and this list decides what is left. So nobody would look at these two again.

**Evidence.** `crates/frt-store/src/sync.rs:1604-1617` only sets `removed_by`, and only `leave` deletes rows. For the second one, see F-001 of `0a2328e`, which was tried with a test.

**Fix.** Set both to `PENDING`, with the part that is left. Correct the number of open High findings and the text about the pause.

**Test.** For `1b85cdf` F-002, the test of F-001 in `0a2328e`. For `64e2a74` F-011, remove a device and expect that its rows are gone once it has the notice.

**At HEAD.** Still present, as this commit is HEAD.

### F-002 · Medium · 16 corrected findings still have an open part that the list does not name

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:reviews` / R-04
- **Location:** `reviews/REMEDIATION_STATE.md:43`, `reviews/REMEDIATION_STATE.md:45`, `reviews/REMEDIATION_STATE.md:58`, `reviews/REMEDIATION_STATE.md:59`, `reviews/REMEDIATION_STATE.md:71`, `reviews/REMEDIATION_STATE.md:72`, `reviews/REMEDIATION_STATE.md:83`, `reviews/REMEDIATION_STATE.md:90`, `reviews/REMEDIATION_STATE.md:95`, `reviews/REMEDIATION_STATE.md:97`, `reviews/REMEDIATION_STATE.md:98`, `reviews/REMEDIATION_STATE.md:104`, `reviews/REMEDIATION_STATE.md:111`, `reviews/REMEDIATION_STATE.md:171`, `reviews/REMEDIATION_STATE.md:172`, `reviews/REMEDIATION_STATE.md:556`

**Issue.** `VERIFIED` means that the correction is committed and the suite has passed. It does not say that the finding is solved completely. For these, a part is still open, or the correction has brought a new problem. The list says nothing about it. The first three still have a High one:

| Finding | Severity | What is left |
| --- | --- | --- |
| `7a92874` F-001 | High | A hostile app can still fill the memory of a store: F-001 (High) and F-002 of `4a9e226` |
| `5a9e716` F-001 | High | The same |
| `cb4209b` F-004 | High | A hidden list moves clicks to other buttons: F-001 (High) of `479229b` |
| `cb4209b` F-001 | High | Thin lines between two lists: F-003 of `479229b` |
| `cb4209b` F-003 | High | Slow scrolling now draws the whole base layer: F-002 of `479229b` |
| `ab0fac0` F-002 | High | The app often cannot put a text back or refuse an edit: F-001 and F-002 of `cef2673` |
| `9f6b7db` F-007 | High | Questions without an answer do not count: F-001 of `d9abd77` |
| `9f6b7db` F-008 | High | Each device has limits of its own: F-001 of `4598f37` |
| `926696b` F-001 | High | No added device and no crash during decisions in the runs: F-001 of `0c70dce` |
| `a511f2e` F-007 | High | An honest app that sends fast is closed: F-001 of `bf54922` |
| `9549a7e` F-003 | High | The settings hide that a revocation was not saved: F-001 of `233e96c` |
| `3719d76` F-003 | High | The way out fails for the person with the home: F-001 of `233bd30` |
| `2254ec2` F-001 | High | A migration with the rights of the app: F-001 of `1c766b2` |
| `b5540b7` F-003 | Medium | No proof if a new epoch began there: F-001 of `727e35a` |
| `b5540b7` F-004 | Medium | The user does not learn of the wait and cannot end it: F-002 of `727e35a` |
| `3719d76` F-015 | Low | One value from the future moves all clocks: F-001 of `bf6e01b` |

**Evidence.** The findings in the last column, each compared with the code of its commit and of HEAD.

**Fix.** Add the new findings to the list, and name them in these rows. Treat the High ones of `4a9e226` and `479229b` as part of the goal.

**Test.** None. This is text.

**At HEAD.** Still present, as this commit is HEAD.

### F-003 · Low · Some findings are still open in the list although they are done

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:reviews` / R-05
- **Location:** `reviews/REMEDIATION_STATE.md:118`, `reviews/REMEDIATION_STATE.md:539`, `reviews/REMEDIATION_STATE.md:554`, `reviews/REMEDIATION_STATE.md:555`, `reviews/REMEDIATION_STATE.md:943`, `reviews/REMEDIATION_STATE.md:573`, `reviews/REMEDIATION_STATE.md:646`, `reviews/REMEDIATION_STATE.md:695`, `reviews/REMEDIATION_STATE.md:733`, `reviews/REMEDIATION_STATE.md:854`

**Issue.**

- `bc42a75` F-002 (High), "Each Done rewrites the whole piece on disk", is done since `98fda43`. The head of the file already supposes this and asks for a check. A `Done` now writes one small record into `box_done`, and a piece is written only by `Put`.
- `7489f99` F-001 to F-003 were corrected by `e251a81` and `98fda43`.
- The endless part of `9de6646` F-001 was corrected by `46ec78b`. What is left is Low.
- The code of `4394efc` F-008, `fb0ad1e` F-019, `d570f82` F-004, `e2d56e2` F-006 and `088cfad` F-002 does not exist anymore.

**Evidence.** `crates/frt-server/src/disk.rs:367-372` and `crates/frt-box/src/shelf.rs:2229` for the first one. R-01 to R-04 of `e251a81`, R-02 and R-03 of `98fda43`, and R-01 of `46ec78b` for the next two.

**Fix.** Set them to `ALREADY_RESOLVED` with these commits.

**Test.** None. This is text.

**At HEAD.** Still present, as this commit is HEAD.

### F-004 · Low · For many rows, nobody can see what was checked

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:reviews` / R-03
- **Location:** `reviews/REMEDIATION_STATE.md:43`, `reviews/REMEDIATION_STATE.md:145`, `reviews/REMEDIATION_STATE.md:82`

**Issue.**

- 14 rows are `VERIFIED` and name no commit. 13 of them say "Own commit", but not which one.
- 160 rows say "not checked again", among them 4 Critical and 29 High ones. They rely on the line "At HEAD" of the reports. For `64e2a74` F-011, this line was wrong.

**Evidence.** Counted by a script.

**Fix.** Name the commits. Check the Critical and High rows once against the code, and write down where the correction is.

**Test.** None. This is text.

**At HEAD.** Still present, as this commit is HEAD.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:reviews`: F-001 (Two High findings are called done, but the problem is still there); F-002 (16 corrected findings still have an open part that the list does not name); F-003 (Some findings are still open in the list although they are done); F-004 (For many rows, nobody can see what was checked)

## 6. High-leverage tests to add

- A script that compares the list with the reports: no finding missing, numbers right, each `VERIFIED` row with a commit. It can run with the other checks of the documents.

## 7. Validation results and unverified areas

This commit was audited directly by the orchestrator. A script compared the list with all reports and with Git. All findings that a correction since `46ec78b` names were checked again in the audits of these corrections, by reviewers at effort xhigh and by the orchestrator. The audit of `5ac76a0` had compared the Critical and High rows from before with the code. Here, some of them were read once more.

**Not verified:**

- Most Medium and Low rows that say "not checked again". 14 of them were sampled.
- The runs that the head of the file names: the suite of 115 programs and the 3,000 random runs. They were not repeated.
- Whether the other 11 open High findings are still there in every detail. For the server, a look at the code shows that F-001, F-003 and F-004 of `bc42a75` and F-002 of `d54b1a4` are.
