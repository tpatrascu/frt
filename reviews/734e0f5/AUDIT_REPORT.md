# Audit of `734e0f5` · sync implement phase G

Commit of 2026-12-25, range `734e0f5^..734e0f5`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 1 Low

This commit measures the synchronization with real databases and writes the results into the specification. It also adds a limit: the rows that one change touches may have at most 32 MB together. The limit depends only on the change and the confirmed rows, so all devices decide the same. The reference has the same rule, written separately. A second limit ends a transaction after 32 MB of rows, but it leaves out the own changes in the outbox, which are always loaded completely (F-001). All portions of a message still run in one call, so with long rows the user can wait for minutes (F-002). The specification contradicts the commit in a few places (F-003). F-001 is still open today, F-002 is fixed, and F-003 is mostly fixed.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Own waiting changes are loaded completely, outside of the new memory limit | `crates/frt-sync/src/ordered.rs:186` |
| F-002 | Medium | With long rows, one message blocks the user for minutes | `crates/frt-sync/src/exchange.rs:236` |
| F-003 | Low | The specification was not corrected in three places | `specs/frt_sync.md:3` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync` | `crates/frt-sim/examples/times.rs` (685)<br>`crates/frt-sim/src/reference.rs` (21)<br>`crates/frt-sim/src/run.rs` (4)<br>`crates/frt-sim/src/tables.rs` (6)<br>`crates/frt-sync/src/apply.rs` (66)<br>`crates/frt-sync/src/exchange.rs` (10)<br>`crates/frt-sync/src/exchange_tests.rs` (23)<br>`crates/frt-sync/src/ordered.rs` (15)<br>`crates/frt-sync/src/ordered_tests.rs` (51)<br>`crates/frt-sync/src/rows.rs` (11)<br>`crates/frt-sync/src/schema.rs` (24)<br>`crates/frt-sync/src/value.rs` (10) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/sync_two_stores_plan.md` (4)<br>`plans/sync_two_stores_results.md` (99)<br>`specs/frt_design_v1.md` (2)<br>`specs/frt_sync.md` (40) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 10 "G", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Measurements repeated with real code and disk sync ON; added: 1,000 own changes to one row, 10,000 entries after absence, 100,000 changes to five rows, bytes per change, table with ten million rows | `sub:frt-sim+frt-sync` | Met | — | `crates/frt-sim/examples/times.rs` has a part for each measurement, and the results have the numbers. `receive`, `absent`, `offline` and `large` sync the disk. `five_rows`, `bytes` and `long_rows` do not |
| R-02 | Results file and corrected spec match the code | `sub:frt-sim+frt-sync` | Partial | F-001, F-003 | The times and the new rule are in the specification. Its claim that long rows do not fill the memory is not true for own changes, and its status line is outdated |
| R-03 | Decision criteria: receiving an entry <= 16 ms with 100 own changes, no change can block a space for everybody, exchange comes to rest | `sub:frt-sim+frt-sync` | Met | — | `crates/frt-sync/src/apply.rs:82-85` refuses a change with too many bytes of rows on all devices. The results give 2.3 ms for 100 own changes, measured only with short rows |
| R-04 | Library changes made for speed keep all earlier rules (limits, hashes, undo/repeat, schema checks) | `sub:frt-sim+frt-sync` | Partial | F-002 | Hashes, undoing and repeating, the order of the checks and the message limits are unchanged. Transactions can now be much more numerous, and the user waits for all of them |

## 4. Canonical findings

