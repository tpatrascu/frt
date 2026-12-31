# Audit of `316bbda` · implement plans/sync_two_stores_results.md Phase A

Commit of 2026-12-23, range `316bbda^..316bbda`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium

The rules for changes are implemented as planned. The overlay of rows, the check of unique values after the last step and the independent reference held up when traced by hand, including swaps, delete and insert of the same key, `NULL` and `-0.0`.

Two gaps matter. The decoder reserves more memory than its own comment and the results document promise (F-001), and the tests that should prove "one encoding per change" cannot reach the nested records (F-003). A small change can also make every device copy tens of gigabytes (F-002), which commit `734e0f5` corrected later.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The decoder reserves memory for a claimed number of columns, beyond the promised limit | `crates/frt-sync/src/change.rs:447` |
| F-002 | Medium | A change has no limit for the size of the rows it touches | `crates/frt-sync/src/apply.rs:135` |
| F-003 | Medium | The byte tests cannot reach the nested records that decide whether an encoding is unique | `crates/frt-sim/src/bytes.rs:32` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync+glue` | `crates/frt-sim/Cargo.toml` (9)<br>`crates/frt-sim/src/bytes.rs` (80)<br>`crates/frt-sim/src/main.rs` (80)<br>`crates/frt-sim/src/memory.rs` (73)<br>`crates/frt-sim/src/reference.rs` (193)<br>`crates/frt-sim/src/rng.rs` (31)<br>`crates/frt-sim/src/run.rs` (162)<br>`crates/frt-sim/src/script.rs` (208)<br>`crates/frt-sim/src/tables.rs` (91)<br>`crates/frt-sync/Cargo.toml` (6)<br>`crates/frt-sync/src/apply.rs` (514)<br>`crates/frt-sync/src/change.rs` (642)<br>`crates/frt-sync/src/errors.rs` (29)<br>`crates/frt-sync/src/lib.rs` (17)<br>`crates/frt-sync/src/rows.rs` (200)<br>`crates/frt-sync/src/schema.rs` (306)<br>`crates/frt-sync/src/test_tables.rs` (94)<br>`crates/frt-sync/src/tx.rs` (27)<br>`crates/frt-sync/src/tx_mem.rs` (160)<br>`crates/frt-sync/src/value.rs` (103)<br>`.gitignore` (1)<br>`Cargo.toml` (15) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:deps` (low risk) | `Cargo.lock` (14) | claims and pins |
| `sub:docs` (low risk) | `plans/sync_two_stores_results.md` (38) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 4 "A", at this commit.

| Req ID | Requirement | Slice | Status | Findings |
| --- | --- | --- | --- | --- |
| R-01 | Workspace with `frt-sync` and `frt-sim`; fdb pinned by git+rev when it is used; structure as in section 3 | `sub:frt-sim+frt-sync+glue` | Met | — |
| R-02 | `Change`/`Step` with table, key, op, set, add, expect; a change applies completely or not at all | `sub:frt-sim+frt-sync+glue` | Met | — |
| R-03 | Hand-written encoding: fixed sizes, little-endian, lengths first; exactly ONE encoding per change; decoder refuses unknown tables/columns/types, duplicate or unordered columns, trailing bytes | `sub:frt-sim+frt-sync+glue` | Met | F-003 |
| R-04 | Limits equal on all devices: 10,000 rows and 4 MB per change; maximum length per text column; indexable columns together at most 4,064 bytes as fdb encodes them including 8 bytes row ID; 8 KiB page databases refused | `sub:frt-sim+frt-sync+glue` | Partial | F-001, F-002 |
| R-05 | `rows.rs`: overlay of read/changed rows on a `Tx`, yields start/end difference per row; rows that end up the same are left out | `sub:frt-sim+frt-sync+glue` | Met | — |
| R-06 | `apply_change` on its own layer, merged only on success; does not apply on: expect mismatch (NULL=NULL, -0.0 != 0.0), missing/existing row, `add` overflow or NULL, wrong type/too long/NULL not allowed, unique value owned by another row | `sub:frt-sim+frt-sync+glue` | Met | — |
| R-07 | Unique values checked after the LAST step (swaps work), changed rows first, then the database | `sub:frt-sim+frt-sync+glue` | Met | — |
| R-08 | `reference.rs`: independent, slow, obvious; shares only types with `apply.rs` | `sub:frt-sim+frt-sync+glue` | Met | — |
| R-09 | Exit check: agreement of apply and reference on 1M random changes; round-trip; random/altered bytes never crash or over-reserve; two byte strings never decode to the same change; results document is truthful | `sub:frt-sim+frt-sync+glue` | Partial | F-001, F-003 |

