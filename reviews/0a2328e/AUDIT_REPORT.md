# Audit of `0a2328e` · store: a check next to a change needs only the right to read

Commit of 2027-01-01, range `0a2328e^..0a2328e`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High

The commit wants to allow a command that reads a row, runs SQL and then deletes the row. The store shall accept the check of the row with the right to read, if the batch also changes something. This works for batches without SQL. In exactly the case of the finding, the store still refuses the command, because it looks at the check alone before it runs the statement (F-001). The new test leaves out the SQL statement, so it does not show this. The error is still open, although `reviews/REMEDIATION_STATE.md` calls it corrected.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Read, SQL, then delete is still always denied in an installed app | `crates/frt-store/src/batch.rs:364` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/batch.rs` (21), `crates/frt-store/src/write_tests.rs` (22) | R-01 to R-03 |
| `sub:docs` | `plans/app_a2_results.md` (2), `specs/frt_app.md` (4) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-002 of `1b85cdf` (High) is corrected completely, for every way that the finding names: Read, SQL, then delete needs an update right nobody lists | Broken | F-001 | The command of the finding still gets `Denied` (crates/frt-store/src/writer.rs:539, crates/frt-store/src/batch.rs:364) |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Broken | F-001 | The message says that such a step now needs no more than reading. That is wrong if an SQL statement comes directly after the checks, and this is the case that the message describes |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Partial | F-001 | crates/frt-store/src/write_tests.rs:413 fails without the change, but has no statement. plans/app_a2_results.md:37 says that the right to read is enough, which is not true with SQL |

## 4. Canonical findings

### F-001 · High · Read, SQL, then delete is still always denied in an installed app

- **Severity / Confidence / Category / Slice / Req:** High / high / `integration` / `sub:frt-store` / R-01, R-02, R-03
- **Location:** `crates/frt-store/src/batch.rs:364`

**Issue.** A command reads a task, runs `INSERT INTO history` and then deletes the task. The library sends three steps: the check of the task, the statement, and the deletion. Before the store runs the statement, it applies the steps so far, because the statement must see them. At this moment there is only the check. The new rule sees a batch that only checks rows, and the app has no right to update the table, so the store answers `Denied`. It never comes to the deletion. So the command still works in all tests, where every right is given, and always fails once the app is installed.

**Evidence.** `Stage::batch` puts checks before all other steps (crates/frt-app/src/stage.rs:171-222). It only makes such a check for a deletion if a statement came before, so a statement always follows. `work_out` calls `apply` for the steps before each statement (crates/frt-store/src/writer.rs:530-543). `apply` calls `translate` for this part of the batch (:589-591). There, `steps.iter().all(only_checks)` is true and `may_update` is false (batch.rs:364-366). The command only passes if another change of a row comes before the first statement.

**Fix.** Use the rule only for the complete batch, in `work_out` after the last statement. The steps before a statement reach no log, so they need only the right to read.

**Test.** An app with the rights to read and delete tasks and to insert into a second table, without any right to update. Send a check, a registered `INSERT` statement and a deletion in one batch, and require that it is saved. Also run the command of the finding with a grant made from `needs()`.

**At HEAD.** Still present (crates/frt-store/src/batch.rs:364, crates/frt-store/src/writer.rs:539).

**Checked.** I ran this in a copy of `dfeb65f` outside the repository, with an app that may read, insert and delete tasks, but not update them. The check and the deletion alone are saved, and so are the statement and the deletion. The check, the statement and the deletion together get `Denied`. With the right to update, the same batch is saved.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-store`: F-001 (Read, SQL, then delete is still always denied in an installed app)

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Apart from the following, nothing was built or run.

A test for F-001 was run in a copy of `dfeb65f` outside the repository, with `cargo test -p frt-store --lib`. It shows what the finding describes.

**Not verified:**

- Nothing further.
