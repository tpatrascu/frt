# Audit of `a47e5a6` · store implement phase F of step S1

Commit of 2026-12-25, range `a47e5a6^..a47e5a6`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 1 Low

The commit adds the tests that are meant to prove step S1: the twin test, the hostile app, random runs with queries and previews that can be shortened, and notes about the planted mistakes. It also corrects two real mistakes in `Writer`. A `Preview` now uses up the turn of its app, and the used bytes no longer tell how long a hidden value was. Both corrections are right and have good tests.
The tests accept more than the results say. The twin test passes some kinds of leaks (F-001). The hostile test shows that limits are reached, but not that they are kept (F-002). The new way of counting bytes leaves an app full after its grant was reduced (F-003).
The commit honestly reports a leak through failing calculations that only fdb could fix. `0c613bc` has enabled the two ignored tests since then. F-001, F-002 and F-003 are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The twin test accepts several differences that an app could use | `crates/frt-sim/src/twins.rs:349` |
| F-002 | Medium | The hostile test shows that limits are reached, not that they are kept | `crates/frt-store/tests/hostile.rs:573` |
| F-003 | Low | After a reduced grant, deleting rows no longer frees the bytes they used | `crates/frt-store/src/writer.rs:463` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-store` | `crates/frt-sim/src/apps.rs` (237)<br>`crates/frt-sim/src/main.rs` (17)<br>`crates/frt-sim/src/shorten.rs` (156)<br>`crates/frt-sim/src/statements.rs` (73)<br>`crates/frt-sim/src/twins.rs` (1098)<br>`crates/frt-store/src/write_tests.rs` (102)<br>`crates/frt-store/src/writer.rs` (33)<br>`crates/frt-store/tests/hostile.rs` (602) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/store_s1_plan.md` (20)<br>`plans/store_s1_results.md` (49)<br>`specs/frt_store.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s1_plan.md, section 10 "F", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Twin test: stores that differ only in hidden rows/columns/apps/own tables give identical answers; only an insertable taken key may differ | `sub:frt-sim+frt-store` | Partial | F-001 | crates/frt-sim/src/twins.rs:504-549 compares rows, previews, answers and errors. A documented leak in fdb remains, with an ignored test at crates/frt-store/src/write_tests.rs:645-670. Some differences are accepted without a word. |
| R-02 | Hostile app exceeds every limit alone and all at once; the second app gets no error and waits <= 0.5 s + commit | `sub:frt-sim+frt-store` | Partial | F-002 | crates/frt-store/tests/hostile.rs:487-521 asserts no error and at most 0.8 s for each write of the other app. This holds only with separate spaces, and the test with a common space is ignored and documented. |
| R-03 | Random runs with three apps against a simple model (rows, rights, roles, bytes), crashes, repeated batches, shortening | `sub:frt-sim+frt-store` | Met | — | crates/frt-sim/src/apps.rs:1173-1356 compares queries, previews, batches and rows. Used bytes are compared at the end and after each crash (1108-1140). crates/frt-sim/src/shorten.rs:107-161 shortens failing runs. |
| R-04 | The 16 planted mistakes are found; results are truthful | `sub:frt-sim+frt-store` | Partial | F-002 | plans/store_s1_results.md says that all 16 mistakes are found, and its note says that nothing finds number 15 as planned, because it does no harm. The sentence that the hostile app exceeded no limit is not backed by the test. |

## 4. Canonical findings

### F-001 · Medium · The twin test accepts several differences that an app could use

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-store` / R-01
- **Location:** `crates/frt-sim/src/twins.rs:349`

**Issue.** The results say that the answers must be equal, except for a key that is taken. Several other differences pass too:
- **The content of `Taken` does not matter.** If one store names the key of a hidden owner, or a hidden column, `is_taken` is true. The test removes the row, gets equal answers and goes on.
- **`Exists` for the update of a hidden row passes,** because any conflict is fine after the removal. The right answer would be `Missing` in both stores.
- **With SQL in the batch, two conflicts of the same kind are equal if their keys differ.** The comment only justifies this for several rows of one statement. The test does not ask whether the app could insert the row.
- **`is_known` is wider than its comment.** It accepts every failure with `Invalid` in only one store if the app sees no row in any one of the asked tables. With two statements, the failure can come from the other table.
- **`ask` sorts all rows and joins all batches.** So an order or a batch size that depends on hidden rows is never found. The list of what is not compared does not say so.
- **The app itself never asks for an index.** The worst leak of this phase needs one. `random_indexes` was made public, but `twins.rs` does not use it. Only other apps create indexes.

For batches by key, the random runs in `apps.rs` compare conflicts exactly, and fixed tests cover `Taken`. For batches with SQL, `statements.rs` ignores the content of these conflicts, so no random run checks it.

