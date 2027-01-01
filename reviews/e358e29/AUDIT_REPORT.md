# Audit of `e358e29` · store: apps that leave changes unread lose their views

Commit of 2026-12-28, range `e358e29^..e358e29`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 3 Low

Apps that leave changes unread lose their views and get all rows again later. Coming back can end healthy queries: large ones find no room while the app still holds the old rows (F-001), and all of them end if another view has just failed twice (F-002). Both are still open and contradict the specification, which says that a rest is no failure.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Returning from a rest ends large queries with TooLarge | `crates/frt-store/src/follow.rs:711` |
| F-002 | Medium | Returning during the 10 s pause ends every healthy query | `crates/frt-store/src/follow.rs:765` |
| F-003 | Low | One failing store keeps the others on the old time | `crates/frt-broker/src/install.rs:531` |
| F-004 | Low | Changing the unread time ends running one-off queries | `crates/frt-broker/src/install.rs:533` |
| F-005 | Low | Spec says a resting app's new query is not read | `specs/frt_store.md:226` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-sim+frt-store` | `crates/frt-broker/interfaces/broker.frt` (5)<br>`crates/frt-broker/src/install.rs` (22)<br>`crates/frt-broker/src/offer.rs` (2)<br>`crates/frt-broker/src/reconcile.rs` (7)<br>`crates/frt-broker/src/state.rs` (5)<br>`crates/frt-broker/src/store_host.rs` (2)<br>`crates/frt-broker/tests/b2.rs` (49)<br>`crates/frt-broker/tests/b2_crash.rs` (1)<br>`crates/frt-broker/tests/b3.rs` (1)<br>`crates/frt-broker/tests/b3/scenarios.rs` (1)<br>`crates/frt-broker/tests/state_and_grants.rs` (24)<br>`crates/frt-sim/examples/live_group_times.rs` (48)<br>`crates/frt-sim/src/apps.rs` (27)<br>`crates/frt-sim/src/followed.rs` (14)<br>`crates/frt-store/src/app.rs` (8)<br>`crates/frt-store/src/follow.rs` (55)<br>`crates/frt-store/src/grant.rs` (6)<br>`crates/frt-store/src/live_limit_tests.rs` (200)<br>`crates/frt-store/src/lives.rs` (16)<br>`crates/frt-store/src/own.rs` (7)<br>`crates/frt-store/src/store.rs` (2) | R-01, R-02, R-03, R-04, R-05 |
| `sub:docs` (low risk) | `plans/store_s2_plan.md` (2)<br>`plans/store_s2_results.md` (36)<br>`specs/frt_broker.md` (2)<br>`specs/frt_store.md` (21) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | After 30 s unread, an app loses its views and gets new rows with its next bundle | `sub:frt-broker+frt-sim+frt-store` | Partial | F-001, F-002, F-005 | crates/frt-store/src/follow.rs:690 |
| R-02 | The user can set the time per app, 1 s to a day, and it counts at once | `sub:frt-broker+frt-sim+frt-store` | Partial | F-003, F-004 | crates/frt-broker/src/state.rs:190, install.rs:512-537, crates/frt-store/src/store.rs:275-282 |
| R-03 | Commits have no work for resting apps | `sub:frt-broker+frt-sim+frt-store` | Met | — | follow.rs:711-717; test `unread_changes_cost_an_app_its_views` |
| R-04 | Queries come back after a rest without ending because of it | `sub:frt-broker+frt-sim+frt-store` | Partial | F-001, F-002 | follow.rs:612, 765 |
| R-05 | A bundle waits one query time per four missing queries | `sub:frt-broker+frt-sim+frt-store` | Met | — | follow.rs:612-635; test `many_queries_can_come_back_together` |

## 4. Canonical findings

### F-001 · Medium · Returning from a rest ends large queries with TooLarge

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-sim+frt-store` / R-01, R-04
- **Location:** `crates/frt-store/src/follow.rs:711`

**Issue.** An app shows three lists of 12 MiB each over its channel, so it holds 36 MiB of regions, within the 64 MiB limit. It is hidden, and one commit concerns it. After 30 s all sources are dropped. On its next `Take`, all three snapshots are written again before the app can release the old ones. That needs 72 MiB, so the last query ends with `TooLarge` for good. Before this commit, the same app got one small delta. This contradicts specs/frt_store.md:229 ("A rest is no failure of a view").

**Evidence.** `rest` → `source_lost` for all → `must_wait` wakes all (follow.rs:613) → `Collector::pack` (regions.rs:357) → `RegionFull` (crates/frt-ipc/src/region.rs:391/440) → `NoRoom::Full` → `TooLarge` (source.rs:223) → `source_failed` or `query.end` (follow.rs:420/437). The app keeps large batches uncopied until a new snapshot replaces them (crates/frt-app/src/table_tests.rs:276). For groups in memory, `limit_ready` (follow.rs:451) does the same above 64 MiB in total.

All places: crates/frt-store/src/follow.rs:711-717

**Fix.** Bring queries back in parts that fit, or let a query that finds no room after a rest wait for the next `Take` with its releases instead of ending.

**Test.** Over a channel, hold three 12 MiB snapshots, rest, take, and expect no `Ended`.

**At HEAD.** Still present (follow.rs, source.rs, regions.rs and region.rs are unchanged)

### F-002 · Medium · Returning during the 10 s pause ends every healthy query

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-sim+frt-store` / R-04
- **Location:** `crates/frt-store/src/follow.rs:765`

