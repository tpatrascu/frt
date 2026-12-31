# Audit of `785d238` · store phase F: test lookahead removal and retain it for end-of-stream credit

Commit of 2026-12-26, range `785d238^..785d238`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The indexes of apps are created and removed as described, and the documents say what is not covered.

One test claims to run an outdated prepared statement but does not (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Dropped-index check never runs the outdated prepared statement | `crates/frt-store/src/query_tests.rs:1052` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/query_tests.rs` (415)<br>`crates/frt-store/src/reader.rs` (10) | R-01, R-02, R-03, R-04, R-05 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb1_plan.md` (4)<br>`plans/improvements_for_fdb1_results.md` (43)<br>`specs/improvements_for_fdb1.md` (8) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb1_plan.md, section "7. F — Remove lookahead only if the reader still works", as of 785d238^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | First reproduce the [S1 race] with one small result, repeated unrelated grant changes and index creation and removal. Verify actual index activity between queries. An open transaction can postpone a drop. Include a prepared statement using a dropped index. | `sub:frt-store` | Partial | F-001 | query_tests.rs:978-1195. Grant churn and index create/drop activity are verified by counters. The step meant to run a statement with a dropped index does not do so. |
| R-02 | In [reader.rs], try removing `Begun::second` and fetching the next batch only after resumption. Keep the first fetch in the retryable part, the last-attempt `keep_rights`, re-preparation, cancellation checks and `Busy` or `Revoked` after delivery. Never replay a delivered prefix. | `sub:frt-store` | Met | — | The experiment itself is not in the commit. The retained reader keeps the retryable first fetch, `keep_rights`, and `Busy`/`Revoked` handling (reader.rs `read`/`begin`). |
| R-03 | **Decision test.** Exercise zero rows, one batch with exactly exhausted byte credit or an oversized final batch, and paused large queries. Today `can_go_on` requires positive credit. Blindly pausing after the last batch can hide the end until timeout. Require completion without extra credit wherever the current reader completes, no extra rows after revocation, and no unrelated interruptions. If in | `sub:frt-store` | Met | — | query_tests.rs:1202, 1225, 1276, 1334. Lookahead is kept, with reproducers. The new comment in reader.rs is correct: fdb checks rights before reporting the end of a stream (fdb src/sql/executor.rs, `next_batch_inner`). |
| R-04 | Exit check: every phase leaves all checks passing | `sub:frt-store` | Partial | — | The results record one failure of `hostile` in the parallel run (810.6 ms > 800 ms), which passed with one thread. This is disclosed, not hidden. |
| R-05 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 785d238^:plans/improvements_for_fdb1_plan.md`) | `sub:frt-store` | Met | — | The table and decision match the code and tests. |

## 4. Canonical findings

### F-001 · Low · Dropped-index check never runs the outdated prepared statement

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-store` / R-01
- **Location:** `crates/frt-store/src/query_tests.rs:1052`

**Issue.** The comments say `app` still holds a cached statement planned with the title index, and that asking again "exercises StatementInvalidated → forget → re-prepare". It does not. The second index, created in between, already made the cached statement stale by plan number, so it is discarded without being executed. If handling of `StatementInvalidated` broke, this step would still pass. The later race loop (line 1067 on) very probably reaches the path, but nothing asserts it. `EXPLAIN` runs in the host session and says nothing about the app's cached statement.

**Evidence.** `ask(&app, 0)` caches the statement with plan number P → query_tests.rs:1035 builds the `due` index → own.rs:802 `renew_plans()` gives P+1 → no query 0 runs before the drop → query_tests.rs:1063 `ask(&app, 0)` → app.rs:379-388 `made_for != plans`, so it prepares anew.

All places: crates/frt-store/src/query_tests.rs:1052-1065

**Fix.** Ask query 0 once more after the `due` index exists and before the drop. Assert that the kept statement's plan number equals `own.plans()` just before the final ask.

**Test.** The same assertion, plus a check that the kept statement was replaced.

**At HEAD.** Still present (crates/frt-store/src/query_tests.rs:1055-1068)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (Dropped-index check never runs the outdated prepared statement)

## 6. High-leverage tests to add

1. The corrected dropped-index step from A.
2. A result of exactly two batches, paused after the first, then the app's own right revoked: no second batch, answer `Revoked`. The current test uses 10,000 rows, so it does not hit the case where the stream is already at its end.
3. `allow` racing with a rights change on a paused query, repeated: never a row after the change returned.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - The "Without lookahead" column of the results, because that code was not committed.
- Whether `cargo test -p frt-broker --test b1` (plan section 8) was run. The results do not list it, and the plan says only "relevant checks".
