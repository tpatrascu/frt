# Audit of `f9bf045` · ipc implement phase A: wire format, framing, handles and socket transport

Commit of 2026-12-25, range `f9bf045^..f9bf045`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 5 Low

The commit adds the crate `frt-ipc` with the wire format, the 16 byte frame header, typed handles and the socket transport. Encoding, decoding, depth, header checks and the exact use of handles work as planned. I found no error path that leaks a handle.
Two defects matter most. If a peer closes its socket while it has unread frames, the receiver reports `Closed` and never reads what the peer sent last (F-001). The promised memory limit of six times the input does not hold for the decoder, and the test cannot notice this (F-002).
The other findings are small gaps in the checks of handles (F-003, F-004, F-005), in one test (F-006) and in the dependencies (F-007). F-001 to F-006 are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The last frames of a peer are lost if it closes with unread data | `crates/frt-ipc/src/socket.rs:498` |
| F-002 | Medium | One message can reserve far more than six times its size | `crates/frt-ipc/src/wire.rs:536` |
| F-003 | Low | The size of shared memory is read before its seals are checked | `crates/frt-ipc/src/handle.rs:279` |
| F-004 | Low | A read-only region is accepted as a writable staging area | `crates/frt-ipc/src/handle.rs:397` |
| F-005 | Low | `send_raw` ignores that a socket must not send handles | `crates/frt-ipc/src/socket.rs:343` |
| F-006 | Low | The test of the app to app pair passes without its two settings | `crates/frt-ipc/src/socket.rs:737` |
| F-007 | Low | `blake3` and the feature `arrow` are missing without a note | `crates/frt-ipc/Cargo.toml:8` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc+glue` | `crates/frt-ipc/Cargo.toml` (9)<br>`crates/frt-ipc/src/frame.rs` (579)<br>`crates/frt-ipc/src/handle.rs` (575)<br>`crates/frt-ipc/src/lib.rs` (24)<br>`crates/frt-ipc/src/socket.rs` (750)<br>`crates/frt-ipc/src/wire.rs` (934)<br>`crates/frt-ipc/tests/wire_alloc.rs` (199)<br>`Cargo.toml` (2) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13 |
| `sub:deps` (low risk) | `Cargo.lock` (7) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ipc_plan.md, section "5. A — Wire format, framing and `SOCK_SEQPACKET` transport", as of f9bf045^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Create `crates/frt-ipc` and add it to the workspace. Dependencies: `libc`, `blake3`, and optional `arrow-array`, `arrow-buffer`, `arrow-data`, `arrow-schema` under `feature = "arrow"`. | `sub:frt-ipc+glue` | Partial | F-007 | The crate is in the workspace (Cargo.toml:3). crates/frt-ipc/Cargo.toml:8-9 lists only `libc`. `blake3` and the feature `arrow` are missing. |
| R-02 | (step 2) Fixed-size little-endian primitives: `bool` (`0` or `1` only), `u8`, `u16`, `u32`, `u64`, `i32`, `i64`, `f32`, `f64`, fixed `bytes<N>` (such as `bytes32`). | `sub:frt-ipc+glue` | Met | — | crates/frt-ipc/src/wire.rs:147-188 (encoder), 379-427 (decoder) |
| R-03 | (step 2) Length-prefixed `text` (validated UTF-8), `bytes`, `[T]`, `T?` (1-byte tag `0`/`1`), `record` (`u32` byte length + fields, zero bytes left over), `A \| B` union (`u16` case + `record`), and `handle<kind>` (`u8` handle index). | `sub:frt-ipc+glue` | Met | — | crates/frt-ipc/src/wire.rs:190-299 (encoder), 429-547 (decoder) |
| R-04 | (step 2) Never allocate from an untrusted length: every list checks `count <= remaining / min_encoded_size` before `Vec::with_capacity`. | `sub:frt-ipc+glue` | Met | — | crates/frt-ipc/src/wire.rs:531-536 checks the count before it reserves. The size in memory is a separate matter, see R-12. |
| R-05 | (step 2) Track nesting depth in `Decoder` (incremented on entering `record`, `[T]`, `T?` or union) and fail with `Malformed::TooDeep` above **8**. | `sub:frt-ipc+glue` | Met | — | crates/frt-ipc/src/wire.rs:370-377, used by record, union, option and list (461, 483, 506, 530) |
| R-06 | (step 2) Track handle consumption in `Decoder`: each received handle must be claimed **exactly once** and match its declared kind; unconsumed or duplicate handle indices fail decode. | `sub:frt-ipc+glue` | Partial | F-004 | Exactly one use in order: crates/frt-ipc/src/wire.rs:315-343. The check of the kind is too weak: crates/frt-ipc/src/handle.rs:395-398, 488-500 |
| R-07 | Write `frame.rs`: - Exact 16-byte header encode/decode checking `version == 1`, valid `kind`, `reserved == 0`, valid `flags` for `kind` (`END`, `ERROR`, `CANCELLED` only on `Reply`; `ERROR` and `CANCELLED` require `END` and are mutually exclusive), `call == 0` for `Hello`/`Event` and `> 0` otherwise, `credit == 0` except on `Cal | `sub:frt-ipc+glue` | Met | — | crates/frt-ipc/src/frame.rs:274-413. The errors at 70-81 match crates/frt-store/src/answer.rs:7-24. |
| R-08 | Write `handle.rs`: typed wrappers (`RegionFd`, `BufferFd`, `StagingFd`, `ChannelFd`, `FileFd`) over `OwnedFd` with validation (`fstat` type & size, `F_GET_SEALS`). Never call `getsockopt` on the app side. | `sub:frt-ipc+glue` | Partial | F-003 | All five wrappers check type, size and seals (crates/frt-ipc/src/handle.rs:275-505) and never call `getsockopt`, but the order of the checks is wrong |
| R-09 | (step 5) `ChannelPair::service_to_app()`, `app_to_app()` and `service_to_service()`, creating `SOCK_SEQPACKET \| SOCK_CLOEXEC \| SOCK_NONBLOCK` pairs and configuring `SO_PASSRIGHTS = 0` and `SO_SNDBUF = 128 KiB` (app-to-app) before handing endpoints out. | `sub:frt-ipc+glue` | Met | F-006 | crates/frt-ipc/src/socket.rs:153-221. The test for the app to app pair is weak. |
| R-10 | (step 5) `send_frame`: uses `sendto(..., MSG_NOSIGNAL, NULL, 0)` whenever `handles.is_empty()` (mandatory for apps), and `sendmsg(..., MSG_NOSIGNAL)` with `SCM_RIGHTS` only when handles are attached (services only). Refuses empty (0-byte) or >64 KiB frames. | `sub:frt-ipc+glue` | Partial | F-005 | `send_frame` follows the plan (crates/frt-ipc/src/socket.rs:307-338). The public `send_raw` skips the rule that only services send handles (343-359). |
| R-11 | (step 5) `recv_frame`: uses `recvmsg` with `MSG_CMSG_CLOEXEC` into a fixed 64 KiB buffer + `CMSG_SPACE(16 * sizeof(int))`. Always extracts every received FD into `Vec<OwnedFd>` *before* checking `MSG_TRUNC`, `MSG_CTRUNC`, `n == 0` or header validity, so error paths drop and close all FDs automatically. | `sub:frt-ipc+glue` | Met | — | crates/frt-ipc/src/socket.rs:484-546 wraps every handle before any other check |
| R-12 | Exit check: Every wire type round-trips cleanly. Random and single-byte-mutated inputs never panic, never allocate more than 6× the input length (checked with a counting allocator), and every accepted input re-encodes to the same bytes. Depth 8 succeeds and depth 9 fails. `SO_PASSRIGHTS = 0` blocks app-to-service FD passing (`EPERM`) while service-to-app FD passing succeeds. `MSG_CTRUNC`, `MSG_TRUNC`, 0-byte sends and bad headers leak zero FDs. | `sub:frt-ipc+glue` | Partial | F-002 | Round trips, depth of records, `SO_PASSRIGHTS` and leaks are tested. The limit of six times the input does not hold for all types. |
| R-13 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show f9bf045^:plans/ipc_plan.md`) | `sub:frt-ipc+glue` | Partial | — | The commit contains no results document, although the plan names `ipc_results.md`. It does not change the plan or the specs, so it hides nothing there. |

## 4. Canonical findings

### F-001 · Medium · The last frames of a peer are lost if it closes with unread data

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc+glue` / -
- **Location:** `crates/frt-ipc/src/socket.rs:498`

