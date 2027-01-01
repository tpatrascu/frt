# Audit of `620d5c8` · update fdb: ask for reopening at once after a failed sync

Commit of 2026-12-26, range `620d5c8^..620d5c8`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · 1 Low

After an `Io` during maintenance, the store calls `checkpoint()` once more, because only the next write tells whether a sync has failed. This gives the host its signal at once. The new test replaces the sync functions of the C library and checks what is on disk after a power failure, so it does not depend on what the code says about itself.

The second attempt has one small gap (F-001). It no longer exists at HEAD.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | If only the second attempt meets the failed sync, the host is not told | `crates/frt-store/src/own.rs:1050` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/Cargo.toml` (3)<br>`crates/frt-store/src/own.rs` (6)<br>`crates/frt-store/src/reopen_tests.rs` (2)<br>`crates/frt-store/tests/failed_sync.rs` (458)<br>`crates/frt-sync/src/errors.rs` (2) | R-01 to R-04 |
| `sub:deps` (low risk) | `Cargo.lock` (5) | claims and pins |
| `sub:docs` (low risk) | `plans/improvements_for_fdb1_results.md` (2)<br>`specs/improvements_for_fdb1.md` (54) | R-05 |

## 3. Requirement compliance matrix

Source: the commit message and `specs/improvements_for_fdb1.md`, section 5 "A failed sync can lose later commits". No plan has a section for this change.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | After a sync that failed during housekeeping, the host gets the signal without another batch | `sub:frt-store` | Met | F-001 | crates/frt-store/src/own.rs:1037-1058, tests/failed_sync.rs:427-431 |
| R-02 | A full disk alone does not close the store | `sub:frt-store` | Met | — | `Io` is not in `observe_fdb_error` (own.rs:1021-1030). src/reopen_tests.rs covers it |
| R-03 | If the sync of a new log fails before it replaces the old one, the store goes on | `sub:frt-store` | Met | — | tests/failed_sync.rs:454-458 |
| R-04 | Every saved batch is there exactly once after a power failure, for 27 places | `sub:frt-store` | Met | — | tests/failed_sync.rs:439-452: 18 of the log, 5 of the data file, 4 of the directory. `count` compares a counter with the number of rows |
| R-05 | The documents describe the change truthfully | `sub:docs` | Met | — | specs/improvements_for_fdb1.md, "The change in the store" |

## 4. Canonical findings

### F-001 · Low · If only the second attempt meets the failed sync, the host is not told

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-store` / R-01
- **Location:** `crates/frt-store/src/own.rs:1050`

**Issue.** The second `checkpoint()` can itself be the first call whose sync fails, for example when the first `Io` came from a full disk. A checkpoint reports this as an ordinary `Io`, which `observe_fdb_error` ignores. The database accepts no more writes from then on, but `needs_reopening()` stays `false` until something writes again. The attempt also costs a complete checkpoint each time an index cannot be built because the disk is full.

**Evidence.** :801 `maintain(CreateIndex)` gives `Io` → :1051 `checkpoint()` gives `Io` because its sync fails → :1053 `observe_fdb_error` matches only `RecoveryRequired`, `CommitOutcomeUnknown` and `CommittedWithDegradedCdc`.

**Fix.** Ask fdb directly whether a sync has failed, instead of trying another write.

**Test.** Let the first call fail with a full disk and the sync of the following checkpoint with `EIO`. The signal must come without a batch.

**At HEAD.** Fixed in `6bda8c4` with `needs_recovery()` (crates/frt-store/src/own.rs:1452).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. Let two different calls fail in one run, a write with `ENOSPC` and a later sync with `EIO`, at every pair of places.

## 7. Validation results and unverified areas

This commit was audited by reading, directly by the orchestrator because it is small. It was neither built nor tested.

**Not verified:**

- The test was not run. That it fails without the change is only stated in the spec.
- The change in fdb (`51f530f`) was only looked at as far as this commit relies on it.
