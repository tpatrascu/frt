# Audit of `6e31c9d` · store limit long rows in a batch

Commit of 2026-12-25, range `6e31c9d^..6e31c9d`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 1 Low

Both limits work for ordinary long rows: only visible columns count toward the 8 MB, and the time counts until the commit. Changes from other devices are not affected.

Rows that change a value in a unique index are still written in one piece, so an app can hold the writer beyond its 0.5 s (F-001). The results mention that these rows stay in one portion, but not that the promised time no longer holds for them.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Rows that change a unique value are written in one piece, whatever the time | `crates/frt-sync/src/tx_fdb.rs:607` |
| F-002 | Medium | No test has long rows and a unique index | `crates/frt-store/src/write_tests.rs:725` |
| F-003 | Low | SQL steps ignore the new setting | `crates/frt-store/src/app.rs:738` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store+frt-sync` | `crates/frt-sim/examples/store_times.rs` (102)<br>`crates/frt-sim/src/apps.rs` (69)<br>`crates/frt-sim/src/statements.rs` (6)<br>`crates/frt-sim/src/store.rs` (4)<br>`crates/frt-sim/src/twins.rs` (26)<br>`crates/frt-store/src/app.rs` (8)<br>`crates/frt-store/src/batch.rs` (7)<br>`crates/frt-store/src/own.rs` (4)<br>`crates/frt-store/src/statement_tests.rs` (4)<br>`crates/frt-store/src/store.rs` (7)<br>`crates/frt-store/src/write_tests.rs` (78)<br>`crates/frt-store/src/writer.rs` (28)<br>`crates/frt-sync/src/errors.rs` (3)<br>`crates/frt-sync/src/tx_fdb.rs` (81)<br>`crates/frt-sync/src/tx_tests.rs` (93) | R-01, R-02, R-03 |
| `sub:docs` (low risk) | `plans/store_s1_results.md` (30)<br>`specs/frt_store.md` (5) | claims and pins |

## 3. Requirement compliance matrix

Source: commit message "store limit long rows in a batch", plans/store_s1_results.md at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | A batch with long rows is limited so that no app holds the writer beyond 0.5 s; the limit is checked before the expensive work | `sub:frt-sim+frt-store+frt-sync` | Partial | F-001, F-002 | crates/frt-sync/src/tx_fdb.rs:605-622 |
| R-02 | The limit applies to key steps, SQL steps and Preview alike and gives Rejected(TooLarge) | `sub:frt-sim+frt-store+frt-sync` | Met | F-003 | Key steps, SQL and Preview all pass `apply` (writer.rs:501); SQL is also checked at app.rs:738. |
| R-03 | Changes from other devices are not refused by an app-only limit (devices must decide alike) | `sub:frt-sim+frt-store+frt-sync` | Met | — | The byte limit is only in writer.rs:501 and app.rs:738, both on the app path. `set_stop` is only set in `OwnTx::save` (own.rs:930). Remote changes get only the division into portions, which does not change the result. |

## 4. Canonical findings

### F-001 · Medium · Rows that change a unique value are written in one piece, whatever the time

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-sim+frt-store+frt-sync` / R-01
- **Location:** `crates/frt-sync/src/tx_fdb.rs:607`

**Issue.** All rows that change a value of a unique index go into one portion that is never divided. The token is only checked between portions, so the 0.5 s limit does not hold for them.
- Scenario: an app cannot see `note` (7.5 KB per row) but may update `title`, which is in the unique index `tasks_title`. This is `grant(true)` in `store_times`. It sends 2,000 steps, each with a new unique title.
- Visible bytes are a few hundred KB, so the 8 MB limit passes.
- All rows together are about 30 MB, under the 32 MB of the sync.
- All 2,000 rows are "passing", so fdb gets one 30 MB call. The commit's own estimate of 25 ms per MB gives about 0.75 s. Its results say writing took 2.5 of 2.9 s for this size before the change.
- Afterwards the token is seen, everything is undone, and the app gets `Timeout`. It can repeat this.
- The results admit the single portion (line 417) but still claim "No batch with long rows holds up the others for more than 0.64 s" (line 401). Only votes were measured.

**Evidence.** writer.rs:501 (visible bytes only) → writer.rs:394 → own.rs:933 → tx_fdb.rs:578 → `portions` :607, :609 (`divide = false`) → :643-644, one `apply_zset`. fdb's `OwnedTransaction::apply_zset` runs without a cancel flag, so its `stop::check` calls find nothing.

All places: crates/frt-sync/src/tx_fdb.rs:607-609

**Fix.** Keep only rows together that really exchange values (a new value that is an old value of another row in the change) and divide the rest. Alternatively, run `apply_zset` with the cancel token.

**Test.** 2,000 rows with a long hidden column and a unique title, all titles changed to new ones. Another app's write must return within `batch_time` plus a small margin.

**At HEAD.** Still present (crates/frt-sync/src/tx_fdb.rs:1070-1072).

**Checked.** Rated Medium because the write is bounded by 32 MB, about 0.75 s by the measurements of this commit, and because the results name the single portion.

### F-002 · Medium · No test has long rows and a unique index

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-store+frt-sync` / R-01
- **Location:** `crates/frt-store/src/write_tests.rs:725`

**Issue.** No test covers long rows with a unique index. `schema_with_titles` has no unique index at all (test_store.rs:113). The time limit during writing is tested with one short row and a sleep in the hook, which passes even if portions are never divided. This is why A was not found.

**Evidence.** All places: crates/frt-store/src/write_tests.rs:725, 764

**Fix.** The test of F-001.

**At HEAD.** Not checked.

### F-003 · Low · SQL steps ignore the new setting

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sim+frt-store+frt-sync` / R-02
- **Location:** `crates/frt-store/src/app.rs:738`

**Issue.** SQL steps compare with the constant `MAX_ROW_BYTES`, while key steps use the new setting `batch_row_bytes`. If a host raises the setting to 20 MB, an `UPDATE` over 10 MB is still `TooLarge`, while the same change by key is saved.

**Evidence.** store.rs:38,133 → writer.rs:501 uses the setting; app.rs:738 does not.

**Fix.** Pass the setting to `steps`.

**Test.** `batch_row_bytes` = 20 MB and the same 10 MB change by key and by SQL.

**At HEAD.** Still present (app.rs:953).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-sim+frt-store+frt-sync`: F-001 (Rows that change a unique value are written in one piece, whatever the time)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-002 (No test has long rows and a unique index)
- `sub:frt-sim+frt-store+frt-sync`: F-003 (SQL steps ignore the new setting)

## 6. High-leverage tests to add

1. The test of F-001.
2. Property test: for random changes with swaps, chains and deletes over unique indexes, all portion sizes give the same rows, and no portion exceeds the limit unless its rows exchange values.
3. An index is created or dropped between two portions of one transaction. The new index must contain the rows of the first portion.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - The outbox entry of a change to another home (old and new rows, up to about 30 MB) is one insert that cannot be stopped (tx_fdb.rs:742-748). The results measured 0.63 s for 1,000 rows; I could not bound sizes in between.
- How long A really holds the writer. I derived it from the commit's own numbers.