**Issue.** `recv_into_with_max_handles` turns `ECONNRESET` into `RecvBorrow::Closed`. On Linux, this error does not mean that the queue is empty. The kernel reports it once if the peer closed its socket while frames in the queue of the peer were still unread. The frames that the peer sent before are still waiting behind the error.
1. An app sends a call, and the service answers it.
2. Before the service reads again, the app sends a `Cancel`, a `Credit` or another call.
3. The service closes the channel with this frame unread.
4. The next `recvmsg` of the app returns `ECONNRESET`, and the app gets `Closed`. It never reads the reply.
The other direction has the same problem. An app that sends a last call and exits with an unread event loses that call.

**Evidence.** `recvmsg` fails at crates/frt-ipc/src/socket.rs:492, line 498 maps `ECONNRESET` to `Ok(RecvBorrow::Closed)`, and `recv_frame` passes this on at 465. Section 2 of plans/ipc_plan.md demands that event loops read until `EAGAIN` or `0`, "or the peer's last reply is lost". The test for closed sockets (socket.rs:614) never closes an endpoint with unread frames.

**Fix.** After `ECONNRESET`, call `recvmsg` again. The kernel reports the error only once, so the waiting frames follow, and then 0 bytes.

**Test.** With `service_to_app()`, the app sends a frame that the service does not read. The service sends a reply and drops its socket. The app must receive the reply first and `Closed` after it. Repeat this in the other direction.

