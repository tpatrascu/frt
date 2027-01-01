# Audit of `6cc6b18` · store implement phase C of step S1

Commit of 2026-12-25, range `6cc6b18^..6cc6b18`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 5 Medium, 2 Low

The commit adds writing to the store. One thread saves the batches of all apps in turn, checks them against the grant and the role, and saves the change, the answer and the used bytes in one transaction.
The core holds: a batch is saved completely or not at all, a repeated batch is found again, and hidden rows do not appear in answers.
Two High findings concern one app that holds up the others. The time limit ends before the rows are written (F-001), and one open query stops all writing in a space after about 190 batches (F-002).
Five Medium findings concern the length of hidden values (F-003), wrong answers when memory or space runs out (F-004, F-006), an unknown commit outside of a batch (F-005), and the search for the reason of a conflict, which ignores the time limit (F-007).
Still open today are F-007, with much less effect, and the two Low findings F-008 and F-009. All others are fixed.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | The time limit of a batch ends before its rows are written | `crates/frt-store/src/writer.rs:332` |
| F-002 | High | One open query makes all batches in a space fail after about 190 changes | `crates/frt-store/src/own.rs:667` |
| F-003 | Medium | The used bytes tell an app how long a hidden value is | `crates/frt-store/src/writer.rs:337` |
| F-004 | Medium | A small batch gets `TooLarge` when other apps use the memory | `crates/frt-store/src/writer.rs:269` |
| F-005 | Medium | The store goes on writing after an unknown commit outside of a batch | `crates/frt-store/src/own.rs:569` |
| F-006 | Medium | A full database can give `Internal` instead of `Full` | `crates/frt-store/src/writer.rs:280` |
| F-007 | Medium | The search for the reason of a conflict ignores the time limit | `crates/frt-store/src/writer.rs:537` |
| F-008 | Low | The first size check leaves out names and empty texts | `crates/frt-store/src/batch.rs:162` |
| F-009 | Low | The estimate of the needed room leaves out the rows in the outbox | `crates/frt-store/src/writer.rs:354` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store+glue+frt-sync` | `crates/frt-sim/Cargo.toml` (3)<br>`crates/frt-sim/src/apps.rs` (1219)<br>`crates/frt-sim/src/main.rs` (17)<br>`crates/frt-sim/src/reference.rs` (5)<br>`crates/frt-store/src/app.rs` (317)<br>`crates/frt-store/src/batch.rs` (382)<br>`crates/frt-store/src/crash_tests.rs` (5)<br>`crates/frt-store/src/grant.rs` (70)<br>`crates/frt-store/src/lib.rs` (7)<br>`crates/frt-store/src/limits.rs` (54)<br>`crates/frt-store/src/own.rs` (350)<br>`crates/frt-store/src/query_tests.rs` (4)<br>`crates/frt-store/src/reader.rs` (18)<br>`crates/frt-store/src/rights_tests.rs` (32)<br>`crates/frt-store/src/seen.rs` (143)<br>`crates/frt-store/src/store.rs` (84)<br>`crates/frt-store/src/test_store.rs` (13)<br>`crates/frt-store/src/write_tests.rs` (1250)<br>`crates/frt-store/src/writer.rs` (593)<br>`Cargo.toml` (1)<br>`crates/frt-sync/src/apply.rs` (45)<br>`crates/frt-sync/src/errors.rs` (18)<br>`crates/frt-sync/src/ordered.rs` (44)<br>`crates/frt-sync/src/tx_fdb.rs` (85) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |
| `sub:docs` (low risk) | `plans/store_s1_plan.md` (7)<br>`plans/store_s1_results.md` (49) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s1_plan.md, sections 3, 4 and 7 "C", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | frt-sync: `Member::local` split in compute and write; extra store rows in the same transaction; `write` returns the commit version | `sub:frt-sim+frt-store+glue+frt-sync` | Met | — | `compute` and `local` in crates/frt-sync/src/ordered.rs:92-148, `write_with` with local rows and the commit version in crates/frt-sync/src/tx_fdb.rs:594-624, `committed` in crates/frt-sync/src/errors.rs:186-198 |
| R-02 | `batch.rs` maps names to numbers, fills defaults; a column the app cannot read in set/add/expect is an error like an unknown column | `sub:frt-sim+frt-store+glue+frt-sync` | Met | — | crates/frt-store/src/batch.rs:192-234, 244-305, 309-350. Unknown and unreadable columns both give `UnknownColumn` |
| R-03 | What the app cannot see does not exist; "taken" only if the app may insert the row at all (order of checks) | `sub:frt-sim+frt-store+glue+frt-sync` | Met | — | crates/frt-store/src/seen.rs:88-122, crates/frt-store/src/writer.rs:319-331, 450-470, 499-533. `check_zset` in fdb reports a missing right before it reports conflicts |
| R-04 | Role check in `own.rs`: readers and non-members change nothing | `sub:frt-sim+frt-store+glue+frt-sync` | Met | — | crates/frt-store/src/own.rs:631-640, crates/frt-store/src/writer.rs:309-311 |
| R-05 | `check_zset` with the difference limited to readable columns | `sub:frt-sim+frt-store+glue+frt-sync` | Met | — | crates/frt-store/src/app.rs:477-503 |
| R-06 | Queue: at most 32 waiting batches per app, round-robin between apps/sync/housekeeping; ten batches of one app never delay another by more than one | `sub:frt-sim+frt-store+glue+frt-sync` | Partial | F-001, F-002, F-007 | 32 waiting batches and turns are right: crates/frt-store/src/writer.rs:34, 72-83, 149-162. `Source` (44-48) has no place for housekeeping, which the results name as open for phase E. One turn can take much longer than 0.5 s, and batches of other apps can fail |
| R-07 | Answer table as specified (Committed after disk sync, Conflict only visible columns, Rejected reasons, Busy, Full, unknown result -> reopen and look up) | `sub:frt-sim+frt-store+glue+frt-sync` | Partial | F-002, F-004, F-005, F-006 | crates/frt-store/src/writer.rs:259-284. The normal answers are right. Lack of memory, a full database and an unknown commit outside of a batch get the wrong answer or reaction |
| R-08 | Repeating: answer row in the same transaction, last 64 per session, last 32 sessions per app; refused batches not saved; exactly once after a crash | `sub:frt-sim+frt-store+glue+frt-sync` | Met | — | crates/frt-store/src/own.rs:130-156, 642-711, crates/frt-store/src/writer.rs:303-307 |
| R-09 | Used bytes: added minus removed rows (visible columns only) + encoded change; refusal at nine tenths; delete-only batches always allowed | `sub:frt-sim+frt-store+glue+frt-sync` | Partial | F-003, F-006, F-009 | Nine tenths and batches that only delete: crates/frt-store/src/writer.rs:336-345, 381-383. Hidden columns count too, and the estimate leaves out the rows in the outbox |
| R-10 | A batch may use the writer 0.5 s; one batch changes one space | `sub:frt-sim+frt-store+glue+frt-sync` | Partial | F-001, F-007 | One space: crates/frt-store/src/batch.rs:224-226. The 0.5 s do not cover writing the rows or the search for the reason of a conflict |
| R-11 | Exit check: rows/outbox/hashes equal the reference; crash at every write/commit then resend; a test for each table row | `sub:frt-sim+frt-store+glue+frt-sync` | Met | — | crates/frt-sim/src/apps.rs:921-1072, crates/frt-store/src/write_tests.rs:984-1058, 1062-1112. The model copies the mistake of F-003 (apps.rs:670-684), and the random runs never simulate an unknown commit (apps.rs:1123) |

## 4. Canonical findings

### F-001 · High · The time limit of a batch ends before its rows are written

- **Severity / Confidence / Category / Slice / Req:** High / high / `concurrency` / `sub:frt-sim+frt-store+glue+frt-sync` / R-10, R-06
- **Location:** `crates/frt-store/src/writer.rs:332`

**Issue.** D4 of the plan gives a batch 0.5 s on the writer thread. The store looks at the token for the last time before `tx.save`. Writing the rows, the outbox and the commit has no limit. An app can change a counter in 2,000 rows that also contain a text of 7.5 KB, which may even be hidden from it. Before and after, these rows have about 30 MB, which is below the limit of 32 MB. Such a batch holds the writer for seconds, and the app can send the next one at once. All other apps wait at every turn.

**Evidence.** The timer starts at writer.rs:253-255 → last check at writer.rs:332-334 → `tx.save` at writer.rs:346 → crates/frt-store/src/own.rs:661-697 gets no token → crates/frt-sync/src/tx_fdb.rs:594-611 writes everything in one call. The session with the token is not used for writing. Later the project measured up to 2.9 s for such a batch, 2.5 s of them while writing (plans/store_s1_results.md today, "4 · Long rows").

**Fix.** Pass the token to `save`, write the rows in portions, and check the token between them and before the commit. Also limit the bytes of the rows that a batch may change.

**Test.** Change a counter in 2,000 rows with a hidden text of 7.5 KB and the normal limit of 0.5 s. Meanwhile another app writes one row. It must wait for less than about 0.8 s.

**At HEAD.** Fixed in `6e31c9d` "store limit long rows in a batch" (`save` gets the token and writes in portions, crates/frt-store/src/writer.rs:476, and the rows of a batch have a limit of 8 MB).

### F-002 · High · One open query makes all batches in a space fail after about 190 changes

- **Severity / Confidence / Category / Slice / Req:** High / high / `integration` / `sub:frt-sim+frt-store+glue+frt-sync` / R-06, R-07
- **Location:** `crates/frt-store/src/own.rs:667`

**Issue.** Each batch updates the same few rows in place: the row of its space, the used bytes of its app, and the answers of its session. While a query is open, fdb keeps every version of these rows that was replaced since the query began, and all versions of one row must fit on one page. When the page is full, each further batch in this space gets `Internal`, also from other apps. An app can do this alone. It reads only the first part of a long result and keeps the query open for the allowed 30 s. With 50 batches per second it needs about 4 s to fill the page. Then nobody can write in this space until the query ends, and the app can begin the next one.

**Evidence.** crates/frt-store/src/own.rs:667-688 writes the used bytes and answers → crates/frt-sync/src/tx_fdb.rs:578-590 uses `update` on the same row, and tx_fdb.rs:631-640 does the same for the space. crates/frt-store/src/reader.rs:535-580 keeps the stream and its transaction open while the receiver does not read, for up to `query_open_time` (crates/frt-store/src/store.rs:48). fdb at 85b432a0 then returns `PageVersionChainFull` (src/page/pax_leaf.rs:1218-1223) → crates/frt-sync/src/errors.rs:93 makes it `Device` → writer.rs:281 answers `Internal`. The project found this in phase E: the batch after number 191 got `Internal`, with one app and with three.

**Fix.** fdb has to remove versions that no reader can see. Until then, the store could delete and insert these rows instead of updating them, as fdb does for its own positions, or end queries that are open for long.

**Test.** Open a query over 20,000 rows, read one part, and then commit 1,600 batches of one row. All must be saved.

**At HEAD.** Fixed in `577f13b` "plans/store_s2_plan.md", the first commit here that uses an fdb with FI-16. `0c613bc` "store s1: enable regressions and record verification" runs the test always (crates/frt-store/src/housekeeping_tests.rs:989).

### F-003 · Medium · The used bytes tell an app how long a hidden value is

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-sim+frt-store+glue+frt-sync` / R-09
- **Location:** `crates/frt-store/src/writer.rs:337`