**Issue.** The user sets `unread_ms` to 1,000. A commit makes one view fail for the second time within a minute, so the 10 s pause begins and the app is told. After 1 s, `rest` drops the views of all its other queries. The app returns 4 s later, every query needs a new source, and each one ends with `Busy`. Before this commit, healthy queries kept their views during the pause ("What needs no new view goes on", live_limit_tests.rs:566). With the default of 30 s it needs an earlier unread change and a return within the pause.

**Evidence.** `GivenUp::add` sets `pause_until` (limits.rs:192) → `rest` (follow.rs:690) → `Take` → `start_jobs` finds no source → `is_paused` → `query.end(Answer::Busy)`.

All places: crates/frt-store/src/follow.rs:765-771

**Fix.** Exempt queries that lost their view through a rest from the pause, or do not rest while it lasts.

**Test.** A twice-failing view next to a healthy list, `unread_ms` = 50, take within the pause, expect a snapshot of the list.

**At HEAD.** Still present (same lines)

**Checked.** `start_jobs` ends each query without a source while the pause lasts (follow.rs:765, unchanged today), and `rest` has taken the sources of all queries (follow.rs:713).

### F-003 · Low · One failing store keeps the others on the old time

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker+frt-sim+frt-store` / R-02
- **Location:** `crates/frt-broker/src/install.rs:531`

**Issue.** An app uses databases A and B. The new limits are saved, then `reconcile` fails for A (hung or crashing store). The `?` leaves the loop, so B keeps the old time until it restarts or the app is updated. The caller gets an error although the state is saved. `revoke_stores` in the same file goes on after an error.

**Evidence.** `save` (522) → `serving(F-001)` → `reconcile(F-001)?` (533) returns → B is never visited.

All places: crates/frt-broker/src/install.rs:531-535

**Fix.** Visit all stores and return the last error.

**Test.** Make A refuse, expect B to have the new value.

**At HEAD.** Still present (crates/frt-broker/src/install.rs:756-760)

### F-004 · Low · Changing the unread time ends running one-off queries

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker+frt-sim+frt-store` / R-02
- **Location:** `crates/frt-broker/src/install.rs:533`

**Issue.** The app is streaming a one-off query while the user changes only `unread_ms`. The store installs a new `Arc<Rights>` with equal contents, and the stream ends with `Busy`. Before, `set_limits` never reached the store. `Busy` can be retried, so the impact is small.

**Evidence.** install.rs:533 → `Call::ChangeGrant` (reconcile.rs:450) → `Own::change_rights` inserts a new Arc (own.rs:651) → `Arc::ptr_eq` fails (serve.rs:329) → `Busy` (serve.rs:339).

**Fix.** Keep the old Arc if the rights are equal.

**Test.** Change only `unread_ms` during a paused stream and read it to its end.

**At HEAD.** Still present (own.rs:754; serve.rs unchanged)

### F-005 · Low · Spec says a resting app's new query is not read

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:docs` / R-01
- **Location:** `specs/frt_store.md:226`

**Issue.** The spec says "Nothing more is read for the app, not even for a query that it adds". The code opens the view, reads its rows and keeps it for another `unread_ms`. The commit's own test says so ("Its view is opened", live_limit_tests.rs:817).

**Evidence.** `wish` creates `Waiting { asleep: false }` → `start_jobs` opens the source → `rest` starts a new period.

**Fix.** Correct the spec, or put new wishes to sleep while the app rests.

**Test.** The existing one, with the intended behaviour.

**At HEAD.** Still present (specs/frt_store.md:228)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker+frt-sim+frt-store`: F-001 (Returning from a rest ends large queries with TooLarge); F-002 (Returning during the 10 s pause ends every healthy query); F-003 (One failing store keeps the others on the old time); F-004 (Changing the unread time ends running one-off queries)
- `dom:architecture`: F-005 (Spec says a resting app's new query is not read)

## 6. High-leverage tests to add

1. Rest and return over a real channel, with held snapshots of 40 to 60 MiB in total.
2. Random runs that combine rests with views that fail twice.
3. Broker: `set_limits` with two databases, one store failing.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The measured times (0.65 ms, 10 to 23 ms) and the planted mistakes.