**At HEAD.** Still present (crates/frt-ipc/src/socket.rs:504). Both loops stop reading and close the channel (crates/frt-ipc/src/loop.rs:861 and 1754).

### F-002 · Medium · One message can reserve far more than six times its size

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-ipc+glue` / R-12
- **Location:** `crates/frt-ipc/src/wire.rs:536`

**Issue.** `read_list` compares the count with the encoded size of an element, but then reserves `count` elements in memory. Several inputs break the limit of six times the input:
- An element of `[text?]` needs 1 byte on the wire and 24 bytes in memory. A payload of 64 KiB reserves about 1.5 MB.
- Lists inside lists add up, because each level can claim all remaining bytes again. Eight levels of `[[...]]` reserve up to 48 times the input.
- The type `WireSample` of the own test breaks the limit too. Take 1,000 bytes with empty `text` and `raw`, no `opt` and a count of 233 for `items`. The list reserves 5,592 bytes. The first string then takes the remaining 928 bytes, so 6,520 bytes are in use. Only the second string fails.
The size of a message limits the damage, so this is amplification and not exhaustion. But the exit check of the phase is not met.

**Evidence.** The check is at crates/frt-ipc/src/wire.rs:533, and the reservation at 536. crates/frt-ipc/tests/wire_alloc.rs:143 asserts the limit, but its valid sample has only three items, random inputs are shorter than 128 bytes (195), and no case has a list of options or nested lists.

**Fix.** Reserve at first at most as many bytes as the input has left, and let the list grow while elements really arrive. For lists of optional values, also state a limit for each type or count all reserved bytes in the `Decoder`.

**Test.** Run the counting allocator on `[text?]`, `[[text]]` and the input above, each also with 64 KiB.

**At HEAD.** Still present (crates/frt-ipc/src/wire.rs:547).

### F-003 · Low · The size of shared memory is read before its seals are checked

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-ipc+glue` / R-08
- **Location:** `crates/frt-ipc/src/handle.rs:279`

**Issue.** `RegionFd::from_received` first reads the size and then the seals. Until the seals are set, the sender can still change the size.
1. The sender keeps its own copy of the handle and sends an unsealed file of 64 MiB.
2. The receiver reads the size: 64 MiB.
3. The sender shrinks the file to 0 and adds all four seals.
4. The receiver checks the seals, and they are correct.
`size()` now says 64 MiB for an empty file. Whoever maps and reads this size dies with SIGBUS. `BufferFd` and `StagingFd` have the same order. Apps cannot send handles, so only a faulty or compromised service can do this.

**Evidence.** crates/frt-ipc/src/handle.rs:279 calls `check_reg_size`, and 280 calls `check_seals`. The same order is at 348-349 and 396-397.

**Fix.** Check the seals first. With `F_SEAL_SHRINK` and `F_SEAL_GROW` in place, the size that is read afterwards is final.

**Test.** A second thread shrinks and seals the file while `from_received` runs in a loop. Every accepted handle must report the size that `fstat` gives afterwards.

**At HEAD.** Still present (same lines). `MappedRegion::map` checks the seals again, but uses the old size (crates/frt-ipc/src/region.rs:821-848).

### F-004 · Low · A read-only region is accepted as a writable staging area

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc+glue` / R-06
- **Location:** `crates/frt-ipc/src/handle.rs:397`

**Issue.** Each wrapper checks only the seals that must be there, and never those that must not be there. So `StagingFd` accepts a region with `F_SEAL_FUTURE_WRITE` and a buffer with `F_SEAL_WRITE`, although nobody can map them for writing. `FileFd` accepts every memory file. If a service mixes up two handles, decoding succeeds, and the mistake appears only later in `mmap`.

**Evidence.** `STAGING_REQUIRED_SEALS` is `F_SEAL_SHRINK | F_SEAL_GROW` (crates/frt-ipc/src/handle.rs:37), which is a subset of `REGION_REQUIRED_SEALS` (26-27). `check_seals` (233-239) only tests whether all required seals are present. `FileFd::from_received` (488-500) only tests for a regular file.

**Fix.** Let `StagingFd` refuse `F_SEAL_WRITE` and `F_SEAL_FUTURE_WRITE`. Document that a `handle<file>` can be any regular file.

**Test.** Check a table with every kind of object against every wrapper.

**At HEAD.** Still present (same lines).

### F-005 · Low · `send_raw` ignores that a socket must not send handles

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-ipc+glue` / R-10
- **Location:** `crates/frt-ipc/src/socket.rs:343`