**Issue.** The used bytes of an app count complete rows, also the columns that it cannot see. An app that is close to its limit deletes a visible row with a hidden column `secret`. Then it tries how long a text may be before the answer is `Full`. Refused batches change nothing, so it can find the exact length of `secret` in a few attempts. The plan says that an app learns nothing about hidden columns, and that only visible columns count. Long hidden values can also fill the limit of an app that cannot see why.

**Evidence.** `Seen::get` returns the complete row (crates/frt-store/src/seen.rs:105-111) → `computed.effect` contains it → `sizes` calls `row_bytes` for all columns (writer.rs:386-391) → `next` (writer.rs:338) → `Reject::Full` (writer.rs:341-343). The simulation has the same rule in its model (crates/frt-sim/src/apps.rs:670-684), so its runs cannot find the mistake.

**Fix.** Count only `rights.visible(...)` for the limit of the app. Keep the complete rows for `has_room`.

**Test.** Use two stores that differ only in the length of a hidden value, with a small `app_bytes`. Fill them, delete the row, and insert texts of growing length. All answers must be equal.

**At HEAD.** Fixed in `a47e5a6` "store implement phase F of step S1" (crates/frt-store/src/writer.rs:568-573, 655-668).

### F-004 · Medium · A small batch gets `TooLarge` when other apps use the memory

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-store+glue+frt-sync` / R-07
- **Location:** `crates/frt-store/src/writer.rs:269`

**Issue.** The check of a batch takes memory from the same 256 MiB as all queries. If queries of other apps hold nearly all of it, fdb refuses the check with `MemoryLimitExceeded`. The writer always answers `Rejected(TooLarge)`. This tells the app that its batch of one row can never be saved, so it gives up a change that would work a moment later. Queries do not have this mistake: `is_shortage` gives them `Busy`.

**Evidence.** crates/frt-store/src/app.rs:499 calls `check_zset` → fdb at 85b432a0, src/sql/mod.rs `apply_context` uses `effective_memory_manager`, a child of the shared budget (src/sql/settings.rs:612-627) → `try_alloc` in src/exec/spill/memory.rs returns the error of the parent → crates/frt-store/src/answer.rs:60-63 → writer.rs:269. Compare crates/frt-store/src/reader.rs:513-514 and 636-641.

**Fix.** Use the test of `is_shortage` in the writer too, and answer `Busy`.

**Test.** Hold all but a few bytes with `hold_query_memory`, submit a batch of one row, and expect `Busy`. Release the memory and repeat the batch with the same number. It must be saved.

**At HEAD.** Fixed in `76def4c` "FDB2 C: buffer first-view deltas and charge shared view memory by scope" (crates/frt-store/src/answer.rs:70-75).

### F-005 · Medium · The store goes on writing after an unknown commit outside of a batch

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-sim+frt-store+glue+frt-sync` / R-07
- **Location:** `crates/frt-store/src/own.rs:569`

