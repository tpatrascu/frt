# Audit of `f152da7` · sync implement phase C

Commit of 2026-12-24, range `f152da7^..f152da7`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 3 Low

The order of undoing and repeating, the hashes over confirmed rows only and the numbers were traced and are right. The crash and failure tests can really fail, because their model computes rows, effects and numbers independently.

Portions count entries but not bytes, so long rows could block a device for good (F-001, corrected by `734e0f5`). Three smaller points remain open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A portion is at least 100 entries, however large their rows are | `crates/frt-sync/src/ordered.rs:167` |
| F-002 | Low | A refused call leaves its read transaction open | `crates/frt-sync/src/ordered.rs:81` |
| F-003 | Low | A unique index that is still being built is not noticed | `crates/frt-sync/src/tx_fdb.rs:424` |
| F-004 | Low | No random run ever takes only a part of a message | `crates/frt-sim/src/device.rs:290` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync` | `crates/frt-sim/src/device.rs` (701)<br>`crates/frt-sim/src/main.rs` (79)<br>`crates/frt-sim/src/reference.rs` (1)<br>`crates/frt-sim/src/run.rs` (16)<br>`crates/frt-sim/src/script.rs` (28)<br>`crates/frt-sim/src/store.rs` (194)<br>`crates/frt-sync/Cargo.toml` (1)<br>`crates/frt-sync/src/apply.rs` (3)<br>`crates/frt-sync/src/change.rs` (17)<br>`crates/frt-sync/src/errors.rs` (16)<br>`crates/frt-sync/src/hash.rs` (126)<br>`crates/frt-sync/src/lib.rs` (4)<br>`crates/frt-sync/src/ordered.rs` (301)<br>`crates/frt-sync/src/ordered_tests.rs` (323)<br>`crates/frt-sync/src/schema.rs` (7)<br>`crates/frt-sync/src/tx_fdb.rs` (92)<br>`crates/frt-sync/src/tx_tests.rs` (21) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:deps` (low risk) | `Cargo.lock` (40) | claims and pins |
| `sub:docs` (low risk) | `plans/sync_two_stores_plan.md` (12)<br>`plans/sync_two_stores_results.md` (44) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 6 "C", at this commit.

| Req ID | Requirement | Slice | Status | Findings |
| --- | --- | --- | --- | --- |
| R-01 | `local`: apply, put into outbox with effect (old/new rows), raise next_number, one transaction; on the home straight into the log | `sub:frt-sim+frt-sync` | Met | F-002 |
| R-02 | `order` (home only): accept only the exact next number of a device, skip known, ignore on gap, log also if it does not apply, raise frt_seen | `sub:frt-sim+frt-sync` | Met | — |
| R-03 | `receive`: skip known, refuse gaps; undo own changes newest first with each row as the change left it; apply entries, update both hashes; own entries compared with the outbox then removed; repeat remaining oldest first; failing ones become blocked and stay; write only the difference | `sub:frt-sim+frt-sync` | Met | — |
| R-04 | Running hash covers device, number, content and previous hash; hash of rows is an incremental sum over CONFIRMED rows only | `sub:frt-sim+frt-sync` | Met | — |
| R-05 | Large amounts are taken in portions | `sub:frt-sim+frt-sync` | Partial | F-001, F-004 |
| R-06 | Exit check: rows equal reference(log + outbox), row hash equals recomputed, live view reports exactly the difference, no number gaps, no change in both outbox and log; crash before/after every write | `sub:frt-sim+frt-sync` | Met | F-004 |

## 4. Canonical findings