## 4. Canonical findings

### F-001 · Medium · The decoder reserves memory for a claimed number of columns, beyond the promised limit

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-sync` / R-04, R-09
- **Location:** `crates/frt-sync/src/change.rs:447`

**Issue.** `Reader::columns` compares the claimed count only with the remaining bytes, not with the number of columns of the table. A 4,000,000-byte change with one step on `tasks` whose `set` count says 333,330 passes the test `count <= remaining / 12`, so `Vec::with_capacity` reserves about 13.3 MB at once (40 bytes per element). The plan allows at most 4 MB, and the total of nested lists can exceed the promised six times the input. The results document reports this check as passed.

**Evidence.** `Change::decode` (`:166`) → `list` for steps (`:437`) → `Step::decode` (`:247`) → `columns` (`:447`) → `Vec::with_capacity(count)`. `check_columns` runs only at the end of `Step::decode`. The harness in `crates/frt-sim/src/bytes.rs:42` compares with 4 MB, but its inputs stay near 10 KB, so this comparison can never fail.

**Fix.** Pass the number of columns of the table to `columns()` and to the list of `add`, and refuse a larger count before reserving.

**Test.** Decode a 280 KB and a 4 MB input with inflated counts under the counting allocator, and require at most 4 MB per reservation and six times the input in total.

**At HEAD.** Still present (`crates/frt-sync/src/change.rs:584`).

### F-002 · Medium · A change has no limit for the size of the rows it touches

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/apply.rs:135`

**Issue.** Steps and encoded bytes are limited, but not the bytes of the rows that must be read and copied. 10,000 `update` steps on rows with 1 MB of text each fit into about 560 KB, and applying them holds several copies of 10 GB. Every device has to apply every entry of the log, so one such change can stop a space for everybody.

**Evidence.** `apply_change` (`:61`) → `Rows::get` keeps `start` and `now` (`rows.rs:51`) → `next_row` clones the row (`apply.rs:135`) → `layer` → `effect` clones again.

**Fix.** A limit for the bytes of touched rows that depends only on the change and on confirmed rows, with a reason of its own.

**Test.** Many updates of one long row, and one update each of many long rows, give the same reason in the library and in the reference.

**At HEAD.** Fixed by `734e0f5` (`Reason::RowsTooLarge`, 32 MB).

### F-003 · Medium · The byte tests cannot reach the nested records that decide whether an encoding is unique

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim` / R-03, R-09
- **Location:** `crates/frt-sim/src/bytes.rs:32`

**Issue.** If one of the calls of `end()` inside a step were removed (operation, element of `add`, column, step), extra bytes would be accepted and two byte strings would mean the same change. No test would notice. `alter` changes at most three places, but an extra byte in a nested record needs matching corrections of up to three lengths as well. Purely random strings are almost always refused at the first length.

**Evidence.** `check` (`:32`) → `alter` (`:61`) → `Change::decode` refuses at the outermost record. The unit tests of `change.rs` cover only the outermost record and a text value.

**Fix.** Alter the structure instead of the bytes: add a byte to a chosen record and correct every length around it.

**Test.** For each kind of record in a change with `set`, `add` and `expect`, append one byte with corrected lengths and expect `BytesLeftOver`.

**At HEAD.** Still present (`bytes.rs` is unchanged).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (The decoder reserves memory for a claimed number of columns, beyond the promised limit)

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-002 (A change has no limit for the size of the rows it touches)
- `dom:testing`: F-003 (The byte tests cannot reach the nested records that decide whether an encoding is unique)

## 6. High-leverage tests to add

1. Mutation of the encoding that knows its structure and repairs lengths: extra bytes in every record, swapped and repeated columns, wrong counts. Whatever is accepted must encode to the same bytes.
2. Memory of the decoder with hostile inputs of 280 KB and 4 MB under the counting allocator.
3. Library against reference with hundreds to 10,000 steps, long rows and many steps on one row. Random changes have at most four steps today.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** The numbers in the results document (4.0 million changes, 14 s, 13 of 14 planted mistakes), because their output is not stored. Refusing databases with 8 KiB pages is only a comment in this commit, since there is no database yet.
