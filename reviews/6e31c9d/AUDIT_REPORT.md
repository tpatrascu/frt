# Audit of `6e31c9d` · store limit long rows in a batch

Commit of 2026-12-25, range `6e31c9d^..6e31c9d`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 1 Low

The commit limits batches with long rows. The rows of a batch may have 8 MB before and after, counted in the columns that the app sees. The time limit of 0.5 s now also covers writing, because the store writes the rows in portions and looks at the time in between.
Both work for ordinary long rows, and changes from other devices are not affected. But rows that change a value in a unique index are still written in one piece, so an app can hold up everybody beyond its time (F-001). The commit closes the question of hidden lengths with a wrong number: an app can still measure the exact length of a hidden value (F-002).
F-001, F-002 and the small F-003 are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Rows with a new unique value are written in one piece, whatever the time | `crates/frt-sync/src/tx_fdb.rs:609` |
| F-002 | Medium | An app can still measure the exact length of a hidden value | `plans/store_s1_results.md:392` |
| F-003 | Low | SQL steps ignore the new setting for the bytes of a batch | `crates/frt-store/src/app.rs:738` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store+frt-sync` | `crates/frt-sim/examples/store_times.rs` (102)<br>`crates/frt-sim/src/apps.rs` (69)<br>`crates/frt-sim/src/statements.rs` (6)<br>`crates/frt-sim/src/store.rs` (4)<br>`crates/frt-sim/src/twins.rs` (26)<br>`crates/frt-store/src/app.rs` (8)<br>`crates/frt-store/src/batch.rs` (7)<br>`crates/frt-store/src/own.rs` (4)<br>`crates/frt-store/src/statement_tests.rs` (4)<br>`crates/frt-store/src/store.rs` (7)<br>`crates/frt-store/src/write_tests.rs` (78)<br>`crates/frt-store/src/writer.rs` (28)<br>`crates/frt-sync/src/errors.rs` (3)<br>`crates/frt-sync/src/tx_fdb.rs` (81)<br>`crates/frt-sync/src/tx_tests.rs` (93) | R-01, R-02, R-03 |
| `sub:docs` (low risk) | `plans/store_s1_results.md` (30)<br>`specs/frt_store.md` (5) | claims and pins |

## 3. Requirement compliance matrix

Source: commit message "store limit long rows in a batch", plans/store_s1_results.md at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | A batch with long rows is limited so that no app holds the writer beyond 0.5 s; the limit is checked before the expensive work | `sub:frt-sim+frt-store+frt-sync` | Partial | F-001 | crates/frt-store/src/writer.rs:498-503 refuses long rows before the check by fdb and before writing, and crates/frt-sync/src/tx_fdb.rs:427-433, 577-582 look at the time between portions. Rows with new unique values are one portion (609) |
| R-02 | The limit applies to key steps, SQL steps and Preview alike and gives Rejected(TooLarge) | `sub:frt-sim+frt-store+frt-sync` | Met | F-003 | Key steps, SQL steps and `Preview` all pass `apply` (crates/frt-store/src/writer.rs:403-404, 461, 501). SQL steps are also checked while reading, but with a constant (crates/frt-store/src/app.rs:738) |
| R-03 | Changes from other devices are not refused by an app-only limit (devices must decide alike) | `sub:frt-sim+frt-store+frt-sync` | Met | — | The 8 MB limit is only in crates/frt-store/src/writer.rs:501 and app.rs:738. Only `OwnTx::save` sets the token (crates/frt-store/src/own.rs:930). Other changes are only divided into portions, which does not change the result |

## 4. Canonical findings

### F-001 · Medium · Rows with a new unique value are written in one piece, whatever the time

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-sim+frt-store+frt-sync` / R-01
- **Location:** `crates/frt-sync/src/tx_fdb.rs:609`

**Issue.** `portions` puts all rows that get or lose a value in a unique index into one portion and never divides it. The store looks at the token only between portions. So the 0.5 s do not hold for these rows.
1. An app may change `title`, which is in a unique index. Its rows also have a long `note` that is hidden from it. The program `store_times` has such a grant.
2. It sends 2,000 steps, each with a new title. If each note has 7.5 KB, the rows have about 30 MB before and after.
3. The app sees only a few hundred KB of that, so the limit of 8 MB does not apply. The 32 MB of the sync are not reached either.
4. fdb gets all 30 MB in one call. Nobody can stop it.
5. After the call, the store notices that the time is over and undoes everything. The app gets `Timeout` and can repeat it.

With the 25 ms per MB from the code, this call takes about 0.75 s. Before the commit, writing so much took up to 2.5 s in the longest batch. The results mention the single portion. They still say that no batch with long rows holds up the others for more than 0.64 s. They only measured votes, which change no unique value.
No test covers this. The store test for the time uses one short row and a sleep, and its table with long titles has no unique index.

