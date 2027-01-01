# Audit of `d58b757` · Merge branch 'main' into worktree-app-a2-phase-g

Commit of 2026-12-30, range `d58b757^..d58b757` (merge of `088cfad` and `ded3cbc`; only the resolution of conflicts is audited, the merged commits have reports of their own). Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The merge brings joining over the network (Y3 phase G) and the random runs of the app library (A2 phase G) together. It also corrects a mistake that exists only in the combination: a joined space brought in rows that the store had not counted, so statements kept their plans for empty tables. A new test covers that.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:merge` | `crates/frt-store/src/own.rs` (4)<br>`crates/frt-store/src/store.rs` (6)<br>`crates/frt-store/tests/joining.rs` (22)<br>`plans/app_a2_results.md` (2)<br>`plans/implementation_order.md` (0)<br>`specs/frt_store.md` (1) | R-01, R-02, R-03 |

## 3. Requirement compliance matrix

Source: derived from the message of the merge, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Nothing of either parent is lost | `sub:merge` | Met | — | the conflicts keep both sides; `finish_copy` differs only by the new call |
| R-02 | After joining a space, statements are prepared again | `sub:merge` | Met | — | crates/frt-store/src/own.rs:1307, test `statements_are_prepared_again_after_joining` in crates/frt-store/tests/joining.rs |
| R-03 | The documents name what was changed | `sub:merge` | Met | — | plans/app_a2_results.md, specs/frt_store.md |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond the test of the merge itself.

## 7. Validation results and unverified areas

This merge was audited by the orchestrator alone, without another reviewer: the lines that are in neither parent, the lines of a parent that were dropped, and the resulting code around them. Nothing was built or tested. The numbers in the slice map count only lines of the merge itself.

**Not verified:**

- That the new test fails without the call of `renew_plans`. It was only read.
- Whether files without a text conflict still fit together. The later commits build on this state, but the merge itself was not built here.
