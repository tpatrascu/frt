# Audit of `b971f57` · add specs/improvements_for_fdb1.md

Commit of 2026-12-26, range `b971f57^..b971f57`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 1 Medium, 2 Low

The commit adds a document about what the store must change for part 5 of the fdb improvements. It changes no code. Most statements about the code are correct, and the proposed mark that nothing clears is the right design.
One decision is dangerous: after FI-20, the store may go on after every `Io` (F-001). If a sync has failed, this loses commits that were reported as saved. The proposal also misses that fdb hides the error when a statement is tried (F-002).
All four findings are corrected today. `76005f5` (update fdb) corrects (F-002), F-003 and F-004 in the text, and fdb `51f530f` solves (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | After a failed sync, going on loses commits that were reported as saved | `specs/improvements_for_fdb1.md:55` |
| F-002 | Medium | Failed writes while trying a statement never arrive as `Io` | `specs/improvements_for_fdb1.md:37` |
| F-003 | Low | The store goes on saving while the change log is damaged | `specs/improvements_for_fdb1.md:41` |
| F-004 | Low | Without the second batch, finished queries can stay open until their time ends | `specs/improvements_for_fdb1.md:79` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/improvements_for_fdb1.md` (89) | R-01 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | After a failed write the store never loses acknowledged commits | `sub:docs` | Partial | F-001, F-002 | specs/improvements_for_fdb1.md:43-55 proposes the right stop after a failed write of the log, but gives it up again for every `Io`, and does not know the failed sync. The commit itself changes no code |

## 4. Canonical findings

### F-001 · High · After a failed sync, going on loses commits that were reported as saved

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:docs` / R-01
- **Location:** `specs/improvements_for_fdb1.md:55`

**Issue.** The document says that after FI-20 an `Io` alone no longer requires opening the database again, so it can go back to `Device`. After `Device` the store goes on. FI-20 solves only a record that could not be written. It does not solve a sync that fails.
1. `fdatasync` fails for a commit. Linux reports this once and then treats the data as written. The app correctly gets an error.
2. fdb calls `fdatasync` again for the next commit. It succeeds, and fdb takes everything before it as saved.
3. The store reports this commit and later ones as saved.
4. The power fails. The log has a hole where the first data is missing, so all later commits are gone, without an error on opening.
Number 2 of the proposal, opening again after every failed write, does not help either, because the files keep the damaged part. So the sentence "Only FI-20 removes the cause" is also wrong.
I rate this High although only a document changes, because the loss of saved commits is exactly what it wants to prevent.

**Evidence.** specs/improvements_for_fdb1.md:53-55 and :65. fdb `9f8750c`: src/wal/manager.rs:704 returns the error and leaves `synced_lsn` as it was, so the next epoch repeats only `sync_data`; the test at :1862 expects that the next sync recovers. The correction `d2ed7dc` (update specs/improvements_for_fdb1.md) reports a simulation in which eight saved commits were lost.

**Fix.** A failed sync needs an error of its own that stops all writes. Opening must write a new log before it accepts commits.

**Test.** Let one sync fail, save eight more batches, and simulate a power failure. Every batch that was reported as saved must be there exactly once.

**At HEAD.** Fixed in `620d5c8` (update fdb: ask for reopening at once after a failed sync), which uses fdb `51f530f`. A commit whose sync fails now has an unknown outcome, and every later write returns `RecoveryRequired`. crates/frt-store/tests/failed_sync.rs checks it, and section 5 of the document describes it.

### F-002 · Medium · Failed writes while trying a statement never arrive as `Io`

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:docs` / R-01
- **Location:** `specs/improvements_for_fdb1.md:37`

**Issue.** The table says that a failed write while trying a statement or in a preview is "the same" as while saving, which means `Error::Device`. This is wrong. Both run in the session of a user. There fdb replaces `Io` and `RecoveryRequired` by `Withheld`, which has no cause.
The proposal sets the mark after `Disk` and `Unknown`, also for trying and previews. A function that follows this rule never sees either of them there. So the failed write of a preview stays unnoticed, and the next batch is saved. With fdb at this point, that is the loss that the document describes.

**Evidence.** specs/improvements_for_fdb1.md:36-37, :45 and :47. fdb `9f8750c` src/rights/errors.rs:271-295 turns both errors into `Withheld`. crates/frt-store/src/app.rs:655-670 passes the error on, crates/frt-store/src/answer.rs:81 maps it to `Internal`. This path never calls the conversion in `frt-sync`, and that one maps `Withheld` to `Class::Bug` (crates/frt-sync/src/errors.rs:153).

**Fix.** Name `last_original_error()` of the session as the source for these calls. It must be read before the rollback, because the next call clears it.

**Test.** Let `apply_zset` fail with `RecoveryRequired` in a preview. Afterwards `needs_reopening()` must be `true`, and no batch may be saved.

**At HEAD.** Fixed in `76005f5` (the text names `last_original_error()`) and `41d12c0` (store phase C: stop further mutations after a fatal write error; crates/frt-store/src/own.rs:690).

### F-003 · Low · The store goes on saving while the change log is damaged

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:docs` / R-01
- **Location:** `specs/improvements_for_fdb1.md:41`

**Issue.** The table says that the store saves nothing more when `needs_reopening()` is `true`. This holds only for an unknown outcome. `needs_reopening()` is also `true` if the change log of fdb is damaged. The writer and housekeeping look only at `is_doubtful()`, so they go on. The proposal does not say what should happen in this case.

**Evidence.** crates/frt-store/src/own.rs:842-844 combines both reasons. crates/frt-store/src/writer.rs:141 and crates/frt-store/src/housekeeping.rs:363 use only `is_doubtful()`.

**Fix.** Name both cases, and decide whether writing stops when only the change log is damaged.

**Test.** Damage the change log during a commit. The commit counts as saved, `needs_reopening()` is `true`, and the next batch gets `Closed`.

**At HEAD.** Fixed in `76005f5` (the text has a case for it) and `efd9fac` (store phase B: remember and signal the first reason to reopen).

### F-004 · Low · Without the second batch, finished queries can stay open until their time ends

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:docs` / -
- **Location:** `specs/improvements_for_fdb1.md:79`

**Issue.** The document gives changes of rights as the only reason for computing one batch ahead, and says that the second batch can go after FI-24. The second batch has another use: it shows that the query is finished. Without it, a query must run once more after its last batch to find its end. It runs only if the receiver still allows bytes. If the last batch uses them up, the query stays paused and keeps its transaction until its time is over. The conditions in the document for removing the batch do not include this case.

**Evidence.** crates/frt-store/src/reader.rs:582-597 ends the query together with the last batch because `after` is `None`; :429-430 takes the bytes of the batch from `allowed`; :90-92 (`can_go_on`) needs `allowed > 0`; specs/improvements_for_fdb1.md:77-79 and :89.

**Fix.** Add to the conditions that a receiver without remaining bytes still learns of the end.

**Test.** Allow exactly one byte for a query with a single batch. It must end without another call of the receiver.

**At HEAD.** Fixed in `76005f5` (the condition is in the text). `785d238` (store phase F: test lookahead removal and retain it for end-of-stream credit) keeps the second batch for this reason.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

Nothing to do at HEAD: F-001, F-002, F-003, F-004

## 6. High-leverage tests to add

- For each kind of write in number 3 of the document, let the write fail in the session that really runs it. An error that is put in above fdb does not show that fdb hides the cause (F-002).

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The document says that all crates except `frt-ui` build with the two new cases. I did not build them.
- I did not repeat the simulation with the failed sync. The way through the code of fdb agrees with its result.
