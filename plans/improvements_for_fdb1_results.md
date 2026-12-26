# Results for the store with fdb part 5

The [implementation plan](improvements_for_fdb1_plan.md) records the phase A upgrade and its [verification](improvements_for_fdb1_plan.md#8-verification).

## B — Decide once when to reopen

**Implemented** on 2026-12-26 against FRT `76005f5` and fdb `312142a`. All database tests used fresh temporary directories.

The [sync error conversions](../crates/frt-sync/src/errors.rs) preserve `RecoveryRequired` for ordinary calls and commits. [Own](../crates/frt-store/src/own.rs) keeps the first reason in a `OnceLock` for the lifetime of the open store. A save in progress sets only the temporary `doubtful` guard. Finishing that save cannot clear a request from another thread.

The host can read `Store::needs_reopening()` and `Store::reopen_reason()`. The reason can contain private data. Waiting and new batches get `Closed`. The first request wakes the [writer](../crates/frt-store/src/writer.rs), which finishes its current job, releases waiting jobs and calls the optional `Settings::on_reopen` once with no store locks held by that thread. The callback should only signal the host. It can run after the caller receives the batch result. No polling or extra thread is needed.

### What the tests showed

| Case | Observed behavior |
| --- | --- |
| Ordinary I/O, write conflict, cancellation and database size limit | Both sync conversions preserve the existing device or full error. A simulated device failure leaves the writer usable |
| Recovery required during batch preparation or writing | The host retains the reason. The batch gets `Closed`, reads still work and the same number succeeds after reopen |
| Unknown outcome before or after a real commit | Waiting and new batches get `Closed`. Replaying the same numbered changes after reopening applies each once |
| Panic before saving or inside the save | The first ends one batch with `Internal`. The second closes the writer and records the panic |
| Simultaneous recovery and unknown outcome | Two threads report failures to the same store. One reason persists and the idle writer signals once |
| Normal save paused before commit | No signal. When another thread reports failure, the in-flight save still succeeds and the request survives |
| CDC append fails after publication | Both the batch and the role change succeed. The batch returns the actual commit version. A fresh open sees the row, outbox entry or role and no degradation |

The [store tests](../crates/frt-store/src/write_tests.rs) inject sync failures through the write hook and exercise concurrent decisions directly. The CDC test enables capture, temporarily moves only the test database's `cdc` directory and restores it before reopening. This causes a real append failure while the write-ahead log remains available for repair.

### Checks

Cargo used the local dependency cache with `--offline`.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed |
| `cargo check --locked --workspace --all-targets` | Passed |
| `cargo clippy --locked -p frt-store -p frt-sync --all-targets` | No warnings |
| `cargo test --locked --release -p frt-sync --lib` | 116 passed |
| `cargo test --locked -p frt-store --no-fail-fast -- --test-threads=3` | 133 unit tests and 5 integration tests passed. Six ignored by default |
| `cargo test --locked -p frt-store --test idle -- --ignored --test-threads=1` | The one-minute idle test passed separately. Five other ignored tests remain unrun |
| `cargo test --locked -p frt-app --features in-process-store --test in_process` | 16 passed |

An earlier store run could not start the idle and memory binaries during a concurrent rebuild (`Permission denied`). Both ran and passed in the full rerun.

### Remaining work

Phase C still needs to cover temporary writes and rollback in user sessions, errors from individual maintenance operations, and fault injection across host operations. The shared host statement helper, space creation and the writer queue already use the decision. An unrestricted job can still hide an error in its return value. Phase D connects the signal to the host and broker for automatic restart.