**Issue.** After a commit with an unknown result, the database must be opened again before anything else happens. Only `OwnTx::save` remembers such a result. If the commit of `create_space`, `set_role`, or a change of a grant ends like this, the caller gets an error, but `needs_reopening()` stays false and the writer saves the next batches. Example: the host removes a member with `set_role(.., None)`, and the sync of the disk fails. fdb hides the unresolved transaction, so the old role still counts and batches are saved with it. After reopening, the removal may be there, before these batches. In the other direction, the host can still change roles and grants after an unknown batch, although the results say that nothing more is written.

**Evidence.** own.rs:692-695 is the only place that sets `doubtful`. `create_space` (own.rs:569-571) and `set_role` (own.rs:522-541) only return the error. `is_doubtful` and `needs_reopening` (own.rs:596-602) therefore stay false, and the loop at crates/frt-store/src/writer.rs:132 continues. This contradicts the contract of `Error::Unknown` (crates/frt-sync/src/errors.rs:19-21) and the comment at crates/frt-store/src/store.rs:191-192.

**Fix.** Look at the result of every write in one place, remember `Unknown` there, and refuse all later writes, also those of the host.

**Test.** Let a hook return `Unknown` at `Point::Commit` during `create_space`. Then `needs_reopening()` must be true, the next batch must get `Closed`, and `set_role` must fail without writing.

