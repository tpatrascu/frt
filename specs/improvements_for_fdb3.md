# FRT: leave all planning to fdb

**Status.** Proposed and done on 2027-01-02, see [results](#results). It needs fdb `4dbc924` or later, and `Cargo.lock` already names a later one (`c7646b8`).
**Scope.** Only `frt-store`, and one test of `frt-sim`. Nothing that is stored and no message changes. Reviewed against FRT `dfeb65f`. Continues [improvements_for_fdb2.md](improvements_for_fdb2.md).

## Summary

The store once prepared its queries again as their tables grew, because fdb kept the first plan forever. **The largest part of this workaround is already gone:** `16f2a78` removed the counting of new rows. What is left is a number, `Own::plans`, that makes all queries and statements of all apps be prepared again. It was kept for recursive queries, the only ones that fdb did not plan again when a table grew. **Since `4dbc924`, fdb does that too,** so the rest can go.

| Where the number goes up | Why | What fdb does now |
| --- | --- | --- |
| `Own::create_index` | fdb chose indexes only while preparing | Plans again before the next execution, once an index of one of the tables was created or dropped |
| `Own::finish_copy`, after joining a space | All rows of the copy are new | Plans again once a table has twice as many rows |
| `Housekeeping::clean`, after each complete cleaning | Recursive queries | The same, also for recursive queries |

**What this brings**

- **Less code,** and one rule instead of two about when a plan is too old.
- **Plans also keep up while somebody writes all the time.** Cleaning waits for a pause, so a recursive query could keep the plan for an empty table during a long import. This is finding F-002 of the [audit of `16f2a78`](../reviews/16f2a78/AUDIT_REPORT.md). fdb has already solved it, and only the test is missing.
- **No needless work.** Today each complete cleaning makes every app prepare everything again, also if no table has changed much.

It is not about speed. No query is expected to become faster.

## Change

1. **[own.rs](../crates/frt-store/src/own.rs):** remove the field `plans`, `Own::plans`, `Own::renew_plans`, and the calls in `create_index` and `finish_copy`.
2. **[housekeeping.rs](../crates/frt-store/src/housekeeping.rs):** remove the call in `clean`, and its comment.
3. **[app.rs](../crates/frt-store/src/app.rs):**
   - `Prepared` becomes `Mutex<Option<Arc<PreparedStatement>>>`, without the number.
   - `Checker` loses its field `plans`. `Checker::set_rights` only compares the rights, and no longer needs `own`.
   - Remove `plans_of_writer`.
4. **[store.rs](../crates/frt-store/src/store.rs):** remove the hidden `Store::plans`.
5. **Documents:** shorten "Plans follow the size of the tables" in [frt_store.md](frt_store.md). It still says that the store prepares queries again itself, and that fdb leaves out recursive ones. Add to [app_a2_results.md](../plans/app_a2_results.md) that joining a space no longer needs it either.

**What stays:** `is_outdated`, `Inner::forget`, `Checker::forget` and the repeated attempts. They are for statements that can no longer be used, for example after a change of rights (`RightsChanged`, `StatementInvalidated`, `IngestTargetInvalid`). That has nothing to do with the age of a plan.

## Tests

| Test | Change |
| --- | --- |
| `prepared_queries_follow_tables_that_grow` in [fdb_facts.rs](../crates/frt-sim/tests/fdb_facts.rs) | **Add a recursive query** over `tasks`. Its `PreparedStatement::plan()` must be another one after the table has grown, and it must not read more rows than the same query prepared just now. A fixed number of rows does not work here, see [below](#trial) |
| `a_new_index_is_used_before_the_next_pause` in [housekeeping_tests.rs](../crates/frt-store/src/housekeeping_tests.rs) | Wait only for the index. After the next query, compare `plan()` of the kept statement with the one from before |
| The test there that compares `old.1` and `new.1` after a new index | Compare `plan()`. The statement itself now stays the same, and only its plan is replaced |
| `statements_are_prepared_again_for_a_new_index` in the same file | Remove. It only tests the number |
| `statements_are_prepared_again_after_joining` in [joining.rs](../crates/frt-store/tests/joining.rs) | Remove. It only tests the number, and the first test covers the growth |
| `the_same_grant_changes_nothing` in [rights_tests.rs](../crates/frt-store/src/rights_tests.rs) | Only the type changes |

## Done when

- [x] `grep -rnE 'renew_plans|plans_of_writer|own\.plans' crates` finds nothing
- [x] The recursive query is in `prepared_queries_follow_tables_that_grow`, and the test passes
- [x] `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets` and all tests of `frt-store` and `frt-sim` pass. `hostile` runs alone, see [test_resources.md](../plans/test_resources.md)
- [x] `frt_store.md` no longer says that the store renews plans
- [x] F-002 of `16f2a78` is marked as resolved in [REMEDIATION_STATE.md](../reviews/REMEDIATION_STATE.md)

**If fdb ever has to go back** to a version before `4dbc924`, this change has to go back too. The recursive query in `fdb_facts.rs` would show it.

## Trial

Made on 2027-01-02 with the change above in a copy of FRT `343a8d3`, and fdb `c7646b8`. Debug builds, databases on a local ext4 disk. The copy is not part of the repository.

- **The recursive query is planned again.** It was prepared for empty tables, which then grew to 20,000 tasks. Afterwards it read as many rows as one that was prepared just then, and took as long.
- **It read all 20,000 rows, and so did the new one.** fdb chooses a hash join for this step. So a fixed limit, as the other queries of the test have, would fail although the plan is not old.
- **Tests of `frt-store`:** with the change, all passed except two that depend on time, and those that are ignored by default. **Both also fail without the change:**

| Test, run alone | With the change | Without it |
| --- | --- | --- |
| `a_long_log_does_not_wait_for_a_pause` | Passed 3 of 3 | Passed 2 of 3 |
| `no_limit_can_be_exceeded_alone` of `hostile`, where a write may take at most 800 ms | Failed 15 of 15, with 891 to 908 ms | First build: passed 9 of 9, with about 660 ms. The same code built again: failed 6 of 8, with 904 to 916 ms. A third build that behaves the same: failed 7 of 7 |

- **So the second test does not say anything about this change in a debug build.** It fails during "batches with many rows", and how long that takes differs between builds of the same code. Why was not looked into. Compare release builds before the change goes to `main`.
- **Not run:** Clippy, release builds, other crates, and the long random runs.

## Results

Done on 2027-01-02 on FRT `70375cf` with fdb `f25365a`.

- **The change is as described above.** All tests of `frt-store` and `frt-sim` pass, but some with a time limit only when they run alone.
- **The recursive query** has another plan after its table has grown, and does not read more rows than the same query prepared just then.
- **Release builds do not differ.** Both tests ran alone, in turn with and without the change:

| Test of `hostile` | With the change | Without it |
| --- | --- | --- |
| `no_limit_can_be_exceeded_alone` | Passed 3 of 3 | Passed 3 of 3 |
| `a_hostile_app_does_not_stop_another_one_in_its_space` | Passed 1 of 1 | Passed 1 of 1 |

- **Two tests failed once in debug builds while the computer was busy, and passed alone:** `a_receiver_that_never_reads_is_limited` (937 ms) and `a_hostile_app_does_not_stop_another_one_in_its_space` (a write took 1.3 s).
- **Not run:** the long random runs of `frt-sim`.
