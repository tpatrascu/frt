# Audit of `2254ec2` · clarify specs

Commit of 2026-12-23, range `2254ec2^..2254ec2`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 5 Medium, 1 Low

The commit writes down decisions about schema versions, large spaces, SQL statements in a change, large objects and joint approval. Most of them are clear and fit together. But only the tool of the developer checks what a migration reads (F-001), and nothing says that only Eva can give Eva's approval (F-002). Forged receipts (F-003) are corrected in the specification, and the slow SQL statements (F-004) are fixed in the code. F-001, F-002, F-005, F-006 and the wording of F-007 are still open, and except for F-007 none of these parts is built.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Only the build tool checks what a migration reads | `specs/frt_store.md:225` |
| F-002 | Medium | Any writer can give the approval of somebody else | `specs/frt_sync.md:245` |
| F-003 | Medium | One device can invent receipts of all others | `specs/frt_sync.md:101` |
| F-004 | Medium | SQL statements of one app hold up everybody who writes | `specs/frt_store.md:167` |
| F-005 | Medium | Two devices can disagree whether an approval came in time | `specs/frt_sync.md:245` |
| F-006 | Medium | Parts of a raw object count as unused and are deleted | `specs/frt_store.md:300` |
| F-007 | Low | Adding to a counter also expects its old value | `specs/frt_store.md:172` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_app.md` (92)<br>`specs/frt_broker.md` (94)<br>`specs/frt_design_v1.md` (141)<br>`specs/frt_ipc.md` (31)<br>`specs/frt_sandbox.md` (21)<br>`specs/frt_server.md` (33)<br>`specs/frt_store.md` (153)<br>`specs/frt_sync.md` (68)<br>`specs/frt_ui.md` (51) | R-01, R-02, R-03, R-04 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | one schema version per space, safely | `sub:docs` | Partial | F-001 | One place in the log for the switch gives the same rows everywhere (specs/frt_store.md:199-207), but the store does not check migrations (:225) |
| R-02 | hundreds of members | `sub:docs` | Partial | F-003 | Six partners and short `seen` lists (specs/frt_sync.md:96-103), but receipts are hearsay (:101) |
| R-03 | staged SQL writes | `sub:docs` | Partial | F-004, F-007 | specs/frt_store.md:165-178 |
| R-04 | joint approval | `sub:docs` | Broken | F-002, F-005 | specs/frt_sync.md:245; specs/frt_design_v1.md:756, :787 |

## 4. Canonical findings

### F-001 · High · Only the build tool checks what a migration reads

- **Severity / Confidence / Category / Slice / Req:** High / medium / `security` / `sub:docs` / R-01
- **Location:** `specs/frt_store.md:225`

**Issue.** A migration may read only rows of its own space, and must give the same result everywhere. Only the build tool checks this. A hostile developer simply does not use it. Nothing says that the store checks the migration again, or runs it with the rights of the app. Such a migration could copy private tables of other apps into its own table, which then goes to all members. It could also give other rows on each device.

**Evidence.** specs/frt_store.md:202-203 (each device applies the migration from the log) → :220-225 (plain SQL, checked by the build tool) against specs/frt_app.md:265 (whoever writes an app can replace the library, so no check in it protects anything). The signature in :202 is that of the publisher, who is the attacker here.

**Fix.** The store checks each migration itself: one `INSERT INTO ... SELECT` per table, only tables of the same schema, always with the condition for the space. It runs the query with the rights of the app.

**Test.** Build a package by hand whose migration reads a table of another app, and one that uses the current time. The store must refuse both.

**At HEAD.** Still present (specs/frt_store.md:342). Schema switches are not built (S3b).

### F-002 · Medium · Any writer can give the approval of somebody else

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:docs` / R-04
- **Location:** `specs/frt_sync.md:245`

**Issue.** A joint approval is a table with one row for each person asked. The change applies when the last yes is in the log. Nothing says that only the devices of a person can write the yes into their row. Every writer can change all rows of a space, so Bob can approve a budget in the name of Eva.

**Evidence.** specs/frt_sync.md:245 and specs/frt_design_v1.md:787 (the yes is a log entry) → specs/frt_design_v1.md:756 (the complete list of checks: signature, role of the author, `expect`, unique keys, space of the rows) → :685 (a writer changes the rows of a space). None of these checks compares the author with the row. An app on Bob's device could also write his yes without asking him.

**Fix.** Each device accepts a yes only if the signature belongs to the person in the row. The store draws the question outside of the app, or needs a right of its own for it.

**Test.** Bob is a writer and sends a change that sets Eva's row to yes. Every device must refuse it, and the budget must stay open.

**At HEAD.** Still present (specs/frt_sync.md:304, specs/frt_design_v1.md:772). It is not built, it belongs to Y6.

**Checked.** The reviewer rated this High. It is Medium here: each yes is a signed log entry (`specs/frt_design_v1.md:787`), so its author is known. Only the rule that compares the author with the row is missing, and nothing of it is built.