**Issue.** Only `send_frame` checks `allow_send_handles`. The public method `send_raw` calls `sendmsg` with handles on every socket. For a channel between an app and a service, the kernel still refuses this. For a socket that somebody wrapped with `allow_send_handles = false` and whose peer accepts handles, the handles are sent against the policy.

**Evidence.** The check is at crates/frt-ipc/src/socket.rs:328. `send_raw` (343-359) goes directly to `send_with_handles`. The test at 601 uses this gap to reach the `EPERM` of the kernel.

**Fix.** Check the flag in `send_raw`. Give the test that needs the kernel's answer its own private helper.

**Test.** Wrap one end of `service_to_service()` with `allow_send_handles = false`. `send_raw` with a handle must return `HandlesNotAllowed`, and the peer must receive nothing.

**At HEAD.** Still present (crates/frt-ipc/src/socket.rs:349). `ChannelState` sends all its frames through `send_raw` (crates/frt-ipc/src/channel.rs:600 and 808), so the flag has no effect there.

### F-006 · Low · The test of the app to app pair passes without its two settings

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-ipc+glue` / R-09
- **Location:** `crates/frt-ipc/src/socket.rs:737`

**Issue.** The test is called `app_to_app_socket_buffer_is_256_kib_and_blocks_handles`, but it proves neither part completely.
- It accepts three to five messages of 64 KiB. The default buffer of 212,992 bytes also holds at least three and at most four. So the test still passes if somebody removes `set_sndbuf`.
- The comment says that handles are blocked in both directions, but only the direction from `b` to `a` is tested. If `set_passrights` were missing on the right end, `a` could send handles to `b`, and no test would fail.

**Evidence.** crates/frt-ipc/src/socket.rs:737-740 and 742-748. Section 2 of plans/ipc_plan.md gives the default of 212,992 bytes.

**Fix.** Read `SO_SNDBUF` with `getsockopt` in the test and compare it with 262,144 on both ends. Try to send a handle in both directions.

**Test.** The corrected test must fail without `set_sndbuf`, and also if `set_passrights` is called for one end only.

**At HEAD.** Still present (crates/frt-ipc/src/socket.rs:734-758).

### F-007 · Low · `blake3` and the feature `arrow` are missing without a note

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-ipc+glue` / R-01
- **Location:** `crates/frt-ipc/Cargo.toml:8`

**Issue.** Step 1 of the phase lists `blake3` and four optional Arrow crates under `feature = "arrow"`. The commit adds only `libc` and says nothing about the difference. Nothing in this commit needs the other crates.

**Evidence.** crates/frt-ipc/Cargo.toml:8-9 has no `[features]` section and no other dependency.

**Fix.** Correct the plan, or add the crates with the phase that uses them.

**Test.** None needed.

**At HEAD.** The feature `arrow` came in `7a92874` ("ipc implement phase D"). `frt-ipc` still does not use `blake3`, and the plan still lists it (plans/ipc_plan.md:122).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ipc`: F-007 (`blake3` and the feature `arrow` are missing without a note)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ipc`: F-001 (The last frames of a peer are lost if it closes with unread data); F-004 (A read-only region is accepted as a writable staging area); F-005 (`send_raw` ignores that a socket must not send handles)
- `dom:concurrency-perf`: F-002 (One message can reserve far more than six times its size)
- `dom:security`: F-003 (The size of shared memory is read before its seals are checked)
- `dom:testing`: F-006 (The test of the app to app pair passes without its two settings)

## 6. High-leverage tests to add

- Depth 8 and 9 through lists, options and unions, for the encoder and the decoder. The test at crates/frt-ipc/src/wire.rs:709 uses only records, so it would pass if `read_list`, `read_option` or `read_union` did not count their level.
- Close an endpoint with unread frames, in both directions, and check that every frame sent before still arrives (F-001).

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-001 was reproduced during the earlier audit, with a small program outside of the repository.

**Not verified:**

- If the receiver has no free file descriptor left, the kernel should set `MSG_CTRUNC`. `recv_into` would then return `HandlesTruncated`, and a caller would close an honest channel. I could not confirm this by reading the repository.
