# Audit of `a778d25` · sync y3 phase H: speak again to a partner that was ignored

Commit of 2026-12-31, range `a778d25^..a778d25`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The commit corrects a real mistake: messages above the limit were ignored, nobody repeated them, and both sides kept different rows. Whoever has ignored something now says a second later what it has. This is limited to once per second and only goes to that device, so a hostile one gains little by it.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:glue-bundle` | `crates/frt-broker/tests/sync.rs` (9)<br>`crates/frt-store/src/sync.rs` (43)<br>`crates/frt-store/tests/two_stores.rs` (42)<br>`crates/frt-sync/src/exchange.rs` (11)<br>`tests/planted/mistakes.py` (2) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/implementation_order.md` (4)<br>`plans/known_issues.md` (42)<br>`plans/sync_y3_results.md` (11)<br>`specs/frt_sync.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Whoever has ignored a message speaks to that device again | `sub:glue-bundle` | Met | — | crates/frt-sync/src/exchange.rs (`ignored`) → crates/frt-store/src/sync.rs, `remember_ignored` → `tick` → `connect` |
| R-02 | It cannot be used to make a device send without a limit | `sub:glue-bundle` | Met | — | `ignored_until.get_or_insert` keeps the first time, so at most once per second; a removed device is refused before the limits |
| R-03 | Nothing is lost if the store ends in this second | `sub:glue-bundle` | Met | — | `Space::next` contains `ignored_until`, and `hurry` makes it due; after a crash, the store greets everybody again |
| R-04 | A test and a planted mistake cover it | `sub:glue-bundle` | Met | — | `what_was_ignored_still_arrives` in both directions, planted mistake 38 |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Two honest devices that both exceed the limits for messages and for bytes for a minute, in the random runs. At the end, both must have the same rows.

## 7. Validation results and unverified areas

This commit was audited by the orchestrator alone: the complete diff of the code, and the code that calls it or that it calls. Nothing was built or tested.

**Not verified:**

- That this was the only reason for the different rows. The results report no failure since then.
