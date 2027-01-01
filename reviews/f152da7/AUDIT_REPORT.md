# Audit of `f152da7` · sync implement phase C

Commit of 2026-12-24, range `f152da7^..f152da7`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 2 Low

The commit adds the rules for one device: `local`, `order` and `receive` in `ordered.rs`, the two hashes, and random runs with crashes before and after every commit. The order of undoing and repeating, the numbers and the hashes are right, and the model in `device.rs` computes the expected result independently. The most important finding is F-001: a transaction takes at least 100 entries however large their rows are, so long rows could stop a device for good. `734e0f5` fixed this. F-002 and F-003 are small and still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Portions ignore the size of rows, so long rows stop a device for good | `crates/frt-sync/src/ordered.rs:167` |
| F-002 | Low | A foreign unique index in its last building step is reported as our mistake | `crates/frt-sync/src/tx_fdb.rs:424` |
| F-003 | Low | No random run ever takes only a part of the entries it gets | `crates/frt-sim/src/device.rs:290` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync` | `crates/frt-sim/src/device.rs` (701)<br>`crates/frt-sim/src/main.rs` (79)<br>`crates/frt-sim/src/reference.rs` (1)<br>`crates/frt-sim/src/run.rs` (16)<br>`crates/frt-sim/src/script.rs` (28)<br>`crates/frt-sim/src/store.rs` (194)<br>`crates/frt-sync/Cargo.toml` (1)<br>`crates/frt-sync/src/apply.rs` (3)<br>`crates/frt-sync/src/change.rs` (17)<br>`crates/frt-sync/src/errors.rs` (16)<br>`crates/frt-sync/src/hash.rs` (126)<br>`crates/frt-sync/src/lib.rs` (4)<br>`crates/frt-sync/src/ordered.rs` (301)<br>`crates/frt-sync/src/ordered_tests.rs` (323)<br>`crates/frt-sync/src/schema.rs` (7)<br>`crates/frt-sync/src/tx_fdb.rs` (92)<br>`crates/frt-sync/src/tx_tests.rs` (21) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:deps` (low risk) | `Cargo.lock` (40) | claims and pins |
| `sub:docs` (low risk) | `plans/sync_two_stores_plan.md` (12)<br>`plans/sync_two_stores_results.md` (44) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 6 "C", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `local`: apply, put into outbox with effect (old/new rows), raise next_number, one transaction; on the home straight into the log | `sub:frt-sim+frt-sync` | Met | — | crates/frt-sync/src/ordered.rs:76-102: one `write` with the rows, the outbox with its effect, and `next_number`. On the home, the change goes into the log (:87-93) |
| R-02 | `order` (home only): accept only the exact next number of a device, skip known, ignore on gap, log also if it does not apply, raise frt_seen | `sub:frt-sim+frt-sync` | Met | — | crates/frt-sync/src/ordered.rs:109-146 and `after` :260-264. `append` also writes entries that do not apply, and raises `frt_seen` (:267-289) |
| R-03 | `receive`: skip known, refuse gaps; undo own changes newest first with each row as the change left it; apply entries, update both hashes; own entries compared with the outbox then removed; repeat remaining oldest first; failing ones become blocked and stay; write only the difference | `sub:frt-sim+frt-sync` | Met | — | crates/frt-sync/src/ordered.rs:153-202 and `check_number` :210-242. I followed swaps, deletions and blocked changes through `rows.rs` by hand |
| R-04 | Running hash covers device, number, content and previous hash; hash of rows is an incremental sum over CONFIRMED rows only | `sub:frt-sim+frt-sync` | Met | — | `after_entry` at crates/frt-sync/src/hash.rs:15-22 and `RowSum` at :26-67. `append` runs only for confirmed entries (crates/frt-sync/src/ordered.rs:267-289) |
| R-05 | Large amounts are taken in portions | `sub:frt-sim+frt-sync` | Partial | F-001, F-003 | `receive` cuts by the number of entries (crates/frt-sync/src/ordered.rs:167), but not by bytes. `order` does not cut at all (:132) |
| R-06 | Exit check: rows equal reference(log + outbox), row hash equals recomputed, live view reports exactly the difference, no number gaps, no change in both outbox and log; crash before/after every write | `sub:frt-sim+frt-sync` | Met | F-003 | crates/frt-sim/src/device.rs:556-650 compares rows, hashes, numbers and the report of the views. crates/frt-sim/src/store.rs:123-228 copies the files at every commit. No random run cuts a message. The number of runs was not checked |

## 4. Canonical findings

