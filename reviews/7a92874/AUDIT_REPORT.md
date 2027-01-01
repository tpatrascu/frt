# Audit of `7a92874` · ipc implement phase D: shared-memory regions and zero-copy Arrow packing

Commit of 2026-12-25, range `7a92874^..7a92874`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 5 Medium, 3 Low

The commit adds `RegionPool` and `RegionMap` for sealed shared memory, and a packer and an unpacker for Arrow batches. The seals come before the first handle leaves the store, a region is reused only when it is empty, and the unpacker checks every `BufferRef` and validates every array completely. Slices, views and `NULL` rows are packed without hidden bytes, except below a `NULL` struct (F-004). The most important problem is F-001: the limit of 64 MiB counts what the app says it has released, not what it still holds. Nested lists, which fdb has, can be packed but not described in a message (F-003). Today F-001, F-004, F-007, F-008 and F-009 are still open. F-003 is still in the code, but the store refuses arrays in live queries and shared tables. F-002, F-005 and F-006 are fixed.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A hostile app holds more than 64 MiB by reporting a release too early | `crates/frt-ipc/src/region.rs:394` |
| F-002 | Medium | Regions that make room for others disappear without a message to the app | `crates/frt-ipc/src/region.rs:456` |
| F-003 | Medium | Nested lists can be packed, but their description does not fit the wire format | `crates/frt-ipc/src/arrow.rs:84` |
| F-004 | Medium | Values below a `NULL` struct are copied into shared memory | `crates/frt-ipc/src/arrow.rs:819` |
| F-005 | Medium | The reserve region is built while a batch waits for it | `crates/frt-ipc/src/region.rs:365` |
| F-006 | Medium | Every value is copied twice on its way into the region | `crates/frt-ipc/src/arrow.rs:274` |
| F-007 | Low | A huge number of rows ends in a panic instead of an error | `crates/frt-ipc/src/arrow.rs:1025` |
| F-008 | Low | Safe functions let the app borrow memory that the store still writes | `crates/frt-ipc/src/region.rs:775` |
| F-009 | Low | An abandoned batch leaves its bytes in the region | `crates/frt-ipc/src/region.rs:337` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc` | `crates/frt-ipc/Cargo.toml` (13)<br>`crates/frt-ipc/src/arrow.rs` (1421)<br>`crates/frt-ipc/src/lib.rs` (13)<br>`crates/frt-ipc/src/region.rs` (1100) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:deps` (low risk) | `Cargo.lock` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ipc_plan.md, section "8. D — Shared-memory regions and Arrow zero-copy", as of 7a92874^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Write `region.rs`: - **`RegionPool` (sender / store side):** - Creates `memfd` (`MFD_CLOEXEC \| MFD_ALLOW_SEALING \| MFD_NOEXEC_SEAL`), `ftruncate`, maps `PROT_READ \| PROT_WRITE, MAP_SHARED`, then seals `F_SEAL_SHRINK \| F_SEAL_GROW \| F_SEAL_FUTURE_WRITE \| F_SEAL_SEAL`. - Default region size **4 MiB**; a batch > 1 MiB gets a dedica | `sub:frt-ipc` | Partial | F-001, F-002, F-005, F-008, F-009 | Seals before any handle goes out (crates/frt-ipc/src/region.rs:188), reuse only when empty (region.rs:396-403), `retire_generation` (region.rs:425-442) and the checks of the receiver (region.rs:680-693) are right. The limit can be bypassed, dropped regions are not reported, and the reserve is built on the hot path |
| R-02 | (step 2) Define `BatchDesc`, `ColumnDesc`, `BufferRef` as in [section 5.2 of the runtime design]. | `sub:frt-ipc` | Partial | F-003 | The three types exist as in the design (crates/frt-ipc/src/arrow.rs:42-134), but the description of a nested list cannot be encoded |
| R-03 | (step 2) **Packer:** writes an Arrow `RecordBatch` (and optional `&[i64]` Z-set weights) into a `RegionPool` with 64-byte alignment per buffer. Normalizes sliced arrays to offset 0 and compacts `Utf8View`/`BinaryView` variadic buffers to live non-null rows only, so neither filtered-out rows nor bytes behind `NULL` ever enter shared memor | `sub:frt-ipc` | Partial | F-004, F-006 | Slices, `NULL` rows, views and lists are compacted correctly (arrow.rs:381-611). Children of a `NULL` struct are not (arrow.rs:809-820) |
| R-04 | (step 2) **Unpacker:** validates every `BufferRef` (`region_id` known, `offset % 64 == 0`, `offset + length <= region.len` without overflow), builds Arrow `Buffer`s with `Buffer::from_custom_allocation` backed by `Arc<MappedRegion>` (zero copy), and constructs arrays with `ArrayData::try_new` (checking lengths, offsets, UTF-8 and view bo | `sub:frt-ipc` | Met | F-007 | arrow.rs:844-1022 with region.rs:840-872. `ArrayData::try_new` checks offsets, UTF-8 and views. Only a huge number of rows is not handled |
| R-05 | Exit check: Across two processes, Arrow batches covering every `fdb` type (bool, ints, uints, floats, timestamps, `Utf8`/`Utf8View`, `Binary`/`BinaryView`, lists, nulls, slices, empty batches, weights) reconstruct with zero copies (buffer pointers lie inside the mapped region). Hidden bytes in sliced arrays or behind `NULL`s never appear anywhere in the region. Hostile app attempts to `pwrite`, `ftruncate`, `fallocate(PUNCH_HOLE)`, `mmap(PROT_WRITE)` and `mprotect(PROT_WRITE)` on a region all fail. Releasing all batches reuses the same region without creating new FDs; holding batches past 64 MiB returns `RegionFull`; retiring a generation never reuses old regions. | `sub:frt-ipc` | Partial | F-003, F-004 | The test across two processes covers flat types and `List<Int64>` (arrow.rs:1085-1102). Nested lists of fdb fail. The scan for hidden bytes covers `Utf8View`, `Utf8`, `Int64` and `List<Int64>` only (arrow.rs:1337-1346) |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 7a92874^:plans/ipc_plan.md`) | `sub:frt-ipc` | Met | — | The commit changes no plan, no spec and no results document. `ipc_results.md` comes with phase G |

## 4. Canonical findings

### F-001 · High · A hostile app holds more than 64 MiB by reporting a release too early

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/region.rs:394`

**Issue.** `total_bytes` counts what the app has not reported as released. It does not count what the app still has mapped.
1. A hostile app gets a batch above 1 MiB, which has a dedicated region of up to 64 MiB.
2. It reports the batch as released but keeps its mapping or its handle.
3. `release` drops the region and subtracts its size. The memory stays, because the app still refers to it.
4. The app asks again. Each round pins another region, and the pool always believes that it is below the limit.
The store cannot take the pages back either, because `F_SEAL_FUTURE_WRITE` also forbids punching holes. So one sandboxed app can use up the memory of the computer. The sentence in the IPC spec that a wrong report harms only the app itself (section 6.2) is not true for memory.

**Evidence.** `release` (region.rs:394-411) → `dedicated` is true → `regions.remove` → `total_bytes -= removed.size` → `Drop` of `PoolRegion` only unmaps the side of the store (region.rs:239-245). The next `begin_batch` passes the check at region.rs:353 and creates a new `memfd` (region.rs:357). I tried to refute it: no other counter for announced bytes exists in the pool, and a mapping needs no open handle, so the limit for handles does not help.

**Fix.** Do not give up a region that the app knows. Keep it in the pool, count it, and reuse it for later batches of the same rights. As an alternative, limit the bytes that were ever announced on a channel and close the channel above that.

**Test.** A child process keeps every mapping and releases each batch of 2 MiB at once, 100 times. The bytes of all regions that were ever announced must stay below a fixed limit.

**At HEAD.** Still present (crates/frt-ipc/src/region.rs:475-498). The store reaches it through crates/frt-store/src/regions.rs:156-170, and the regions of a `Lane` are dedicated too.

### F-002 · Medium · Regions that make room for others disappear without a message to the app

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/region.rs:456`

**Issue.** `reclaim_idle_to_fit` drops regions that the app already knows. Nobody learns their numbers.
1. An honest app has 16 standard regions, all announced and all released.
2. A batch of 40 MiB needs room, so the pool drops ten of them.
3. The `RegionMap` of the app still holds an `Arc<MappedRegion>` for each of the ten, so their memory stays in use.
4. New regions get new numbers. Each such cycle leaves more dead mappings in the app, without a limit.
If the batch does not fit in the end, the idle regions are gone and the caller still gets `RegionFull`.

**Evidence.** `begin_batch` (region.rs:352) → `reclaim_idle_to_fit` → `regions.remove` (region.rs:472) with no output. `finish` returns only a new region (region.rs:584). In the app, only `RegionMap::remove` (region.rs:827) ends a mapping, and it needs the number.

**Fix.** Return the numbers of dropped regions that were announced, as `release` and `retire_generation` already do.

**Test.** Announce and release 16 regions, begin a batch of 40 MiB, and check that the numbers of all dropped regions are reported.

**At HEAD.** Fixed in `5a9e716` (`take_gone` at region.rs:326 and the event `RegionGone`).

### F-003 · Medium · Nested lists can be packed, but their description does not fit the wire format

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc` / R-02, R-05
- **Location:** `crates/frt-ipc/src/arrow.rs:84`

**Issue.** The wire format allows 8 levels of nesting. Each level of a list costs two of them. fdb has arrays with up to 4 levels (`MAX_LIST_DEPTH`).
- For a column `INT[][]`, `pack_record_batch` succeeds and the batch counts as live. Then `BatchDesc::encode` fails with `TooDeep`. The caller must release the batch itself, or its memory stays occupied.
- Inside the `Bundle` of the design, a `BatchDesc` already begins at level 4. There, even a simple `INT[]` fails, so no live query can deliver an array.

**Evidence.** For a description alone: `BatchDesc` 1 → `columns` 2 → `ColumnDesc` 3 → `children` 4 → `ColumnDesc` 5 → `children` 6 → `ColumnDesc` 7 → `buffers` 8 → `BufferRef` 9, refused by `enter_depth` (crates/frt-ipc/src/wire.rs:139-141). In a bundle: `Bundle` 1 → `parts` 2 → `BundlePart` 3 → `BatchDesc` 4 → `columns` 5 → `ColumnDesc` 6 → `children` 7 → `ColumnDesc` 8 → `buffers` 9 (crates/frt-ipc-gen/fixtures/live_group.frt:42-52). The element column always has a data buffer, so this also happens for an empty batch.

**Fix.** Send the tree of columns as one flat list in a fixed order, so that depth does not grow with the type. Otherwise refuse such types before the packer writes anything.

**Test.** Pack, encode, decode and unpack lists of depth 1 to 4, each alone and inside a `Bundle`.

**At HEAD.** Still present (crates/frt-ipc/src/arrow.rs:84, same nesting in crates/frt-store/interfaces/store.frt). The store refuses live queries with an array column (crates/frt-store/src/shape.rs:48-50) and arrays in shared tables, which limits the effect.

### F-004 · Medium · Values below a `NULL` struct are copied into shared memory

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-ipc` / R-03, R-05
- **Location:** `crates/frt-ipc/src/arrow.rs:819`

**Issue.** If a row of a struct is `NULL`, the packer masks only children with a fixed width. For `Boolean`, `Utf8`, `Binary`, both view types, lists and nested structs, it writes the hidden value unchanged. Example: a struct with the field `name`, row 0 is `NULL`, and the child still contains "SECRET" with its own validity bit set. The app finds "SECRET" in the region. The comment at arrow.rs:804-805 claims the opposite, and the description of the module promises the same for the whole packer.
It is not High, because fdb has no struct type at the pinned revision. Only other callers of this public function are affected.

**Evidence.** `stage_array` for `Struct` (arrow.rs:756-766) → `stage_masked_struct_child` → `stage_array(child, sel)` copies all values that are valid in the child (arrow.rs:806) → the match masks only fixed widths and ends in `_ => {}` (arrow.rs:819).

**Fix.** Combine the validity of the parent with that of the child before staging, and pass it on to nested children. Or refuse `Struct` until somebody needs it.

**Test.** For each child type, put a secret below a `NULL` struct, pack it, and scan the whole region for it. No test contains a struct today.

**At HEAD.** Still present (crates/frt-ipc/src/arrow.rs:1532-1569).

### F-005 · Medium · The reserve region is built while a batch waits for it

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/region.rs:365`

**Issue.** The reserve exists so that no batch has to wait for new memory. But `begin_batch` itself creates it and writes to each of its 1,024 pages before it returns the writer. The first batch pays for this, and so does every later batch that takes the reserve, because the next reserve is built at once. The IPC spec gives 1.45 ms for the first write to 4 MiB. The reserve therefore moves the cost to another region but does not take it off the path. Every app with one small batch also occupies 4 MiB that nobody uses.

**Evidence.** `begin_batch` (region.rs:365-368) → `ensure_reserve` (region.rs:317) → `PoolRegion::create` with `prefault = true` (region.rs:329) → loop over all pages (region.rs:195-204).

**Fix.** Let the owner of the pool call `ensure_reserve` after it has sent the batch, when it has nothing else to do.

**Test.** Check that `begin_batch` creates at most the one region that it needs itself.

**At HEAD.** Fixed in `c3fcc81` (the call is gone). Nobody calls `ensure_reserve` today, and the IPC spec says so.

### F-006 · Medium · Every value is copied twice on its way into the region

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-ipc` / R-03
- **Location:** `crates/frt-ipc/src/arrow.rs:274`

**Issue.** The packer first builds each buffer as a `Vec<u8>` on the heap and then copies it into the region. The runtime design plans exactly one copy from the result to the region (section 6.3). It also rejects the writer of Arrow because that one "first builds the whole message on the heap, which adds a copy" (section 5.2). This packer does the same. A large batch also needs its full size a second time in the memory of the store, even if the pool then answers `RegionFull` or `TooLarge`.

**Evidence.** `pack_record_batch` stages all columns (arrow.rs:341-345) → `begin_batch` only afterwards (arrow.rs:349) → `write_into` copies each `Vec` (arrow.rs:293-305). Phase G measured 583 µs for 1 MiB with this way, above the limit of 0.5 ms in the plan, and 136 to 242 µs without it (`plans/ipc_results.md` of today, line 132).

**Fix.** Calculate the sizes first, then write straight into the slices of the `BatchWriter`.

**Test.** With a counting allocator, pack a batch of 1 MiB of numbers and check that the heap grows by much less than that.

**At HEAD.** Fixed in `c3fcc81` for all flat types. Lists and structs still take the old way (crates/frt-ipc/src/arrow.rs:511).

### F-007 · Low · A huge number of rows ends in a panic instead of an error

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc` / R-04
- **Location:** `crates/frt-ipc/src/arrow.rs:1025`

**Issue.** `last_offset_i32` and `last_offset_i64` calculate `(len + 1) * 4` and `(len + 1) * 8` without a check. With `rows = u64::MAX`, no weights and a list as the first column, the result wraps to 0 in a build without overflow checks. The length check passes, and the slice after it panics. With overflow checks, the addition panics. The description comes from the store, which the app trusts more than others, so the effect is small.

**Evidence.** `unpack_record_batch` takes `rows` unchecked if there are no weights (arrow.rs:867-871) → `unpack_column` → `last_offset_i32` (arrow.rs:957, 1024-1031). `ArrayData::try_new`, which would refuse the length, only comes later (arrow.rs:1007).

**Fix.** Use `checked_add` and `checked_mul`, and return `TooLarge`.

**Test.** Unpack descriptions with `rows` of `u64::MAX`, `u64::MAX - 1` and 2^62 for a list column, and expect an error.

**At HEAD.** Still present (crates/frt-ipc/src/arrow.rs:1771-1789).

### F-008 · Low · Safe functions let the app borrow memory that the store still writes

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/region.rs:775`

**Issue.** There are two ways to this.
- `RegionSlice::as_bytes` first forms a `&[u8]` over the whole region and then cuts it. The rest of the region is still written by the store. The plan itself calls such a slice undefined behaviour (section 2).
- `record_release` is a safe function without any connection to the arrays. An app can release a batch and still read a `StringArray` over it. The store then overwrites the memory behind a `&str`, or the offsets that Arrow no longer checks. The spec accepts that the app sees wrong data then, but this can also read outside of the buffers.

**Evidence.** region.rs:734-736 and 775-777 for the first way. `record_release` (region.rs:875-877) → `take_released` → `RegionPool::release` resets the cursor (region.rs:401), while `region_buffer` only keeps the mapping alive, not the batch (arrow.rs:846-852).

**Fix.** Build the slice from the start address and the offset of this batch only. Let `UnpackedBatch` own a guard that records the release when the last array is dropped.

**Test.** Unpack a batch, keep one column, drop the rest, and check that `take_released` is still empty.

**At HEAD.** Still present (crates/frt-ipc/src/region.rs:916 and 1016).

### F-009 · Low · An abandoned batch leaves its bytes in the region

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/src/region.rs:337`

**Issue.** The comment says that a dropped `BatchWriter` leaves the region untouched. In fact only the cursor stays where it was. What was already written remains in a standard region, and an app that knows the region can read it. It stays there until a later batch covers it. The bytes were meant for the same app, so the harm is small.

**Evidence.** `write_aligned` writes at once (region.rs:576-580). `Drop` only removes a fresh dedicated region (region.rs:627-640).

**Fix.** Write zeros from `start` to `pos` in `Drop`, or correct the comment.

**Test.** Write into an announced region, drop the writer, and scan the region for the bytes.

**At HEAD.** Still present (crates/frt-ipc/src/region.rs:374-375 and 768).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (A hostile app holds more than 64 MiB by reporting a release too early)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ipc`: F-003 (Nested lists can be packed, but their description does not fit the wire format); F-007 (A huge number of rows ends in a panic instead of an error); F-009 (An abandoned batch leaves its bytes in the region)
- `dom:security`: F-004 (Values below a `NULL` struct are copied into shared memory)
- `dom:architecture`: F-008 (Safe functions let the app borrow memory that the store still writes)

Nothing to do at HEAD: F-002, F-005, F-006

## 6. High-leverage tests to add

- A model test of `RegionPool` with random sizes, early, double and unknown releases, retirement and lack of room. It checks that no live byte changes and that every dropped region that was announced is reported.
- A random test over all types of fdb, with slices and `NULL` rows and a marker in every hidden cell. It scans the region and then compares the result after a full round trip through `encode` and `decode`.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

The memory behind F-001 was tried with a `memfd` of 64 MiB and the seals of a region. Punching a hole failed with `EPERM`. After the side of the store had unmapped and closed it, all 64 MiB stayed in use, and they were free only after the side of the app had unmapped them too.

**Not verified:**

- For F-001: I did not measure to whose memory limit the kernel counts the pinned pages. It should be the one of the store, because the store writes them first. The memory is in use in either case.
