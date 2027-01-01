# Audit of `620d5c8` · update fdb: ask for reopening at once after a failed sync

Commit of 2026-12-26, range `620d5c8^..620d5c8`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The store notices a failed sync at once in the case that the commit describes. If the extra checkpoint is itself the first sync that fails for good, an idle store does not ask to be opened again until its next write (F-001). Today the store asks fdb directly, so this is fixed.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Reopen signal is lost when the second checkpoint's own sync fails | `crates/frt-store/src/own.rs:1050` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sync` | `crates/frt-store/Cargo.toml` (3)<br>`crates/frt-store/src/own.rs` (6)<br>`crates/frt-store/src/reopen_tests.rs` (2)<br>`crates/frt-store/tests/failed_sync.rs` (458)<br>`crates/frt-sync/src/errors.rs` (2) | — |
| `sub:deps` (low risk) | `Cargo.lock` (5) | claims and pins |
| `sub:docs` (low risk) | `plans/improvements_for_fdb1_results.md` (2)<br>`specs/improvements_for_fdb1.md` (54) | claims and pins |

## 3. Requirement compliance matrix


## 4. Canonical findings

### F-001 · Low · Reopen signal is lost when the second checkpoint's own sync fails

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-store+frt-sync` / R-02
- **Location:** `crates/frt-store/src/own.rs:1050`

**Issue.** The extra `checkpoint()` only helps if the first `Io` already came from a final failed sync. On a failing disk:
1. A housekeeping step gets an ordinary `Io`, such as a page read or write error, or a failed sync of the new log.
2. The extra checkpoint then hits the first final sync failure. fdb returns that one as `Io` too, not `RecoveryRequired`.
3. `observe_fdb_error` ignores `Io`, so an idle store keeps `needs_reopening() == false` until the next batch. That is the state this commit set out to remove.

**Evidence.** `maintain` own.rs:1036-1056 → fdb `Database::checkpoint` (src/db/checkpoint.rs:326; `check()` passes because nothing has failed yet) → `Syncs::run` (src/storage/syncs.rs) sets `failed` and returns `Io` → `observe_fdb_error` own.rs:1025 matches only RecoveryRequired/Unknown/DegradedCdc → housekeeping.rs:354 `give_up` sets `clean_at` (489), so an idle store does not retry.

**Fix.** Call `checkpoint()` once more if the second call also returns `Io`, or ask fdb whether a sync has failed.

**Test.** Extend `Disk` in failed_sync.rs to a list of failures. Fail `wal.checkpoint`, then the next `data.pax` or `wal.log` sync, and expect the signal without another batch.

**At HEAD.** Fixed (own.rs:1452 uses `needs_recovery()`)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-store+frt-sync`: F-001 (Reopen signal is lost when the second checkpoint's own sync fails)

## 6. High-leverage tests to add

1. Two consecutive failures: a non-final `Io`, then a final sync failure, on an idle store.
2. `ENOSPC` from `pwrite64` during housekeeping: the store must not ask for reopening, and must recover once there is room.
3. A failed sync of a file under `cdc/`, if the store ever writes there. The harness only fails `wal.log`, `data.pax`, `wal.checkpoint` and the database directory.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The test counts and the "fails with `66196af`" claim in the spec table (nothing was run).
- How long the extra checkpoint blocks apps when `drop_index` fails with `Io`. It runs while `drop_index` holds the exclusive rights lock (own.rs, `drop_index`). I found no deadlock, but did not measure the time.
