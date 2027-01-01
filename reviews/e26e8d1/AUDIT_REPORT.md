# Audit of `e26e8d1` · update specs/improvements_for_fdb1.md again

Commit of 2026-12-26, range `e26e8d1^..e26e8d1`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

The commit replaces the description of one test for a failed sync by a table of losses, and it links the bug report in the repository of fdb. Both rows of the table agree with that report. This includes the loss after a failed checkpoint, which the version before only called probable. The table leaves out one case of the report, in which the sync fails while the database is opened (F-001). The document also expected no change in the store, but an idle store did need one (F-002). Today, F-001 is still open in the document, although fdb has fixed the cause. F-002 is fixed.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The table of losses leaves out a failed sync while opening | `specs/improvements_for_fdb1.md:110` |
| F-002 | Low | The document expects no change in the store, but an idle store would not notice the failure | `specs/improvements_for_fdb1.md:124` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/improvements_for_fdb1.md` (18) | R-01 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The table of losses agrees with the bug report | `sub:docs` | Partial | F-001 | `specs/improvements_for_fdb1.md:108-124` agrees with `review/66196af/BUG_REPORT.md` in fdb `597a7f4`: the log, the data file, the very small commit without harm, opening again, and the proposed fix. The case `data_while_opening` is missing |

## 4. Canonical findings

### F-001 · Low · The table of losses leaves out a failed sync while opening

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-01
- **Location:** `specs/improvements_for_fdb1.md:110`

**Issue.** The bug report also tested a failure of the sync at the end of recovery. Opening again succeeds, and the next `CHECKPOINT` loses all 200 rows without an error. The table names only a commit and a repeated checkpoint. This case matters for FRT, because the document plans to restart the store process, which means opening again. The line "Does opening again help? No" does not say that a failure during opening itself loses data. The report also names a crash of the operating system next to a power failure, and the document does not.

**Evidence.** `specs/improvements_for_fdb1.md:108-120`. In fdb `597a7f4`, `review/66196af/BUG_REPORT.md`, line 33 (`data_while_opening`: 0 of 200 rows) and line 14. The planned restart is in `specs/improvements_for_fdb1.md:61-62`.

**Fix.** Add a row for the sync at the end of opening, and name a crash of the operating system next to the power failure.

**Test.** None, it is a document. The store test that the document asks for should also let a sync fail during opening.

**At HEAD.** Still present (`specs/improvements_for_fdb1.md:114-117`). The document now describes the fix of fdb in `51f530f`, so the gap only concerns the history.

**Checked.** A first review of this commit, which a permission check had interrupted, found F-001 and F-002. The complete one did not. The orchestrator confirmed both in the code and in the bug report.

### F-002 · Low · The document expects no change in the store, but an idle store would not notice the failure

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / -
- **Location:** `specs/improvements_for_fdb1.md:124`

**Issue.** The document says that the store needs no change, because it stops after `CommitOutcomeUnknown` and `RecoveryRequired`. The proposal gives these errors only to commits and later writes. It does not say what a checkpoint returns whose own sync fails. With an ordinary `Io`, housekeeping only notes the error. An idle store then does not ask to be opened again until the next batch.

**Evidence.** `specs/improvements_for_fdb1.md:122-124`. `observe_fdb_error` asks for reopening only after `RecoveryRequired`, `CommitOutcomeUnknown` and `CommittedWithDegradedCdc` (`crates/frt-store/src/own.rs:1022-1031`), and `maintain` adds nothing to that (`crates/frt-store/src/own.rs:1035-1049`). `give_up` only stores the text in `last_error` (`crates/frt-store/src/housekeeping.rs:478-494`). The document of today says the same: a checkpoint returns an ordinary `Io`, and the store needed a change.

**Fix.** Say that a failed sync during housekeeping needs a signal of its own, and add it to "Done when".

**Test.** Let the sync of a checkpoint fail in an idle store, and check that `needs_reopening()` becomes true without another batch.

**At HEAD.** Fixed in `620d5c8` (after an `Io`, `Own::maintain` calls `checkpoint()` once more, which then returns `RecoveryRequired`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:docs`: F-001 (The table of losses leaves out a failed sync while opening)

**Tier 2: optional and polish (Medium, Low)**

Nothing.

Nothing to do at HEAD: F-002

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- I did not run the tests of the bug report.