**Evidence.** `Taken` with a hidden key in one store and `Changes` in the other → crates/frt-sim/src/twins.rs:512 is false → 520 is false → 524 passes → 528 removes the row → 531-533 → 541 is true. The other places are 334-346, 535, 551-569, 583 and 645 in the same file, crates/frt-sim/src/apps.rs:1148-1163 and crates/frt-sim/src/statements.rs:1463-1466.

**Fix.** Before accepting a conflict, require that the batch has named each key or that the app sees the row, that the app reads each named column, and that `Exists` belongs to an insert. Let the app ask for random indexes, and compare rows unsorted for queries with `ORDER BY`.

**Test.** Change `taken` so that it always names the owner. The twin runs must fail, by key and by SQL.

**At HEAD.** Still present (crates/frt-sim/src/twins.rs:422-446, 654, 678 and 738, crates/frt-sim/src/apps.rs:1269). `is_known` is gone since `0c613bc`.

### F-002 · Medium · The hostile test shows that limits are reached, not that they are kept

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-store` / R-02, R-04
- **Location:** `crates/frt-store/tests/hostile.rs:573`

**Issue.** The results say that the hostile app exceeded none of the limits. The test only checks that each expected refusal came at least once.
- It measures no query time, no saved batches per second, no used bytes and no number of indexes. Without the limit of 50 changes per second, the attack `batches without waiting` still gets `Busy` from the queue of 32 batches, and the test passes.
- With all attacks at once, any answer counts. An attack that only ever got `Busy` passes, so the endless statements may never have had a turn.
- The longest query of the other app is measured and printed, but never checked. Slow queries also reduce the number of writes, because one thread does both.
- Both tests are in one program, and `cargo test` runs them at the same time. So twelve attacks of one test disturb the times of the other, although the program exists only to measure time.
- The store is opened with `open_unsynced`, so the time does not contain the disk sync of a commit.

Other tests cover single limits, for example `a_rate_allows_bursts_but_no_more_on_average`.

**Evidence.** crates/frt-store/tests/hostile.rs:186-202 and 219-228 only count answers. 567-578 and 588-593 check that they exist. 514 prints the time of queries, and 519 checks only writes. crates/frt-store/src/writer.rs:36, 180-183 and 255-257 show the two reasons for `Busy`. crates/frt-store/tests/hostile.rs:408 opens the store.

**Fix.** Check an upper limit for each attack: query time, commits within the burst and the rate, used bytes, and at most three indexes. Require the expected answers also in the test with all attacks. Check the time of queries, and let the two tests wait for each other.

**Test.** Remove the call of `takes_change` in a copy. The hostile test must fail.

**At HEAD.** Still present (crates/frt-store/tests/hostile.rs:513-518, 533-579 and 584-593).

### F-003 · Low · After a reduced grant, deleting rows no longer frees the bytes they used

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sim+frt-store` / R-03
- **Location:** `crates/frt-store/src/writer.rs:463`

**Issue.** The store now counts only the columns that the app sees at the moment of the change. If the rights change in between, a row counts more when it is written than when it is deleted.
1. An app fills its limit with long titles. All of them count.
2. The user takes away the right to read `title`.
3. The app deletes its rows. Each of them frees only the visible columns, which is about as much as the change itself adds.
4. The app stays full, although it has no rows anymore. Nothing corrects the number. Only a new installation begins at 0.

Before this commit, deleting a row freed its whole length. The simple version in `apps.rs` counts in the same way, so the random runs agree with it.

**Evidence.** crates/frt-store/src/writer.rs:461-471 uses the current rights for `old` and `new`. crates/frt-store/src/own.rs:881-903 only reads and writes the sum, and `change_grant` does not touch it.

**Fix.** Count the bytes again when a grant changes, or say in the spec that a reduced grant can leave an app full.

**Test.** Fill an app up to `app_bytes`, take away the long column, delete all rows, and expect that an insert works again.

**At HEAD.** Still present (crates/frt-store/src/writer.rs:568-577).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The twin test accepts several differences that an app could use); F-002 (The hostile test shows that limits are reached, not that they are kept)
- `sub:frt-store`: F-003 (After a reduced grant, deleting rows no longer frees the bytes they used)

## 6. High-leverage tests to add

- Twin runs in which the other apps write and query at the same time, and not only come, change and go.
- A hostile run in which the other app also uses `Preview`. A `Preview` only has a turn while nobody else waits, so an app that always has a batch waiting could hold it up for ever.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- All counts and times in plans/store_s1_results.md, and whether the runs find each planted mistake. There is no script for the planted mistakes, and nothing was run.
- Whether the order of rows or the size of batches of fdb really depends on hidden rows. fdb joins small batches in its scans, and I did not follow all other kinds of plans.
