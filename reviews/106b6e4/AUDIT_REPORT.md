# Audit of `106b6e4` · ipc implement phase E: sealed buffers and atomic staging areas

Commit of 2026-12-25, range `106b6e4^..106b6e4`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 1 Low

The commit adds buffers that an app fills and a service then seals (`BufferPool`, `WritableBuffer`, `SealedBuffer`), and staging areas that stay writable and are only copied (`StagingPool`, `atomic_copy_to_vec`). It also moves a test in `arrow.rs` from `fork` to a real child process. The security rules are implemented correctly: nothing is mapped before sealing, receivers check all four seals and the size, and no `&[u8]` is formed over memory that an app can change. The limit of an app ends too early, at the moment of sealing (F-001). The required check with `miri` was not done, and the test of concurrent writes cannot fail (F-002). F-001 and F-003 are still open today, and F-002 is partly fixed.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A sealed buffer no longer counts toward the limit of the app | `crates/frt-ipc/src/buffer.rs:122` |
| F-002 | Medium | Nothing checks that the staging copy is free of data races | `crates/frt-ipc/src/staging.rs:335` |
| F-003 | Low | An app can make a failed seal look like a fault of the service | `crates/frt-ipc/src/buffer.rs:131` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc` | `crates/frt-ipc/src/arrow.rs` (229)<br>`crates/frt-ipc/src/buffer.rs` (631)<br>`crates/frt-ipc/src/lib.rs` (10)<br>`crates/frt-ipc/src/staging.rs` (356) | R-01, R-02, R-03, R-04 |

## 3. Requirement compliance matrix

Source: plans/ipc_plan.md, section "9. E — Sealed buffers and staging areas", as of 106b6e4^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Write `buffer.rs` following [section 7 of the spec]: - **`BufferPool` (service / broker side):** - `allocate(size)` checks per-app count and byte limits, creates `memfd` (`MFD_CLOEXEC \| MFD_ALLOW_SEALING \| MFD_NOEXEC_SEAL`), `ftruncate(size)`, seals `F_SEAL_SHRINK \| F_SEAL_GROW` (not `F_SEAL_WRITE` yet), and **does not map it**. | `sub:frt-ipc` | Partial | F-001, F-003 | Limits, `memfd`, seals and the missing mapping are right (crates/frt-ipc/src/buffer.rs:86-108), `EBUSY` gives `Invalid` (125-132), and receivers check seals and size (167-174, 247-257). Sealed buffers leave the limit |
| R-02 | Write `staging.rs`: - `StagingPool` (service side) creates a `memfd` sealed with `F_SEAL_SHRINK \| F_SEAL_GROW` only, kept writable in the app across edits. - `snapshot_copy()` copies the requested slice into a fresh `Vec<u8>` using word-wise relaxed atomic loads (`AtomicU64` + trailing `AtomicU8`), never forming a `&[u8]` over m | `sub:frt-ipc` | Met | — | crates/frt-ipc/src/staging.rs:131-200 checks limits and bounds, and 38-71 copies with relaxed atomic loads into an own `Vec<u8>` |
| R-03 | Exit check: Normal app fill -> unmap -> `Use` succeeds (even while the app keeps the FD open or holds a `MAP_PRIVATE` mapping) and exposes identical bytes zero-copy in the service. Keeping a `PROT_WRITE` or `PROT_READ` `MAP_SHARED` mapping makes `seal` fail with `Invalid`. After `seal`, hostile child attempts at `pwrite`, `fallocate(PUNCH_HOLE)` and `mmap(PROT_WRITE)` fail while the service's bytes stay unchanged. Broker-style forwarding to a third process passes all seal checks. Concurrent hostile writes to a staging area during `snapshot_copy()` never panic, never trigger undefined behaviour (checked with `miri` on the atomic copy helper), and always yield an immutable `Vec<u8>`. | `sub:frt-ipc` | Partial | F-002 | The cases for filling, sealing, refused mappings and three processes are tested (crates/frt-ipc/src/buffer.rs:377-615). There is no run of `miri`, and the test of the copy cannot fail |
| R-04 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 106b6e4^:plans/ipc_plan.md`) | `sub:frt-ipc` | Partial | F-002 | The commit changes no document, so it does not say that the run of `miri` is missing. The results document of `c3fcc81` (ipc implement phase G) admits it later (plans/ipc_results.md:77) |

## 4. Canonical findings

