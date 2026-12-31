# Audit of `106b6e4` · ipc implement phase E: sealed buffers and atomic staging areas

Commit of 2026-12-25, range `106b6e4^..106b6e4`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 2 Low

Buffers of apps are sealed before anything maps them, receivers check all seals, and staging areas are only read through atomic copies. The open points are a quota that ends too early (F-001) and a test that cannot fail (F-003). The planned check with `miri` was not done.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A sealed buffer no longer counts toward the limit of the app | `crates/frt-ipc/src/buffer.rs:122` |
| F-002 | Low | An app can make sealing look like a fault of the service | `crates/frt-ipc/src/buffer.rs:125` |
| F-003 | Low | The test of a staging copy compares a value with itself | `crates/frt-ipc/src/staging.rs:335` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc` | `crates/frt-ipc/src/arrow.rs` (229)<br>`crates/frt-ipc/src/buffer.rs` (631)<br>`crates/frt-ipc/src/lib.rs` (10)<br>`crates/frt-ipc/src/staging.rs` (356) | R-01, R-02, R-03, R-04 |

## 3. Requirement compliance matrix

Source: plans/ipc_plan.md, section "9. E — Sealed buffers and staging areas", as of 106b6e4^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Write `buffer.rs` following [section 7 of the spec]: - **`BufferPool` (service / broker side):** - `allocate(size)` checks per-app count and byte limits, creates `memfd` (`MFD_CLOEXEC \| MFD_ALLOW_SEALING \| MFD_NOEXEC_SEAL`), `ftruncate(size)`, seals `F_SEAL_SHRINK \| F_SEAL_GROW` (not `F_SEAL_WRITE` yet), and **does not map it**. | `sub:frt-ipc` | Met | F-001, F-002 | The buffer is not mapped before sealing (buffer.rs:86-108), `EBUSY` gives `Invalid` (125-132), and receivers check all four seals (167-174) |
| R-02 | Write `staging.rs`: - `StagingPool` (service side) creates a `memfd` sealed with `F_SEAL_SHRINK \| F_SEAL_GROW` only, kept writable in the app across edits. - `snapshot_copy()` copies the requested slice into a fresh `Vec<u8>` using word-wise relaxed atomic loads (`AtomicU64` + trailing `AtomicU8`), never forming a `&[u8]` over m | `sub:frt-ipc` | Met | — | staging.rs:38-71 and 186-200: bounds are checked and no `&[u8]` is formed over app-writable memory |
| R-03 | Exit check: Normal app fill -> unmap -> `Use` succeeds (even while the app keeps the FD open or holds a `MAP_PRIVATE` mapping) and exposes identical bytes zero-copy in the service. Keeping a `PROT_WRITE` or `PROT_READ` `MAP_SHARED` mapping makes `seal` fail with `Invalid`. After `seal`, hostile child attempts at `pwrite`, `fallocate(PUNCH_HOLE)` and `mmap(PROT_WRITE)` fail while the service's bytes stay unchanged. Broker-style forwarding to a third process passes all seal checks. Concurrent hostile writes to a staging area during `snapshot_copy()` never panic, never trigger undefined behaviour (checked with `miri` on the atomic copy helper), and always yield an immutable `Vec<u8>`. | `sub:frt-ipc` | Partial | F-003 | Seal, hostile-write and three-process tests exist (buffer.rs:377-615). There is no trace of the required `miri` check, and the immutability test cannot fail |
| R-04 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 106b6e4^:plans/ipc_plan.md`) | `sub:frt-ipc` | Partial | — | No plan or results change here, so the missing `miri` run was not disclosed in this commit. The later `ipc_results.md:77` admits it |

## 4. Canonical findings

### F-001 · Medium · A sealed buffer no longer counts toward the limit of the app

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `architecture` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/buffer.rs:122`

**Issue.** The quota is returned as soon as a buffer is sealed, while the service's `SealedBuffer` or the forwarded FD is still alive. Spec section 7 says that buffers count toward the app's memory limit.
Scenario: a service keeps the sealed buffer while it works on a call. The app repeats `NewBuffer(64 MiB)` and `Use` for 32 open calls, so 2 GiB is alive against a 64 MiB limit.

**Evidence.** `allocate`:93-96 → `seal_for_forward`:122-123 sets `total_bytes` to 0 → `allocate` succeeds again while the mapping from 176 lives.

All places: crates/frt-ipc/src/buffer.rs:122-123

**Fix.** Let `SealedBuffer` and the forwarded handle hold a quota guard that is returned on drop.

**Test.** Hold a sealed 64 MiB buffer; the next `allocate` must return `TooLarge`.

**At HEAD.** Still present (buffer.rs:122). Only tests, `frt-sim` and examples use the pool there.

### F-002 · Low · An app can make sealing look like a fault of the service

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/buffer.rs:125`

**Issue.** The app's FD is writable and `fcntl` is allowed. If the app adds `F_SEAL_SEAL` itself before `Use`, sealing fails with `EPERM`, which is reported as `Internal`. Hostile input looks like a service fault. No data is exposed.

**Evidence.** All places: buffer.rs:125-132

**Fix.** Map `EPERM` to `Invalid`.

**Test.** The child adds `F_SEAL_SEAL`, then expect `Invalid`.

**At HEAD.** Still present (buffer.rs:125)

### F-003 · Low · The test of a staging copy compares a value with itself

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-ipc` / R-03
- **Location:** `crates/frt-ipc/src/staging.rs:335`

**Issue.** The test compares an owned `Vec` with its clone, so it can never fail. It also never checks that a snapshot holds values that the writer wrote.

**Evidence.** All places: staging.rs:335-343

**Fix.** Check that each aligned word of a snapshot is one of the written patterns, and run `atomic_copy_to_vec` under `miri`.

**At HEAD.** Partly fixed (two reads with a pause in between; `miri` still not run)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:architecture`: F-001 (A sealed buffer no longer counts toward the limit of the app)
- `sub:frt-ipc`: F-002 (An app can make sealing look like a fault of the service)
- `dom:testing`: F-003 (The test of a staging copy compares a value with itself)

## 6. High-leverage tests to add

1. An app process that adds each subset of seals before `Use`: the result is `Invalid` or a fully sealed buffer.
2. Quota test with sealed buffers still held, forwarded, and failed with `EBUSY`.
3. `snapshot_copy` with `offset = usize::MAX`, zero length at the end, and a separate process that writes without atomics.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - An app may send a 64 MiB buffer or staging area that it never wrote. The service's first read could then allocate the pages and be charged for them. This depends on kernel accounting, which I did not test.
- Whether `F_SEAL_WRITE` can delay a service thread if an app pins pages. The allowed system calls probably prevent it.
