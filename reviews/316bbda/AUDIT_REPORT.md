# Audit of `316bbda` · implement plans/sync_two_stores_results.md Phase A

Commit of 2026-12-23, range `316bbda^..316bbda`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium, 2 Low

The rules for changes are implemented as planned. The overlay of rows, the check of unique values after the last step, the encoding and the independent reference hold when they are traced by hand.

Two gaps are still open. The decoder reserves more memory than its own comment and the results document promise (F-002), and the tests for altered bytes cannot notice if the decoder stops checking the form of a step (F-003). A small change can also make every device copy tens of gigabytes (F-001), which `734e0f5` corrected later.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A change has no limit for the size of the rows it touches | `crates/frt-sync/src/apply.rs:135` |
| F-002 | Medium | The decoder reserves memory for a claimed number of columns, beyond the promised limit | `crates/frt-sync/src/change.rs:437` |
| F-003 | Medium | The tests do not notice if the decoder stops checking the form of a step | `crates/frt-sync/src/change.rs:284` |
| F-004 | Low | The missing check for databases with small pages is not listed as open | `crates/frt-sync/src/schema.rs:10` |
| F-005 | Low | The type of the column `space` is not checked | `crates/frt-sync/src/schema.rs:208` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync+glue` | `crates/frt-sim/Cargo.toml` (9)<br>`crates/frt-sim/src/bytes.rs` (80)<br>`crates/frt-sim/src/main.rs` (80)<br>`crates/frt-sim/src/memory.rs` (73)<br>`crates/frt-sim/src/reference.rs` (193)<br>`crates/frt-sim/src/rng.rs` (31)<br>`crates/frt-sim/src/run.rs` (162)<br>`crates/frt-sim/src/script.rs` (208)<br>`crates/frt-sim/src/tables.rs` (91)<br>`crates/frt-sync/Cargo.toml` (6)<br>`crates/frt-sync/src/apply.rs` (514)<br>`crates/frt-sync/src/change.rs` (642)<br>`crates/frt-sync/src/errors.rs` (29)<br>`crates/frt-sync/src/lib.rs` (17)<br>`crates/frt-sync/src/rows.rs` (200)<br>`crates/frt-sync/src/schema.rs` (306)<br>`crates/frt-sync/src/test_tables.rs` (94)<br>`crates/frt-sync/src/tx.rs` (27)<br>`crates/frt-sync/src/tx_mem.rs` (160)<br>`crates/frt-sync/src/value.rs` (103)<br>`.gitignore` (1)<br>`Cargo.toml` (15) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:deps` (low risk) | `Cargo.lock` (14) | claims and pins |
| `sub:docs` (low risk) | `plans/sync_two_stores_results.md` (38) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 4 "A", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Workspace with `frt-sync` and `frt-sim`; fdb pinned by git+rev when it is used; structure as in section 3 | `sub:frt-sim+frt-sync+glue` | Met | — | Cargo.toml:1-15; crates/frt-sync/src/lib.rs:7-14. fdb is not used yet, so nothing has to be pinned. Structure as in section 3, plus bytes/memory/run/tables in frt-sim |
| R-02 | `Change`/`Step` with table, key, op, set, add, expect; a change applies completely or not at all | `sub:frt-sim+frt-sync+glue` | Met | — | change.rs:49-72; apply.rs:61-91 |
| R-03 | Hand-written encoding: fixed sizes, little-endian, lengths first; exactly ONE encoding per change; decoder refuses unknown tables/columns/types, duplicate or unordered columns, trailing bytes | `sub:frt-sim+frt-sync+glue` | Met | F-003 | change.rs:166-181, 247-304, 344-370; matches specs/frt_ipc.md 3.1. The decoder's check of the form has no test |
| R-04 | Limits equal on all devices: 10,000 rows and 4 MB per change; maximum length per text column; indexable columns together at most 4,064 bytes as fdb encodes them including 8 bytes row ID; 8 KiB page databases refused | `sub:frt-sim+frt-sync+glue` | Partial | F-001, F-004 | Steps and bytes: change.rs:30-32, 123-135, 167-176. Text lengths and 4,064 bytes: schema.rs:48-64, 155-168 (agrees with fdb 7017bb2 src/index/key.rs). 8 KiB databases are not refused, and the rows of a change have no size limit |
| R-05 | `rows.rs`: overlay of read/changed rows on a `Tx`, yields start/end difference per row; rows that end up the same are left out | `sub:frt-sim+frt-sync+glue` | Met | — | rows.rs:48-130 |
| R-06 | `apply_change` on its own layer, merged only on success; does not apply on: expect mismatch (NULL=NULL, -0.0 != 0.0), missing/existing row, `add` overflow or NULL, wrong type/too long/NULL not allowed, unique value owned by another row | `sub:frt-sim+frt-sync+glue` | Met | — | apply.rs:61-210; value.rs:49-77 |
| R-07 | Unique values checked after the LAST step (swaps work), changed rows first, then the database | `sub:frt-sim+frt-sync+glue` | Met | — | apply.rs:71, 213-237; rows.rs:62-77 |
| R-08 | `reference.rs`: independent, slow, obvious; shares only types with `apply.rs` | `sub:frt-sim+frt-sync+glue` | Met | — | frt-sim/src/reference.rs:36-193. Uses only types and accessors of the library |
| R-09 | Exit check: agreement of apply and reference on 1M random changes; round-trip; random/altered bytes never crash or over-reserve; two byte strings never decode to the same change; results document is truthful | `sub:frt-sim+frt-sync+glue` | Partial | F-002, F-003 | Agreement and round trip: frt-sim/src/run.rs:81-119, bytes.rs:25-57. "Never reserves more than the limit" is false for crafted input, and the program cannot notice it |