### F-001 · Medium · A sealed buffer no longer counts toward the limit of the app

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/buffer.rs:122`

**Issue.** `seal_for_forward` removes the buffer from the pool and gives the quota back before it seals. The memory stays in use: the service maps it as `SealedBuffer`, a second app may hold the forwarded handle, and the first app may keep its own descriptor. The spec says that buffers count toward the memory limit of the app.
1. An app asks for a buffer of 64 MiB, which is the whole limit, and sends `Use`.
2. The service works on the sealed buffer. `pending_bytes` is 0 again.
3. The app repeats this for all 32 open calls. 2 GiB are in use against a limit of 64 MiB.
The app can also keep its descriptors. Then the memory stays in use after the service is done, and the pool never refuses a new buffer. The quota also comes back when sealing fails with `EBUSY`, and after `discard` and `StagingPool::remove`, although the app still has its descriptor.

**Evidence.** 90-96 checks only `pending` and `total_bytes` → 122-123 removes both → 115-116 maps the buffer without a link to the pool → 90-96 accepts the next one. 139-147 and staging.rs:203-206 do the same.

**Fix.** Let `SealedBuffer` and the forwarded handle hold a guard that returns the quota when it is dropped. Also limit how many buffers one app may allocate in total while it can still hold their descriptors, or count them until the channel closes.

**Test.** Seal a buffer of 64 MiB and keep the `SealedBuffer`. The next `allocate` must return `TooLarge`, and must work again after the drop.

**At HEAD.** Still present (crates/frt-ipc/src/buffer.rs:122-123, staging.rs:263). Only tests, `frt-sim` and an example use the pools today, so fix this before the first service does.

### F-002 · Medium · Nothing checks that the staging copy is free of data races

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ipc` / R-03, R-04
- **Location:** `crates/frt-ipc/src/staging.rs:335`

**Issue.** The plan demands two checks of the copy under hostile writes, a run of `miri` on the helper and a test with concurrent writes. The first one was not done, and the commit does not say so. The second one cannot fail: it takes the returned `Vec<u8>`, clones it, and compares both. An owned `Vec<u8>` never changes, so the comparison always holds. If somebody replaced the atomic loads with an ordinary `to_vec` over the mapping, which is undefined behaviour, all tests would still pass. The test also does not check that a snapshot contains values that the writer wrote.

**Evidence.** 335-343: `snap.clone()`, then `assert_eq!(snap, before)`. The repository has no `cfg(miri)` and no script for it. 289-301 tests the helper only without other writers.

**Fix.** Run the helper under `miri` with a second thread that writes atomically, and record the result. In the concurrent test, check that each aligned word of a snapshot is one of the written patterns, and that two snapshots differ at least once.

**Test.** The run of `miri` itself. It must fail for a copy of the helper that reads through `&[u8]`.

**At HEAD.** Partly fixed in `a36bbf8`, which reads the snapshot twice with a pause (crates/frt-ipc/src/staging.rs:399-407). `miri` was never run, as plans/ipc_results.md:77 says.

### F-003 · Low · An app can make a failed seal look like a fault of the service

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/buffer.rs:131`

**Issue.** The app gets a writable descriptor and may use `fcntl`. If it adds `F_SEAL_SEAL` itself before `Use`, the kernel refuses the seals of the service with `EPERM`. The pool reports `Internal`, although the input of the app is at fault. The buffer is not read, so no data is at risk. But the log blames the service, and an app can produce such errors at will.

**Evidence.** 125 `add_seals` → `EPERM` → 131 `Err(_) => Err(Error::Internal)`. Only `EBUSY` gives `Invalid` (127-129).

**Fix.** Return `Invalid` for `EPERM` too.

**Test.** Add `F_SEAL_SEAL` to the descriptor of the app, then expect `Invalid` from `seal_for_service`.

**At HEAD.** Still present (crates/frt-ipc/src/buffer.rs:125-131).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:architecture`: F-001 (A sealed buffer no longer counts toward the limit of the app)
- `dom:testing`: F-002 (Nothing checks that the staging copy is free of data races)
- `sub:frt-ipc`: F-003 (An app can make a failed seal look like a fault of the service)

## 6. High-leverage tests to add

- A test of the quota with buffers that are sealed and still held, forwarded, refused with `EBUSY`, and discarded.
- An app process that adds each combination of seals before `Use`. The result must be `Invalid` or a completely sealed buffer.
- A child process that attacks a sealed buffer, also with `fallocate`, while the service compares the bytes before and after. Today the child tries only `pwrite` and `mmap`, and nobody reads the buffer again afterwards.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- An app can hand over a large buffer that it never wrote. From my knowledge of the kernel, the first read by the service then allocates the pages and charges them to the service instead of the app. This would make F-001 worse. I did not test the accounting.
- `F_SEAL_WRITE` can wait in the kernel for a short time if pages are pinned by somebody else. I could not confirm whether an app in the sandbox can cause this. `io_uring` and `vmsplice` are not in its list of calls.