### F-001 · Medium · Own waiting changes are loaded completely, outside of the new memory limit

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-sim+frt-sync` / R-02
- **Location:** `crates/frt-sync/src/ordered.rs:186`

**Issue.** The comment of `MAX_PORTION_ROW_BYTES` says that it limits the memory, together with the limit for one change. The specification says the same. But both leave out the outbox. Each waiting change is stored with its old and new rows, and both `receive` and `changes` load all of them at once. Somebody works offline on a task with a note of 3.9 MB and makes 300 small changes to it. Each has an effect of about 7.8 MB, so about 2.3 GB are read and decoded at the next contact, and `receive` copies them several times. If the process runs out of memory, the same happens after every restart. The device then can neither send its changes nor take new entries. Only this device is affected, not the whole space.

**Evidence.** `Have` of the home → `changes` → `tx.outbox()` (`crates/frt-sync/src/exchange.rs:320`), although it needs only numbers and changes. `Entries` → `receive` → `tx.outbox()` (`ordered.rs:186`) → all effects are undone (`:190-194`) → `own_bytes` is subtracted from the limit (`:196-199`). `FdbTx::outbox` reads and decodes every row (`crates/frt-sync/src/tx_fdb.rs:624-628`). The reading of the whole outbox is older, but this commit claims the limit (`ordered.rs:27-28`, `specs/frt_sync.md:195`).

**Fix.** Let `changes` read only numbers and changes, and only as many as fit into a message. Store only the changed columns in an effect, or limit the total size of all effects and refuse further own changes above it.

**Test.** Make 50 own changes to one row with 3.9 MB. Count the bytes that `handle` reads for one `Have` of the home, and require a fixed limit.

**At HEAD.** Still present (`crates/frt-sync/src/exchange.rs:1417`, `crates/frt-sync/src/ordered.rs:835`, `crates/frt-sync/src/tx_fdb.rs:1391`).

### F-002 · Medium · With long rows, one message blocks the user for minutes

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `perf` / `sub:frt-sim+frt-sync` / R-04
- **Location:** `crates/frt-sync/src/exchange.rs:236`

**Issue.** `receive` and `order` take only a part of a message, so that the user can make a change in between. But `Session::handle` calls them in a loop until the whole message is taken, and it holds the session and the database all the time. Before this commit, a message with 500 entries needed at most five transactions. Now a transaction also ends after 32 MB of rows. So a message of 4 MB with 500 changes, each of which touches 16 MB of long rows, needs hundreds of transactions in one call. The results measured 16 s for 200 MB of rows, so this takes several minutes on every device. During this time, no change of the user is saved. The specification promises that changes of the user are not blocked for long.

**Evidence.** `on_entries` loops over `receive` (`exchange.rs:235-240`), and the new loop in `on_changes` does the same with `order` (`:203-208`). The portions end at `ordered.rs:151` and `:199`. The purpose of the portions is at `ordered.rs:174-175` and `specs/frt_sync.md:195`. The path is certain. The time is calculated from the measurement in the results and was not measured for this case.

**Fix.** Return after each portion and let the caller continue, so that it can save changes of the user in between.

**Test.** Send a message that needs three portions because of long rows. Require that the caller can make an own change after the first one.

**At HEAD.** Fixed in `cf395c1`. `Session::begin` and `Session::go_on` do one portion at a time, and the store calls them step by step (`crates/frt-sync/src/exchange.rs`).

### F-003 · Low · The specification was not corrected in three places

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:3`

**Issue.** The commit should correct the specification wherever the code is different. Three places are still wrong:
- The status says "Nothing else is implemented", while line 5 and section 13 say that Y1 is built and measured.
- The table `frt_space` in section 6.1 has no column `stopped`, although the code saves the reason for a stop there.
- `Have` in section 5.1 has no hash of the rows, although the code sends it and section 11 relies on it.

**Evidence.** `specs/frt_sync.md:3`, `:76-78` and `:143`, compared with `crates/frt-sync/src/tx_fdb.rs` (`frt_space` with `stopped`) and `crates/frt-sync/src/message.rs` (`Have::row_hash`).

**Fix.** Correct the status, the table and the message.

**Test.** None. A review of the document is enough.

**At HEAD.** Mostly fixed in `431d5b9` (status and table). `Have` in section 5.1 still does not show the hash of the rows (`specs/frt_sync.md:78-81`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (Own waiting changes are loaded completely, outside of the new memory limit)
- `sub:docs`: F-003 (The specification was not corrected in three places)

Nothing to do at HEAD: F-002

## 6. High-leverage tests to add

- Measure `receive` with 100 own changes to rows with a text of 100 KB. The decision for 16 ms rests only on rows of about 80 bytes, although this commit shows that long rows are the expensive case.
- Let the database fail between two portions of one `Changes` message. The home has then saved the first part and told nobody, and a new contact must be enough to repair that.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- All measured times, sizes and the planted mistakes in the results. This audit runs no programs.
- The first step of a change is never refused because of its size. A row with many large columns can therefore become longer than the limit over several changes. Whether that matters depends on the schemas of real apps.
