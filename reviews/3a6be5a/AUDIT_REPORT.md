# Audit of `3a6be5a` · store s2 phase B: rights, limits and views that are given up

Commit of 2026-12-28, range `3a6be5a^..3a6be5a`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 4 Medium, 2 Low

After a change of rights, no hidden row was found to reach an app. The rule for views that fail twice has two gaps: two values of the same query can take turns for ever (F-002), and a view that cannot be created never starts the pause (F-003). Both are still open. A query that is still allowed could end as revoked (F-001, fixed since).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Rights change during a reload ends a still-allowed query as revoked | `crates/frt-store/src/source.rs:201` |
| F-002 | Medium | Two parameter sets that fail in turn bypass the view pause | `crates/frt-store/src/limits.rs:183` |
| F-003 | Medium | Failed view creation never starts the ten second pause | `crates/frt-store/src/follow.rs:396` |
| F-004 | Medium | The rights test checks neither hidden columns nor wrong endings | `crates/frt-store/src/live_limit_tests.rs:201` |
| F-005 | Low | Reload meeting a given-up view skips the second attempt | `crates/frt-store/src/source.rs:206` |
| F-006 | Low | Two limits claimed as tested are never reached | `crates/frt-store/src/lives.rs:281` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/Cargo.toml` (1)<br>`crates/frt-store/src/app.rs` (20)<br>`crates/frt-store/src/follow.rs` (443)<br>`crates/frt-store/src/inbox.rs` (18)<br>`crates/frt-store/src/lib.rs` (3)<br>`crates/frt-store/src/limits.rs` (60)<br>`crates/frt-store/src/live_limit_tests.rs` (600)<br>`crates/frt-store/src/live_tests.rs` (72)<br>`crates/frt-store/src/lives.rs` (324)<br>`crates/frt-store/src/own.rs` (74)<br>`crates/frt-store/src/source.rs` (135)<br>`crates/frt-store/src/store.rs` (14)<br>`crates/frt-store/src/waiting.rs` (5) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |
| `sub:deps` (low risk) | `Cargo.lock` (1) | claims and pins |
| `sub:docs` (low risk) | `plans/store_s2_plan.md` (2)<br>`plans/store_s2_results.md` (40)<br>`specs/frt_store.md` (20) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s2_plan.md, section "6. B — Rights, limits and views that are given up", as of 3a6be5a^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Rights.** After a change of the grant, end what fdb has ended and create it again with the new rights. A query that is still allowed gets a new `Snapshot`, otherwise `Ended(Revoked)`. **Once `change_grant` or `remove` has returned, no bundle contains anything that the app may not read anymore,** also not from changes that were | `sub:frt-store` | Partial | F-001 | No old rows after a change: crates/frt-store/src/follow.rs:539-556, crates/frt-store/src/own.rs:586-601. But a query that is still allowed can end with `Revoked` |
| R-02 | **Limits** for each app: \| Resource \| Starting value \| Above it \| \| --- \| --- \| --- \| \| Live queries \| 100 \| `Busy` \| \| Waiting changes of one query \| 4 MiB, or the size of its last snapshot if that is smaller, but at least 64 KiB \| Drop them. The next `take` gets a new `Snapshot` \| \| Waiting changes of all queries \| 16 MiB \| Th | `sub:frt-store` | Met | — | crates/frt-store/src/lives.rs:15-22, 251-288; crates/frt-store/src/follow.rs:427-438, 702-711; crates/frt-store/src/source.rs:260; crates/frt-store/src/inbox.rs:150 |
| R-03 | **If a view is given up,** follow D6. The answer comes from the reason, and the original goes to the log: \| Reason in fdb \| Answer \| \| --- \| --- \| \| `OutOfMemory` \| `TooLarge` \| \| `TooSlow`, `UserTooSlow`, or creating takes more than 2 s \| `Timeout` \| \| `Failed`, for example a division by zero \| `Invalid` \| \| `Panicked` \| `Inter | `sub:frt-store` | Partial | F-002, F-003, F-005 | Reasons map as planned (crates/frt-store/src/answer.rs:63-68), original goes to the log (crates/frt-store/src/follow.rs:721-724). D6 has gaps |
| R-04 | **Memory of fdb.** Start with 256 MiB shared across all views and 64 MiB per user. Query memory is separate. fdb charges actual allocations. The [32-user check] used 4,243,712 bytes under a 64 MiB shared ceiling. **[Measured in FDB2 J]:** 20 usual queries need 3.1 MB per app, and 32 such apps 98 MB, so both limits stay. A join t | `sub:frt-store` | Met | — | crates/frt-store/src/store.rs:71, 96, 149-150; crates/frt-store/src/answer.rs:70-75 |
| R-05 | If a reader fails with `CdcSlotExpired`, the thread was too slow. The query gets a new snapshot, and the log a line. | `sub:frt-store` | Met | — | crates/frt-store/src/follow.rs:717-720, test crates/frt-store/src/live_limit_tests.rs:396 |
| R-06 | Exit check: Every limit and every reason has a test that reaches it. Changing the rights 1,000 times during writes and `take` never delivers a hidden row or column, also not in the buffers. Changing the rights of one app never gives another one a `Snapshot`. An app that never calls `take` uses less than its limits after 100,000 commits, and is up to date again with one bundle. A view that is always too slow comes back at most as often as D6 says. | `sub:frt-store` | Partial | F-004, F-006 | Hidden columns, `UserTooSlow` and the reload limit are not tested |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 3a6be5a^:plans/store_s2_plan.md`) | `sub:frt-store` | Partial | F-002, F-004, F-006 | The results claim more than the tests and code show |

## 4. Canonical findings

### F-001 · Medium · Rights change during a reload ends a still-allowed query as revoked

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `concurrency` / `sub:frt-store` / R-01
- **Location:** `crates/frt-store/src/source.rs:201`

**Issue.** A query re-reads an existing view (`Step::Loading`), for example after too many changes, or as a second query with the same key. Meanwhile `change_grant` makes fdb revoke that view. The job gets `TableNotFound` or `AccessDenied`. The store takes this as a lost right, so the app gets `Ended(Revoked)` although the new grant allows the query.

**Evidence.** Load crates/frt-store/src/source.rs:155-158 → fdb ceda72d src/sql/view_reader.rs `open_as` maps a missing view to `TableNotFound`, and `reads_like_creator` gives `AccessDenied` → `is_outdated` (crates/frt-store/src/answer.rs:29-34) knows neither → crates/frt-store/src/source.rs:208 `Revoked` → crates/frt-store/src/follow.rs:413-415 `query.end`. `step` handles ended jobs (crates/frt-store/src/follow.rs:262) before it asks the source (278). The same gap exists in `open` between crates/frt-store/src/source.rs:130 and 134.

All places: crates/frt-store/src/source.rs:201-215

**Fix.** Treat a missing or refused own view as outdated, so that the query gets another source.

**Test.** Hold the follower, start a second query on an existing view, change the grant before its reader opens. Expect a new snapshot.

**At HEAD.** Fixed in bd356ad (crates/frt-store/src/own.rs:375, source.rs in `in_session`). Its results describe the same failure (seed 9699).

### F-002 · Medium · Two parameter sets that fail in turn bypass the view pause

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `bug` / `sub:frt-store` / R-03
- **Location:** `crates/frt-store/src/limits.rs:183`

**Issue.** `last` is one time per registered query number, and every failure overwrites it. Take `SELECT 1/(id-$1) FROM tasks` with A=9 and B=10, both open. A fails at t1 and reopens at t2. B, opened before t1, fails at t3: not "again", `last`=t3. B reopens at t4. A fails at t5, but it was opened at t2 < t3, so again not "again". This repeats for ever. The query never ends and the 10 s pause never starts. An app can thus keep views that are given up and recreated, each costing commits up to 50 ms.

**Evidence.** crates/frt-store/src/follow.rs:485-503 passes (number, opened) → crates/frt-store/src/limits.rs:186-188 needs `opened > last` → 190 overwrites `last` for all parameters.

All places: crates/frt-store/src/limits.rs:183-195

**Fix.** Remember failures per source key, or keep the first failure of the window per number. Failures of one commit can still count once.

**Test.** `GivenUp` with (1,t0)@1, (1,t0)@3, (1,t2)@5. The third must be `true`.

**At HEAD.** Still present (limits.rs, unchanged since this commit).

**Checked.** `last` has one time per number, and `add` overwrites it at each failure (limits.rs:190, unchanged today). With two values, `opened > last` is false each time.

### F-003 · Medium · Failed view creation never starts the ten second pause

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `missing-req` / `sub:frt-store` / R-03
- **Location:** `crates/frt-store/src/follow.rs:396`

**Issue.** The plan lists "creating takes more than 2 s" among the reasons that follow D6. The spec text of this commit (specs/frt_store.md section 8) also promises `Busy` for 10 s afterwards. If the first creation, or the second attempt after a give-up, fails (timeout, memory, or division by zero while the row is still there), the query ends but nothing is recorded. The app can add it again at once, and each time a table scan of up to 2 s starts.

**Evidence.** open_view fails → `Failed::With` → crates/frt-store/src/follow.rs:396-398 `source_failed`. `GivenUp::add` is only called from `lose` (496), so `is_paused` (649) stays false.

All places: crates/frt-store/src/follow.rs:396-398

**Fix.** Record failed creations that D6 names in `GivenUp` too, or correct the spec.

**Test.** Let a view fail, keep the bad row, take, and add the query again. Expect `Busy`.

**At HEAD.** Still present (crates/frt-store/src/follow.rs:420-422).

**Checked.** Only `lose` calls `GivenUp::add` (follow.rs:496). The arm for a view that could not be opened calls `source_failed` directly (follow.rs:397, today follow.rs:421).

### F-004 · Medium · The rights test checks neither hidden columns nor wrong endings

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `test-gap` / `sub:frt-store` / R-06, R-07
- **Location:** `crates/frt-store/src/live_limit_tests.rs:201`

**Issue.** The results say that 1,000 changes never deliver a hidden row or column. The loop only searches for title texts. If the store went on delivering `due` to query 2 after that column was withdrawn, the test would pass. It also accepts `Revoked` for queries 0 and 1, which are always allowed, and removes them silently. That hides finding F-001.

**Evidence.** 212 and 219-221 check only text that starts with `hidden`. 225-228 accept every `Revoked`.

All places: crates/frt-store/src/live_limit_tests.rs:201-228

**Fix.** While `due` is hidden, assert that no part of query 2 has rows. Allow `Revoked` only for query 2.

**Test.** This test with both assertions.

**At HEAD.** Still present (crates/frt-store/src/live_limit_tests.rs:310-329). The phase E results say its random runs compare rows with the rights of the app (not checked).

### F-005 · Low · Reload meeting a given-up view skips the second attempt

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `concurrency` / `sub:frt-store` / R-03
- **Location:** `crates/frt-store/src/source.rs:206`

**Issue.** A commit gives up a view between its publication and the next step of the follower. A reload that opens its reader in this window gets `ViewEvicted`, and the query ends with `Timeout` or `Invalid` at the first failure. D6 promises one automatic retry. The window is short, but grows while the follower works for other apps.

**Evidence.** follow_view → fdb `check_live` → `ViewEvicted` → crates/frt-store/src/source.rs:215 → crates/frt-store/src/follow.rs:413-415 `query.end`, before `follow` can call `lose`.

All places: crates/frt-store/src/source.rs:206-215

**Fix.** Report `ViewEvicted` from a reload as a lost source and let `lose` decide.

**Test.** Hold the follower, evict the view, run a queued reload. Expect a second snapshot.

**At HEAD.** Still present for queries with a view (`in_session` in source.rs; crates/frt-store/src/follow.rs:437-439). Lists no longer read from a view.

### F-006 · Low · Two limits claimed as tested are never reached

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `test-gap` / `sub:frt-store` / R-06, R-07
- **Location:** `crates/frt-store/src/lives.rs:281`

**Issue.** The results name `Panicked` as the only reason without a real test. `UserTooSlow` is also only checked as a constant (crates/frt-store/src/live_limit_tests.rs:498). The slow-view test has one view, and with equal limits fdb reports `TooSlow` first (fdb src/dbsp/step.rs `exceeded`). So nothing shows that an innocent view of the same app comes back. The new `Busy` after three overflowing reloads has no test either.

**Evidence.** All places: plans/store_s2_results.md, section B, exit checks; crates/frt-store/src/lives.rs:281-285

**Fix.** Add both tests, or correct the results.

**Test.** One slow and one fast view that exceed 50 ms together. The fast one gets a second snapshot.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-store`: F-003 (Failed view creation never starts the ten second pause)

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (Rights change during a reload ends a still-allowed query as revoked); F-005 (Reload meeting a given-up view skips the second attempt)
- `sub:frt-store`: F-002 (Two parameter sets that fail in turn bypass the view pause)
- `dom:testing`: F-004 (The rights test checks neither hidden columns nor wrong endings); F-006 (Two limits claimed as tested are never reached)

## 6. High-leverage tests to add

1. Property test for `GivenUp`: random failures of several parameter sets with one number. No source may be recreated twice within 60 s.
2. Rights changes while reloads are held at the reader hook. Only queries that the new grant forbids may end with `Revoked`.
3. Reload with more than 4 MiB of changes three times: `Busy`, no job or view left, other queries go on.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- A rights change shortly before the patience of a `take` ends leaves reloading queries little time before `Timeout` (crates/frt-store/src/follow.rs:521-536). This seems to follow the plan, so it is not a finding.
- No test was run.