### F-001 · Medium · Portions ignore the size of rows, so long rows stop a device for good

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-sim+frt-sync` / R-05
- **Location:** `crates/frt-sync/src/ordered.rs:167`

**Issue.** `receive` takes up to `MIN_PORTION` entries in one transaction, or as many as there are own changes, and never looks at the size of their rows. `order` takes all changes that it gets.
1. A device makes 100 changes. Each adds 1 to a counter in 200 rows of 25 KB, and every change has other rows. One change is short and has about 10 MB of old and new rows, so its author can save it.
2. Another device gets these 100 entries in one call and takes all of them. Old and new rows together are about 1 GB.
3. fdb refuses more than 512 MiB with `MemoryLimitExceeded`. `frt-sync` returns `Error::Device`, which means "try again later".
4. The next attempt takes the same 100 entries and fails again. This device never gets any further, although ten entries at a time would fit.
On the home, `order` fails in the same way, and then nobody gets these changes. I keep this at Medium, because rows of this size are rare by design: large contents belong into objects, not into rows.

**Evidence.** crates/frt-sync/src/ordered.rs:25 and :167 (limit by number only), :132 (no limit in `order`) → `tx.write` :200 → `apply_zset` (crates/frt-sync/src/tx_fdb.rs:469) → fdb `src/ingest/apply.rs:460` (`fold_input` charges every old and new row) with 512 MiB from fdb `src/exec/mod.rs:74`, both at `8366dba` → crates/frt-sync/src/errors.rs:84.

**Fix.** End a portion after a number of bytes of rows, but always take at least one entry, also in `order`. Limit the bytes of the rows that a single change can touch.

**Test.** 100 short entries on long rows, with a small memory limit for fdb. Repeated calls of `receive` must reach the last entry.

**At HEAD.** Fixed in `734e0f5` (`MAX_PORTION_ROW_BYTES` and the reason `RowsTooLarge`, today crates/frt-sync/src/ordered.rs:36, :745 and :852).

### F-002 · Low · A foreign unique index in its last building step is reported as our mistake

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sim+frt-sync` / R-03
- **Location:** `crates/frt-sync/src/tx_fdb.rs:424`

**Issue.** `check_unique` refuses a foreign unique index on a shared table as a problem of the device. Its comment says that an index that is created after this check makes the target of the write invalid. That is not true for an index that fdb is still building.
1. Somebody creates a unique index on a shared table outside of the store. fdb adds the entries and then compares all equal keys. During this last step it already checks new rows, but it does not list the index yet.
2. A change of another device arrives with a value that is already there.
3. `check_unique` does not see the index, and the target counts as valid. fdb returns `UniqueViolation`, and `frt-sync` turns it into `Error::Bug`, so the space stops.
The results name this case as not tested, but they do not say that the answer is wrong. The case is short and needs an index that the store itself never creates.

**Evidence.** crates/frt-sync/src/tx_fdb.rs:425-442 uses `list_indexes`, which returns only finished indexes (fdb `src/db/catalog.rs:490-510` at `8366dba`). Writes use `table_index_handles`, which includes those being built (:1153-1158), and check them after `enforce` (fdb `src/db/index_build.rs:254`, `src/db/txn.rs:549`). `IngestTarget::check` also compares only finished ones. Then crates/frt-sync/src/errors.rs:122 and :170.

**Fix.** If fdb reports a `UniqueViolation` for an index that is not ours, return `Error::Device`. Correct the comment.

**Test.** Hold the building of a unique index after `enforce`, and write a row with a duplicate value. Expect `Error::Device`.

**At HEAD.** Still present (the comment above crates/frt-sync/src/tx_fdb.rs:1021, and crates/frt-sync/src/errors.rs:150).

### F-003 · Low · No random run ever takes only a part of the entries it gets

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim+frt-sync` / R-05, R-06
- **Location:** `crates/frt-sim/src/device.rs:290`

**Issue.** A random message has at most four known and four new entries, but a portion has at least 100. So no random run and no crash test ever cuts a message. If `receive` removed own changes from the outbox although their entries are behind the cut, they would be lost, and no test would notice. The only test of portions runs in memory, uses only entries of others, and compares little more than their number.

**Evidence.** crates/frt-sim/src/device.rs:290-291 and :319 against crates/frt-sync/src/ordered.rs:25 and :167. The unit test is at crates/frt-sync/src/ordered_tests.rs:282-300.

**Fix.** Make the smallest portion a parameter of `Member`, and use 1 to 3 in random runs.

**Test.** Random runs with a smallest portion of 1 to 3, with own and blocked changes on both sides of the cut, in memory and with fdb.

**At HEAD.** Still present (crates/frt-sim/src/device.rs:361, and crates/frt-sync/src/ordered.rs:32 and :837).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sync`: F-002 (A foreign unique index in its last building step is reported as our mistake)
- `dom:testing`: F-003 (No random run ever takes only a part of the entries it gets)

Nothing to do at HEAD: F-001

## 6. High-leverage tests to add

- `Error::Unknown` at the commit of `local`, `order` and `receive`, then open the files again and go on. No number may be used twice, and no change may be lost.
- Fixed expected bytes for the hash of one entry and of one row. The model uses the functions of the library, so a changed format passes all random runs.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

Not taken over from the earlier report:

- Low, "A refused call leaves its read transaction open": This is the documented contract of `Tx`, not a mistake: only `write` ends a transaction, and dropping the `FdbTx` does too (crates/frt-sync/src/tx.rs:93-96, crates/frt-sync/src/tx_fdb.rs:677-685). In the worst case, a second call on the same `FdbTx` gets `Error::Device`, and the next attempt succeeds, because `write` drops the transaction (:664-674). I found no wrong result.

**Not verified:**

- The numbers in the results, such as 200,000 runs in memory and 5,000 with fdb, and which planted mistakes the runs found. No test was run for this audit.
- A crash inside of the commit of fdb. The copies are made directly before and after it.