### F-003 · Medium · One device can invent receipts of all others

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:101`

**Issue.** Each device passes on the highest numbers that it knows of all others. Nobody signs these numbers. One hostile or stolen device can therefore claim that everybody has everything. Logs are then shortened too early, and *Received by everyone* is wrong.

**Evidence.** specs/frt_sync.md:101 → :279 (log entries stay until every device has them) → :293 (a device deletes a content when another one is known to have it) → specs/frt_design_v1.md, section 11.2 (*Received by everyone* before deleting the only original). Section 12 (:306-315) does not name this attack.

**Fix.** Let each device sign its own receipt. Others pass on the signed receipt.

**Test.** A member sends receipts of others with too high numbers. No log may become shorter, and the number of receivers must not change.

**At HEAD.** Fixed in the specification by `40873bb` (specs/frt_sync.md:117). It is not built yet, it belongs to Y4.

### F-004 · Medium · SQL statements of one app hold up everybody who writes

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:docs` / R-03
- **Location:** `specs/frt_store.md:167`

**Issue.** The store runs the SQL statements of an app inside the transaction of the only writer thread. `Preview` does the same and rolls back. The limit for time is that of a query, 2 s. So one app can stop all other apps and the synchronization for 2 s, again and again.

**Evidence.** specs/frt_store.md:163 (one writer thread for everything) → :167-170 (run in the same transaction) → :176-178 (`Preview`, and the limits apply to the whole batch) → :246 (2 s per query).

**Fix.** Compute the new rows with a `SELECT`, and give a batch much less time on the writer thread than a query.

**Test.** One app sends batches with a slow `UPDATE` all the time. Another app writes ten times per second and must never wait longer than the limit for a batch.

**At HEAD.** Fixed in `a9aac48` as decisions D1 and D4, and built in `e24cad6`.

### F-005 · Medium · Two devices can disagree whether an approval came in time

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `architecture` / `sub:docs` / R-04
- **Location:** `specs/frt_sync.md:245`

**Issue.** A time limit that the command chooses ends an approval. No entry in the log is defined for that. If each device looks at its own clock, one accepts the last yes and another one refuses it. Their rows are then different.

**Evidence.** specs/frt_sync.md:245 against specs/frt_design_v1.md:685 (a check may never depend on the time). For changes across two spaces, the same section does it right: an `abort` entry in the log decides.

**Fix.** The end of the time is an entry in the log too. The first one of this entry and the last yes decides.

**Test.** The last yes and the end of the time happen together. Deliver them in all orders. All devices must show the same result.

**At HEAD.** Still present (specs/frt_sync.md:304), not built.

### F-006 · Medium · Parts of a raw object count as unused and are deleted

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:docs` / -
- **Location:** `specs/frt_store.md:300`

**Issue.** A view counts the references to a part, and a part without any is deleted after one day. Rows refer only to the hash of the part list. The parts of a raw object are named only inside this list, which is a file. A view cannot see them, so their count is zero. An import that takes more than a day loses its first parts too, because its rows are committed at the end.

**Evidence.** specs/frt_store.md, section 9 (row → hash of the part list → hashes of the parts) → :276 (the store cuts raw objects every 8 MiB) → :295 (rows are committed at the end) → :300 (a view counts, one day).

**Fix.** Count references to lists from the rows, and references to parts from the lists. Keep the parts of an import that is still running.

**Test.** Import a raw file with three parts, wait for two days of clock time, and run the cleaning. The file must still be readable.

**At HEAD.** Still present in the specification (specs/frt_store.md:449). plans/store_s5_plan.md:105 plans the right count, nothing is built.

### F-007 · Low · Adding to a counter also expects its old value

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:docs` / R-03
- **Location:** `specs/frt_store.md:172`

**Issue.** For `SET votes = votes + 1`, the store notes an addition. The next rule says that every column in `SET` becomes an `expect` with its old value. Two people who vote offline would then conflict, although adding shall never conflict.

**Evidence.** specs/frt_store.md:171-172 against specs/frt_app.md:159.

**Fix.** Leave out columns that only an addition uses.

**Test.** Two devices run the statement offline and then connect. The result must be plus two, without a conflict.

**At HEAD.** The wording is still present (specs/frt_store.md:284). The code follows the right rule from `a9aac48` (plans/store_s1_plan.md, phase D).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (Only the build tool checks what a migration reads)

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-002 (Any writer can give the approval of somebody else)
- `dom:architecture`: F-005 (Two devices can disagree whether an approval came in time)
- `sub:docs`: F-006 (Parts of a raw object count as unused and are deleted); F-007 (Adding to a counter also expects its old value)

Nothing to do at HEAD: F-003, F-004

## 6. High-leverage tests to add

- A package that was made without the build tool has a migration that reads another app, another space, the time and the row number. The store must refuse each case (F-001).
- A random model of approvals with hostile writers, late answers and ends of time must give one result on all devices (F-002, F-005).

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The commit does not say to which step a value from `get` belongs (specs/frt_app.md:153-155). If a command first changes a row and then reads it again, its own `expect` could fail. Later specifications settle this.
- That six partners reach 1,000 devices in four steps was not measured at this commit.
- Whether the listed decisions are those of the user.
