# Audit of `785d238` · store phase F: test lookahead removal and retain it for end-of-stream credit

Commit of 2026-12-26, range `785d238^..785d238`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

This commit keeps the second batch that the reader computes in advance. It adds tests that show why and corrects the comment in `reader.rs`. The decision is right: fdb reports the end of a stream only on the next call, and `can_go_on` needs positive credit. One step of a test does not run the outdated statement that its comment names (F-001). The spec still contains a disadvantage of the change that was not made (F-002). Both are small and still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The step for a dropped index never runs the outdated statement | `crates/frt-store/src/query_tests.rs:1061` |
| F-002 | Low | The spec names a disadvantage that the kept reader does not have | `specs/improvements_for_fdb1.md:102` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/query_tests.rs` (415)<br>`crates/frt-store/src/reader.rs` (10) | R-01, R-02, R-03, R-04, R-05 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb1_plan.md` (4)<br>`plans/improvements_for_fdb1_results.md` (43)<br>`specs/improvements_for_fdb1.md` (8) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb1_plan.md, section "7. F — Remove lookahead only if the reader still works", as of 785d238^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | First reproduce the [S1 race] with one small result, repeated unrelated grant changes and index creation and removal. Verify actual index activity between queries. An open transaction can postpone a drop. Include a prepared statement using a dropped index. | `sub:frt-store` | Met | F-001 | crates/frt-store/src/query_tests.rs:977-1198. Counters prove the index activity. The rounds at 1129-1166 run statements with a dropped index, the single step at 1052-1065 does not |
| R-02 | In [reader.rs], try removing `Begun::second` and fetching the next batch only after resumption. Keep the first fetch in the retryable part, the last-attempt `keep_rights`, re-preparation, cancellation checks and `Busy` or `Revoked` after delivery. Never replay a delivered prefix. | `sub:frt-store` | Met | — | The results record the experiment. The kept code has the repeatable first fetch, `keep_rights`, preparing again and `Interrupted`: crates/frt-store/src/reader.rs:560-600, 631-660 |
| R-03 | **Decision test.** Exercise zero rows, one batch with exactly exhausted byte credit or an oversized final batch, and paused large queries. Today `can_go_on` requires positive credit. Blindly pausing after the last batch can hide the end until timeout. Require completion without extra credit wherever the current reader completes, no extra rows after revocation, and no unrelated interruptions. If in | `sub:frt-store` | Met | — | crates/frt-store/src/query_tests.rs:1201, 1224, 1275, 1333. The results name the reproducer |
| R-04 | Exit check: every phase leaves all checks passing | `sub:frt-store` | Partial | — | plans/improvements_for_fdb1_results.md records one parallel failure of a timing test (810.6 ms, limit 800 ms). Alone it took 517.4 ms |
| R-05 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 785d238^:plans/improvements_for_fdb1_plan.md`) | `sub:frt-store` | Met | F-002 | The table and the decision agree with the code. One sentence of the spec does not |

## 4. Canonical findings

### F-001 · Low · The step for a dropped index never runs the outdated statement

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-store` / R-01
- **Location:** `crates/frt-store/src/query_tests.rs:1061`

**Issue.** The comment says that asking query 0 again exercises `StatementInvalidated`, forgetting the statement and preparing it again. It does not. The test has built the second index before this step, and that raised the number of `plans`. So `App::prepared` throws the kept statement away before anything runs it. The rounds later in the test very probably reach the path, but nothing asserts that.

**Evidence.** query 0 is prepared with number P → query_tests.rs:1035 builds the index on `due` → crates/frt-store/src/own.rs:802 `renew_plans()` makes it P+1 → query_tests.rs:1055 drops both indexes → query_tests.rs:1062 asks query 0 → crates/frt-store/src/app.rs:382 finds another number and prepares anew.

**Fix.** Ask query 0 once more after the index on `due` exists and before the drop. Count how often a statement was forgotten.

**Test.** The same step, with an assertion that the kept statement has the number `own.plans()` right before the last question and is replaced after it.

**At HEAD.** Still present (crates/frt-store/src/query_tests.rs:1055-1068).

### F-002 · Low · The spec names a disadvantage that the kept reader does not have

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `integration` / `sub:docs` / R-05
- **Location:** `specs/improvements_for_fdb1.md:102`

**Issue.** The commit rewrites this section and says that the second batch stays. The sentence "One thing gets worse" remains. It says that an app has to ask again if its own rights change between the only batch of a small query and its end. That would be true only without the second batch. Today, `begin` computes both before it hands out anything, and `read` repeats `begin` after such a change.

**Evidence.** crates/frt-store/src/reader.rs:645 computes the second batch inside `begin` → reader.rs:573 repeats after an outdated error → the last attempt keeps the rights (reader.rs:565-570).

**Fix.** Remove the sentence, or say that it describes the variant that was not chosen.

**Test.** None needed.

**At HEAD.** Still present (specs/improvements_for_fdb1.md:104).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The step for a dropped index never runs the outdated statement)
- `dom:architecture`: F-002 (The spec names a disadvantage that the kept reader does not have)

## 6. High-leverage tests to add

- A result of exactly two batches that pauses after the first. Then the app loses its right. Expect no second batch and the answer `Revoked`.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The commit does not contain the code of the experiment without the second batch, so I could not check its numbers.
- The results do not list `cargo test -p frt-broker --test b1`.