**At HEAD.** Fixed in `efd9fac` "store phase B: remember and signal the first reason to reopen" and `41d12c0` "store phase C: stop further mutations after a fatal write error" (crates/frt-store/src/own.rs:1154, 1366-1371, 1386-1400).

### F-006 · Medium · A full database can give `Internal` instead of `Full`

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-sim+frt-store+glue+frt-sync` / R-07, R-09
- **Location:** `crates/frt-store/src/writer.rs:280`

**Issue.** The table of answers says `Rejected(Full)` if the database has no room. `frt-sync` reports a full database as a general problem of the device. The writer then guesses by looking at the size of the files. At this time the failed transaction is already undone, and its pages are free again. So the size can be below nine tenths, and the app gets `Internal`. It cannot tell the user to delete something. This happens if a batch needs more room than `has_room` has estimated (see F-009), or if a batch only deletes, because that one is not estimated at all.

**Evidence.** fdb returns `DatabaseFull` → crates/frt-sync/src/errors.rs:87 makes it `Device` → writer.rs:280 asks `is_full` → writer.rs:369-372 compares `used` with nine tenths after the rollback → writer.rs:281 answers `Internal`. An error of the checking session takes crates/frt-store/src/answer.rs:82, which is `Internal` too. The results of phase E confirm the wrong answer: "The app got `Internal` instead of `Full`". I did not measure how much room a batch really needs.

**Fix.** Give `frt-sync` its own error for a full database and answer `Full` for it, without a guess.

**Test.** Use a small `max_database_bytes`, fill the database to just below nine tenths, and update rows so that the outbox needs more than the rest. Expect `Full`.

**At HEAD.** Fixed in `897ce92` "store implement phase E of step S1" (`Error::Full`, crates/frt-store/src/writer.rs:404-406, 432-434).

### F-007 · Medium · The search for the reason of a conflict ignores the time limit

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `perf` / `sub:frt-sim+frt-store+glue+frt-sync` / R-10, R-06
- **Location:** `crates/frt-store/src/writer.rs:537`

**Issue.** If fdb finds a conflict with a hidden row, the store looks for the row that is in the way. This search does not look at the token, and its time grows with the square of the batch. An app updates 10,000 rows of a table with a unique index and adds one step that collides with a hidden row. For each updated row, the store reads the index and then compares its key with the changes from the beginning. That makes about 50 million comparisons and 10,000 index reads for each unique index, all of them possibly after the 0.5 s. Nothing is saved, and everybody waits. I did not measure the time.

**Evidence.** `save` calls `hidden_conflict` at writer.rs:322 after the check. `hidden_conflict` uses `seen.all().get` (writer.rs:508-513) and calls `other_owner` for each unique index (writer.rs:522-530). `other_owner` uses `seen.all().unique_owner` (writer.rs:551), which goes around `Seen::in_time` (crates/frt-store/src/seen.rs:75-80). For each owner, `changed` scans the whole effect (writer.rs:546-547). An updated row that keeps its unique value always finds itself as owner, so the scan always happens.

**Fix.** Put the changed keys into a set once, and check the token for each row.

**Test.** Update 10,000 rows with unique values and insert one value that a hidden row has, with a limit of 0.5 s. Measure how long a batch of another app waits.

**At HEAD.** Still present (crates/frt-store/src/writer.rs:871-921). A batch has at most 2,000 rows since `142762f` "store implement phase G of step S1", so the effect is about 25 times smaller for the comparisons.

### F-008 · Low · The first size check leaves out names and empty texts

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-sim+frt-store+glue+frt-sync` / R-10
- **Location:** `crates/frt-store/src/batch.rs:162`