## 4. Canonical findings

### F-001 · Medium · A change has no limit for the size of the rows it touches

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-sim+frt-sync+glue` / R-04
- **Location:** `crates/frt-sync/src/apply.rs:135`

**Issue.**

- The limits cover only the encoded change, not the rows that it touches. Columns that are not indexable may be up to `u32::MAX` bytes long (schema.rs:157-161).
- Example: 1,000 rows, each with a 1 MB note. One change with 1,000 `add` steps is about 70 KB and valid. Applying it holds at least four copies of every row, about 4 GB. A small device runs out of memory.
- The log is ordered and permanent, so that device would fail again at the same entry each time. Plan section 10 names "one change can still block a space for everybody" as a reason to change the design.
- Time has the same problem: 10,000 `add` steps on one row with a 4 MB note copy about 40 GB, because each step clones the whole row.

**Evidence.** apply_change apply.rs:63 -> apply_step :108 -> Rows::get rows.rs:51-56 (`start` and `now`) -> next_row apply.rs:135 (clone) -> layer :112 -> effect `old` :78 -> Rows::replace rows.rs:108 (clone)

All places: crates/frt-sync/src/apply.rs:135 (also 78, 112); crates/frt-sync/src/rows.rs:51-56

**Fix.** Limit the total bytes of rows before and after each step. Make it a deterministic reason for "does not apply", and add it to the reference.

**Test.** With a small limit, a change of two long rows gives the same refusal in `apply_change` and in the reference. 10,000 steps on one long row stop early.

**At HEAD.** Fixed (`MAX_CHANGE_ROW_BYTES`, schema.rs:18; apply.rs:208)

### F-002 · Medium · The decoder reserves memory for a claimed number of columns, beyond the promised limit

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-sync+glue` / R-09
- **Location:** `crates/frt-sync/src/change.rs:437`

**Issue.**

- `list` reserves `count * size_of::<T>()` as soon as `count <= remaining / min_len`. A pair (ColumnNo, Value) takes 40 bytes in memory but at least 12 encoded. The number of columns is compared with the table only after everything was decoded (:284).
- Malformed input of 4,000,000 bytes: 10,000 steps claimed, the first step spans the rest, its `set` claims 333,328 columns, and the first value is a text that fills the rest. This gives one reservation of 13.3 MB and 18.4 MB in total, before `Truncated` is returned.
- The plan says never more than the limit. The program takes 4 MB as the limit for one reservation (frt-sim/src/bytes.rs:45).
- The documented factor of six (change.rs:164-165 for the result, the results file for all bytes) also fails for refused input. Nested claims add up to about 8 times the input: 3.7 for steps, 3.3 for columns, 1 for the text.
- The harm is limited, since the total stays below about 19 MB. But the exit check is not met.
- The program cannot find this. Its changes have at most four steps with texts of about 2,000 bytes, so the 4 MB comparison can never fail.

**Evidence.** Change::decode :177 -> list :440 (104 bytes per step) -> Step::decode :265 -> columns :449 -> list :440 (40 bytes per column) -> Value::decode :363

All places: crates/frt-sync/src/change.rs:437-440, 447-449

**Fix.** Refuse a number of columns above `table.columns.len()` before reserving, for `set`, `add` and `expect`. Or let the lists grow as elements are read.

**Test.** Decode the crafted bytes above under `memory::measure`. Require `largest <= MAX_CHANGE_BYTES` and `peak <= 6 * len`.

**At HEAD.** Still present (change.rs:568-593; frt-sim/src/bytes.rs unchanged)

**Checked.** The limit of 4 MB for one reservation is in `bytes.rs:45`. The same code is at HEAD (`change.rs:568-593`).

