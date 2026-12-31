# Audit of `a47e5a6` · store implement phase F of step S1

Commit of 2026-12-25, range `a47e5a6^..a47e5a6`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium

The twin test, the hostile app and the random runs exist and find real differences. Both main tests accept too much: the twin test passes several kinds of leaks without a word (F-001), and the test of the hostile app shows that limits are reached, not that they are kept (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The twin test accepts several kinds of leaks | `crates/frt-sim/src/twins.rs:349` |
| F-002 | Medium | The test of the hostile app never measures the limits | `crates/frt-store/tests/hostile.rs:534` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store` | `crates/frt-sim/src/apps.rs` (237)<br>`crates/frt-sim/src/main.rs` (17)<br>`crates/frt-sim/src/shorten.rs` (156)<br>`crates/frt-sim/src/statements.rs` (73)<br>`crates/frt-sim/src/twins.rs` (1098)<br>`crates/frt-store/src/write_tests.rs` (102)<br>`crates/frt-store/src/writer.rs` (33)<br>`crates/frt-store/tests/hostile.rs` (602) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/store_s1_plan.md` (20)<br>`plans/store_s1_results.md` (49)<br>`specs/frt_store.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s1_plan.md, section 10 "F", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Twin test: stores that differ only in hidden rows/columns/apps/own tables give identical answers; only an insertable taken key may differ | `sub:frt-sim+frt-store` | Partial | F-001 | twins.rs:504-549. The test exists and compares error texts, rows, previews and answers. It accepts too much (F-001). The leak through failing calculations is real, documented, and has an ignored test (write_tests.rs:645-670). |
| R-02 | Hostile app exceeds every limit alone and all at once; the second app gets no error and waits <= 0.5 s + commit | `sub:frt-sim+frt-store` | Partial | F-002 | hostile.rs:553-594. The write limit of 0.5 s + 0.3 s and "no error" are asserted, but only with separate spaces and a 5 s query time. The version with a common space is ignored until fdb changes (documented). Limits themselves are not measured (F-002). |
| R-03 | Random runs with three apps against a simple model (rows, rights, roles, bytes), crashes, repeated batches, shortening | `sub:frt-sim+frt-store` | Met | — | apps.rs:1173-1356, shorten.rs:107-161. Rows are compared after every batch and preview; used bytes, outbox and hashes only at the end and after crashes (apps.rs:1108-1140). Everything runs sequentially. |
| R-04 | The 16 planted mistakes are found; results are truthful | `sub:frt-sim+frt-store` | Partial | F-002 | results.md:245 says all 16 mistakes are found, but line 256 says that nothing finds number 15. The limits claim is finding F-002. |

## 4. Canonical findings

### F-001 · Medium · The twin test accepts several kinds of leaks

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-store` / R-01
- **Location:** `crates/frt-sim/src/twins.rs:349`

**Issue.** Several kinds of leak pass the twin test silently:
- **`Taken` is accepted whatever it contains.** If the store named the key of the hidden owner, or a hidden column, the test would only count "taken by something hidden", remove the row, and see equal answers. This is the check `seen.visible(..).is_some()` at writer.rs:818.
- **`Exists` for an update or delete of a hidden row** is accepted too, because any `Conflict(_)` is fine after the removal (line 535).
- **For batches with SQL, different keys in a conflict count as equal** (line 344). `statements.rs:1463-1466` also ignores the content of these conflicts, so no random test checks it.
- **`is_known` (556-569) is wider than its comment.** It accepts any query or preview where only one store answers `Invalid` if the app sees no row in one of the tables, not only calculations without columns.
- **`ask` sorts all rows** (apps.rs:1161), also for `ORDER BY`. The list "Not compared" does not mention this.
Mitigation: for batches by key, the random model compares conflicts exactly (apps.rs:548-564, 1489), and write_tests.rs:590 has a fixed test.

**Evidence.** A = `Conflict{Taken, rows:[hidden key, row: None]}`, b = `Changes` → `is_same` false → `is_taken` true → `remove_hidden` → `Changes` in both → `Ok`.

All places: crates/frt-sim/src/twins.rs:349-358, 334-346, 531-537

**Fix.** Before accepting, require that every key in the conflict was named by the batch or is visible, that all columns are readable, and that `Exists` belongs to an insert.

**Test.** Plant "always name the owner" in `taken`; the twin runs must fail.

**At HEAD.** Still present (twins.rs:422-446, 654; sort in apps.rs:1269). `is_known` is gone.

### F-002 · Medium · The test of the hostile app never measures the limits

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-store` / R-02
- **Location:** `crates/frt-store/tests/hostile.rs:534`

**Issue.** The results say that the hostile app "exceeded none" of the limits. The test only checks that each expected refusal came at least once. It never checks elapsed time, memory, saved batches per second, used bytes, or how many indexes exist. Example: without the rate limit, "batches without waiting" still gets `Busy` from the queue of 32 (writer.rs:36, 277) and passes. Counting only half of the used bytes would still end in `Full` and pass. The test with all attacks at once accepts any answer, for example only `Busy` (588-593).
Mitigation: the rate has unit tests (limits.rs:188), and other limits have tests from earlier phases. The claim about this test is still not backed by it.

**Evidence.** `during` → `got` (attack, answer) → `contains_key` (569, 575).

All places: crates/frt-store/tests/hostile.rs:534-593; plans/store_s1_results.md:243

**Fix.** Assert bounds: commits <= burst + rate x time, used bytes <= limit, query time <= limit + margin, number of indexes <= 3.

**Test.** The same run with the rate limit removed must fail.

**At HEAD.** Still present (hostile.rs:533-575)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The twin test accepts several kinds of leaks); F-002 (The test of the hostile app never measures the limits)

## 6. High-leverage tests to add

1. Twin runs against a planted store that names the hidden owner or a hidden column in `Taken`, by key and by SQL.
2. Hostile runs with measured bounds for each limit, also in the run with everything at once.
3. Twin runs in which the other apps also write and query at the same time, and in which the tested app requests indexes. Now others are only installed, changed and removed (twins.rs:912-942), and the app never asks for an index.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - The planted mistakes and all run counts and times: I found no script for them in this slice, and nothing was executed.
- Whether row order or the size of result batches really differs because of hidden rows. The test cannot show it, and I did not trace it through fdb.
- `hostile.rs` uses `open_unsynced`, so the measured waits do not include a real disk sync. How much that adds is unknown.
