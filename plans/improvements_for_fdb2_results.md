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
