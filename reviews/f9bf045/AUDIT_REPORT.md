# Audit of `f9bf045` · ipc implement phase A: wire format, framing, handles and socket transport

Commit of 2026-12-25, range `f9bf045^..f9bf045`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium, 3 Low

Framing, canonical decoding, depth and the exactly-once use of handles are implemented as planned, and no error path that leaks a handle was found.

One defect was reproduced: if the peer closes while it has unread frames, the receiver reports "closed" before it has read what the peer sent last (F-001). It is still present today. The promised memory limit of the decoder does not hold for every type (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The last frames of a peer are lost if it closes with unread data | `crates/frt-ipc/src/socket.rs:498` |
| F-002 | Medium | The decoder can reserve 24 times the input instead of six | `crates/frt-ipc/src/wire.rs:536` |
| F-003 | Medium | The size of a region is read before its seals | `crates/frt-ipc/src/handle.rs:279` |
| F-004 | Low | Kinds of handles overlap | `crates/frt-ipc/src/handle.rs:397` |
| F-005 | Low | `send_raw` ignores that apps must not send handles | `crates/frt-ipc/src/socket.rs:343` |
| F-006 | Low | `blake3` and the feature `arrow` are missing without a note | `crates/frt-ipc/Cargo.toml:8` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc+glue` | `crates/frt-ipc/Cargo.toml` (9)<br>`crates/frt-ipc/src/frame.rs` (579)<br>`crates/frt-ipc/src/handle.rs` (575)<br>`crates/frt-ipc/src/lib.rs` (24)<br>`crates/frt-ipc/src/socket.rs` (750)<br>`crates/frt-ipc/src/wire.rs` (934)<br>`crates/frt-ipc/tests/wire_alloc.rs` (199)<br>`Cargo.toml` (2) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13 |
| `sub:deps` (low risk) | `Cargo.lock` (7) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ipc_plan.md, section "5. A — Wire format, framing and `SOCK_SEQPACKET` transport", as of f9bf045^.

| Req ID | Requirement | Slice | Status | Findings |
| --- | --- | --- | --- | --- |
| R-01 | Create `crates/frt-ipc` and add it to the workspace. Dependencies: `libc`, `blake3`, and optional `arrow-array`, `arrow-buffer`, `arrow-data`, `arrow-schema` under `feature = "arrow"`. | `sub:frt-ipc+glue` | Partial | F-006 |
| R-02 | (step 2) Fixed-size little-endian primitives: `bool` (`0` or `1` only), `u8`, `u16`, `u32`, `u64`, `i32`, `i64`, `f32`, `f64`, fixed `bytes<N>` (such as `bytes32`). | `sub:frt-ipc+glue` | Met | — |
| R-03 | (step 2) Length-prefixed `text` (validated UTF-8), `bytes`, `[T]`, `T?` (1-byte tag `0`/`1`), `record` (`u32` byte length + fields, zero bytes left over), `A \| B` union (`u16` case + `record`), and `handle<kind>` (`u8` handle index). | `sub:frt-ipc+glue` | Met | — |
| R-04 | (step 2) Never allocate from an untrusted length: every list checks `count <= remaining / min_encoded_size` before `Vec::with_capacity`. | `sub:frt-ipc+glue` | Met | F-002 |
| R-05 | (step 2) Track nesting depth in `Decoder` (incremented on entering `record`, `[T]`, `T?` or union) and fail with `Malformed::TooDeep` above **8**. | `sub:frt-ipc+glue` | Met | — |
| R-06 | (step 2) Track handle consumption in `Decoder`: each received handle must be claimed **exactly once** and match its declared kind; unconsumed or duplicate handle indices fail decode. | `sub:frt-ipc+glue` | Partial | F-004 |
| R-07 | Write `frame.rs`: - Exact 16-byte header encode/decode checking `version == 1`, valid `kind`, `reserved == 0`, valid `flags` for `kind` (`END`, `ERROR`, `CANCELLED` only on `Reply`; `ERROR` and `CANCELLED` require `END` and are mutually exclusive), `call == 0` for `Hello`/`Event` and `> 0` otherwise, `credit == 0` except on `Cal | `sub:frt-ipc+glue` | Met | — |
| R-08 | Write `handle.rs`: typed wrappers (`RegionFd`, `BufferFd`, `StagingFd`, `ChannelFd`, `FileFd`) over `OwnedFd` with validation (`fstat` type & size, `F_GET_SEALS`). Never call `getsockopt` on the app side. | `sub:frt-ipc+glue` | Partial | F-003 |
| R-09 | (step 5) `ChannelPair::service_to_app()`, `app_to_app()` and `service_to_service()`, creating `SOCK_SEQPACKET \| SOCK_CLOEXEC \| SOCK_NONBLOCK` pairs and configuring `SO_PASSRIGHTS = 0` and `SO_SNDBUF = 128 KiB` (app-to-app) before handing endpoints out. | `sub:frt-ipc+glue` | Met | — |
| R-10 | (step 5) `send_frame`: uses `sendto(..., MSG_NOSIGNAL, NULL, 0)` whenever `handles.is_empty()` (mandatory for apps), and `sendmsg(..., MSG_NOSIGNAL)` with `SCM_RIGHTS` only when handles are attached (services only). Refuses empty (0-byte) or >64 KiB frames. | `sub:frt-ipc+glue` | Partial | F-005 |
| R-11 | (step 5) `recv_frame`: uses `recvmsg` with `MSG_CMSG_CLOEXEC` into a fixed 64 KiB buffer + `CMSG_SPACE(16 * sizeof(int))`. Always extracts every received FD into `Vec<OwnedFd>` *before* checking `MSG_TRUNC`, `MSG_CTRUNC`, `n == 0` or header validity, so error paths drop and close all FDs automatically. | `sub:frt-ipc+glue` | Met | — |
| R-12 | Exit check: Every wire type round-trips cleanly. Random and single-byte-mutated inputs never panic, never allocate more than 6× the input length (checked with a counting allocator), and every accepted input re-encodes to the same bytes. Depth 8 succeeds and depth 9 fails. `SO_PASSRIGHTS = 0` blocks app-to-service FD passing (`EPERM`) while service-to-app FD passing succeeds. `MSG_CTRUNC`, `MSG_TRUNC`, 0-byte sends and bad headers leak zero FDs. | `sub:frt-ipc+glue` | Partial | F-001, F-002 |
| R-13 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show f9bf045^:plans/ipc_plan.md`) | `sub:frt-ipc+glue` | Met | — |

## 4. Canonical findings

### F-001 · Medium · The last frames of a peer are lost if it closes with unread data

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc` / R-12
- **Location:** `crates/frt-ipc/src/socket.rs:498`

**Issue.** `ECONNRESET` from `recvmsg` is reported as `Closed`. The kernel returns this error once if the peer closed its socket while frames in its own queue were unread, but what the peer has sent is still waiting. A service that answers a call and closes while a `Cancel` or `Credit` of the app is unread loses its reply. An app that sends a last call and exits with an unread event loses that call.

**Evidence.** Reproduced on this computer (kernel 7.0) with a `SOCK_SEQPACKET` pair: A sends a frame that B never reads, B sends `final reply` and closes. `recv` on A gives `ConnectionResetError`, then `final reply`, then the end. Without the unread frame, the reply comes first. In the code: `ECONNRESET` → `RecvBorrow::Closed` (`:498`) → the caller stops reading.

**Fix.** Call `recvmsg` again after `ECONNRESET`. The error is reported only once, so the waiting frames follow, and then 0 bytes.

**Test.** The sequence above with two `Socket`s: A receives the frame, then `Closed`.

**At HEAD.** Still present (`crates/frt-ipc/src/socket.rs:504`). Both loops close the channel on it (`loop.rs:861`, `:1754`).

### F-002 · Medium · The decoder can reserve 24 times the input instead of six

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-ipc` / R-04, R-12
- **Location:** `crates/frt-ipc/src/wire.rs:536`

**Issue.** `read_list` limits the count by the encoded size, but reserves `count` elements in memory. For `[text?]`, an element takes 1 byte encoded and 24 bytes in memory, so a payload of 64 KiB reserves about 1.5 MB. Nested lists add up. The size stays bounded by the 64 KiB of a message, so this is amplification and not exhaustion.

**Evidence.** `count > len / min_size` (`:533`) → `Vec::with_capacity(count)` (`:536`). The exit check demands at most six times, and `tests/wire_alloc.rs:143` tests only `[text]` and `[u32]`, not nested, with short inputs.

**Fix.** Limit the first reservation in bytes and let the list grow, or state a limit for each type.

**Test.** The counting allocator with `[text?]`, `[[text]]` and a wide record at 64 KiB.

**At HEAD.** Still present (`crates/frt-ipc/src/wire.rs:547`).

### F-003 · Medium · The size of a region is read before its seals

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-ipc` / R-08
- **Location:** `crates/frt-ipc/src/handle.rs:279`

**Issue.** A sender with a copy of an unsealed file can shrink it after the receiver's `fstat` and then add all seals. The check of the seals passes, and `size()` still says 64 MiB for an empty file. Reading a mapping of that size ends in SIGBUS. Apps cannot send handles (`SO_PASSRIGHTS = 0`), so this needs a compromised service.

**Evidence.** `from_received`: `check_reg_size` (`:279`) → `check_seals` (`:280`). The same order in `BufferFd` and `StagingFd`.

**Fix.** Check the seals first. With `SHRINK` and `GROW` sealed, the size read afterwards is final.

**Test.** A second thread shrinks and seals during `from_received`; an accepted handle reports the real size.

**At HEAD.** Still present (same lines).

### F-004 · Low · Kinds of handles overlap

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc` / R-06
- **Location:** `crates/frt-ipc/src/handle.rs:397`

**Issue.** Only the minimum of seals is checked. A sealed read-only region decodes as `handle<staging>`, which should be writable, and any memory file decodes as `handle<file>`. The mistake shows only later, in `mmap`.

**Evidence.** `StagingFd::from_received` requires `SHRINK | GROW`, a subset of the seals of a region.

**Fix.** Refuse `F_SEAL_WRITE` and `F_SEAL_FUTURE_WRITE` for staging areas.

**Test.** Every kind of object against every kind of handle.

**At HEAD.** Still present.

### F-005 · Low · `send_raw` ignores that apps must not send handles

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-ipc` / R-10
- **Location:** `crates/frt-ipc/src/socket.rs:343`

**Issue.** `allow_send_handles` is checked only in `send_frame`. An app socket that gets handles through `send_raw` calls `sendmsg`, which the sandbox does not allow. The kernel still refuses the transfer.

**Fix.** Check the flag in `send_raw`, and give the test that needs the kernel's `EPERM` a helper of its own.

**Test.** An app socket returns `HandlesNotAllowed` without a system call.

**At HEAD.** Still present; `ChannelState` sends through `send_raw`.

### F-006 · Low · `blake3` and the feature `arrow` are missing without a note

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-ipc` / R-01
- **Location:** `crates/frt-ipc/Cargo.toml:8`

**Issue.** Step 1 of the plan lists both. Nothing in this commit needs them.

**Fix.** Correct the plan or add them when they are used.

**At HEAD.** `arrow` is there, and `blake3` is in `frt-ipc-gen`.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:docs`: F-006 (`blake3` and the feature `arrow` are missing without a note)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ipc`: F-001 (The last frames of a peer are lost if it closes with unread data); F-004 (Kinds of handles overlap); F-005 (`send_raw` ignores that apps must not send handles)
- `dom:security`: F-002 (The decoder can reserve 24 times the input instead of six); F-003 (The size of a region is read before its seals)

## 6. High-leverage tests to add

1. Closing with unread frames, in both directions: every frame that was sent before is delivered.
2. Memory of the decoder for `[T?]`, `[[T]]` and wide records at 64 KiB.
3. Depth 8 and 9 through lists, options and unions, for encoder and decoder. Only records are tested, so removing one of the other checks would pass.

## 7. Validation results and unverified areas

This commit was audited by reading, with a second check of every finding in the code. F-001 was reproduced with a small program outside of the repository. The commit itself was neither built nor tested.

**Not verified:** What the kernel does if the receiver has no free handle numbers (`EMFILE`): it should appear as `MSG_CTRUNC` and close an honest channel.