### F-001 · Medium · A portion is at least 100 entries, however large their rows are

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-sync` / R-05
- **Location:** `crates/frt-sync/src/ordered.rs:167`

**Issue.** 100 small entries that each change 50 rows with 100 KB of text give a difference of about 1 GB. fdb refuses it with its memory limit, `receive` returns "try again later", and the next attempt takes the same 100 entries. The space never advances on this device, although ten entries at a time would fit. On the home, `order` takes the whole message and fails in the same way for everybody.

**Evidence.** `receive` cuts only by count (`:167`) → `tx.write` → `apply_zset` → `MemoryLimitExceeded` → `Class::Device`.

**Fix.** End a portion after a number of row bytes, but take at least one entry, also in `order`. Limit the bytes of a single change.

**Test.** 100 entries on long rows with a small memory limit: repeated `receive` reaches the last one.

**At HEAD.** Fixed by `734e0f5` (`MAX_PORTION_ROW_BYTES`).

### F-002 · Low · A refused call leaves its read transaction open

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-sync` / R-01
- **Location:** `crates/frt-sync/src/ordered.rs:81`

**Issue.** The plan says that each function is one transaction. With `FdbTx`, only `write` ends it. After a refused `local`, a gap or known entries, the transaction stays open as long as the caller keeps the `FdbTx`. The next function then works on an old snapshot and can fail once with a conflict, and fdb refuses every `DROP INDEX` meanwhile.

**Evidence.** `tx.meta()` begins the transaction → early return at `:81` → nothing ends it except `write` and `Drop` → fdb `has_active_txns` (`src/db/catalog.rs:417`).

**Fix.** Add an end to `Tx` and call it on every return without a write, or let `Member` open the `FdbTx`.

**Test.** A refused `local`, a commit through a second `FdbTx`, then a valid `local` on the first.

**At HEAD.** The pattern is still there. The write path of the store makes a new `FdbTx` for each call, which avoids it.

### F-003 · Low · A unique index that is still being built is not noticed

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-sync` / R-03
- **Location:** `crates/frt-sync/src/tx_fdb.rs:424`

**Issue.** The comment says that a unique index created after the check makes the target of the write invalid. That is not true for one that fdb is still building. A duplicate that arrives meanwhile leads to `UniqueViolation` and so to `Error::Bug` instead of a problem of the device.

**Evidence.** `list_indexes` returns only finished indexes, while writes use `table_index_handles`, which includes `building` (fdb `src/db/catalog.rs:1153`) and checks as soon as `enforce` was called (`src/index/mod.rs:61`). The results list the case as not tested.

**Fix.** On `UniqueViolation` for an index that is not ours, return `Device`, and correct the comment.

**Test.** Hold the build of a unique index in its last phase and write a duplicate.

**At HEAD.** Still present (`crates/frt-sync/src/tx_fdb.rs:1020`, `errors.rs:150`).

### F-004 · Low · No random run ever takes only a part of a message

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim` / R-05, R-06
- **Location:** `crates/frt-sim/src/device.rs:290`

**Issue.** A random message has at most eight entries, and a portion at least 100. If `receive` removed own changes from the outbox for entries behind the cut, they would be lost, and no test would notice. The only test of portions uses entries of others, in memory.

**Evidence.** `1 + below(4)` and `below(5)` (`:290`) against `MIN_PORTION.max(outbox.len())` (`ordered.rs:167`).

**Fix.** Make the smallest portion a parameter and use 1 to 3 in random runs.

**Test.** Own entries on both sides of the cut, with fdb and crash copies.

**At HEAD.** Not checked.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (A portion is at least 100 entries, however large their rows are)
- `sub:frt-sync`: F-002 (A refused call leaves its read transaction open); F-003 (A unique index that is still being built is not noticed)
- `dom:testing`: F-004 (No random run ever takes only a part of a message)

## 6. High-leverage tests to add

1. Random runs with a portion size of 1 to 3, with own and blocked changes behind the cut.
2. `Error::Unknown` at the commit of `local`, `order` and `receive`, then reopen and go on: no number is used twice.
3. Fixed expected bytes for the hash of an entry and of a row. The model uses the functions of the library, so a changed format passes all random runs.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** The counts in the results (12,050 crash copies, 20 of 21 planted mistakes). A crash inside `commit` itself, between writing the log and publishing.