**Issue.** `is_too_large` shall stop batches that are too large before they wait in the queue. It counts an empty text as 0 bytes and ignores the names of tables and columns. One step with millions of entries `("title", "")`, or with very long names, passes the check. Up to 32 of them can wait for each app. `translate` then copies all entries on the writer thread before it refuses the step, and does not look at the token meanwhile.

**Evidence.** batch.rs:164-174 adds `text.len()` only → writer.rs:201 lets the batch pass → writer.rs:227 puts it into the queue → `numbered` at batch.rs:315-325 clones and sorts all entries before it finds columns that appear twice. In this commit only callers in the same process exist, and the memory is theirs.

**Fix.** Count a fixed size for each entry and the bytes of all names. Refuse a step with more entries than the table has columns.

**Test.** Submit one update with one million entries `("title", "")`. It must get `TooLarge` or `WrongForm` before it enters the queue.

**At HEAD.** Still present (crates/frt-store/src/batch.rs:286-307).

### F-009 · Low · The estimate of the needed room leaves out the rows in the outbox

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-sim+frt-store+glue+frt-sync` / R-09
- **Location:** `crates/frt-store/src/writer.rs:354`

**Issue.** Apps may only fill nine tenths, so that changes from other devices have room. `has_room` expects twice the size of the new rows and the change. If this device is not the home, the outbox also stores all old and new rows of the change. An update of rows with 16 MB before and after is estimated at 32 MB, but writes the new rows, the old and new rows in the outbox, and all of this again in the log, so about 96 MB. A few large updates can thus use up the tenth that is kept for other devices.

**Evidence.** `more` contains only `change.new` and the encoded change (writer.rs:386-391) → doubled at writer.rs:354. crates/frt-sync/src/tx_fdb.rs:643-653 stores `encode_effect(effect)`, and crates/frt-sync/src/change.rs:416-432 encodes the old and the new row. The sizes are calculated, not measured.

**Fix.** Add the encoded effect to the estimate if this device is not the home.

**Test.** Use a limit of 256 MB and update long rows on a device that is not the home until `Full` comes. The used size must stay below nine tenths.

**At HEAD.** Still present (crates/frt-store/src/writer.rs:579-580, 628-644).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-007 (The search for the reason of a conflict ignores the time limit)
- `sub:frt-store`: F-008 (The first size check leaves out names and empty texts); F-009 (The estimate of the needed room leaves out the rows in the outbox)

Nothing to do at HEAD: F-001, F-002, F-003, F-004, F-005, F-006

## 6. High-leverage tests to add

- Run random batches in two stores that differ only in hidden rows and hidden values, also in their length, with a small `app_bytes`. All answers must be equal.
- Let the random runs return `Unknown` at `Point::Commit` and `Point::Committed` for batches, spaces, roles and grants. Then open the store again and send the last batch again.
- Let one app use every limit at once, with long rows, memory for queries and a query that stays open. A second app writes one row ten times per second. None of its writes may fail or wait longer than 0.5 s plus a commit.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

Not taken over from the earlier report:

- Low, "Delete and insert of the same row gets around a missing right to update": Nothing gets around the right: the batch is refused with `Denied`. The effect has one old and one new row with the same key (crates/frt-store/src/app.rs:477-503), and the documentation of `apply_zset` in fdb at 85b432a0 says that this needs `UPDATE` for the columns that differ (src/sql/mod.rs:751-754). The model expects the same (crates/frt-sim/src/apps.rs:465). With identical values nothing changes, so no right is missing.

**Not verified:**

- The numbers in the results (10,000 random runs, 6,261 crashes, 30 planted mistakes). I only read the code and ran nothing.
- F-007: how long the search takes for 10,000 rows. I counted the steps but did not measure the time.
- F-006 and F-009: how many bytes a large batch really writes in fdb, and how far below nine tenths the size falls after the rollback.
- Whether the time of an answer tells if a hidden row exists. `Seen::get` (crates/frt-store/src/seen.rs:105-111) runs one more query only if the row exists. The documentation of fdb says that time is not hidden. I did not measure the difference.
- Keys with `NaN`: `Checker::read` compares with SQL `=`, which could hide an existing row. I did not check whether a schema can have such a key and how fdb compares it.
