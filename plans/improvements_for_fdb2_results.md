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
