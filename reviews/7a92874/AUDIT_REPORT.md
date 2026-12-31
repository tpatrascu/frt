# Audit of `7a92874` · ipc implement phase D: shared-memory regions and zero-copy Arrow packing

Commit of 2026-12-25, range `7a92874^..7a92874`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 4 Medium, 3 Low

Regions are sealed before they are handed out and are reused only when empty, and the import checks every descriptor. Slices, views and `NULL` rows are packed without leaking hidden bytes, except below a `NULL` struct (F-005).

The limit of 64 MiB for each app counts what the app says it has released, not what it still holds, so a hostile app can pin more memory (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A hostile app can hold more than 64 MiB by reporting a release too early | `crates/frt-ipc/src/region.rs:394` |
| F-002 | Medium | Regions that are dropped to make room are not reported to the app | `crates/frt-ipc/src/region.rs:456` |
| F-003 | Medium | Columns with lists exceed the depth of the wire format | `crates/frt-ipc/src/arrow.rs:84` |
| F-004 | Medium | The reserve region is created while a batch waits for it | `crates/frt-ipc/src/region.rs:365` |
| F-005 | Medium | Texts below a `NULL` struct are copied into shared memory | `crates/frt-ipc/src/arrow.rs:785` |
| F-006 | Low | A huge number of rows ends in a panic instead of an error | `crates/frt-ipc/src/arrow.rs:1024` |
| F-007 | Low | A slice covers memory that the store still writes | `crates/frt-ipc/src/region.rs:775` |
| F-008 | Low | An abandoned batch leaves its bytes readable | `crates/frt-ipc/src/region.rs:337` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc` | `crates/frt-ipc/Cargo.toml` (13)<br>`crates/frt-ipc/src/arrow.rs` (1421)<br>`crates/frt-ipc/src/lib.rs` (13)<br>`crates/frt-ipc/src/region.rs` (1100) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:deps` (low risk) | `Cargo.lock` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ipc_plan.md, section "8. D — Shared-memory regions and Arrow zero-copy", as of 7a92874^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Write `region.rs`: - **`RegionPool` (sender / store side):** - Creates `memfd` (`MFD_CLOEXEC \| MFD_ALLOW_SEALING \| MFD_NOEXEC_SEAL`), `ftruncate`, maps `PROT_READ \| PROT_WRITE, MAP_SHARED`, then seals `F_SEAL_SHRINK \| F_SEAL_GROW \| F_SEAL_FUTURE_WRITE \| F_SEAL_SEAL`. - Default region size **4 MiB**; a batch > 1 MiB gets a dedica | `sub:frt-ipc` | Partial | F-001, F-002, F-004 | Seals are applied before any FD is handed out (region.rs:188), a region is reused only when empty (396-402), and `retire_generation` works (425-442). The 64 MiB cap can be bypassed, evictions are silent, and the reserve is built on the hot path |
| R-02 | (step 2) Define `BatchDesc`, `ColumnDesc`, `BufferRef` as in [section 5.2 of the runtime design]. | `sub:frt-ipc` | Partial | F-003 | The types are defined (arrow.rs:42-134), but descriptors for nested lists cannot be encoded |
| R-03 | (step 2) **Packer:** writes an Arrow `RecordBatch` (and optional `&[i64]` Z-set weights) into a `RegionPool` with 64-byte alignment per buffer. Normalizes sliced arrays to offset 0 and compacts `Utf8View`/`BinaryView` variadic buffers to live non-null rows only, so neither filtered-out rows nor bytes behind `NULL` ever enter shared memor | `sub:frt-ipc` | Partial | F-005 | Slices, NULLs, view compaction and NULL list rows are correct (arrow.rs:381-611). Struct children leak |
| R-04 | (step 2) **Unpacker:** validates every `BufferRef` (`region_id` known, `offset % 64 == 0`, `offset + length <= region.len` without overflow), builds Arrow `Buffer`s with `Buffer::from_custom_allocation` backed by `Arc<MappedRegion>` (zero copy), and constructs arrays with `ArrayData::try_new` (checking lengths, offsets, UTF-8 and view bo | `sub:frt-ipc` | Met | F-006 | arrow.rs:844-1022; `ArrayData::try_new` validates fully; overflow in the list path |
| R-05 | Exit check: Across two processes, Arrow batches covering every `fdb` type (bool, ints, uints, floats, timestamps, `Utf8`/`Utf8View`, `Binary`/`BinaryView`, lists, nulls, slices, empty batches, weights) reconstruct with zero copies (buffer pointers lie inside the mapped region). Hidden bytes in sliced arrays or behind `NULL`s never appear anywhere in the region. Hostile app attempts to `pwrite`, `ftruncate`, `fallocate(PUNCH_HOLE)`, `mmap(PROT_WRITE)` and `mprotect(PROT_WRITE)` on a region all fail. Releasing all batches reuses the same region without creating new FDs; holding batches past 64 MiB returns `RegionFull`; retiring a generation never reuses old regions. | `sub:frt-ipc` | Partial | F-003, F-005 | Lists are tested only as `List<Int64>` (arrow.rs:1097-1101), without nested lists or lists of text. The slice/NULL leak test does not cover Boolean, Binary, BinaryView or Struct |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 7a92874^:plans/ipc_plan.md`) | `sub:frt-ipc` | Met | — | No plan, spec or results change in this commit. The later `ipc_results.md:62` says "every fdb Arrow type", which is wrong for nested lists |

## 4. Canonical findings

### F-001 · High · A hostile app can hold more than 64 MiB by reporting a release too early

- **Severity / Confidence / Category / Slice / Req:** High / medium / `security` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/region.rs:394`

**Issue.** The cap counts what the app reports as released, not what it still maps.
Scenario: a hostile app receives a 60 MiB snapshot in a dedicated region, reports the batch as released, but keeps its mapping. `total_bytes` falls to 0. It asks again, and each round pins another 60 MiB. Spec 6.2 ("a wrong report harms only the app itself") is therefore false.

**Evidence.** `release` removes the region → `total_bytes -= removed.size` (411) → store `munmap` (239-245) → the app's mapping keeps the memfd alive → `begin_batch` check at 353 passes. The store cannot punch the pages out, because `F_SEAL_FUTURE_WRITE` forbids it.

All places: crates/frt-ipc/src/region.rs:394-416

**Fix.** Reuse announced dedicated regions instead of destroying them, or limit announced bytes over the life of the channel and close it above that.

**Test.** A child keeps every mapping and releases at once; bytes ever announced must stay bounded.

**At HEAD.** Still present (region.rs:475-498, reached from frt-store/src/regions.rs:165-179)

**Checked.** The path was traced in the code. That the kernel charges the pages to the store was not measured.

### F-002 · Medium · Regions that are dropped to make room are not reported to the app

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/region.rs:456`

**Issue.** `reclaim_idle_to_fit` drops announced regions, but neither `begin_batch`, `finish` nor `PackedBatch` reports their IDs.
Scenario: an honest app has 16 announced standard regions, all released. A 40 MiB batch evicts about 10 of them. The app's `RegionMap` still maps them, so it holds over 100 MiB while the pool counts at most 64. Each such cycle leaks more. If the batch still does not fit, idle regions are lost and `RegionFull` is returned anyway.

**Evidence.** `begin_batch`:352 → 472 `regions.remove` → no output; the app's `Arc<MappedRegion>` goes only through `RegionMap::remove` (827).

All places: region.rs:456-479, called at 352

**Fix.** Return the evicted IDs.

**Test.** Evict announced regions and assert that their IDs are reported.

**At HEAD.** Fixed (`take_gone`, region.rs:325)

### F-003 · Medium · Columns with lists exceed the depth of the wire format

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc` / R-02, R-05
- **Location:** `crates/frt-ipc/src/arrow.rs:84`

**Issue.** Each list level costs two of the 8 wire levels (`wire.rs` `MAX_DEPTH`). fdb allows lists up to depth 4.
Scenario: an `int[][]` column packs successfully, then `desc.encode` returns `TooDeep`. The batch is already live and must be released by the caller. Inside `Bundle → parts → BundlePart → BatchDesc` (frt-ipc-gen/fixtures/live_group.frt:39-51), even a plain `int[]` fails.
Trace for a bare `BatchDesc`: record 1, columns 2, ColumnDesc 3, children 4, ColumnDesc 5, children 6, ColumnDesc 7, buffers 8, BufferRef 9 → `enter_depth` error.

**Evidence.** All places: arrow.rs:84-91, 115-122

**Fix.** Send the column tree flat in pre-order, or refuse such types before packing.

**Test.** Pack, encode and decode every fdb type at list depth 1 to 4, also inside a `Bundle`.

**At HEAD.** Still present (arrow.rs:84; same nesting in frt-store/interfaces/store.frt). Shared tables and the app macros refuse arrays, which limits reach.

### F-004 · Medium · The reserve region is created while a batch waits for it

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/region.rs:365`

**Issue.** `begin_batch` itself creates and prefaults the 4 MiB reserve before it returns the writer. The first batch, and every batch that promotes the reserve, pays the cost that the reserve should avoid (1.45 ms in spec 6.3).

**Evidence.** `begin_batch` → `ensure_reserve`:317 → `create(.., prefault = true)`:329.

All places: region.rs:365-368, 195-204

**Fix.** Prepare the reserve after the reply, when idle.

**Test.** Assert that `begin_batch` creates no region while an active one has room.

**At HEAD.** Fixed (the call is gone; `ensure_reserve` now has no caller)

### F-005 · Medium · Texts below a `NULL` struct are copied into shared memory

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-ipc` / R-03
- **Location:** `crates/frt-ipc/src/arrow.rs:785`

**Issue.** Under a NULL struct row, only fixed-width children are masked. Boolean, Utf8, Binary, view, List and nested Struct children are written unmasked, although lines 804-805 claim otherwise.
Scenario: `Struct{name: Utf8}` with row 0 NULL and child value "SECRET", whose own validity bit is set → "SECRET" is in the region.

**Evidence.** `stage_array`:756-766 → `stage_masked_struct_child` → `stage_array(child)`:806 copies it → no mask.
fdb produces no Struct at the pinned revision, so only other callers of this public function are affected.

All places: arrow.rs:785-822 (`_ => {}` at 819)

**Fix.** Merge the parent's validity into the child before staging, or refuse Struct.

**Test.** Scan the region for a secret under a NULL struct, for each child type.

**At HEAD.** Still present (arrow.rs:1532-1569)

### F-006 · Low · A huge number of rows ends in a panic instead of an error

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc` / R-04
- **Location:** `crates/frt-ipc/src/arrow.rs:1024`

**Issue.** `(len + 1) * 4` is unchecked. With `rows = u64::MAX`, no weights and a List column, `need` wraps to 0 and the slice panics instead of returning an error (in debug builds, the addition panics). The descriptor comes from the store, so exposure is small.

**Evidence.** All places: arrow.rs:1024-1042

**Fix.** `checked_add` and `checked_mul`.

**Test.** Huge `rows` values with a List schema.

**At HEAD.** Still present (arrow.rs:1771-1789)

### F-007 · Low · A slice covers memory that the store still writes

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/region.rs:775`

**Issue.** `RegionSlice::as_bytes` first forms a `&[u8]` over the whole region, including the tail that the store still writes. The plan calls this undefined behaviour. `record_release` is also safe to call while Arrow arrays over the batch are alive; the store can then overwrite memory behind a `&str`.

**Evidence.** All places: region.rs:775-777, 875

**Fix.** Build the slice from `base + offset` only, and tie the release to dropping the batch.

**Test.** Releasing a batch that is still borrowed must be impossible or deferred.

**At HEAD.** Still present (region.rs:875, 916, 1016)

### F-008 · Low · An abandoned batch leaves its bytes readable

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc` / —
- **Location:** `crates/frt-ipc/src/region.rs:337`

**Issue.** The comment says that a dropped `BatchWriter` leaves the region untouched. In a shared, announced region, bytes already written stay readable by the app until they are overwritten.

**Evidence.** All places: region.rs:337-338, 627-640

**Fix.** Zero `[start, pos)` on drop.

**Test.** Write, drop, scan the region.

**At HEAD.** Still present (region.rs:374, 771)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (A hostile app can hold more than 64 MiB by reporting a release too early)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ipc`: F-002 (Regions that are dropped to make room are not reported to the app); F-003 (Columns with lists exceed the depth of the wire format); F-006 (A huge number of rows ends in a panic instead of an error); F-008 (An abandoned batch leaves its bytes readable)
- `dom:concurrency-perf`: F-004 (The reserve region is created while a batch waits for it)
- `dom:security`: F-005 (Texts below a `NULL` struct are copied into shared memory)
- `dom:architecture`: F-007 (A slice covers memory that the store still writes)

## 6. High-leverage tests to add

1. Model test of `RegionPool` with random batch sizes, duplicate, unknown and early releases, retirement and eviction. Check that no live byte changes and that every dropped announced ID is reported.
2. Property test over all fdb types, slices and NULL masks, with a sentinel in every hidden cell: scan the region, then compare the round trip.
3. Mutated `BatchDesc` values (rows, lengths, null counts, children) must return an error and never panic.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - For A: that the kernel charges the pinned pages to the store's cgroup, because the store touches them first. Not measured.
