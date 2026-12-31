# Audit of `734e0f5` · sync implement phase G

Commit of 2026-12-25, range `734e0f5^..734e0f5`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 1 Low

The new limit for the bytes of touched rows depends only on the change and the rows, so all devices decide alike, and the reference has the same rule written separately. It corrects F-002 of `316bbda`.

The memory of a device's own changes is still not limited (F-001). With long rows, a device could load gigabytes before it can send or receive anything.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The own changes in the outbox are loaded in full, outside of every limit | `crates/frt-sync/src/ordered.rs:187` |
| F-002 | Low | The status of the specification contradicts the commit | `specs/frt_sync.md:3` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync` | `crates/frt-sim/examples/times.rs` (685)<br>`crates/frt-sim/src/reference.rs` (21)<br>`crates/frt-sim/src/run.rs` (4)<br>`crates/frt-sim/src/tables.rs` (6)<br>`crates/frt-sync/src/apply.rs` (66)<br>`crates/frt-sync/src/exchange.rs` (10)<br>`crates/frt-sync/src/exchange_tests.rs` (23)<br>`crates/frt-sync/src/ordered.rs` (15)<br>`crates/frt-sync/src/ordered_tests.rs` (51)<br>`crates/frt-sync/src/rows.rs` (11)<br>`crates/frt-sync/src/schema.rs` (24)<br>`crates/frt-sync/src/value.rs` (10) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/sync_two_stores_plan.md` (4)<br>`plans/sync_two_stores_results.md` (99)<br>`specs/frt_design_v1.md` (2)<br>`specs/frt_sync.md` (40) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 10 "G", at this commit.

| Req ID | Requirement | Slice | Status | Findings |
| --- | --- | --- | --- | --- |
| R-01 | Measurements repeated with real code and disk sync ON; added: 1,000 own changes to one row, 10,000 entries after absence, 100,000 changes to five rows, bytes per change, table with ten million rows | `sub:frt-sim+frt-sync` | Met | — |
| R-02 | Results file and corrected spec match the code | `sub:frt-sim+frt-sync` | Partial | F-002 |
| R-03 | Decision criteria: receiving an entry <= 16 ms with 100 own changes, no change can block a space for everybody, exchange comes to rest | `sub:frt-sim+frt-sync` | Partial | F-001 |
| R-04 | Library changes made for speed keep all earlier rules (limits, hashes, undo/repeat, schema checks) | `sub:frt-sim+frt-sync` | Met | — |

## 4. Canonical findings

### F-001 · Medium · The own changes in the outbox are loaded in full, outside of every limit

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `perf` / `sub:frt-sync` / R-03
- **Location:** `crates/frt-sync/src/ordered.rs:187`

**Issue.** The comment at `:27` says that the portions together with the limit for one change limit the memory. They leave out the own changes: `receive` loads the whole outbox with the old and new rows of every change, and `own_bytes` is subtracted from the limit. `changes` loads the same whenever the home asks. A task with a 3.9 MB note that gets 300 votes while offline has effects of about 7.8 MB each, so about 2.3 GB are decoded on reconnecting. If that fails, it fails again after each restart, because only `receive` shortens the outbox.

**Evidence.** `Have` of the home → `changes` → `tx.outbox()` (`exchange.rs:320`) → `decode_effect` for each row (`tx_fdb.rs:624`). `Entries` → `receive` → `tx.outbox()` (`ordered.rs:187`) → `rows.bytes() - own_bytes`. The path is certain. How large the memory gets in practice depends on the schemas.

**Fix.** Read only numbers and changes when sending. Limit the total size of effects, or store only the columns that changed.

**Test.** Many own changes to one long row, with a limit on the bytes read per call.

**At HEAD.** Still present (`crates/frt-sync/src/exchange.rs:1417`, `crates/frt-sync/src/ordered.rs:835`).

### F-002 · Low · The status of the specification contradicts the commit

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:3`

**Issue.** Line 3 still says "Nothing else is implemented", while line 5 and section 13 of the same file say that Y1 is built and measured.

**Fix.** Correct the status line.

**At HEAD.** Fixed.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (The own changes in the outbox are loaded in full, outside of every limit)
- `sub:docs`: F-002 (The status of the specification contradicts the commit)

## 6. High-leverage tests to add

1. Memory of `receive` and `changes` with many own changes to long rows.
2. A failure between two transactions of one `Changes` message: the home has saved the first part and told nobody, so the next contact must repair it.
3. A random run with a small limit for portions. Two unit tests are the only ones that reach the 32 MB of today.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** All measured times. `five_rows`, `bytes` and `long_rows` ran without disk sync, which the results say only for the first. The first step of a change is exempt from the limit, so a row with many large columns could grow beyond it over several changes. Whether that matters depends on real schemas.
