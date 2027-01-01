# Audit of `bca5ac4` · sync y3 phase H: correct the known issues 2 to 8

Commit of 2026-12-31, range `bca5ac4^..bca5ac4`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The commit corrects seven of the eight known issues. Six were mistakes in tests and scripts, and each correction waits for the state that the test needs, and not simply longer. The correction for a dropped index is removed because the newer fdb notices that itself, and live queries now have a test for it.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:glue-bundle` | `crates/frt-broker/tests/sync.rs` (27)<br>`crates/frt-net/src/endpoint_tests.rs` (11)<br>`crates/frt-shell/tests/prompts.rs` (5)<br>`crates/frt-store/src/answer.rs` (7)<br>`crates/frt-store/src/app.rs` (16)<br>`crates/frt-store/src/housekeeping_tests.rs` (64)<br>`crates/frt-store/src/query_tests.rs` (15)<br>`crates/frt-store/src/reader.rs` (25)<br>`crates/frt-store/src/source.rs` (9)<br>`crates/frt-store/tests/joining.rs` (2)<br>`tests/net/node.sh` (36)<br>`tests/planted/mistakes.py` (9) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/known_issues.md` (83)<br>`plans/sync_y3_results.md` (23) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | A test that failed now and then waits for a real state | `sub:glue-bundle` | Met | — | crates/frt-broker/tests/sync.rs (`two_sides` waits for both contacts), crates/frt-shell/tests/prompts.rs (waits for the page), crates/frt-store/src/query_tests.rs (counts), crates/frt-store/tests/joining.rs |
| R-02 | No code still relies on the removed correction | `sub:glue-bundle` | Met | — | `is_index_gone`, `has_lost_index` and `UserSession::is_outdated` are gone; `read`, `begin`, `query` and `in_session` use `is_outdated` |
| R-03 | Live queries have a test for a dropped index | `sub:glue-bundle` | Met | — | crates/frt-store/src/housekeeping_tests.rs, `a_live_query_does_not_notice_that_its_index_is_dropped_just_now` |
| R-04 | The results and the known issues agree with the change | `sub:glue-bundle` | Met | — | plans/known_issues.md keeps issue 1, plans/sync_y3_results.md explains each of the others |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Drop an index between the check of a prepared statement and its first read, with a hook in fdb. The present tests hit this moment only by chance.

## 7. Validation results and unverified areas

This commit was audited by the orchestrator alone: the complete diff of the code, and the code that calls it or that it calls. Nothing was built or tested.

**Not verified:**

- That fdb always answers `StatementInvalidated` when an index has gone. The commit relies on it, and on many repeated runs.
- `node.sh` no longer sees a loss in the first 2.5 s after both sides start, because there one connection may replace the other. A real loss at that time would only show if both also hear each other too late.
