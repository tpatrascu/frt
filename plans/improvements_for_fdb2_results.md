# Store and sync with fdb, part 6

## A — Dependency pair

Starting at FRT `64a2ab9`, `cargo update fdb` confirmed both `fdb` and
`fdb-query` at `aaaf375e8eb9a5eb0e42fac2c8459550326202f5` (through P5).
The two recovery fixtures use `RecoveryCause::PriorSyncFailure`. The sync
test covers both direct conversion and commit conversion. The production
matches remain exhaustive. WAL and index tests still assume pre-P6 behavior.

Checked the upstream definitions of `needs_recovery() -> bool`,
`DatabaseSize::writable_bytes: Option<u64>`, `checkpoint_with_outcome()`
and its `wal_truncated` flag, per-call `last_original_error()`, stream
cancellation, `always_buffer_logical_deltas`, lazy view budgets and all five
`MemoryLimitScope` variants. No local fdb changes are needed for A–C.

Formatting, the locked workspace check for all targets and locked Clippy
for all targets passed. The verification below uses this same lockfile.

## B — Recovery and pooled calls

Maintenance records the immediate error and checks `needs_recovery` on
I/O. The injected I/O test checks that no checkpoint record was written.
Space admission and checkpoint scheduling use the reported writable ceiling
and truncation outcome. SQL stream cancellation is checked by fdb. The
second batch remains until H. The host captures private causes before
rollback and session replacement.

- The focused reopen, housekeeping, statement, cancellation and pooled error
  tests passed (58 passed, one slow housekeeping test ignored). The same
  session reported a withheld division error, succeeded, then reported only
  the new cast failure.
- `failed_sync` passed all 18 log, five data and four directory failures.
  Each required one signal before any further submission. Both failures
  syncing a replacement log allowed continued writing without a signal.
  Process and power-loss copies passed replay in every case.
- Five further rounds of the three query cancellation and session reuse
  tests passed, including large sorts.

## C — First views and memory

The first-view interleaving starts with an uncommitted write, then opens
the view and its reader. The snapshot is empty. With buffering off the
commit returns `CdcConsumerRaced`. With it on the reader gets one row at
the commit timestamp and nothing more. A new store has no views. A real
host view remains inaccessible to app SQL.

Each app keeps its 64 MiB pool. Views share a 256 MiB ceiling by default,
independent of query execution memory. With the shared ceiling set to
64 MiB, 32 users each kept a view of one visible title open at the same
time. After the snapshots, fdb reported 4,243,712 bytes in use, 132,616
bytes in the fullest user pool and zero evictions. All 32 received the
subsequent insert as a delta. This small workload checks accounting.
Tuning for 1 and 16 apps with 20 queries each remains for S2 F.

All five allocation scopes were exercised. Global pressure returns
`Busy`. An individual statement, view or user pool exceeding its own limit
returns `TooLarge`. The two memory twins use the same visible rows and
different hidden users, allocations and global limits (64 and 80 MiB).
Both got only `Busy` for the query and `Ended(Busy)` for the live query.
After releasing pressure the same calls returned the expected aggregate
and snapshot.

The writer still allows three retries. Injecting three races then four
gave seven races and six retries, including a final refused commit.
The live simulator checks counters even on failure. It submits actual
app inserts during view opening alongside direct host SQL. The separate
600-write host SQL test passed.

### Verification on the locked pair

- Formatting, workspace check and Clippy passed for all targets.
- Store library tests passed (173 passed, one slow housekeeping test
  ignored), as did all 29 sync injections, both idle checks including the
  minute-long check, and the release memory and store equivalence tests.
- The fdb facts passed (11 passed, timing benchmark ignored). All 117 sync
  library tests passed in both debug and release builds.
- Release simulations starting at seed 1 passed 500 app runs,
  100 statement runs, 300 twin runs and 20 FDB crash runs. The debug twin
  test also passed.
- The release live simulation passed 10,000 runs in 12 concurrent processes.
  The seed ranges cover 10001 through 20000 exactly once, including close
  regression seed 10129. Across 400,000 steps there were 473,229 commits,
  including 76,011 app submissions, with **zero writer races and zero
  retries**. The simulator compared 190,134 bundles against fresh queries.
- Three release hostile tests passed on the first run. In two runs under
  load, `no_limit_can_be_exceeded_alone` missed the expected successful
  large sort. The unchanged test passed in isolation after the other
  workloads finished. Its one-second observation window can end before
  the two-second query deadline.
- One overlapping simulator build lost its store library during linking.
  The succeeding locked build supplied the release binary for the runs above.

The later phases and their performance targets remain open. No P6 files
or phase J benchmark data are part of these results.