**Evidence.** crates/frt-store/src/writer.rs:499-503 (visible bytes only) → 394 → crates/frt-store/src/own.rs:930-933 → crates/frt-sync/src/tx_fdb.rs:597-609 (`passing`, `divide` is `false`) → 643-644 (one `apply_zset`). Claims: plans/store_s1_results.md:401, 417. Tests: crates/frt-store/src/write_tests.rs:764-783, crates/frt-store/src/test_store.rs:113.

**Fix.** Keep only those rows together that take a value which another row of the change gives up. Divide all others. Or give fdb the token during the call.

**Test.** 2,000 rows with a long hidden column and a unique title, all with new titles in one batch. A write of another app must return within `batch_time` and a small margin.

**At HEAD.** Still present (crates/frt-sync/src/tx_fdb.rs:1070-1072).

### F-002 · Medium · An app can still measure the exact length of a hidden value

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / -
- **Location:** `plans/store_s1_results.md:392`

**Issue.** The new limit counts only visible columns, because an app could otherwise find out how long the others are. The 32 MB of the sync still count all columns. The results say that an app could notice this only with hidden values of more than 12 KB per row. That holds only if every step changes another row.
1. An app sees a row, but not one of its columns. It may change a long text and a number in this row.
2. It sends a `Preview` with 2,000 steps for this one row. The first step sets the text to a length that the app chooses. The others add 1 to the number.
3. `apply_steps` adds the size of the complete row before and after each step. The sum passes 32 MB as soon as the row has about 8,000 bytes.
4. Then the answer is `TooLarge`, otherwise the app gets the changes.
5. The app repeats this with other lengths. About 13 attempts give the exact number of hidden bytes, also if there are only a few.

The limit of 8 MB does not help. It looks only at the difference between the first and the last state, and it always allows a single row. If the app can change no long text, it still learns whether the hidden values have more than about 8,000 bytes.
The limit of 32 MB is older. But this commit examined the problem, marked it as solved and left the rest open because of the wrong number.

**Evidence.** crates/frt-store/src/batch.rs:281-323 (many updates of one row are allowed) → crates/frt-store/src/seen.rs:105-111 (complete rows) → crates/frt-sync/src/apply.rs:102-114, 156-160 (complete rows for each step) → crates/frt-store/src/writer.rs:703 (`TooLarge`). Net effect and single row: writer.rs:498-503. Purpose of the limit: batch.rs:23-26.

**Fix.** Count the visible bytes for every step, as `apply_steps` does, and use the 8 MB for this sum. Then an app needs about 6 KB of hidden values in each of 2,000 steps to reach the 32 MB. Correct the sentence in the results.

**Test.** Two stores with the same visible row and hidden texts of 10 and 5,000 bytes. 2,000 steps on this row must get the same answer in both, for every length of the visible text. The random twin runs cannot find this, because their rows are short and the 32 MB stay as they are.

**At HEAD.** Still present (crates/frt-sync/src/apply.rs:208, crates/frt-store/src/writer.rs:603-607, plans/store_s1_results.md:392).

### F-003 · Low · SQL steps ignore the new setting for the bytes of a batch

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sim+frt-store+frt-sync` / R-02
- **Location:** `crates/frt-store/src/app.rs:738`

**Issue.** The commit adds the setting `batch_row_bytes`. Key steps use it, but reading the rows of an SQL step compares with the constant `MAX_ROW_BYTES`. If a host sets 20 MB, an `UPDATE` over rows of 10 MB still gets `TooLarge`, while the same change by key is saved. A smaller setting works, because `apply` checks the result again.

**Evidence.** crates/frt-store/src/store.rs:38, 133 → crates/frt-store/src/writer.rs:501 uses the setting. crates/frt-store/src/app.rs:738 does not.

**Fix.** Pass the setting to `steps`.

**Test.** Set `batch_row_bytes` to 20 MB and make the same change of 10 MB by key and by SQL. Both must be saved.

**At HEAD.** Still present (crates/frt-store/src/app.rs:953).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-sync`: F-001 (Rows with a new unique value are written in one piece, whatever the time)

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-002 (An app can still measure the exact length of a hidden value)
- `sub:frt-store`: F-003 (SQL steps ignore the new setting for the bytes of a batch)

## 6. High-leverage tests to add

- Random changes with swaps, chains and deleted rows over several unique indexes. Every portion size must give the same rows, and no portion may exceed its size unless its rows exchange values.
- Finish or drop an index between two portions of one transaction. Afterwards, the index must contain the rows of all portions.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- Whether a single very long row can still be changed. The code says that one row is always allowed. By the 25 ms per MB, a row of more than about 9 MB needs more than 0.5 s for writing. Then the app would get `Timeout` every time and could not divide the batch. I could not measure this.
- How long the entry in the outbox takes. A change to another home stores all rows before and after in one insert of up to about 30 MB, which nobody can stop (crates/frt-sync/src/tx_fdb.rs:742-748). The results measured 0.63 s in total for 1,000 rows.
- The real time that F-001 holds the writer. I derived it from the numbers of this commit.
