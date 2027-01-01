# Audit of `efd9fac` · store phase B: remember and signal the first reason to reopen

Commit of 2026-12-26, range `efd9fac^..efd9fac`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass** · no findings

The commit gives the store one lasting decision that the database must be opened again. `Own` keeps the first reason, the writer stops and drops its waiting jobs, and the host can ask `Store::needs_reopening` or get one call of `Settings::on_reopen`. `RecoveryRequired` stays distinct from ordinary errors of the device, and a commit with a degraded change log still counts as saved. The commit does what the plan asks for phase B. The audit followed the races between `stop` and the waiting writer, the order of the locks, and failures that happen during a successful save. It found no defect that this commit added.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sync` | `crates/frt-store/src/errors.rs` (4)<br>`crates/frt-store/src/housekeeping.rs` (6)<br>`crates/frt-store/src/own.rs` (140)<br>`crates/frt-store/src/store.rs` (23)<br>`crates/frt-store/src/write_tests.rs` (193)<br>`crates/frt-store/src/writer.rs` (56)<br>`crates/frt-sync/src/errors.rs` (34) | R-01, R-02, R-03, R-04, R-05 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb1_plan.md` (6)<br>`plans/improvements_for_fdb1_results.md` (45)<br>`specs/improvements_for_fdb1.md` (16) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb1_plan.md, section "3. B — Decide once when to reopen", as of efd9fac^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Give [Own] a permanent flag for this open database. A single helper records the transition and signals it once. Separate this from the transient `doubtful` guard around `write_with`. A successful save must never clear another thread's request. A normal save in progress must never trigger a restart. | `sub:frt-store+frt-sync` | Met | — | crates/frt-store/src/own.rs:856-862 (the first reason wins and wakes the writer once), 1010-1015 (`doubtful` is set only around `write_with` and is separate), 893-907 (one helper for all errors) |
| R-02 | Expose that decision via `Store::needs_reopening()` and an optional callback in [Settings]. The callback only signals. Never join threads, drop the store or call back into store methods under a lock. Observe CDC degradation even where `written` or `committed` converts the result to success. | `sub:frt-store+frt-sync` | Met | — | crates/frt-store/src/store.rs:49-52 and 244-253, crates/frt-store/src/writer.rs:114-125 (the call comes after the queue is released, without locks), crates/frt-store/src/own.rs:881-921 (sees a degraded change log also where the result counts as success) |
| R-03 | Test two simultaneous causes, a normal save in progress, panic before and during saving, and a successful save racing another failure. Assert one notification and a flag that stays set until a fresh open. A degraded commit must remain visible after reopen.  | `sub:frt-store+frt-sync` | Met | — | crates/frt-store/src/write_tests.rs:1160-1320 (recovery, two causes at once, a save in progress with and without another failure, a degraded commit after reopening), 1359-1399 (unknown result), 1542-1562 (panic before and during the save) |
| R-04 | Exit check: every phase leaves all checks passing | `sub:frt-store+frt-sync` | Unverified | — | The results list passing checks, but this audit ran nothing. The results say that five ignored tests were not run |
| R-05 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show efd9fac^:plans/improvements_for_fdb1_plan.md`) | `sub:frt-store+frt-sync` | Met | — | plans/improvements_for_fdb1_results.md names the paths that are left for phases C and D. The changes of the plan and the spec match the code |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Degrade the change log while the writer is idle, and let `Store::needs_reopening` notice it first. `on_reopen` must arrive exactly once.
- Let the job of `create_space` panic during its commit, and check what `needs_reopening` says and whether the next batch is saved.
- Open a store whose change log is degraded at once, and check that the error names the reason and that the next attempt succeeds.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The test results in the document. Nothing was run.
- `Own::open` now fails if fdb reports a degraded change log right after opening (crates/frt-store/src/own.rs:278-279). fdb `312142a` opens such a database on purpose, also if the gap is permanent. For most causes, the next attempt is clean. With a damaged record at the end of the log, or with a full disk, each attempt could fail, and then the apps could not even read. The store of this commit records no such changes outside of its tests, so no real case was found.
- A panic while a space is created does not request reopening. `Writer::work` catches it (crates/frt-store/src/writer.rs:143-144), and only `OwnTx::save` sets `doubtful`. The caller reads that the store "must be opened again", but `needs_reopening` stays false and later batches are saved. The store behaved like this before the commit, so it is not a finding here. It was not checked whether fdb can panic there at all.