### F-003 · Medium · The tests do not notice if the decoder stops checking the form of a step

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-sync+glue` / R-03, R-09
- **Location:** `crates/frt-sync/src/change.rs:284`

**Issue.**

- `step.check(schema)?` in `Step::decode` is the only thing that refuses these in bytes from an untrusted sender: unknown, repeated, unordered or key columns, a column in both `set` and `add`, and fields that the operation must not have.
- If that line is deleted, every test and every random run still passes. The unit tests for these cases use only `Change::new` (:476-478, :544-582). `altered_bytes_are_refused` covers only table, key length, operation, type, text, bool and leftover bytes. The program accepts whatever encodes to the same bytes again, which such a malformed change does.
- A received column 99 would then index out of bounds at apply.rs:146 and crash the device.
- "Random bytes" are also hardly tested. They are under 100 bytes, and almost all fail at the first length field (bytes.rs:32, change.rs:171).

**Evidence.** bytes::check :33 -> decode :44 -> `change.encode() != bytes` :53 is false -> counted as accepted :35. Nothing calls `Change::new` or `apply_change` with the result.

All places: crates/frt-sync/src/change.rs:284 (tests :585-611); crates/frt-sim/src/bytes.rs:43-57

**Fix.** In `bytes::decode`, also require `Change::new(schema, change.steps().to_vec()) == Ok(change)`. Add decode cases for each form error.

**Test.** Encode steps with the private constructor, as `limits_hold_exactly` does: column 99, a column twice, a key column, `set` and `add` of one column, `add` in an insert. Each must give its exact `Malformed`.

**At HEAD.** Still present in change.rs:312 (tests from :724) and bytes.rs. No test outside change.rs names these `Malformed` cases.

**Checked.** The same tests also cannot reach the nested records. If one of the calls of `end()` inside a step were removed (`change.rs:264-275`), extra bytes would be accepted, and two byte strings would mean the same change. `alter` changes only one to three places, but an extra byte in a nested record needs matching corrections of up to three lengths as well.

### F-004 · Low · The missing check for databases with small pages is not listed as open

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-sim+frt-sync+glue` / R-04
- **Location:** `crates/frt-sync/src/schema.rs:10`

**Issue.** Phase A, step 4 says that the store does not open databases with 8 KiB pages. The comment states this as a fact, but no code does it. The results file does not list it as open, although it lists other postponed points. On such a database, a text that is valid here would fail with `IndexKeyTooLarge` (limit 2,016 bytes).

**Evidence.** `MAX_INDEX_ENTRY_BYTES` is used only in schema.rs:162-165. Nothing in the two crates checks a page size.

All places: crates/frt-sync/src/schema.rs:10-11; plans/sync_two_stores_results.md, "Open for the next phases"

**Fix.** List it as open for phase B, and check the page size when the database is opened.

**Test.** Opening with 8 KiB pages fails, with 16 KiB it works.

**At HEAD.** Fixed (tx_fdb.rs:153-156, since 09390a5)

### F-005 · Low · The type of the column `space` is not checked

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sim+frt-sync+glue` / -
- **Location:** `crates/frt-sync/src/schema.rs:208`

**Issue.** The first column of keys and unique indexes must be named `space` and be NOT NULL, but its type is not checked. A schema with `space BOOL` in one table and `space UInt64` in another is accepted. Rows could then not be assigned to one space in the same way in all tables, which is what this check is for.

**Evidence.** Schema::new :146, :174 -> check_index_columns :210 compares only name and `nullable`

**Fix.** Also require `ColumnType::UInt64`.

**Test.** `Schema::new` refuses a `space` column of type Text.

**At HEAD.** Fixed (schema.rs:232-236)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sync`: F-002 (The decoder reserves memory for a claimed number of columns, beyond the promised limit)
- `dom:testing`: F-003 (The tests do not notice if the decoder stops checking the form of a step)

Nothing to do at HEAD: F-001, F-004, F-005

## 6. High-leverage tests to add

1. Decoder, structure-aware: build `Step`s that break exactly one rule of the form, encode them without checking, and require the exact `Malformed`. Everything that decodes must also pass `Change::new` and go through `apply_change` without a panic.
2. Decoder, memory: inputs up to 4,000,000 bytes with nested lengths and numbers that are as large as the remaining bytes allow, measured with the counting allocator.
3. `apply_change` against the reference with large changes: 1,000 to 10,000 steps on few and on many long rows, with a limit for memory and time.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The numbers in the results file (4.0 million changes, 55 % applied, 14 s, 13 of 14 planted mistakes found): nothing was run.
- The sizes 104, 32 and 40 bytes in F-002 were derived from the layout rules of Rust on 64 bits, not measured.
- Whether fdb accepts every value that `check_value` accepts, for example extreme timestamps. That belongs to phase B, and the random values here use only 0, 1 and -1 for timestamps.
- Whether another test at HEAD notices a missing form check in the decoder indirectly (see F-003).
